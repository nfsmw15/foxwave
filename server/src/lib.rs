//! Voice chat server: channels, groups with permissions, text chat and
//! voice forwarding over QUIC.

mod channel_files;
pub mod config_file;
pub mod data_dir;
mod db;
mod files;
mod instance;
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
use parking_lot::{Mutex, RwLock};
use std::collections::HashMap;
use tokio::sync::mpsc;
use tokio::time::timeout;
use foxwave_protocol::*;

pub use limits::Limits;
use limits::{Bucket, ConnectionCounter};
use instance::{valid_quota, vserver_dir, InstanceData, VServerEntry};
use db::Store;
use persist::{load_icons, PasswordHash, Persisted, Persister, ServerPassword, StoredSettings};
use state::{Deferred, Outgoing, State, OUTBOX_CAPACITY};
use std::sync::atomic::{AtomicUsize, Ordering};
use tls::ServerIdentity;

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Connections still in the handshake at once. Counted apart from
/// established clients, so a full server still lets admins (who may exceed
/// the client limit) through the handshake.
const MAX_HANDSHAKES: usize = 128;
/// Voice packets per client: 50/s is normal for 20 ms frames.
const VOICE_RATE: (f64, f64) = (60.0, 100.0);
/// Concurrent Argon2 verifications server-wide (each uses 4 MiB and a few ms).
const PASSWORD_CHECKS_IN_FLIGHT: usize = 2;
/// Keys for adding another instance admin are valid this long.
const INSTANCE_KEY_LIFETIME_SECS: u64 = 3600;
/// Uploads in progress server-wide; each holds a stream and a temp file.
const UPLOADS_IN_FLIGHT: usize = 24;
/// Of those, from one network, so nobody can take up all of them.
const UPLOADS_PER_NETWORK: usize = 4;
/// An upload that sends nothing for this long is cut off.
const UPLOAD_STALL_TIMEOUT: Duration = Duration::from_secs(30);
/// Uploads never fill the disk beyond this (the database needs room too).
const MIN_FREE_DISK: u64 = 256 * 1024 * 1024;
/// Downloads in progress per client.
const DOWNLOADS_PER_CLIENT: usize = 2;
/// Slowest transfer we wait for; slower uploads and downloads are cut off.
const MIN_TRANSFER_RATE: u64 = 32 * 1024;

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
    /// Days the last address stays in the client database (0: none stored,
    /// `None`: until the next visit replaces it).
    pub keep_ip_days: Option<u32>,
    /// Days a deleted virtual server's data is kept before it is erased.
    pub keep_deleted_days: u32,
    pub channel_files: ChannelFilesConfig,
}

/// The operator's limits for files in channels (see `server.toml`).
#[derive(Clone, Debug)]
pub struct ChannelFilesConfig {
    pub enabled: bool,
    /// `None`: `channel-files` in the data directory.
    pub dir: Option<PathBuf>,
    /// For all virtual servers together.
    pub max_total_bytes: Option<u64>,
    pub max_file_bytes: Option<u64>,
}

impl Default for ChannelFilesConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            dir: None,
            max_total_bytes: None,
            max_file_bytes: None,
        }
    }
}

/// One virtual server: its own channels, groups, bans, settings and icons.
struct VServer {
    id: u32,
    state: Mutex<State>,
    persister: Persister,
}

struct Shared {
    data_dir: PathBuf,
    store: Arc<Store>,
    /// Bytes in channel files across all virtual servers.
    files_total: Arc<std::sync::atomic::AtomicU64>,
    /// Writes the instance data (virtual servers, instance admins).
    instance_writer: Persister,
    /// Lock order: `instance`, then `vservers`, then a vserver's `state`.
    instance: Mutex<InstanceData>,
    vservers: RwLock<HashMap<u32, Arc<VServer>>>,
    connections: Mutex<ConnectionCounter>,
    /// Bounds concurrent Argon2 verifications (server and channel passwords).
    password_checks: tokio::sync::Semaphore,
    uploads: tokio::sync::Semaphore,
    /// Uploads in progress per network (`limits::limit_key`).
    uploads_per_network: Mutex<HashMap<IpAddr, usize>>,
    /// Initial settings for newly created virtual servers.
    defaults: Config,
}

impl Shared {
    fn save_instance(&self, data: &InstanceData) {
        self.instance_writer.save_instance(data);
    }

    fn vserver(&self, id: u32) -> Option<Arc<VServer>> {
        self.vservers.read().get(&id).cloned()
    }

    fn list(&self, data: &InstanceData) -> ServerMsg {
        let vservers = data
            .vservers
            .iter()
            .map(|e| VServerInfo {
                id: e.id,
                slug: e.slug.clone(),
                name: e.name.clone(),
                enabled: e.enabled,
                online: self.vserver(e.id).map_or(0, |v| v.state.lock().online()),
                quota: e.quota,
            })
            .collect();
        let mut admins: Vec<InstanceAdminInfo> = data
            .admins
            .iter()
            .map(|uid| InstanceAdminInfo {
                uid: uid.clone(),
                name: data.admin_names.get(uid).cloned().unwrap_or_default(),
            })
            .collect();
        admins.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        ServerMsg::VServerList {
            vservers,
            settings: data.settings,
            admins,
        }
    }
}

/// Ends all connections when the server stops, see [`Server::farewell`].
pub struct Farewell(quinn::Endpoint);

impl Farewell {
    /// Tells everyone the server is going down. Without it they'd only notice
    /// after the idle timeout, 30 seconds later.
    pub async fn say(self) {
        self.0.close(0u32.into(), foxwave_protocol::SERVER_STOPPING.as_bytes());
        // Until the message is out, but don't wait for clients that are gone.
        let _ = tokio::time::timeout(Duration::from_secs(1), self.0.wait_idle()).await;
    }
}

pub struct Server {
    endpoint: quinn::Endpoint,
    shared: Arc<Shared>,
    /// SHA-256 of the server certificate, for clients to verify.
    pub fingerprint: String,
    /// Admin key of the default virtual server, while nobody has claimed it.
    pub admin_key: Option<String>,
    /// Instance admin key, while nobody is instance admin.
    pub instance_key: Option<String>,
}

