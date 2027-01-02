//! Client networking: identity, connecting, authenticating and exchanging
//! control messages and voice packets with a server. No audio or UI here.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, bail, Context};
use ed25519_dalek::{Signer, SigningKey};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;
use foxwave_protocol::*;

pub use foxwave_protocol as protocol;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Head start of one address over the next.
const NEXT_ADDRESS_AFTER: Duration = Duration::from_millis(300);
const MAX_ADDRESSES: usize = 4;
/// An upload the server takes nothing of for this long has failed.
const UPLOAD_STALL_TIMEOUT: Duration = Duration::from_secs(60);

/// Security level new identities are raised to right away (well below a second).
pub const DEFAULT_SECURITY_LEVEL: u8 = 20;
/// Refuse to grind beyond this on a server's request (would take minutes or more).
pub const MAX_SECURITY_LEVEL: u8 = 30;

/// The client's long-lived key pair. Its public key is the stable user id the
/// server binds groups to, so keep it safe and reuse it.
pub struct Identity {
    key: SigningKey,
    /// Proof-of-work counter; see [`protocol::security_level`].
    counter: AtomicU64,
}

impl Identity {
    /// A new identity, already raised to [`DEFAULT_SECURITY_LEVEL`].
    pub fn generate() -> Self {
        let id = Self::from_parts(rand::random(), 0);
        id.improve(DEFAULT_SECURITY_LEVEL);
        id
    }

    pub fn from_parts(secret: [u8; 32], counter: u64) -> Self {
        Self {
            key: SigningKey::from_bytes(&secret),
            counter: AtomicU64::new(counter),
        }
    }

    pub fn secret(&self) -> [u8; 32] {
        self.key.to_bytes()
    }

    pub fn counter(&self) -> u64 {
        self.counter.load(Ordering::Relaxed)
    }

    pub fn security_level(&self) -> u8 {
        security_level(&self.public_key(), self.counter())
    }

    /// Raises the security level to at least `level` (CPU-bound; ~2^level hashes).
    pub fn improve(&self, level: u8) {
        if self.security_level() >= level {
            return;
        }
        let found = find_pow_counter(&self.public_key(), self.counter() + 1, level);
        self.counter.store(found, Ordering::Relaxed);
    }

    /// Loads the identity stored at `path`, creating it on first use.
    /// Format: hex secret, then the proof-of-work counter on a second line.
    pub fn load_or_create(path: &Path) -> anyhow::Result<Self> {
        if path.exists() {
            let text = std::fs::read_to_string(path)?;
            let mut lines = text.lines();
            let secret: [u8; 32] = hex::decode(lines.next().unwrap_or_default().trim())?
                .try_into()
                .map_err(|_| anyhow!("identity file has wrong length"))?;
            let counter = lines.next().and_then(|l| l.trim().parse().ok()).unwrap_or(0);
            let id = Self::from_parts(secret, counter);
            if id.security_level() < DEFAULT_SECURITY_LEVEL {
                id.improve(DEFAULT_SECURITY_LEVEL);
                id.save(path)?;
            }
            return Ok(id);
        }
        let id = Self::generate();
        id.save(path)?;
        Ok(id)
    }

    /// Stores the identity readable by the current user only.
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = format!("{}\n{}\n", hex::encode(self.secret()), self.counter());
        write_private(path, text.as_bytes())?;
        Ok(())
    }

    pub fn public_key(&self) -> [u8; 32] {
        self.key.verifying_key().to_bytes()
    }

    pub fn uid(&self) -> String {
        hex::encode(self.public_key())
    }
}

#[cfg(unix)]
fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    // `mode` only applies to new files; tighten an existing one too.
    f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    f.write_all(data)
}

#[cfg(not(unix))]
fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, data)
}

pub mod backup;

pub use quinn::RecvStream;

/// Events waiting for the application.
const EVENT_QUEUE: usize = 1024;
/// Messages waiting to be sent.
const OUTGOING_QUEUE: usize = 256;

#[derive(Debug)]
pub enum Event {
    Message(ServerMsg),
    Voice(VoicePacket),
    Disconnected(String),
    /// A file we asked for with `ClientMsg::Download`; read `size` bytes
    /// from the stream.
    File {
        id: String,
        size: u64,
        stream: quinn::RecvStream,
    },
}

