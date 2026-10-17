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
use tokio::sync::mpsc;
use tokio::time::timeout;
use voicechat_protocol::*;

pub use limits::Limits;
use limits::{Bucket, ConnectionCounter};
use persist::{load_icons, PasswordHash, Persisted, Persister, ServerPassword, StoredSettings};
use state::{Deferred, Outgoing, State, OUTBOX_CAPACITY};
use std::sync::atomic::{AtomicUsize, Ordering};
use tls::ServerIdentity;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Connections still in the handshake at once. Counted apart from
/// established clients, so a full server still lets admins (who may exceed
/// the client limit) through the handshake.
const MAX_HANDSHAKES: usize = 32;
/// Voice packets per client: 50/s is normal for 20 ms frames.
const VOICE_RATE: (f64, f64) = (60.0, 100.0);
/// Concurrent Argon2 verifications server-wide (each uses 4 MiB and a few ms).
const PASSWORD_CHECKS_IN_FLIGHT: usize = 2;

/// Startup configuration. Name, description, password and limits are only
/// the initial values for a new server; afterwards admins change them from
/// the client and they are stored with the server data.
#[derive(Clone, Debug)]
pub struct Config {
    pub bind: SocketAddr,
    pub data_dir: PathBuf,
    pub server_name: String,
    pub description: String,
    /// If set, clients must send it to join.
    pub server_password: Option<String>,
    pub limits: Limits,
    /// Replace the stored settings with the values above (recovery if an
    /// admin locked everyone out, e.g. with a forgotten password).
    pub reset_settings: bool,
}

struct Shared {
    state: Mutex<State>,
    connections: Mutex<ConnectionCounter>,
    /// Bounds concurrent Argon2 verifications (server and channel passwords).
    password_checks: tokio::sync::Semaphore,
}

pub struct Server {
    endpoint: quinn::Endpoint,
    shared: Arc<Shared>,
    persister: Persister,
    /// SHA-256 of the server certificate, for clients to verify.
    pub fingerprint: String,
    /// Set while nobody has claimed admin rights yet.
    pub admin_key: Option<String>,
}

/// Releases a connection slot when the connection task ends, however it ends.
struct Slot {
    shared: Arc<Shared>,
    ip: IpAddr,
    handshaking: std::sync::atomic::AtomicBool,
}

impl Slot {
    fn mark_established(&self) {
        if self.handshaking.swap(false, Ordering::SeqCst) {
            self.shared.connections.lock().end_handshake();
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let handshaking = *self.handshaking.get_mut();
        self.shared.connections.lock().release(self.ip, handshaking);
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
        if config.reset_settings {
            tracing::warn!("resetting stored server settings to the startup values");
        }
        if db.settings.is_none() || config.reset_settings {
            db.settings = Some(StoredSettings {
                name: config.server_name,
                description: config.description,
                max_clients: config.limits.max_clients,
                max_connections_per_ip: config.limits.max_connections_per_ip,
                max_channels: config.limits.max_channels,
                min_security_level: config.limits.min_security_level,
                password: config
                    .server_password
                    .filter(|p| !p.is_empty())
                    .map(|p| ServerPassword::new(&p)),
                icon: Icon::Default,
            });
        }
        db.save(&db_path)?;
        let persister = Persister::start(db_path)?;

        let endpoint = quinn::Endpoint::server(identity.quinn_config()?, config.bind)
            .with_context(|| format!("binding {}", config.bind))?;
        let icons_dir = config.data_dir.join("icons");
        let icons = load_icons(&icons_dir)?;
        let state = State::new(db, persister.clone(), icons_dir, icons);
        Ok(Self {
            endpoint,
            shared: Arc::new(Shared {
                state: Mutex::new(state),
                connections: Mutex::new(ConnectionCounter::default()),
                password_checks: tokio::sync::Semaphore::new(PASSWORD_CHECKS_IN_FLIGHT),
            }),
            persister,
            fingerprint: identity.fingerprint(),
            admin_key,
        })
    }

    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.endpoint.local_addr()
    }

    pub fn has_password(&self) -> bool {
        self.shared.state.lock().settings().password.is_some()
    }

    /// Handle to write pending data to disk, e.g. before shutting down.
    pub fn persister(&self) -> Persister {
        self.persister.clone()
    }