/// Settings of a new server, from the startup configuration.
fn initial_settings(name: &str, defaults: &Config, quota: VServerQuota) -> StoredSettings {
    StoredSettings {
        name: name.to_string(),
        description: defaults.description.clone(),
        max_clients: defaults.limits.max_clients.min(quota.max_clients),
        max_channels: defaults.limits.max_channels.min(quota.max_channels),
        min_security_level: defaults.limits.min_security_level,
        password: defaults
            .server_password
            .clone()
            .filter(|p| !p.is_empty())
            .map(|p| ServerPassword::new(&p)),
        icon: Icon::Default,
        chat_history: true,
        channel_files: true,
    }
}

/// Loads (or creates) one virtual server's data and state.
fn open_vserver(
    store: &Arc<Store>,
    dir: &std::path::Path,
    id: u32,
    name: &str,
    defaults: &Config,
    quota: VServerQuota,
    reset_settings: bool,
    files_total: &Arc<std::sync::atomic::AtomicU64>,
) -> anyhow::Result<(Arc<VServer>, Option<String>)> {
    std::fs::create_dir_all(dir)?;
    let mut db = match store.load_vserver(id)? {
        Some(db) => db,
        None => Persisted::fresh(),
    };
    db.upgrade();
    let admin_key = db.ensure_admin_key();
    if db.settings.is_none() || reset_settings {
        db.settings = Some(initial_settings(name, defaults, quota));
    }
    store.save_vserver(id, &db)?;
    let persister = Persister::start(store.clone(), id)?;
    let icons_dir = dir.join("icons");
    let icons = load_icons(&icons_dir)?;
    let history = store.load_history(id)?;
    let mut state = State::new(db, persister.clone(), icons_dir, icons);
    state.set_history(history);
    state.set_quota(quota);
    state.set_files(files::FileStore::open(dir.join("files"), store.load_chat_files(id)?)?);
    state.set_known_clients(state::KnownClients::new(store.load_known(id)?, defaults.keep_ip_days));
    let channels = state.db.channels.keys().copied().collect();
    let files_dir = channel_files_dir(defaults, id);
    let channel_files = channel_files::ChannelFileStore::open(files_dir, store.load_channel_files(id)?, &channels, files_total.clone())
        .context("opening channel file storage")?;
    persister.save_channel_files(channel_files.all());
    state.set_channel_files(channel_files, defaults.channel_files.clone());
    Ok((
        Arc::new(VServer {
            id,
            state: Mutex::new(state),
            persister,
        }),
        admin_key,
    ))
}

/// The server's socket. "::" also accepts IPv4: Linux does so by default,
/// Windows only when asked to.
fn bind_udp(addr: SocketAddr) -> std::io::Result<std::net::UdpSocket> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::for_address(addr), Type::DGRAM, Some(Protocol::UDP))?;
    if addr.is_ipv6() {
        socket.set_only_v6(false)?;
    }
    socket.bind(&addr.into())?;
    Ok(socket.into())
}

/// Where a virtual server's channel files are.
fn channel_files_dir(config: &Config, id: u32) -> PathBuf {
    config
        .channel_files
        .dir
        .clone()
        .unwrap_or_else(|| config.data_dir.join("channel-files"))
        .join(id.to_string())
}

/// Id and deletion time from the name of a deleted virtual server's folder.
fn parse_deleted(name: &str) -> Option<(u32, u64)> {
    let (id, stamp) = name.strip_prefix("deleted-")?.split_once('-')?;
    Some((id.parse().ok()?, stamp.parse().ok()?))
}

/// Erases virtual servers deleted longer than `keep_deleted_days` ago: their
/// folder, channel files and database rows. Until then they can be restored
/// by hand. Runs on a blocking thread.
fn erase_deleted(shared: &Shared) {
    let config = &shared.defaults;
    let keep = u64::from(config.keep_deleted_days) * 24 * 3600;
    let now = state::unix_now();
    let Ok(dir) = std::fs::read_dir(shared.data_dir.join("vservers")) else {
        return;
    };
    for item in dir.flatten() {
        let Some((id, deleted)) = item.file_name().to_str().and_then(parse_deleted) else {
            continue;
        };
        if now < deleted.saturating_add(keep) {
            continue;
        }
        // Restored by hand: its files and rows are in use again.
        if shared.instance.lock().entry(id).is_some() {
            continue;
        }
        let erase = || -> anyhow::Result<()> {
            let files = channel_files_dir(config, id);
            if files.exists() {
                std::fs::remove_dir_all(&files)?;
            }
            shared.store.erase_vserver(id)?;
            // Last: while the folder is there, a failed attempt is repeated.
            std::fs::remove_dir_all(item.path())?;
            Ok(())
        };
        match erase() {
            Ok(()) => tracing::info!("erased the data of deleted virtual server {id}"),
            Err(e) => tracing::warn!("erasing deleted virtual server {id} failed: {e:#}"),
        }
    }
}

/// Moves a pre-VServer data directory (server.json and icons/ at the top)
/// into vservers/1 and creates the instance around it.
fn migrate_single_server(data_dir: &std::path::Path, config: &Config) -> anyhow::Result<InstanceData> {
    if data_dir.join("vservers").exists() {
        // instance.json is missing but servers exist: never guess and overwrite.
        anyhow::bail!(
            "{} fehlt, aber {} existiert. Bitte instance.json aus einer Sicherung wiederherstellen.",
            data_dir.join("instance.json").display(),
            data_dir.join("vservers").display()
        );
    }
    let target = vserver_dir(data_dir, 1);
    std::fs::create_dir_all(&target)?;
    let mut name = config.server_name.clone();
    let old_db = data_dir.join("server.json");
    if old_db.exists() {
        tracing::warn!("migrating the existing server into virtual server 1");
        if let Ok(db) = Persisted::load_json(&old_db) {
            if let Some(s) = db.settings {
                name = s.name;
            }
        }
        std::fs::rename(&old_db, target.join("server.json"))?;
        let old_icons = data_dir.join("icons");
        if old_icons.exists() {
            std::fs::rename(&old_icons, target.join("icons"))?;
        }
    }
    let quota = VServerQuota {
        max_clients: MAX_CONFIGURABLE_CLIENTS,
        max_channels: MAX_CONFIGURABLE_CHANNELS,
        ..VServerQuota::default()
    };
    let mut data = InstanceData::new(VServerEntry {
        id: 1,
        slug: String::new(),
        name,
        enabled: true,
        quota,
    });
    data.settings.max_connections_per_ip = config.limits.max_connections_per_ip;
    Ok(data)
}