/// A live connection. Dropping it does not close the connection; call [`Session::close`].
#[derive(Clone)]
pub struct Session {
    conn: quinn::Connection,
    tx: mpsc::Sender<ClientMsg>,
    _endpoint: quinn::Endpoint,
    pub fingerprint: String,
}

impl Session {
    pub fn send(&self, msg: ClientMsg) -> anyhow::Result<()> {
        self.tx.try_send(msg).map_err(|e| match e {
            mpsc::error::TrySendError::Full(_) => anyhow!("Zu viele Nachrichten auf einmal"),
            mpsc::error::TrySendError::Closed(_) => anyhow!("connection closed"),
        })
    }

    pub fn send_voice(&self, seq: u16, flags: u8, opus: &[u8]) -> anyhow::Result<()> {
        self.conn.send_datagram(encode_client_voice(seq, flags, opus))?;
        Ok(())
    }

    /// Sends a file announced with `ClientMsg::StartUpload` once the server
    /// answered with `UploadReady`. `progress` gets the bytes sent so far.
    pub async fn upload(
        &self,
        token: u64,
        mut file: impl tokio::io::AsyncRead + Unpin,
        size: u64,
        mut progress: impl FnMut(u64),
    ) -> anyhow::Result<()> {
        use tokio::io::AsyncReadExt;
        let mut send = self.conn.open_uni().await?;
        send.write_all(&token.to_le_bytes()).await?;
        let mut buf = vec![0u8; 64 * 1024];
        let mut sent = 0u64;
        while sent < size {
            let want = buf.len().min((size - sent) as usize);
            let n = file.read(&mut buf[..want]).await?;
            if n == 0 {
                bail!("Datei ist kürzer als angekündigt");
            }
            tokio::time::timeout(UPLOAD_STALL_TIMEOUT, send.write_all(&buf[..n]))
                .await
                .map_err(|_| anyhow!("Der Server nimmt nichts mehr an"))??;
            sent += n as u64;
            progress(sent);
        }
        send.finish()?;
        // Done once the server has read everything.
        match tokio::time::timeout(UPLOAD_STALL_TIMEOUT, send.stopped()).await {
            Ok(Ok(None)) => Ok(()),
            Ok(Ok(Some(_))) => bail!("Der Server hat die Datei abgelehnt"),
            Ok(Err(e)) => Err(e.into()),
            Err(_) => bail!("Der Server nimmt nichts mehr an"),
        }
    }

    pub fn rtt(&self) -> Duration {
        self.conn.rtt()
    }

    pub fn close(&self) {
        self.conn.close(0u32.into(), b"bye");
    }
}

pub struct Connected {
    pub session: Session,
    pub welcome: Welcome,
    pub events: mpsc::Receiver<Event>,
}

#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    /// The server presented a different certificate than the pinned one.
    #[error("Server-Zertifikat hat sich geändert (erwartet {expected}, erhalten {actual})")]
    FingerprintMismatch { expected: String, actual: String },
    #[error("Server lehnt ab: {message}")]
    Rejected { code: ErrorCode, message: String },
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

/// Connects and authenticates. `address` is `host` or `host:port`.
/// If `pinned_fingerprint` is given, the server certificate must match it;
/// otherwise any certificate is accepted and its fingerprint is returned in
/// the session so the caller can pin it (trust on first use).
///
/// If the server demands a higher identity security level (up to
/// [`MAX_SECURITY_LEVEL`]), the identity is improved and the connection
/// retried once; persist the identity afterwards if `identity.counter()` changed.
pub async fn connect(
    address: &str,
    nickname: &str,
    identity: &Identity,
    pinned_fingerprint: Option<&str>,
    server_password: Option<&str>,
    invite: Option<&str>,
) -> Result<Connected, ConnectError> {
    match connect_once(address, nickname, identity, pinned_fingerprint, server_password, invite).await {
        Err(ConnectError::Rejected {
            code: ErrorCode::SecurityLevelTooLow(level),
            ..
        }) if level <= MAX_SECURITY_LEVEL => {
            let key = identity.public_key();
            let start = identity.counter() + 1;
            let counter = tokio::task::spawn_blocking(move || find_pow_counter(&key, start, level))
                .await
                .map_err(|e| anyhow!(e))?;
            identity.counter.store(counter, Ordering::Relaxed);
            connect_once(address, nickname, identity, pinned_fingerprint, server_password, invite).await
        }
        other => other,
    }
}