    pub async fn run(self) -> anyhow::Result<()> {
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
            // The per-IP limit can change at runtime through the admin settings;
            // the client limit itself is enforced at registration.
            let max_per_ip = self.shared.state.lock().settings().max_connections_per_ip;
            let acquired = self.shared.connections.lock().try_acquire(ip, MAX_HANDSHAKES, max_per_ip);
            if !acquired {
                tracing::debug!(%ip, "connection refused: limit reached");
                incoming.refuse();
                continue;
            }
            let slot = Slot {
                shared: self.shared.clone(),
                ip,
                handshaking: std::sync::atomic::AtomicBool::new(true),
            };
            let shared = self.shared.clone();
            tokio::spawn(async move {
                if let Err(e) = handle_connection(incoming, ip, shared, &slot).await {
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

async fn handle_connection(
    incoming: quinn::Incoming,
    ip: IpAddr,
    shared: Arc<Shared>,
    slot: &Slot,
) -> anyhow::Result<()> {
    // One deadline for the whole handshake. Per-step timeouts are not enough:
    // a client can stall any single write by advertising no receive window.
    let (conn, mut send, mut recv, id) = match timeout(HANDSHAKE_TIMEOUT, handshake(incoming, ip, &shared)).await {
        Ok(Ok(Some(done))) => done,
        Ok(Ok(None)) => return Ok(()),
        Ok(Err(e)) => return Err(e),
        Err(_) => bail!("handshake timed out"),
    };
    slot.mark_established();
    let (tx, mut rx) = mpsc::channel::<Outgoing>(OUTBOX_CAPACITY);
    let queued = Arc::new(AtomicUsize::new(0));
    let registered = shared
        .state
        .lock()
        .register(id.uid.clone(), &id.nickname, ip, conn.clone(), tx, queued.clone());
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
        while let Some((msg, size)) = rx.recv().await {
            let kicked = matches!(msg, ServerMsg::Kicked { .. });
            let written = write_frame(&mut send, &msg).await;
            queued.fetch_sub(size, Ordering::Relaxed);
            if written.is_err() {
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
            let ok = verify_password(&shared, hash.clone(), password).await;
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

/// Argon2 verification off the async threads, with bounded concurrency.
async fn verify_password(shared: &Shared, hash: PasswordHash, password: String) -> bool {
    let Ok(_permit) = shared.password_checks.acquire().await else {
        return false;
    };
    tokio::task::spawn_blocking(move || hash.verify(&password))
        .await
        .unwrap_or(false)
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

    let (min_level, password_hash) = {
        let state = shared.state.lock();
        (state.settings().min_security_level, state.settings().password.clone())
    };
    if security_level(&public_key, pow_counter) < min_level {
        let level = min_level;
        let message = format!("Der Server verlangt Sicherheitsstufe {level}");
        reject(&mut send, ErrorCode::SecurityLevelTooLow(level), message).await.ok();
        return Ok(None);
    }

    if let Some(expected) = password_hash {
        // Charged up front and refunded on success: parallel guesses from one
        // network can't all pass before the first failure is counted.
        if !shared.state.lock().failures.begin_attempt(ip) {
            let message = "Zu viele Fehlversuche, bitte später erneut versuchen";
            reject(&mut send, ErrorCode::RateLimited, message).await.ok();
            return Ok(None);
        }
        let given = server_password
            .unwrap_or_default()
            .chars()
            .take(MAX_PASSWORD_LEN + 1)
            .collect::<String>();
        let plausible = !given.is_empty() && given.chars().count() <= MAX_PASSWORD_LEN;
        let ok = plausible
            && match (expected.verify_fast(&given), expected) {
                (Some(ok), _) => ok,
                (None, ServerPassword::Legacy(hash)) => {
                    let ok = verify_password(shared, hash, given.clone()).await;
                    if ok {
                        shared.state.lock().upgrade_legacy_password(&given);
                    }
                    ok
                }
                (None, _) => false,
            };
        if !ok {
            reject(&mut send, ErrorCode::WrongServerPassword, "Falsches Server-Passwort").await.ok();
            return Ok(None);
        }
        shared.state.lock().failures.refund(ip);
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
