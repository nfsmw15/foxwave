//! Client networking: identity, connecting, authenticating and exchanging
//! control messages and voice packets with a server. No audio or UI here.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, bail, Context};
use ed25519_dalek::{Signer, SigningKey};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;
use voicechat_protocol::*;

pub use voicechat_protocol as protocol;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// The client's long-lived key pair. Its public key is the stable user id the
/// server binds groups to, so keep it safe and reuse it.
pub struct Identity {
    key: SigningKey,
}

impl Identity {
    pub fn generate() -> Self {
        Self {
            key: SigningKey::from_bytes(&rand::random()),
        }
    }

    pub fn from_secret(secret: [u8; 32]) -> Self {
        Self {
            key: SigningKey::from_bytes(&secret),
        }
    }

    pub fn secret(&self) -> [u8; 32] {
        self.key.to_bytes()
    }

    /// Loads the identity stored at `path` (hex), creating it on first use.
    pub fn load_or_create(path: &Path) -> anyhow::Result<Self> {
        if path.exists() {
            let text = std::fs::read_to_string(path)?;
            let bytes: [u8; 32] = hex::decode(text.trim())?
                .try_into()
                .map_err(|_| anyhow!("identity file has wrong length"))?;
            return Ok(Self::from_secret(bytes));
        }
        let id = Self::generate();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, hex::encode(id.secret()))?;
        Ok(id)
    }

    pub fn public_key(&self) -> [u8; 32] {
        self.key.verifying_key().to_bytes()
    }

    pub fn uid(&self) -> String {
        hex::encode(self.public_key())
    }
}

#[derive(Debug)]
pub enum Event {
    Message(ServerMsg),
    Voice(VoicePacket),
    Disconnected(String),
}

/// A live connection. Dropping it does not close the connection; call [`Session::close`].
#[derive(Clone)]
pub struct Session {
    conn: quinn::Connection,
    tx: mpsc::UnboundedSender<ClientMsg>,
    _endpoint: quinn::Endpoint,
    pub fingerprint: String,
}

impl Session {
    pub fn send(&self, msg: ClientMsg) -> anyhow::Result<()> {
        self.tx.send(msg).map_err(|_| anyhow!("connection closed"))
    }

    pub fn send_voice(&self, seq: u16, flags: u8, opus: &[u8]) -> anyhow::Result<()> {
        self.conn.send_datagram(encode_client_voice(seq, flags, opus))?;
        Ok(())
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
    pub events: mpsc::UnboundedReceiver<Event>,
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
pub async fn connect(
    address: &str,
    nickname: &str,
    identity: &Identity,
    pinned_fingerprint: Option<&str>,
) -> Result<Connected, ConnectError> {
    let addr = resolve(address).await?;
    let verifier = Arc::new(PinningVerifier::new(pinned_fingerprint));
    let bind: SocketAddr = if addr.is_ipv6() {
        "[::]:0".parse().unwrap()
    } else {
        "0.0.0.0:0".parse().unwrap()
    };
    let mut endpoint = quinn::Endpoint::client(bind).context("opening UDP socket")?;
    endpoint.set_default_client_config(client_config(verifier.clone())?);

    let connecting = endpoint.connect(addr, SERVER_NAME).context("starting connection")?;
    let conn = match tokio::time::timeout(CONNECT_TIMEOUT, connecting).await {
        Err(_) => return Err(anyhow!("Zeitüberschreitung beim Verbinden").into()),
        Ok(Err(e)) => {
            if let Some(mismatch) = verifier.mismatch() {
                return Err(mismatch);
            }
            return Err(anyhow::Error::from(e).context("Verbindung fehlgeschlagen").into());
        }
        Ok(Ok(c)) => c,
    };
    let fingerprint = verifier.seen().unwrap_or_default();

    let (mut send, mut recv) = conn.open_bi().await.context("opening control stream")?;
    write_frame(
        &mut send,
        &ClientMsg::Hello {
            version: PROTOCOL_VERSION,
            nickname: nickname.to_string(),
            public_key: identity.public_key(),
        },
    )
    .await
    .context("sending hello")?;

    let nonce = match read_handshake(&mut recv).await? {
        ServerMsg::Challenge { nonce } => nonce,
        other => return Err(anyhow!("unexpected message: {other:?}").into()),
    };
    let signature = identity.key.sign(&auth_message(&nonce)).to_bytes().to_vec();
    write_frame(&mut send, &ClientMsg::Auth { signature })
        .await
        .context("sending auth")?;
    let welcome = match read_handshake(&mut recv).await? {
        ServerMsg::Welcome(w) => w,
        other => return Err(anyhow!("unexpected message: {other:?}").into()),
    };

    let (event_tx, events) = mpsc::unbounded_channel();
    let (tx, mut out_rx) = mpsc::unbounded_channel::<ClientMsg>();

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
        let reason = loop {
            match read_frame::<_, ServerMsg>(&mut recv).await {
                Ok(msg) => {
                    if reader_events.send(Event::Message(msg)).is_err() {
                        return;
                    }
                }
                Err(e) => {
                    break match reader_conn.close_reason() {
                        Some(r) => r.to_string(),
                        None => e.to_string(),
                    }
                }
            }
        };
        let _ = reader_events.send(Event::Disconnected(reason));
    });

    let voice_conn = conn.clone();
    tokio::spawn(async move {
        while let Ok(data) = voice_conn.read_datagram().await {
            if let Some(packet) = decode_server_voice(&data) {
                if event_tx.send(Event::Voice(packet)).is_err() {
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
        ServerMsg::Error { code, message } => Err(ConnectError::Rejected { code, message }),
        other => Ok(other),
    }
}

async fn resolve(address: &str) -> anyhow::Result<SocketAddr> {
    let address = address.trim();
    let with_port = if address.parse::<SocketAddr>().is_ok() || has_port(address) {
        address.to_string()
    } else if address.contains(':') {
        format!("[{address}]:{DEFAULT_PORT}")
    } else {
        format!("{address}:{DEFAULT_PORT}")
    };
    let mut addrs = tokio::net::lookup_host(&with_port)
        .await
        .with_context(|| format!("Adresse {address} nicht gefunden"))?;
    match addrs.next() {
        Some(a) => Ok(a),
        None => bail!("Adresse {address} nicht gefunden"),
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