/// Opens a TLS connection only to learn the server's certificate
/// fingerprint, so the user can confirm an unknown server before anything
/// (password, identity) is sent to it.
pub async fn fetch_fingerprint(address: &str) -> Result<String, ConnectError> {
    let (host, _) = split_vserver(address);
    fetch_fingerprint_from(&resolve(host).await?).await
}

/// The same for addresses already looked up.
pub async fn fetch_fingerprint_from(addrs: &[SocketAddr]) -> Result<String, ConnectError> {
    let (endpoint, conn, verifier) = dial(addrs, None).await?;
    conn.close(0u32.into(), b"fingerprint only");
    endpoint.wait_idle().await;
    verifier
        .seen()
        .ok_or_else(|| ConnectError::from(anyhow!("Server hat kein Zertifikat gezeigt")))
}

async fn connect_once(
    address: &str,
    nickname: &str,
    identity: &Identity,
    pinned_fingerprint: Option<&str>,
    server_password: Option<&str>,
    invite: Option<&str>,
) -> Result<Connected, ConnectError> {
    let (host, vserver) = split_vserver(address);
    let (endpoint, conn, verifier) = dial(&resolve(host).await?, pinned_fingerprint).await?;
    let fingerprint = verifier.seen().unwrap_or_default();

    let (mut send, mut recv) = conn.open_bi().await.context("opening control stream")?;
    write_frame(
        &mut send,
        &ClientMsg::Hello {
            version: PROTOCOL_VERSION,
            nickname: nickname.to_string(),
            public_key: identity.public_key(),
            pow_counter: identity.counter(),
            server_password: server_password.filter(|p| !p.is_empty()).map(str::to_string),
            vserver: vserver.to_string(),
            invite: invite.filter(|t| !t.is_empty()).map(str::to_string),
            capabilities: Capabilities::ALL,
        },
    )
    .await
    .context("sending hello")?;

    let nonce = match read_handshake(&mut recv).await? {
        ServerMsg::Challenge { nonce } => nonce,
        other => return Err(anyhow!("unexpected message: {other:?}").into()),
    };
    let mut binding = [0u8; 32];
    conn.export_keying_material(&mut binding, AUTH_EXPORTER_LABEL, b"")
        .map_err(|_| anyhow!("TLS channel binding unavailable"))?;
    let signature = identity.key.sign(&auth_message(&nonce, &binding)).to_bytes().to_vec();
    write_frame(&mut send, &ClientMsg::Auth { signature })
        .await
        .context("sending auth")?;
    let welcome = match read_handshake(&mut recv).await? {
        ServerMsg::Welcome(w) => w,
        other => return Err(anyhow!("unexpected message: {other:?}").into()),
    };

    // Bounded: a server sending faster than we process is slowed down by QUIC
    // flow control (messages) or loses packets (voice) instead of growing memory.
    let (event_tx, events) = mpsc::channel(EVENT_QUEUE);
    let (tx, mut out_rx) = mpsc::channel::<ClientMsg>(OUTGOING_QUEUE);

    tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            if write_frame(&mut send, &msg).await.is_err() {
                break;
            }
        }
    });

    let reader_events = event_tx.clone();
    let reader_conn = conn.clone();
    tokio::spawn(async move {
        // Turns a read/decode failure into the reason shown to the user.
        let reason_for = |e: FrameError| match reader_conn.close_reason() {
            // Shown to the user without quinn's wording around it.
            Some(quinn::ConnectionError::ApplicationClosed(c)) if c.reason == SERVER_STOPPING.as_bytes() => {
                SERVER_STOPPING.to_string()
            }
            Some(r) => r.to_string(),
            None => e.to_string(),
        };
        let reason = loop {
            let body = match read_frame_bytes(&mut recv, MAX_FRAME_LEN).await {
                Ok(body) => body,
                Err(e) => break reason_for(e),
            };
            match decode::<ServerMsg>(&body) {
                Ok(msg) => {
                    if reader_events.send(Event::Message(msg)).await.is_err() {
                        return;
                    }
                }
                Err(e) => {
                    // A newer server may send a message this build doesn't know
                    // yet (variant index past our end); skip it and read on.
                    // Anything else is a corrupt frame and ends the connection.
                    if variant_index(&body).is_some_and(|v| v >= SERVER_MSG_VARIANTS) {
                        continue;
                    }
                    break reason_for(e);
                }
            }
        };
        let _ = reader_events.send(Event::Disconnected(reason)).await;
    });

    // Files we asked for arrive on streams the server opens.
    let file_events = event_tx.clone();
    let file_conn = conn.clone();
    tokio::spawn(async move {
        while let Ok(mut stream) = file_conn.accept_uni().await {
            let mut header = [0u8; FILE_ID_LEN + 8];
            let read = tokio::time::timeout(CONNECT_TIMEOUT, stream.read_exact(&mut header)).await;
            if !matches!(read, Ok(Ok(()))) {
                continue;
            }
            let id = String::from_utf8_lossy(&header[..FILE_ID_LEN]).into_owned();
            let size = u64::from_le_bytes(header[FILE_ID_LEN..].try_into().expect("8 bytes"));
            if !is_file_id(&id) {
                let _ = stream.stop(1u32.into());
                continue;
            }
            if file_events.send(Event::File { id, size, stream }).await.is_err() {
                break;
            }
        }
    });

    let voice_conn = conn.clone();
    tokio::spawn(async move {
        while let Ok(data) = voice_conn.read_datagram().await {
            if let Some(packet) = decode_server_voice(&data) {
                // Late voice is useless: drop it when we're behind.
                if let Err(mpsc::error::TrySendError::Closed(_)) = event_tx.try_send(Event::Voice(packet)) {
                    break;
                }
            }
        }
    });

    Ok(Connected {
        session: Session {
            conn,
            tx,
            _endpoint: endpoint,
            fingerprint,
        },
        welcome,
        events,
    })
}