/// Moves the JSON files of versions before the database into it. The files
/// are kept, renamed to `*.migrated`, as a backup.
fn import_json_data(store: &Store, data_dir: &std::path::Path, data: &InstanceData, defaults: &Config) -> anyhow::Result<()> {
    let mut done = Vec::new();
    for entry in &data.vservers {
        let dir = vserver_dir(data_dir, entry.id);
        let server_json = dir.join("server.json");
        if !server_json.exists() {
            continue;
        }
        tracing::warn!("importing virtual server {} into the database", entry.id);
        let mut db = Persisted::load_json(&server_json)?;
        // Channel files came later: everyone may look at and download them,
        // as on new servers (admins change it in the rights).
        for g in db.groups.values_mut() {
            g.permissions = g.permissions.union(Permissions::BROWSE_FILES);
        }
        if db.settings.is_none() {
            db.settings = Some(initial_settings(&entry.name, defaults, entry.quota));
        }
        let history = persist::ChatHistory::load_json(&dir.join("history.json"));
        let known = state::KnownClients::load_json(&dir.join("clients.json"));
        let files: Vec<_> = files::FileStore::load_json_index(&dir.join("files")).into();
        store.import_vserver(entry.id, &db, &history, &known, &files)?;
        done.push((server_json, dir.join("server.json.migrated")));
        done.push((dir.join("history.json"), dir.join("history.json.migrated")));
        done.push((dir.join("clients.json"), dir.join("clients.json.migrated")));
        // Not inside files/: unknown files there are cleaned up.
        done.push((dir.join("files/index.json"), dir.join("files-index.json.migrated")));
    }
    // The instance row marks the import as complete; only then are the old
    // files moved aside (a crash before this simply imports again).
    store.save_instance(data)?;
    done.push((data_dir.join("instance.json"), data_dir.join("instance.json.migrated")));
    for (from, to) in done {
        if from.exists() {
            std::fs::rename(&from, &to).with_context(|| format!("renaming {}", from.display()))?;
        }
    }
    Ok(())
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
            self.shared.connections.lock().end_handshake(self.ip);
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
        let shown = std::path::absolute(&config.data_dir).unwrap_or_else(|_| config.data_dir.clone());
        tracing::info!("data directory: {}", shown.display());
        if !data_dir::in_use(&config.data_dir) {
            tracing::warn!("no server data there yet, starting a new, empty server");
        }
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
        db::adopt_old_file(&config.data_dir)?;
        let store = Arc::new(Store::open(&config.data_dir.join(db::DB_FILE))?);
        let mut data = match store.load_instance()? {
            Some(d) => d,
            None => {
                // First start with the database: take over older JSON data.
                let data = match InstanceData::load_json(&config.data_dir.join("instance.json"))? {
                    Some(d) => d,
                    None => migrate_single_server(&config.data_dir, &config)?,
                };
                import_json_data(&store, &config.data_dir, &data, &config)?;
                data
            }
        };
        let instance_key = data.ensure_instance_key();
        store.save_instance(&data)?;
        if config.reset_settings {
            tracing::warn!("resetting the default server's settings to the startup values");
        }

        let mut vservers = HashMap::new();
        let mut admin_key = None;
        // Bytes in channel files across all virtual servers.
        let files_total = Arc::new(std::sync::atomic::AtomicU64::new(0));
        for entry in &data.vservers {
            let is_default = entry.slug.is_empty();
            let (vs, key) = open_vserver(
                &store,
                &vserver_dir(&config.data_dir, entry.id),
                entry.id,
                &entry.name,
                &config,
                entry.quota,
                is_default && config.reset_settings,
                &files_total,
            )?;
            if is_default {
                admin_key = key;
            }
            vservers.insert(entry.id, vs);
        }

        let socket = bind_udp(config.bind).with_context(|| format!("binding {}", config.bind))?;
        let endpoint = quinn::Endpoint::new(
            quinn::EndpointConfig::default(),
            Some(identity.quinn_config()?),
            socket,
            Arc::new(quinn::TokioRuntime),
        )?;
        Ok(Self {
            endpoint,
            shared: Arc::new(Shared {
                data_dir: config.data_dir.clone(),
                instance_writer: Persister::start(store.clone(), 0)?,
                files_total,
                store,
                instance: Mutex::new(data),
                vservers: RwLock::new(vservers),
                connections: Mutex::new(ConnectionCounter::default()),
                password_checks: tokio::sync::Semaphore::new(PASSWORD_CHECKS_IN_FLIGHT),
                uploads: tokio::sync::Semaphore::new(UPLOADS_IN_FLIGHT),
                uploads_per_network: Default::default(),
                defaults: config,
            }),
            fingerprint: identity.fingerprint(),
            admin_key,
            instance_key,
        })
    }

    fn default_vserver(&self) -> Arc<VServer> {
        let id = self.shared.instance.lock().by_slug("").map(|e| e.id).expect("default server exists");
        self.shared.vserver(id).expect("default server is loaded")
    }

    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.endpoint.local_addr()
    }

    pub fn has_password(&self) -> bool {
        self.default_vserver().state.lock().settings().password.is_some()
    }

    /// Handle to write the default server's pending data to disk.
    pub fn persister(&self) -> Persister {
        self.default_vserver().persister.clone()
    }

    /// For saying goodbye after `run`, which takes the server itself.
    pub fn farewell(&self) -> Farewell {
        Farewell(self.endpoint.clone())
    }

    /// Writes all virtual servers' pending data, e.g. before shutting down.
    pub fn flush_all(&self) -> impl FnOnce() + Send + 'static {
        let shared = self.shared.clone();
        move || {
            save_histories(&shared);
            let persisters: Vec<Persister> = shared.vservers.read().values().map(|v| v.persister.clone()).collect();
            persisters.iter().for_each(Persister::flush);
        }
    }

    pub async fn run(self) -> anyhow::Result<()> {
        // Chat history is saved in the background, at most every 10 s.
        let saver = self.shared.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(10));
            loop {
                tick.tick().await;
                let shared = saver.clone();
                let _ = tokio::task::spawn_blocking(move || save_histories(&shared)).await;
            }
        });
        let cleaner = self.shared.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(6 * 3600));
            loop {
                tick.tick().await;
                let shared = cleaner.clone();
                let _ = tokio::task::spawn_blocking(move || erase_deleted(&shared)).await;
            }
        });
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
            // The per-IP limit is an instance setting (we don't know the
            // virtual server before the handshake); client limits apply at registration.
            let max_per_ip = self.shared.instance.lock().settings.max_connections_per_ip;
            let acquired = self.shared.connections.lock().try_acquire(ip, MAX_HANDSHAKES, max_per_ip);
            if !acquired {
                if log_refusal_now() {
                    tracing::info!(%ip, "connection refused: too many connections from this address or handshakes at once");
                }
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
                    // Refused handshakes are worth seeing in the normal log
                    // (wrong password, ban, name in use, …); other ends aren't.
                    let text = format!("{e:#}");
                    if text.starts_with("rejected") {
                        if log_refusal_now() {
                            tracing::info!(%ip, "connection {text}");
                        }
                    } else {
                        tracing::debug!(%ip, "connection ended: {text}");
                    }
                }
                drop(slot);
            });
        }
        Ok(())
    }
}

