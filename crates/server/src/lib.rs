//! Voice chat server: channels, groups with permissions, text chat and
//! voice forwarding over QUIC.

mod limits;
mod persist;
mod state;
mod tls;

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context};
use ed25519_dalek::{Signature, VerifyingKey};
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::sync::mpsc;
use tokio::time::timeout;
use voicechat_protocol::*;

pub use limits::Limits;
use limits::{Bucket, ConnectionCounter};
use persist::{Persisted, Persister};
use state::{Deferred, State, OUTBOX_CAPACITY};
use tls::ServerIdentity;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Extra connection slots for handshakes in progress beyond `max_clients`.
const HANDSHAKE_SLACK: usize = 16;
/// Voice packets per client: 50/s is normal for 20 ms frames.
const VOICE_RATE: (f64, f64) = (60.0, 100.0);
/// Concurrent Argon2 verifications server-wide (each uses 4 MiB and a few ms).
const PASSWORD_CHECKS_IN_FLIGHT: usize = 2;

#[derive(Clone, Debug)]
pub struct Config {
    pub bind: SocketAddr,
    pub data_dir: PathBuf,
    pub server_name: String,
    pub welcome_message: String,
    /// If set, clients must send it to join.
    pub server_password: Option<String>,
    pub limits: Limits,
}

struct Shared {
    state: Mutex<State>,
    connections: Mutex<ConnectionCounter>,
    /// SHA-256 of the server password, compared in constant time.
    password_digest: Option<[u8; 32]>,
    min_security_level: u8,
    password_checks: tokio::sync::Semaphore,
}

pub struct Server {
    endpoint: quinn::Endpoint,
    shared: Arc<Shared>,
    persister: Persister,
    limits: Limits,
    /// SHA-256 of the server certificate, for clients to verify.
    pub fingerprint: String,
    /// Set while nobody has claimed admin rights yet.
    pub admin_key: Option<String>,
}

/// Releases a connection slot when the connection task ends, however it ends.
struct Slot {
    shared: Arc<Shared>,
    ip: IpAddr,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.shared.connections.lock().release(self.ip);
    }
}

impl Server {
    /// Must be called inside a tokio runtime.
    pub fn bind(config: Config) -> anyhow::Result<Self> {
        let existed = config.data_dir.exists();
        std::fs::create_dir_all(&config.data_dir)
            .with_context(|| format!("creating {}", config.data_dir.display()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // Only tighten a directory we created ourselves: a misconfigured
            // path must never make us chmod an existing system directory.
            if !existed {
                std::fs::set_permissions(&config.data_dir, std::fs::Permissions::from_mode(0o700))?;
            } else if std::fs::metadata(&config.data_dir)?.permissions().mode() & 0o077 != 0 {
                tracing::warn!(
                    "data directory {} is accessible by other users; consider chmod 700",
                    config.data_dir.display()
                );
            }
        }
        let identity = ServerIdentity::load_or_create(&config.data_dir)?;
        let db_path = config.data_dir.join("server.json");
        let mut db = Persisted::load_or_create(&db_path)?;
        let admin_key = db.ensure_admin_key();
        db.save(&db_path)?;
        let persister = Persister::start(db_path)?;

        let endpoint = quinn::Endpoint::server(identity.quinn_config()?, config.bind)
            .with_context(|| format!("binding {}", config.bind))?;
        let password_digest = config
            .server_password
            .filter(|p| !p.is_empty())
            .map(|p| Sha256::digest(p.as_bytes()).into());
        let state = State::new(
            db,
            persister.clone(),
            config.server_name,
            config.welcome_message,
            config.limits.clone(),
        );
        Ok(Self {
            endpoint,
            shared: Arc::new(Shared {
                state: Mutex::new(state),
                connections: Mutex::new(ConnectionCounter::default()),
                password_digest,
                min_security_level: config.limits.min_security_level,
                password_checks: tokio::sync::Semaphore::new(PASSWORD_CHECKS_IN_FLIGHT),
            }),
            persister,
            limits: config.limits,
            fingerprint: identity.fingerprint(),
            admin_key,
        })
    }

    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.endpoint.local_addr()
    }

    pub fn has_password(&self) -> bool {
        self.shared.password_digest.is_some()
    }

    /// Handle to write pending data to disk, e.g. before shutting down.
    pub fn persister(&self) -> Persister {
        self.persister.clone()
    }