async fn read_handshake(recv: &mut quinn::RecvStream) -> Result<ServerMsg, ConnectError> {
    let msg = tokio::time::timeout(CONNECT_TIMEOUT, read_frame::<_, ServerMsg>(recv))
        .await
        .map_err(|_| anyhow!("Zeitüberschreitung bei der Anmeldung"))?
        .context("reading handshake")?;
    match msg {
        ServerMsg::Error { code, message } => {
            let message = match code {
                ErrorCode::VersionMismatch => version_message(&message).unwrap_or(message),
                _ => message,
            };
            Err(ConnectError::Rejected { code, message })
        }
        other => Ok(other),
    }
}

/// Says which side has to be updated. Servers up to 1.0.0-beta.4 always blame
/// the client, but their text names their protocol ("Server spricht Protokoll
/// 21, Client 22. …"). None if the text has another form.
fn version_message(from_server: &str) -> Option<String> {
    let rest = from_server.strip_prefix("Server spricht Protokoll ")?;
    let digits = rest.split(|c: char| !c.is_ascii_digit()).next()?;
    let server: u32 = digits.parse().ok()?;
    let text = if server < PROTOCOL_VERSION {
        "Auf diesem Server läuft eine ältere Foxwave-Version, die nicht zu deiner passt. Der Betreiber muss den Server aktualisieren."
    } else if server > PROTOCOL_VERSION {
        "Auf diesem Server läuft eine neuere Foxwave-Version. Bitte aktualisiere Foxwave: „Hilfe“ → „Nach Updates suchen …“."
    } else {
        return None;
    };
    Some(format!("{text} (Protokoll: Server {server}, du {PROTOCOL_VERSION})"))
}

/// Splits "host[:port][/vserver]" into the network address and the virtual
/// server name ("" for the instance's default server).
pub fn split_vserver(address: &str) -> (&str, &str) {
    let address = address.trim();
    match address.split_once('/') {
        Some((host, vserver)) => (host, vserver.trim_matches('/')),
        None => (address, ""),
    }
}