/// Writes every virtual server's changed chat history. Snapshots are taken
/// under the state lock; serializing happens outside it.
fn save_histories(shared: &Shared) {
    let servers: Vec<Arc<VServer>> = shared.vservers.read().values().cloned().collect();
    for vs in servers {
        let snapshot = vs.state.lock().take_history_snapshot();
        if let Some(history) = snapshot {
            vs.persister.save_history(history);
        }
        // The client database, the same way (it changes on every connect).
        let known = vs.state.lock().take_known_clients_snapshot();
        if let Some(map) = known {
            vs.persister.save_known(map);
        }
    }
}

/// At most one refusal line per second, so a flood can't fill the log.
fn log_refusal_now() -> bool {
    static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    LAST.swap(now, Ordering::Relaxed) != now
}

fn reject_reason(msg: &ServerMsg) -> &str {
    match msg {
        ServerMsg::Error { message, .. } => message,
        _ => "",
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
    bail!("rejected: {code:?} ({})", reject_reason(&msg));
}

async fn handle_connection(
    incoming: quinn::Incoming,
    ip: IpAddr,
    shared: Arc<Shared>,
    slot: &Slot,
) -> anyhow::Result<()> {
    // One deadline for the whole handshake. Per-step timeouts are not enough:
    // a client can stall any single write by advertising no receive window.
    let (conn, mut send, mut recv, who, vs) = match timeout(HANDSHAKE_TIMEOUT, handshake(incoming, ip, &shared)).await {
        Ok(Ok(Some(done))) => done,
        Ok(Ok(None)) => return Ok(()),
        Ok(Err(e)) => return Err(e),
        Err(_) => bail!("handshake timed out"),
    };
    slot.mark_established();
    let (tx, mut rx) = mpsc::channel::<Outgoing>(OUTBOX_CAPACITY);
    let queued = Arc::new(AtomicUsize::new(0));
    // The handshake takes a while; what it checked may have changed since
    // (server deleted or disabled, instance rights taken, banned). Holding
    // the instance lock keeps it from changing while we register.
    let registered = {
        let data = shared.instance.lock();
        let instance_admin = data.admins.contains(&who.uid);
        let mut state = vs.state.lock();
        if !data.entry(vs.id).is_some_and(|e| e.enabled) {
            Err((ErrorCode::NotFound, "Diesen Server gibt es nicht mehr".to_string()))
        } else if let Some(message) = state.ban_check(&who.uid, ip).filter(|_| !instance_admin) {
            Err((ErrorCode::Banned, message))
        } else {
            state.register(
                who.uid.clone(),
                &who.nickname,
                ip,
                conn.clone(),
                tx,
                queued.clone(),
                instance_admin,
            )
        }
    };
    let (id, welcome) = match registered {
        Ok(r) => r,
        Err((code, message)) => return reject(&mut send, code, message).await,
    };
    tracing::info!(id, %ip, vserver = vs.id, "client connected");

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
    let voice = tokio::spawn(forward_voice(conn.clone(), id, vs.clone()));
    let uploads = tokio::spawn(receive_uploads(conn.clone(), id, ip, vs.clone(), shared.clone()));
    let downloads = Arc::new(tokio::sync::Semaphore::new(DOWNLOADS_PER_CLIENT));

    let result = loop {
        let body = match read_frame_bytes(&mut recv, MAX_CLIENT_FRAME_LEN).await {
            Ok(body) => body,
            Err(e) => break e,
        };
        let msg = match decode::<ClientMsg>(&body) {
            Ok(msg) => msg,
            Err(e) => {
                // A newer client may send a message this build doesn't know yet
                // (its variant index is past our end). That is not an error: skip
                // it and carry on. Anything within our range that fails to decode
                // is a broken or hostile client; drop it.
                if variant_index(&body).is_some_and(|v| v >= CLIENT_MSG_VARIANTS) {
                    continue;
                }
                break e;
            }
        };
        if is_instance_request(&msg) {
            if !vs.state.lock().admit(id) {
                continue;
            }
            if let Err((code, message)) = handle_instance(&shared, &vs, id, &who.uid, msg).await {
                vs.state.lock().reply(id, ServerMsg::Error { code, message });
            }
            continue;
        }
        let new_password = match state::new_password(&msg) {
            Some(p) if vs.state.lock().may_hash(id) => hash_password(&shared, p.to_string()).await,
            _ => None,
        };
        let deferred = vs.state.lock().handle(id, msg, new_password);
        match deferred {
            Some(Deferred::CheckChannelPassword {
                channel,
                hash,
                password,
            }) => {
                let ok = verify_password(&shared, hash.clone(), password).await;
                vs.state.lock().finish_join(id, channel, &hash, ok);
            }
            Some(Deferred::SendFile { id: file, path, size, offset }) => match downloads.clone().try_acquire_owned() {
                Ok(permit) => {
                    let conn = conn.clone();
                    tokio::spawn(async move {
                        let limit = Duration::from_secs(30 + size / MIN_TRANSFER_RATE);
                        if let Err(e) = timeout(limit, send_file(&conn, &file, &path, size, offset)).await {
                            tracing::debug!(id, "download timed out: {e}");
                        }
                        drop(permit);
                    });
                }
                Err(_) => {
                    let message = "Bitte warten, bis die laufenden Downloads fertig sind".to_string();
                    vs.state.lock().reply(id, ServerMsg::Error { code: ErrorCode::RateLimited, message });
                }
            },
            None => {}
        }
    };

    voice.abort();
    uploads.abort();
    writer.abort();
    vs.state.lock().unregister(id, LeaveReason::Disconnected);
    conn.close(0u32.into(), b"bye");
    tracing::info!(id, "client disconnected: {result}");
    Ok(())
}

fn is_instance_request(msg: &ClientMsg) -> bool {
    matches!(
        msg,
        ClientMsg::UseInstanceKey { .. }
            | ClientMsg::ListVServers
            | ClientMsg::CreateVServer { .. }
            | ClientMsg::UpdateVServer { .. }
            | ClientMsg::DeleteVServer { .. }
            | ClientMsg::CreateVServerAdminKey { .. }
            | ClientMsg::SetInstanceSettings(_)
            | ClientMsg::CreateInstanceKey
            | ClientMsg::RemoveInstanceAdmin { .. }
    )
}

type Reply = Result<(), (ErrorCode, String)>;

fn deny(code: ErrorCode, message: impl Into<String>) -> Reply {
    Err((code, message.into()))
}

/// Instance administration, available on any virtual server's connection.
async fn handle_instance(shared: &Arc<Shared>, vs: &Arc<VServer>, id: ClientId, uid: &str, msg: ClientMsg) -> Reply {
    if let ClientMsg::UseInstanceKey { key } = msg {
        let ip = vs.state.lock().session_ip(id).ok_or((ErrorCode::NotFound, String::new()))?;
        if !vs.state.lock().failures.begin_attempt(ip) {
            return deny(ErrorCode::RateLimited, "Zu viele Fehlversuche, bitte später erneut versuchen");
        }
        let mut data = shared.instance.lock();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let expired = data.instance_key_expires.is_some_and(|t| t <= now);
        let matches = !expired
            && data
                .instance_key
                .as_deref()
                .is_some_and(|k| bool::from(subtle::ConstantTimeEq::ct_eq(k.as_bytes(), key.trim().as_bytes())));
        if !matches {
            return deny(ErrorCode::NotFound, "Ungültiger Instanz-Schlüssel");
        }
        data.admins.insert(uid.to_string());
        let name = vs.state.lock().nickname(id);
        data.admin_names.insert(uid.to_string(), name);
        data.instance_key = None;
        data.instance_key_expires = None;
        shared.save_instance(&data);
        drop(data);
        let mut state = vs.state.lock();
        state.failures.refund(ip);
        state.set_instance_admin(id);
        state.reply(id, ServerMsg::InstanceAdmin(true));
        tracing::warn!(uid, "instance admin rights claimed");
        return Ok(());
    }

    {
        let mut state = vs.state.lock();
        if !state.is_instance_admin(id) {
            return deny(ErrorCode::PermissionDenied, "Nur für Instanz-Admins");
        }
        state.rate_admin(id)?;
    }
    let actor = vs.state.lock().nickname(id);
    let mut data = shared.instance.lock();
    match msg {
        ClientMsg::ListVServers => {}
        ClientMsg::CreateVServer { slug, name, quota } => {
            let slug = slug.trim().to_ascii_lowercase();
            if !is_valid_slug(&slug) {
                return deny(ErrorCode::InvalidRequest, "Adressname: nur a–z, 0–9 und -, höchstens 32 Zeichen");
            }
            if data.by_slug(&slug).is_some() {
                return deny(ErrorCode::NameInUse, "Diesen Adressnamen gibt es schon");
            }
            let Some(name) = state::clean_name(&name, MAX_SERVER_NAME_LEN) else {
                return deny(ErrorCode::InvalidRequest, "Ungültiger Name");
            };
            if !valid_quota(&quota) {
                return deny(ErrorCode::InvalidRequest, "Ungültiges Kontingent");
            }
            if data.vservers.len() >= MAX_VSERVERS {
                return deny(ErrorCode::LimitReached, "Maximale Anzahl an VServern erreicht");
            }
            let new_id = data.next_id;
            let dir = vserver_dir(&shared.data_dir, new_id);
            if dir.exists() {
                return deny(ErrorCode::InvalidRequest, "Datenordner existiert bereits");
            }
            let (vs_new, _) = match open_vserver(&shared.store, &dir, new_id, &name, &shared.defaults, quota, false, &shared.files_total) {
                Ok(v) => v,
                Err(e) => {
                    // Don't leave a half-created directory that blocks this id.
                    let _ = std::fs::remove_dir_all(&dir);
                    return deny(ErrorCode::InvalidRequest, format!("Anlegen fehlgeschlagen: {e:#}"));
                }
            };
            let key = vs_new.state.lock().create_admin_key(&actor);
            data.next_id += 1;
            data.vservers.push(VServerEntry {
                id: new_id,
                slug,
                name,
                enabled: true,
                quota,
            });
            shared.save_instance(&data);
            shared.vservers.write().insert(new_id, vs_new);
            vs.state.lock().reply(id, ServerMsg::VServerAdminKey { id: new_id, key });
        }
        ClientMsg::UpdateVServer {
            id: target,
            name,
            enabled,
            quota,
        } => {
            let Some(entry) = data.entry(target).cloned() else {
                return deny(ErrorCode::NotFound, "VServer existiert nicht");
            };
            let name = match name {
                Some(n) => Some(
                    state::clean_name(&n, MAX_SERVER_NAME_LEN).ok_or((ErrorCode::InvalidRequest, "Ungültiger Name".into()))?,
                ),
                None => None,
            };
            if quota.is_some_and(|q| !valid_quota(&q)) {
                return deny(ErrorCode::InvalidRequest, "Ungültiges Kontingent");
            }
            if enabled == Some(false) && entry.slug.is_empty() {
                return deny(ErrorCode::InvalidRequest, "Der Standard-VServer kann nicht deaktiviert werden");
            }
            let e = data.entry_mut(target).expect("checked above");
            if let Some(n) = name {
                e.name = n;
            }
            if let Some(en) = enabled {
                e.enabled = en;
            }
            if let Some(q) = quota {
                e.quota = q;
            }
            shared.save_instance(&data);
            if let Some(v) = shared.vserver(target) {
                let mut st = v.state.lock();
                if let Some(q) = quota {
                    st.set_quota(q);
                }
                if enabled == Some(false) {
                    st.close_all("Dieser Server wurde deaktiviert");
                }
            }
        }
        ClientMsg::DeleteVServer { id: target } => {
            let Some(entry) = data.entry(target).cloned() else {
                return deny(ErrorCode::NotFound, "VServer existiert nicht");
            };
            if entry.slug.is_empty() {
                return deny(ErrorCode::InvalidRequest, "Der Standard-VServer kann nicht gelöscht werden");
            }
            data.vservers.retain(|e| e.id != target);
            shared.save_instance(&data);
            let removed = shared.vservers.write().remove(&target);
            let list = shared.list(&data);
            drop(data);
            vs.state.lock().reply(id, list);
            // Slow parts without holding instance-wide locks.
            if let Some(v) = removed {
                v.state.lock().close_all("Dieser Server wurde gelöscht");
                let used = v.state.lock().channel_files_used();
                shared.files_total.fetch_sub(used, Ordering::Relaxed);
                let shared = shared.clone();
                tokio::task::spawn_blocking(move || {
                    v.persister.flush();
                    // Kept for a while: a deleted server can be restored by hand.
                    let dir = vserver_dir(&shared.data_dir, target);
                    let stamp = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    let parked = shared.data_dir.join("vservers").join(format!("deleted-{target}-{stamp}"));
                    if let Err(e) = std::fs::rename(&dir, &parked) {
                        tracing::warn!("moving deleted server data failed: {e}");
                    }
                    if shared.defaults.keep_deleted_days == 0 {
                        erase_deleted(&shared);
                    }
                });
            }
            return Ok(());
        }
        ClientMsg::CreateVServerAdminKey { id: target } => {
            let Some(v) = data.entry(target).and_then(|_| shared.vserver(target)) else {
                return deny(ErrorCode::NotFound, "VServer existiert nicht");
            };
            let key = v.state.lock().create_admin_key(&actor);
            vs.state.lock().reply(id, ServerMsg::VServerAdminKey { id: target, key });
        }
        ClientMsg::CreateInstanceKey => {
            // Replaces an unused earlier key, so at most one is ever valid.
            let key = hex::encode(rand::random::<[u8; 20]>());
            data.instance_key = Some(key.clone());
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
            data.instance_key_expires = Some(now + INSTANCE_KEY_LIFETIME_SECS);
            shared.save_instance(&data);
            vs.state.lock().reply(id, ServerMsg::InstanceKey { key });
        }
        ClientMsg::RemoveInstanceAdmin { uid: target } => {
            if target == uid {
                return deny(ErrorCode::InvalidRequest, "Eigene Instanz-Rechte kann man nicht selbst entfernen");
            }
            if !data.admins.remove(&target) {
                return deny(ErrorCode::NotFound, "Kein Instanz-Admin");
            }
            data.admin_names.remove(&target);
            // A removed admin may have prepared a key to come back with.
            data.instance_key = None;
            data.instance_key_expires = None;
            shared.save_instance(&data);
            for v in shared.vservers.read().values() {
                v.state.lock().revoke_instance_admin(&target);
            }
            tracing::warn!(by = uid, removed = target, "instance admin removed");
        }
        ClientMsg::SetInstanceSettings(settings) => {
            if !(1..=MAX_CONFIGURABLE_CONNECTIONS_PER_IP).contains(&settings.max_connections_per_ip) {
                return deny(ErrorCode::InvalidRequest, "Verbindungen pro IP: 1 bis 64");
            }
            data.settings = settings;
            shared.save_instance(&data);
        }
        _ => unreachable!("only instance requests are routed here"),
    }
    let list = shared.list(&data);
    drop(data);
    vs.state.lock().reply(id, list);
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

/// Argon2 hashing of a new password, with the same bounds.
async fn hash_password(shared: &Shared, password: String) -> Option<PasswordHash> {
    let _permit = shared.password_checks.acquire().await.ok()?;
    tokio::task::spawn_blocking(move || PasswordHash::new(&password)).await.ok()
}

struct Verified {
    uid: String,
    nickname: String,
}

type Handshaken = (quinn::Connection, quinn::SendStream, quinn::RecvStream, Verified, Arc<VServer>);

/// Runs the handshake up to a verified identity. `Ok(None)` means the client
/// was rejected with an error message.
async fn handshake(incoming: quinn::Incoming, ip: IpAddr, shared: &Shared) -> anyhow::Result<Option<Handshaken>> {
    let conn = incoming.await?;
    let (mut send, mut recv) = conn.accept_bi().await?;

    let body = read_frame_bytes(&mut recv, MAX_CLIENT_FRAME_LEN).await?;
    match hello_version(&body) {
        // From MIN_PROTOCOL_VERSION up, the client negotiates capabilities and
        // its protocol is an append-only superset of ours: we admit it even if
        // it is newer than us (we simply ignore what we don't know), and speak
        // our own level. Older clients predate this and stay a hard cut.
        Some(v) if v >= MIN_PROTOCOL_VERSION => {}
        Some(v) => {
            // Clients read the server's number from this text, keep its start.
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
        vserver,
        invite,
        ..
    } = decode(&body)?
    else {
        bail!("expected Hello");
    };

    let target = {
        let data = shared.instance.lock();
        data.by_slug(&vserver).filter(|e| e.enabled).map(|e| e.id)
    };
    let Some(vs) = target.and_then(|id| shared.vserver(id)) else {
        let message = format!("Den Server „{vserver}“ gibt es hier nicht");
        reject(&mut send, ErrorCode::NotFound, message).await.ok();
        return Ok(None);
    };

    let (min_level, password_hash) = {
        let state = vs.state.lock();
        (state.settings().min_security_level, state.settings().password.clone())
    };
    if security_level(&public_key, pow_counter) < min_level {
        let level = min_level;
        let message = format!("Der Server verlangt Sicherheitsstufe {level}");
        reject(&mut send, ErrorCode::SecurityLevelTooLow(level), message).await.ok();
        return Ok(None);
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
    // Instance admins can't be locked out of their own instance by a ban.
    let instance_admin = shared.instance.lock().admins.contains(&uid);
    // Checked after authentication, so an invite can admit this identity.
    let admitted = vs.state.lock().is_admitted(&uid);
    if let Some(expected) = password_hash.filter(|_| !admitted) {
        // Charged up front and refunded on success: parallel guesses from one
        // network can't all pass before the first failure is counted.
        if !vs.state.lock().failures.begin_attempt(ip) {
            let message = "Zu viele Fehlversuche, bitte später erneut versuchen";
            reject(&mut send, ErrorCode::RateLimited, message).await.ok();
            return Ok(None);
        }
        if let Some(token) = invite.filter(|t| !t.is_empty()) {
            let token: String = token.chars().take(64).collect();
            if !vs.state.lock().redeem_invite(&token, &uid) {
                let message = "Die Einladung ist ungültig, abgelaufen oder aufgebraucht";
                reject(&mut send, ErrorCode::InvalidInvite, message).await.ok();
                return Ok(None);
            }
            vs.state.lock().failures.refund(ip);
        } else {
            let given = server_password
                .unwrap_or_default()
                .chars()
                .take(MAX_PASSWORD_LEN + 1)
                .collect::<String>();
            let plausible = !given.is_empty() && given.chars().count() <= MAX_PASSWORD_LEN;
            let ok = plausible
                && match expected {
                    ServerPassword::Argon2(hash) => verify_password(shared, hash, given).await,
                    ServerPassword::Salted { salt, sha256 } => {
                        let ok = ServerPassword::verify_salted(&salt, &sha256, &given);
                        if ok {
                            // Hashed off the async threads, stored under the lock.
                            if let Ok(hash) = tokio::task::spawn_blocking(move || PasswordHash::new(&given)).await {
                                vs.state.lock().upgrade_salted_password(hash);
                            }
                        }
                        ok
                    }
                };
            if !ok {
                reject(&mut send, ErrorCode::WrongServerPassword, "Falsches Server-Passwort").await.ok();
                return Ok(None);
            }
            vs.state.lock().failures.refund(ip);
        }
    }
    // After the password: people without it don't learn about bans.
    let ban = if instance_admin { None } else { vs.state.lock().ban_check(&uid, ip) };
    if let Some(message) = ban {
        reject(&mut send, ErrorCode::Banned, message).await.ok();
        return Ok(None);
    }
    Ok(Some((conn, send, recv, Verified { uid, nickname }, vs)))
}

/// Receives the client's uploads, one at a time (the transport allows one
/// unidirectional stream per client).
async fn receive_uploads(conn: quinn::Connection, id: ClientId, ip: IpAddr, vs: Arc<VServer>, shared: Arc<Shared>) {
    while let Ok(mut recv) = conn.accept_uni().await {
        if let Err(e) = receive_upload(&mut recv, id, ip, &vs, &shared).await {
            tracing::debug!(id, "upload failed: {e:#}");
            let _ = recv.stop(1u32.into());
        }
    }
}

/// Counts an upload against its network while it runs.
struct UploadSlot<'a> {
    shared: &'a Shared,
    key: IpAddr,
}

impl<'a> UploadSlot<'a> {
    fn acquire(shared: &'a Shared, ip: IpAddr) -> Option<Self> {
        let key = limits::limit_key(ip);
        let mut running = shared.uploads_per_network.lock();
        let n = running.entry(key).or_insert(0);
        if *n >= UPLOADS_PER_NETWORK {
            return None;
        }
        *n += 1;
        Some(Self { shared, key })
    }
}

impl Drop for UploadSlot<'_> {
    fn drop(&mut self) {
        let mut running = self.shared.uploads_per_network.lock();
        if let Some(n) = running.get_mut(&self.key) {
            *n -= 1;
            if *n == 0 {
                running.remove(&self.key);
            }
        }
    }
}

/// Free space on the disk holding `dir`; `None` if it can't be determined.
#[cfg(unix)]
fn free_disk(dir: &std::path::Path) -> Option<u64> {
    let s = rustix::fs::statvfs(dir).ok()?;
    Some(s.f_bavail.saturating_mul(s.f_frsize))
}

#[cfg(not(unix))]
fn free_disk(_dir: &std::path::Path) -> Option<u64> {
    None
}

async fn receive_upload(
    recv: &mut quinn::RecvStream,
    id: ClientId,
    ip: IpAddr,
    vs: &VServer,
    shared: &Shared,
) -> anyhow::Result<()> {
    let mut token = [0u8; 8];
    timeout(Duration::from_secs(10), recv.read_exact(&mut token)).await??;
    let claimed = vs.state.lock().claim_upload(id, u64::from_le_bytes(token));
    let Some((upload, temp)) = claimed else {
        bail!("unknown upload token");
    };
    // Deleted however this ends (error, timeout, or the task aborted on
    // disconnect), unless the upload was completed.
    let mut guard = TempFile { path: temp.clone(), keep: false };
    let fail = |message: &str| {
        let message = message.to_string();
        vs.state.lock().reply(id, ServerMsg::Error { code: ErrorCode::InvalidRequest, message });
    };
    let Ok(_permit) = shared.uploads.try_acquire() else {
        fail("Der Server nimmt gerade zu viele Dateien an, bitte gleich noch einmal versuchen");
        bail!("too many uploads");
    };
    let Some(_slot) = UploadSlot::acquire(shared, ip) else {
        fail("Aus deinem Netz laufen schon zu viele Uploads, bitte gleich noch einmal versuchen");
        bail!("too many uploads from one network");
    };
    let free = temp.parent().and_then(free_disk);
    if free.is_some_and(|f| f < upload.size.saturating_add(MIN_FREE_DISK)) {
        tracing::warn!("upload refused: the disk is almost full");
        fail("Auf dem Server ist kein Speicherplatz mehr frei");
        bail!("disk almost full");
    }
    let limit = Duration::from_secs(30 + upload.size / MIN_TRANSFER_RATE);
    let (head, sha256) = match timeout(limit, write_upload(recv, &temp, upload.size)).await {
        Ok(Ok(result)) => result,
        Ok(Err(e)) => {
            fail("Hochladen fehlgeschlagen");
            return Err(e);
        }
        Err(_) => {
            fail("Hochladen abgebrochen: Verbindung zu langsam");
            bail!("upload timed out");
        }
    };
    let file_id = hex::encode(rand::random::<[u8; 16]>());
    if let state::UploadDest::Channel { sha256: expected, .. } = &upload.dest {
        if *expected != sha256 {
            fail("Die Datei kam beschädigt an (Prüfsumme stimmt nicht), bitte noch einmal senden");
            bail!("checksum mismatch");
        }
        let path = vs.state.lock().channel_file_path(&file_id);
        tokio::fs::rename(&temp, &path).await?;
        guard.keep = true;
        if !vs.state.lock().finish_channel_upload(id, upload, file_id, sha256) {
            let _ = tokio::fs::remove_file(&path).await;
        }
        return Ok(());
    }
    let path = vs.state.lock().file_path(&file_id);
    tokio::fs::rename(&temp, &path).await?;
    guard.keep = true;
    let image = is_safe_image(&head);
    if !vs.state.lock().finish_upload(id, upload, file_id, image) {
        let _ = tokio::fs::remove_file(&path).await;
    }
    Ok(())
}

/// Removes an unfinished upload's temp file when dropped.
struct TempFile {
    path: PathBuf,
    keep: bool,
}

impl Drop for TempFile {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Writes exactly `size` bytes from the stream to `path`; returns the first
/// bytes, which tell whether the file is an image that may be shown, and the
/// SHA-256 of the content (hex).
async fn write_upload(recv: &mut quinn::RecvStream, path: &std::path::Path, size: u64) -> anyhow::Result<(Vec<u8>, String)> {
    use sha2::{Digest, Sha256};
    use tokio::io::AsyncWriteExt;
    let mut file = tokio::fs::File::create(path).await?;
    let mut head = Vec::new();
    let mut hash = Sha256::new();
    let mut received = 0u64;
    loop {
        let Ok(chunk) = timeout(UPLOAD_STALL_TIMEOUT, recv.read_chunk(64 * 1024, true)).await else {
            bail!("upload stalled");
        };
        let Some(chunk) = chunk? else { break };
        received += chunk.bytes.len() as u64;
        if received > size {
            bail!("upload larger than announced");
        }
        let need = IMAGE_HEAD_LEN.saturating_sub(head.len()).min(chunk.bytes.len());
        head.extend_from_slice(&chunk.bytes[..need]);
        hash.update(&chunk.bytes);
        file.write_all(&chunk.bytes).await?;
    }
    if received != size {
        bail!("upload incomplete: {received} of {size} bytes");
    }
    file.flush().await?;
    Ok((head, hex::encode(hash.finalize())))
}

async fn send_file(conn: &quinn::Connection, id: &str, path: &std::path::Path, size: u64, offset: u64) -> anyhow::Result<()> {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    let mut file = tokio::fs::File::open(path).await?;
    file.seek(std::io::SeekFrom::Start(offset)).await?;
    let mut send = conn.open_uni().await?;
    send.write_all(id.as_bytes()).await?;
    send.write_all(&size.to_le_bytes()).await?;
    tokio::io::copy(&mut file.take(size), &mut send).await?;
    send.finish()?;
    // Keep the stream alive until the client has everything.
    let _ = send.stopped().await;
    Ok(())
}

/// Relays a client's voice datagrams to everyone listening in the same channel.
/// The server never decodes audio; it only checks permissions, limits and routes.
async fn forward_voice(conn: quinn::Connection, id: ClientId, vs: Arc<VServer>) {
    let mut bucket = Bucket::new(VOICE_RATE.0, VOICE_RATE.1);
    while let Ok(data) = conn.read_datagram().await {
        let Some((seq, flags, opus)) = decode_client_voice(&data) else {
            continue;
        };
        if opus.len() > MAX_OPUS_LEN || !bucket.take() {
            continue;
        }
        let Some(targets) = vs.state.lock().voice_targets(id) else {
            continue;
        };
        let packet = encode_server_voice(id, seq, flags, &opus);
        for target in targets {
            let _ = target.send_datagram(packet.clone());
        }
    }
}