    pub async fn run(self) -> anyhow::Result<()> {
        let max_total = self.limits.max_clients + HANDSHAKE_SLACK;
        while let Some(incoming) = self.endpoint.accept().await {
            // Make the client prove it owns its source address before it
            // occupies a slot; otherwise spoofed packets could use up the
            // per-IP limit of someone else.
            if !incoming.remote_address_validated() {
                if incoming.may_retry() {
                    let _ = incoming.retry();
                } else {
                    incoming.ignore();
                }
                continue;
            }
            let ip = incoming.remote_address().ip().to_canonical();
            let acquired =
                self.shared
                    .connections
                    .lock()
                    .try_acquire(ip, max_total, self.limits.max_connections_per_ip);
            if !acquired {
                tracing::debug!(%ip, "connection refused: limit reached");
                incoming.refuse();
                continue;
            }
            let slot = Slot {
                shared: self.shared.clone(),
                ip,
            };
            let shared = self.shared.clone();
            tokio::spawn(async move {
                if let Err(e) = handle_connection(incoming, ip, shared).await {
                    tracing::debug!(%ip, "connection ended: {e:#}");
                }
                drop(slot);
            });
        }
        Ok(())
    }
}

async fn reject(send: &mut quinn::SendStream, code: ErrorCode, message: impl Into<String>) -> anyhow::Result<()> {
    let msg = ServerMsg::Error {
        code,
        message: message.into(),
    };
    let _ = timeout(Duration::from_secs(2), write_frame(send, &msg)).await;
    let _ = send.finish();
    // Let the error reach the client before the connection is dropped.
    tokio::time::sleep(Duration::from_millis(200)).await;
    bail!("rejected: {code:?}");
}

async fn handle_connection(incoming: quinn::Incoming, ip: IpAddr, shared: Arc<Shared>) -> anyhow::Result<()> {
    // One deadline for the whole handshake. Per-step timeouts are not enough:
    // a client can stall any single write by advertising no receive window.
    let (conn, mut send, mut recv, id) = match timeout(HANDSHAKE_TIMEOUT, handshake(incoming, ip, &shared)).await {
        Ok(Ok(Some(done))) => done,
        Ok(Ok(None)) => return Ok(()),
        Ok(Err(e)) => return Err(e),
        Err(_) => bail!("handshake timed out"),
    };
    let (tx, mut rx) = mpsc::channel(OUTBOX_CAPACITY);
    let registered = shared.state.lock().register(id.uid.clone(), &id.nickname, ip, conn.clone(), tx);
    let (id, welcome) = match registered {
        Ok(r) => r,
        Err((code, message)) => return reject(&mut send, code, message).await,
    };
    tracing::info!(id, %ip, "client connected");

    let welcome_conn = conn.clone();
    let writer = tokio::spawn(async move {
        // A client that never reads must not keep its slot either.
        let sent = timeout(HANDSHAKE_TIMEOUT, write_frame(&mut send, &ServerMsg::Welcome(welcome))).await;
        if !matches!(sent, Ok(Ok(()))) {
            welcome_conn.close(2u32.into(), b"too slow");
            return;
        }
        while let Some(msg) = rx.recv().await {
            let kicked = matches!(msg, ServerMsg::Kicked { .. });
            if write_frame(&mut send, &msg).await.is_err() {
                break;
            }
            if kicked {
                let _ = send.finish();
                break;
            }
        }
    });
    let voice = tokio::spawn(forward_voice(conn.clone(), id, shared.clone()));

    let result = loop {
        let msg = match read_frame_bytes(&mut recv, MAX_CLIENT_FRAME_LEN).await {
            Ok(body) => decode::<ClientMsg>(&body),
            Err(e) => break e,
        };
        let msg = match msg {
            Ok(msg) => msg,
            // Malformed input is a broken or hostile client; drop it.
            Err(e) => break e,
        };
        let deferred = shared.state.lock().handle(id, msg);
        if let Some(Deferred::CheckChannelPassword {
            channel,
            hash,
            password,
        }) = deferred
        {
            let checked = hash.clone();
            let ok = match shared.password_checks.acquire().await {
                Ok(_permit) => tokio::task::spawn_blocking(move || checked.verify(&password))
                    .await
                    .unwrap_or(false),
                Err(_) => false,
            };
            shared.state.lock().finish_join(id, channel, &hash, ok);
        }
    };

    voice.abort();
    writer.abort();
    shared.state.lock().unregister(id, LeaveReason::Disconnected);
    conn.close(0u32.into(), b"bye");
    tracing::info!(id, "client disconnected: {result}");
    Ok(())
}