/// Scheme of invite links: `foxwave://host[:port][/vserver]?fp=…[&invite=…]`.
pub const LINK_SCHEME: &str = "foxwave://";
/// Links made before the renaming still work.
const OLD_LINK_SCHEME: &str = "voicechat://";

/// The parts of an invite link.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct InviteLink {
    /// As typed into the connect dialog: `host[:port][/vserver]`.
    pub address: String,
    /// SHA-256 of the server certificate, so the first connection is already
    /// verified instead of trusted blindly.
    pub fingerprint: Option<String>,
    /// Lets the holder past the server password.
    pub invite: Option<String>,
}

fn is_hex(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Builds an invite link for `address` as it was used to connect.
pub fn invite_link(address: &str, fingerprint: &str, invite: Option<&str>) -> String {
    let (host, vserver) = split_vserver(address);
    let mut link = format!("{LINK_SCHEME}{host}");
    if !vserver.is_empty() {
        link.push('/');
        link.push_str(vserver);
    }
    link.push_str("?fp=");
    link.push_str(fingerprint);
    if let Some(token) = invite {
        link.push_str("&invite=");
        link.push_str(token);
    }
    link
}

/// Parses an invite link; `None` if `text` isn't one or is malformed.
pub fn parse_invite_link(text: &str) -> Option<InviteLink> {
    let text = text.trim();
    let rest = [LINK_SCHEME, OLD_LINK_SCHEME]
        .iter()
        .find(|s| text.get(..s.len()).is_some_and(|t| t.eq_ignore_ascii_case(s)))
        .map(|s| &text[s.len()..])?;
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let address = path.trim_end_matches('/');
    let address_ok = !address.is_empty()
        && address.len() <= 300
        && address.chars().all(|c| c.is_ascii_graphic() && !matches!(c, '?' | '#' | '&' | '@' | '\\'));
    if !address_ok || split_vserver(address).0.is_empty() {
        return None;
    }
    let mut link = InviteLink {
        address: address.to_string(),
        fingerprint: None,
        invite: None,
    };
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        match key {
            "fp" if is_hex(value, 64) && value.len() == 64 => link.fingerprint = Some(value.to_ascii_lowercase()),
            "invite" if is_hex(value, 64) => link.invite = Some(value.to_ascii_lowercase()),
            "fp" | "invite" => return None,
            _ => {}
        }
    }
    Some(link)
}

type Dialed = (quinn::Endpoint, quinn::Connection, Arc<PinningVerifier>);

/// Connects to whichever address answers first. IPv6 that is set up but
/// doesn't work just swallows the packets, so the next address is tried
/// shortly after the one before instead of waiting for its timeout.
async fn dial(addrs: &[SocketAddr], pinned: Option<&str>) -> Result<Dialed, ConnectError> {
    let mut attempts = tokio::task::JoinSet::new();
    for (i, &addr) in addrs.iter().enumerate() {
        let pinned = pinned.map(str::to_string);
        attempts.spawn(async move {
            tokio::time::sleep(NEXT_ADDRESS_AFTER * i as u32).await;
            dial_one(addr, pinned.as_deref()).await
        });
    }
    let mut error = None;
    while let Some(result) = attempts.join_next().await {
        match result {
            Ok(Ok(dialed)) => return Ok(dialed),
            // A changed certificate matters more than an address that is down.
            Ok(Err(e)) => {
                if error.is_none() || matches!(e, ConnectError::FingerprintMismatch { .. }) {
                    error = Some(e);
                }
            }
            Err(e) => error = error.or(Some(anyhow::Error::from(e).into())),
        }
    }
    Err(error.unwrap_or_else(|| anyhow!("Adresse nicht gefunden").into()))
}

async fn dial_one(addr: SocketAddr, pinned: Option<&str>) -> Result<Dialed, ConnectError> {
    let verifier = Arc::new(PinningVerifier::new(pinned));
    let bind: SocketAddr = if addr.is_ipv6() {
        "[::]:0".parse().unwrap()
    } else {
        "0.0.0.0:0".parse().unwrap()
    };
    let mut endpoint = quinn::Endpoint::client(bind).context("opening UDP socket")?;
    endpoint.set_default_client_config(client_config(verifier.clone())?);
    let connecting = endpoint.connect(addr, SERVER_NAME).context("starting connection")?;
    match tokio::time::timeout(CONNECT_TIMEOUT, connecting).await {
        Err(_) => Err(anyhow!("Zeitüberschreitung beim Verbinden").into()),
        Ok(Err(e)) => Err(verifier
            .mismatch()
            .unwrap_or_else(|| anyhow::Error::from(e).context("Verbindung fehlgeschlagen").into())),
        Ok(Ok(conn)) => Ok((endpoint, conn, verifier)),
    }
}

