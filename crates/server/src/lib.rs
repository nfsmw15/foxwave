//! Voice chat server: channels, groups with permissions, text chat and
//! voice forwarding over QUIC.

mod persist;
mod state;
mod tls;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{bail, Context};
use ed25519_dalek::{Signature, VerifyingKey};
use tokio::sync::mpsc;
use tokio::time::timeout;
use voicechat_protocol::*;

use persist::Persisted;
use state::State;
use tls::ServerIdentity;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug)]
pub struct Config {
    pub bind: SocketAddr,
    pub data_dir: PathBuf,
    pub server_name: String,
    pub welcome_message: String,
}

pub struct Server {
    endpoint: quinn::Endpoint,
    state: Arc<Mutex<State>>,
    /// SHA-256 of the server certificate, for clients to verify.
    pub fingerprint: String,
    /// Set while nobody has claimed admin rights yet.
    pub admin_key: Option<String>,
}

impl Server {
    /// Must be called inside a tokio runtime.
    pub fn bind(config: Config) -> anyhow::Result<Self> {
        std::fs::create_dir_all(&config.data_dir)
            .with_context(|| format!("creating {}", config.data_dir.display()))?;
        let identity = ServerIdentity::load_or_create(&config.data_dir)?;
        let db_path = config.data_dir.join("server.json");
        let mut db = Persisted::load_or_create(&db_path)?;
        let admin_key = db.ensure_admin_key();
        db.save(&db_path)?;

        let endpoint = quinn::Endpoint::server(identity.quinn_config()?, config.bind)
            .with_context(|| format!("binding {}", config.bind))?;
        let state = State::new(db, db_path, config.server_name, config.welcome_message);
        Ok(Self {
            endpoint,
            state: Arc::new(Mutex::new(state)),
            fingerprint: identity.fingerprint(),
            admin_key,
        })
    }

    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.endpoint.local_addr()
    }

    pub async fn run(self) -> anyhow::Result<()> {
        while let Some(incoming) = self.endpoint.accept().await {
            let state = self.state.clone();
            tokio::spawn(async move {
                let remote = incoming.remote_address();
                if let Err(e) = handle_connection(incoming, state).await {
                    tracing::debug!(%remote, "connection ended: {e:#}");
                }
            });
        }
        Ok(())
    }
}

async fn handle_connection(incoming: quinn::Incoming, state: Arc<Mutex<State>>) -> anyhow::Result<()> {
    let conn = timeout(HANDSHAKE_TIMEOUT, incoming).await??;
    let (mut send, mut recv) = timeout(HANDSHAKE_TIMEOUT, conn.accept_bi()).await??;

    let hello: ClientMsg = timeout(HANDSHAKE_TIMEOUT, read_frame(&mut recv)).await??;
    let ClientMsg::Hello {
        version,
        nickname,
        public_key,
    } = hello
    else {
        bail!("expected Hello");
    };
    if version != PROTOCOL_VERSION {
        let msg = ServerMsg::Error {
            code: ErrorCode::VersionMismatch,
            message: format!("Server spricht Protokoll {PROTOCOL_VERSION}, Client {version}"),
        };
        write_frame(&mut send, &msg).await?;
        let _ = send.finish();
        bail!("protocol version mismatch: {version}");
    }

    let nonce: [u8; 32] = rand::random();
    write_frame(&mut send, &ServerMsg::Challenge { nonce }).await?;
    let ClientMsg::Auth { signature } = timeout(HANDSHAKE_TIMEOUT, read_frame(&mut recv)).await?? else {
        bail!("expected Auth");
    };
    let verified = VerifyingKey::from_bytes(&public_key).ok().is_some_and(|key| {
        Signature::from_slice(&signature)
            .is_ok_and(|sig| key.verify_strict(&auth_message(&nonce), &sig).is_ok())
    });
    if !verified {
        let msg = ServerMsg::Error {
            code: ErrorCode::AuthFailed,
            message: "Identität konnte nicht bestätigt werden".into(),
        };
        write_frame(&mut send, &msg).await?;
        let _ = send.finish();
        bail!("authentication failed");
    }

    let uid = hex::encode(public_key);
    let (tx, mut rx) = mpsc::unbounded_channel();
    let registered = state.lock().unwrap().register(uid, &nickname, conn.clone(), tx);
    let (id, welcome) = match registered {
        Ok(r) => r,
        Err((code, message)) => {
            write_frame(&mut send, &ServerMsg::Error { code, message }).await?;
            let _ = send.finish();
            bail!("registration rejected");
        }
    };
    tracing::info!(id, nickname = %welcome.clients.iter().find(|c| c.id == id).map_or("", |c| &c.nickname), remote = %conn.remote_address(), "client connected");
    write_frame(&mut send, &ServerMsg::Welcome(welcome)).await?;

    let writer = tokio::spawn(async move {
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
    let voice = tokio::spawn(forward_voice(conn.clone(), id, state.clone()));

    let result = loop {
        match read_frame::<_, ClientMsg>(&mut recv).await {
            Ok(msg) => state.lock().unwrap().handle(id, msg),
            Err(e) => break e,
        }
    };

    voice.abort();
    writer.abort();
    state.lock().unwrap().unregister(id, LeaveReason::Disconnected);
    tracing::info!(id, "client disconnected: {result}");
    Ok(())
}

/// Relays a client's voice datagrams to everyone listening in the same channel.
/// The server never decodes audio; it only checks permissions and routes.
async fn forward_voice(conn: quinn::Connection, id: ClientId, state: Arc<Mutex<State>>) {
    while let Ok(data) = conn.read_datagram().await {
        let Some((seq, flags, opus)) = decode_client_voice(&data) else {
            continue;
        };
        let Some(targets) = state.lock().unwrap().voice_targets(id) else {
            continue;
        };
        let packet = encode_server_voice(id, seq, flags, &opus);
        for target in targets {
            let _ = target.send_datagram(packet.clone());
        }
    }
}