struct Verified {
    uid: String,
    nickname: String,
}

type Handshaken = (quinn::Connection, quinn::SendStream, quinn::RecvStream, Verified);

/// Runs the handshake up to a verified identity. `Ok(None)` means the client
/// was rejected with an error message.
async fn handshake(incoming: quinn::Incoming, ip: IpAddr, shared: &Shared) -> anyhow::Result<Option<Handshaken>> {
    let conn = incoming.await?;
    let (mut send, mut recv) = conn.accept_bi().await?;

    let body = read_frame_bytes(&mut recv, MAX_CLIENT_FRAME_LEN).await?;
    match hello_version(&body) {
        Some(PROTOCOL_VERSION) => {}
        Some(v) => {
            let message = format!("Server spricht Protokoll {PROTOCOL_VERSION}, Client {v}. Bitte den Client aktualisieren.");
            reject(&mut send, ErrorCode::VersionMismatch, message).await.ok();
            return Ok(None);
        }
        None => bail!("expected Hello"),
    }
    let ClientMsg::Hello {
        nickname,
        public_key,
        pow_counter,
        server_password,
        ..
    } = decode(&body)?
    else {
        bail!("expected Hello");
    };

    if security_level(&public_key, pow_counter) < shared.min_security_level {
        let level = shared.min_security_level;
        let message = format!("Der Server verlangt Sicherheitsstufe {level}");
        reject(&mut send, ErrorCode::SecurityLevelTooLow(level), message).await.ok();
        return Ok(None);
    }

    if let Some(expected) = &shared.password_digest {
        if !shared.state.lock().failures.allowed(ip) {
            let message = "Zu viele Fehlversuche, bitte später erneut versuchen";
            reject(&mut send, ErrorCode::RateLimited, message).await.ok();
            return Ok(None);
        }
        let given: [u8; 32] = Sha256::digest(server_password.unwrap_or_default().as_bytes()).into();
        if !bool::from(given.ct_eq(expected)) {
            shared.state.lock().failures.record_failure(ip);
            reject(&mut send, ErrorCode::WrongServerPassword, "Falsches Server-Passwort").await.ok();
            return Ok(None);
        }
    }

    let nonce: [u8; 32] = rand::random();
    write_frame(&mut send, &ServerMsg::Challenge { nonce }).await?;
    let body = read_frame_bytes(&mut recv, MAX_CLIENT_FRAME_LEN).await?;
    let ClientMsg::Auth { signature } = decode(&body)? else {
        bail!("expected Auth");
    };
    let mut binding = [0u8; 32];
    conn.export_keying_material(&mut binding, AUTH_EXPORTER_LABEL, b"")
        .map_err(|_| anyhow::anyhow!("TLS channel binding unavailable"))?;
    let verified = VerifyingKey::from_bytes(&public_key).ok().is_some_and(|key| {
        Signature::from_slice(&signature)
            .is_ok_and(|sig| key.verify_strict(&auth_message(&nonce, &binding), &sig).is_ok())
    });
    if !verified {
        reject(&mut send, ErrorCode::AuthFailed, "Identität konnte nicht bestätigt werden").await.ok();
        return Ok(None);
    }

    let uid = hex::encode(public_key);
    let ban = shared.state.lock().ban_check(&uid, ip);
    if let Some(message) = ban {
        reject(&mut send, ErrorCode::Banned, message).await.ok();
        return Ok(None);
    }
    Ok(Some((conn, send, recv, Verified { uid, nickname })))
}

/// Relays a client's voice datagrams to everyone listening in the same channel.
/// The server never decodes audio; it only checks permissions, limits and routes.
async fn forward_voice(conn: quinn::Connection, id: ClientId, shared: Arc<Shared>) {
    let mut bucket = Bucket::new(VOICE_RATE.0, VOICE_RATE.1);
    while let Ok(data) = conn.read_datagram().await {
        let Some((seq, flags, opus)) = decode_client_voice(&data) else {
            continue;
        };
        if opus.len() > MAX_OPUS_LEN || !bucket.take() {
            continue;
        }
        let Some(targets) = shared.state.lock().voice_targets(id) else {
            continue;
        };
        let packet = encode_server_voice(id, seq, flags, &opus);
        for target in targets {
            let _ = target.send_datagram(packet.clone());
        }
    }
}