/// The addresses to try: the system's favourite first, then alternating
/// between IPv6 and IPv4.
async fn resolve(address: &str) -> anyhow::Result<Vec<SocketAddr>> {
    let address = address.trim();
    let with_port = with_port(address);
    let found = tokio::net::lookup_host(&with_port)
        .await
        .with_context(|| format!("Adresse {address} nicht gefunden"))?;
    let addrs = alternate(found.collect());
    if addrs.is_empty() {
        bail!("Adresse {address} nicht gefunden");
    }
    Ok(addrs)
}

fn alternate(found: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let Some(first) = found.first().map(SocketAddr::is_ipv6) else { return found };
    let (a, b): (Vec<_>, Vec<_>) = found.into_iter().partition(|x| x.is_ipv6() == first);
    let (mut a, mut b) = (a.into_iter(), b.into_iter());
    let mut out: Vec<SocketAddr> = Vec::new();
    while out.len() < MAX_ADDRESSES {
        let pair = [a.next(), b.next()];
        if pair == [None, None] {
            break;
        }
        out.extend(pair.into_iter().flatten());
    }
    out.truncate(MAX_ADDRESSES);
    out
}

/// Adds the default port if there is none: `host`, `1.2.3.4`, `::1` or `[::1]`.
fn with_port(address: &str) -> String {
    if address.parse::<SocketAddr>().is_ok() || has_port(address) {
        address.to_string()
    } else if address.contains(':') && !address.starts_with('[') {
        format!("[{address}]:{DEFAULT_PORT}")
    } else {
        format!("{address}:{DEFAULT_PORT}")
    }
}

/// `host:port` or `[v6]:port`, but not a bare IPv6 address.
fn has_port(address: &str) -> bool {
    if address.starts_with('[') {
        return address.contains("]:");
    }
    address.matches(':').count() == 1
}

fn client_config(verifier: Arc<PinningVerifier>) -> anyhow::Result<quinn::ClientConfig> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let crypto = quinn::crypto::rustls::QuicClientConfig::try_from(tls)?;
    let mut config = quinn::ClientConfig::new(Arc::new(crypto));
    let mut transport = quinn::TransportConfig::default();
    transport.keep_alive_interval(Some(Duration::from_secs(5)));
    transport.max_idle_timeout(Some(Duration::from_secs(30).try_into()?));
    // Downloads come on server-opened streams.
    transport.max_concurrent_uni_streams(4u32.into());
    config.transport_config(Arc::new(transport));
    Ok(config)
}

pub fn fingerprint_of(cert: &[u8]) -> String {
    hex::encode(Sha256::digest(cert))
}

/// Accepts the server's self-signed certificate if it matches the pinned
/// fingerprint (or any, if none is pinned) and records what it saw.
/// The TLS handshake signature is still verified, proving the server holds the key.
#[derive(Debug)]
struct PinningVerifier {
    pinned: Option<String>,
    seen: Mutex<Option<String>>,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl PinningVerifier {
    fn new(pinned: Option<&str>) -> Self {
        Self {
            pinned: pinned.map(|p| p.trim().to_lowercase()),
            seen: Mutex::new(None),
            provider: Arc::new(rustls::crypto::ring::default_provider()),
        }
    }

    fn seen(&self) -> Option<String> {
        self.seen.lock().unwrap().clone()
    }

    fn mismatch(&self) -> Option<ConnectError> {
        let (expected, actual) = (self.pinned.clone()?, self.seen()?);
        (expected != actual).then_some(ConnectError::FingerprintMismatch { expected, actual })
    }
}

impl ServerCertVerifier for PinningVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let actual = fingerprint_of(end_entity);
        *self.seen.lock().unwrap() = Some(actual.clone());
        match &self.pinned {
            Some(p) if *p != actual => Err(rustls::Error::General("certificate fingerprint mismatch".into())),
            _ => Ok(ServerCertVerified::assertion()),
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod link_tests {
    use super::*;

    #[test]
    fn addresses_alternate_between_families() {
        let a = |s: &str| s.parse::<SocketAddr>().unwrap();
        let (v6, v6b, v4) = (a("[2001:db8::1]:1"), a("[2001:db8::2]:1"), a("192.0.2.1:1"));
        assert_eq!(alternate(vec![v6, v6b, v4]), [v6, v4, v6b]);
        assert_eq!(alternate(vec![v4, v6]), [v4, v6]);
        assert_eq!(alternate(vec![v6; 9]).len(), MAX_ADDRESSES);
        assert!(alternate(vec![]).is_empty());
    }

    #[test]
    fn invite_links_round_trip() {
        let fp = "ab".repeat(32);
        let link = invite_link("example.org:7745/clan", &fp, Some("00ff"));
        assert_eq!(link, format!("foxwave://example.org:7745/clan?fp={fp}&invite=00ff"));
        let parsed = parse_invite_link(&link).unwrap();
        assert_eq!(parsed.address, "example.org:7745/clan");
        assert_eq!(parsed.fingerprint.as_deref(), Some(fp.as_str()));
        assert_eq!(parsed.invite.as_deref(), Some("00ff"));

        let plain = parse_invite_link(&invite_link("[::1]:7744", &fp, None)).unwrap();
        assert_eq!((plain.address.as_str(), plain.invite), ("[::1]:7744", None));
        assert_eq!(parse_invite_link("FOXWAVE://host/").unwrap().address, "host");
        // From before the renaming.
        assert_eq!(parse_invite_link(&link.replace("foxwave", "voicechat")), Some(parsed));
    }

    #[test]
    fn malformed_links_are_rejected() {
        assert_eq!(parse_invite_link("host:7744"), None);
        assert_eq!(parse_invite_link("foxwave://"), None);
        assert_eq!(parse_invite_link("foxwave://a b"), None);
        assert_eq!(parse_invite_link("foxwave://user@host"), None);
        assert_eq!(parse_invite_link("foxwave://host?fp=xyz"), None);
        assert_eq!(parse_invite_link("foxwave://host?fp=abcd"), None);
        assert_eq!(parse_invite_link("foxwave://host?invite=nothex"), None);
    }
}

#[cfg(test)]
mod tests {
    use super::{split_vserver, version_message, with_port, PROTOCOL_VERSION};

    #[test]
    fn default_port_is_added_to_every_kind_of_address() {
        for (given, full) in [
            ("example.org", "example.org:7744"),
            ("example.org:1", "example.org:1"),
            ("10.0.0.1", "10.0.0.1:7744"),
            ("::1", "[::1]:7744"),
            ("[::1]", "[::1]:7744"),
            ("[::1]:1", "[::1]:1"),
        ] {
            assert_eq!(with_port(given), full);
        }
    }

    #[test]
    fn version_mismatch_names_the_side_to_update() {
        let from = |v: u32| version_message(&format!("Server spricht Protokoll {v}, Client 1. Bitte den Client aktualisieren."));
        assert!(from(PROTOCOL_VERSION - 1).unwrap().contains("Der Betreiber muss den Server aktualisieren"));
        assert!(from(PROTOCOL_VERSION + 1).unwrap().contains("Bitte aktualisiere Foxwave"));
        assert_eq!(from(PROTOCOL_VERSION), None);
        assert_eq!(version_message("etwas anderes"), None);
        assert_eq!(version_message("Server spricht Protokoll x"), None);
    }

    #[test]
    fn addresses_split_into_host_and_vserver() {
        assert_eq!(split_vserver("example.org"), ("example.org", ""));
        assert_eq!(split_vserver("example.org:7744/gaming"), ("example.org:7744", "gaming"));
        assert_eq!(split_vserver(" [::1]:7744/clan/ "), ("[::1]:7744", "clan"));
        assert_eq!(split_vserver("10.0.0.1/"), ("10.0.0.1", ""));
    }
}
