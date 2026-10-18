//! Server data that survives restarts, stored as JSON in the data directory.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use anyhow::Context;
use argon2::{Algorithm, Argon2, Params, PasswordHasher, PasswordVerifier, Version};
use serde::{Deserialize, Serialize};
use voicechat_protocol::{BanInfo, ChannelId, ChannelInfo, Codec, Icon, VServerQuota, GroupId, GroupInfo, Permissions, ServerInfo, ServerSettings};

pub const GROUP_ADMIN: GroupId = 1;
pub const GROUP_MODERATOR: GroupId = 2;
pub const GROUP_NORMAL: GroupId = 3;

/// Argon2id hash in PHC string format.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PasswordHash(String);

/// Light Argon2id parameters (4 MiB, 3 passes, a few ms). Channel passwords
/// guard rooms, not accounts, and attempts are rate limited per IP.
fn hasher() -> Argon2<'static> {
    let params = Params::new(4 * 1024, 3, 1, None).expect("valid argon2 params");
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
}

impl PasswordHash {
    pub fn new(password: &str) -> Self {
        let hash = hasher()
            .hash_password(password.as_bytes())
            .expect("argon2 hashing with valid params cannot fail");
        Self(hash.to_string())
    }

    pub fn verify(&self, password: &str) -> bool {
        hasher().verify_password(password.as_bytes(), self.0.as_str()).is_ok()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoredChannel {
    pub id: ChannelId,
    pub parent: Option<ChannelId>,
    pub name: String,
    pub topic: String,
    pub password: Option<PasswordHash>,
    pub order: i32,
    #[serde(default)]
    pub codec: Codec,
    #[serde(default)]
    pub icon: Icon,
}

impl StoredChannel {
    pub fn info(&self) -> ChannelInfo {
        ChannelInfo {
            id: self.id,
            parent: self.parent,
            name: self.name.clone(),
            topic: self.topic.clone(),
            has_password: self.password.is_some(),
            order: self.order,
            codec: self.codec,
            icon: self.icon.clone(),
        }
    }
}

/// Only users whose group differs from the default are stored, so connecting
/// with throwaway identities cannot grow this file.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoredUser {
    pub group: GroupId,
    pub last_nickname: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Ban {
    pub id: u32,
    pub uid: Option<String>,
    /// Canonical IP address string.
    pub ip: Option<String>,
    pub nickname: String,
    pub reason: String,
    pub banned_by: String,
    pub created_at: u64,
    pub expires_at: Option<u64>,
}

impl Ban {
    pub fn info(&self) -> BanInfo {
        BanInfo {
            id: self.id,
            uid: self.uid.clone(),
            ip: self.ip.clone(),
            nickname: self.nickname.clone(),
            reason: self.reason.clone(),
            banned_by: self.banned_by.clone(),
            created_at: self.created_at,
            expires_at: self.expires_at,
        }
    }

    /// Times are whole seconds; a ban counts as active through its last
    /// second, so it never lasts shorter than requested.
    pub fn expired(&self, now: u64) -> bool {
        self.expires_at.is_some_and(|t| t < now)
    }
}

fn first_id() -> u32 {
    1
}

/// The server password: a shared access word, not a personal account, so a
/// salted SHA-256 is enough and keeps the pre-authentication check cheap
/// (an expensive hash there would let anonymous clients exhaust the CPU).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ServerPassword {
    Salted { salt: String, sha256: String },
    /// Argon2 hash written by versions 0.4/0.5; still accepted until the
    /// admin sets a new password.
    Legacy(PasswordHash),
}

impl ServerPassword {
    pub fn new(password: &str) -> Self {
        let salt = hex::encode(rand::random::<[u8; 16]>());
        let sha256 = hex::encode(Self::digest(&salt, password));
        Self::Salted { salt, sha256 }
    }

    fn digest(salt: &str, password: &str) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(salt.as_bytes());
        h.update([0]);
        h.update(password.as_bytes());
        h.finalize().into()
    }

    /// Constant-time check. Legacy hashes need Argon2 (slow) and are verified
    /// by the caller off the async threads.
    pub fn verify_fast(&self, password: &str) -> Option<bool> {
        use subtle::ConstantTimeEq;
        match self {
            Self::Salted { salt, sha256 } => {
                let expected = hex::decode(sha256).unwrap_or_default();
                Some(bool::from(Self::digest(salt, password).as_slice().ct_eq(&expected)))
            }
            Self::Legacy(_) => None,
        }
    }
}

/// Server settings an admin edits from the client. Created from the startup
/// configuration on first start; afterwards this is the source of truth.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoredSettings {
    pub name: String,
    pub description: String,
    pub max_clients: usize,
    pub max_channels: usize,
    pub min_security_level: u8,
    pub password: Option<ServerPassword>,
    #[serde(default)]
    pub icon: Icon,
    #[serde(default = "enabled")]
    pub chat_history: bool,
}

fn enabled() -> bool {
    true
}

impl StoredSettings {
    pub fn info(&self) -> ServerInfo {
        ServerInfo {
            name: self.name.clone(),
            description: self.description.clone(),
            max_clients: self.max_clients,
            has_password: self.password.is_some(),
            icon: self.icon.clone(),
        }
    }

    pub fn admin_view(&self, default_channel: ChannelId, quota: VServerQuota) -> ServerSettings {
        ServerSettings {
            name: self.name.clone(),
            description: self.description.clone(),
            max_clients: self.max_clients,
            max_channels: self.max_channels,
            min_security_level: self.min_security_level,
            has_password: self.password.is_some(),
            icon: self.icon.clone(),
            default_channel,
            chat_history: self.chat_history,
            quota,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PrivilegeKey {
    pub key: String,
    pub group: GroupId,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub created_by: String,
    #[serde(default)]
    pub created_at: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Invite {
    pub token: String,
    pub description: String,
    pub created_by: String,
    pub created_at: u64,
    pub expires_at: Option<u64>,
    pub max_uses: Option<u32>,
    pub uses: u32,
}

impl Invite {
    pub fn expired(&self, now: u64) -> bool {
        self.expires_at.is_some_and(|t| t <= now) || self.max_uses.is_some_and(|m| self.uses >= m)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Persisted {
    pub channels: BTreeMap<ChannelId, StoredChannel>,
    pub groups: BTreeMap<GroupId, GroupInfo>,
    /// Keyed by client uid.
    pub users: HashMap<String, StoredUser>,
    pub privilege_keys: Vec<PrivilegeKey>,
    pub default_channel: ChannelId,
    pub default_group: GroupId,
    pub next_channel_id: ChannelId,
    #[serde(default)]
    pub bans: Vec<Ban>,
    #[serde(default = "first_id")]
    pub next_ban_id: u32,
    /// `None` only in data files from before settings were editable.
    #[serde(default)]
    pub settings: Option<StoredSettings>,
    #[serde(default)]
    pub invites: Vec<Invite>,
    /// uids that came in through an invite and skip the server password from
    /// then on. Cleared whenever the password changes.
    #[serde(default)]
    pub admitted: HashSet<String>,
}

impl Persisted {
    pub fn fresh() -> Self {
        let moderator = Permissions::TALK
            .union(Permissions::SEND_TEXT)
            .union(Permissions::CREATE_CHANNEL)
            .union(Permissions::EDIT_CHANNEL)
            .union(Permissions::DELETE_CHANNEL)
            .union(Permissions::MOVE_CLIENTS)
            .union(Permissions::KICK_CLIENTS)
            .union(Permissions::BAN_CLIENTS)
            .union(Permissions::JOIN_WITHOUT_PASSWORD)
            .union(Permissions::CREATE_INVITES)
            .union(Permissions::UPLOAD_FILES);
        // EDIT_SERVER stays with Admin (ALL).
        let groups = [
            (GROUP_ADMIN, "Admin", Permissions::ALL),
            (GROUP_MODERATOR, "Moderator", moderator),
            (
                GROUP_NORMAL,
                "Normal",
                Permissions::TALK.union(Permissions::SEND_TEXT),
            ),
        ]
        .into_iter()
        .map(|(id, name, permissions)| {
            (
                id,
                GroupInfo {
                    id,
                    name: name.into(),
                    permissions,
                },
            )
        })
        .collect();
        let lobby = StoredChannel {
            id: 1,
            parent: None,
            name: "Lobby".into(),
            topic: "Willkommen!".into(),
            password: None,
            order: 0,
            codec: Codec::DEFAULT,
            icon: Icon::Default,
        };
        Self {
            channels: BTreeMap::from([(1, lobby)]),
            groups,
            users: HashMap::new(),
            privilege_keys: Vec::new(),
            default_channel: 1,
            default_group: GROUP_NORMAL,
            next_channel_id: 2,
            bans: Vec::new(),
            next_ban_id: 1,
            settings: None,
            invites: Vec::new(),
            admitted: HashSet::new(),
        }
    }

    pub fn load_or_create(path: &Path) -> anyhow::Result<Self> {
        if path.exists() {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("reading {}", path.display()))?;
            let mut db: Self =
                serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
            // Only users with a non-default group are worth remembering.
            let default_group = db.default_group;
            db.users.retain(|_, u| u.group != default_group);
            // IP bans used to store the exact address; IPv6 bans now cover the /64.
            for ban in &mut db.bans {
                if let Some(ip) = ban.ip.as_deref().and_then(|s| s.parse::<std::net::IpAddr>().ok()) {
                    ban.ip = Some(crate::limits::ban_key(ip));
                }
            }
            return Ok(db);
        }
        let fresh = Self::fresh();
        fresh.save(path)?;
        Ok(fresh)
    }

    /// Writes atomically via a temp file so a crash never leaves a half-written
    /// file. Readable by the server's user only: it holds hashes and admin keys.
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        let tmp = path.with_extension("json.tmp");
        crate::tls::write_private(&tmp, &serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn group_permissions(&self, group: GroupId) -> Permissions {
        self.groups
            .get(&group)
            .map(|g| g.permissions)
            .unwrap_or(Permissions::NONE)
    }

    /// Returns a privilege key for the admin group if no admin exists yet,
    /// creating one when needed, so the operator can claim the server.
    pub fn ensure_admin_key(&mut self) -> Option<String> {
        let has_admin = self.users.values().any(|u| u.group == GROUP_ADMIN);
        if has_admin {
            return None;
        }
        if let Some(k) = self.privilege_keys.iter().find(|k| k.group == GROUP_ADMIN) {
            return Some(k.key.clone());
        }
        let key = hex::encode(rand::random::<[u8; 20]>());
        self.privilege_keys.push(PrivilegeKey {
            key: key.clone(),
            group: GROUP_ADMIN,
            description: "Erster Admin".into(),
            created_by: "Server".into(),
            created_at: 0,
        });
        Some(key)
    }
}

enum PersistCmd {
    Save(PathBuf, Box<Persisted>),
    WriteFile(PathBuf, std::sync::Arc<Vec<u8>>),
    RemoveFile(PathBuf),
    Flush(mpsc::Sender<()>),
}

/// One writer thread for all virtual servers (a thread per server would hit
/// the service's task limit with many servers).
fn writer() -> std::io::Result<mpsc::Sender<PersistCmd>> {
    static WRITER: std::sync::OnceLock<mpsc::Sender<PersistCmd>> = std::sync::OnceLock::new();
    if let Some(tx) = WRITER.get() {
        return Ok(tx.clone());
    }
    let (tx, rx) = mpsc::channel::<PersistCmd>();
    std::thread::Builder::new().name("persist".into()).spawn(move || {
        while let Ok(first) = rx.recv() {
            // Bursts of saves coalesce into one write of each file's latest snapshot.
            let mut latest: Vec<(PathBuf, Box<Persisted>)> = Vec::new();
            let mut acks = Vec::new();
            for cmd in std::iter::once(first).chain(rx.try_iter()) {
                match cmd {
                    PersistCmd::Save(path, db) => match latest.iter_mut().find(|(p, _)| *p == path) {
                        Some(entry) => entry.1 = db,
                        None => latest.push((path, db)),
                    },
                    PersistCmd::WriteFile(path, data) => {
                        // Temp file + rename: a crash never leaves a truncated file.
                        let tmp = path.with_extension("tmp");
                        let result =
                            crate::tls::write_private(&tmp, &data).and_then(|()| std::fs::rename(&tmp, &path));
                        if let Err(e) = result {
                            tracing::error!("writing {} failed: {e}", path.display());
                        }
                    }
                    PersistCmd::RemoveFile(path) => {
                        if let Err(e) = std::fs::remove_file(&path) {
                            tracing::warn!("removing {} failed: {e}", path.display());
                        }
                    }
                    PersistCmd::Flush(ack) => acks.push(ack),
                }
            }
            for (path, db) in latest {
                if let Err(e) = db.save(&path) {
                    tracing::error!("saving {} failed: {e:#}", path.display());
                }
            }
            for ack in acks {
                let _ = ack.send(());
            }
        }
    })?;
    // Another thread may have won the race; use whichever sender was stored.
    Ok(WRITER.get_or_init(|| tx).clone())
}

/// Writes a server's data on the shared background thread, so disk I/O never
/// happens while the server state is locked.
#[derive(Clone)]
pub struct Persister {
    tx: mpsc::Sender<PersistCmd>,
    path: PathBuf,
}

impl Persister {
    pub fn start(path: PathBuf) -> std::io::Result<Self> {
        Ok(Self { tx: writer()?, path })
    }

    pub fn save(&self, db: &Persisted) {
        let _ = self.tx.send(PersistCmd::Save(self.path.clone(), Box::new(db.clone())));
    }

    /// Writes a file (e.g. an uploaded icon) on the background thread.
    pub fn write_file(&self, path: PathBuf, data: std::sync::Arc<Vec<u8>>) {
        let _ = self.tx.send(PersistCmd::WriteFile(path, data));
    }

    pub fn remove_file(&self, path: PathBuf) {
        let _ = self.tx.send(PersistCmd::RemoveFile(path));
    }

    /// Blocks until everything queued so far is on disk.
    pub fn flush(&self) {
        let (ack, done) = mpsc::channel();
        if self.tx.send(PersistCmd::Flush(ack)).is_ok() {
            let _ = done.recv_timeout(Duration::from_secs(5));
        }
    }
}

/// Loads stored icons, skipping anything whose name or content is not valid.
pub fn load_icons(dir: &Path) -> anyhow::Result<HashMap<String, std::sync::Arc<Vec<u8>>>> {
    std::fs::create_dir_all(dir)?;
    let mut icons = HashMap::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if name.ends_with(".tmp") {
            // Left over from a crash between write and rename.
            let _ = std::fs::remove_file(entry.path());
            continue;
        }
        if !voicechat_protocol::is_icon_id(&name) || !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let Ok(data) = std::fs::read(entry.path()) else {
            continue;
        };
        use sha2::{Digest, Sha256};
        let intact = hex::encode(Sha256::digest(&data)) == name;
        if intact && voicechat_protocol::validate_icon_png(&data).is_ok() {
            icons.insert(name, std::sync::Arc::new(data));
        } else {
            tracing::warn!("ignoring damaged icon file {name}");
        }
    }
    Ok(icons)
}

/// Server and channel chat kept for people who join later (`history.json`).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ChatHistory {
    pub server: std::collections::VecDeque<voicechat_protocol::HistoryEntry>,
    pub channels: HashMap<ChannelId, std::collections::VecDeque<voicechat_protocol::HistoryEntry>>,
}

impl ChatHistory {
    pub fn load(path: &Path) -> Self {
        match std::fs::read(path) {
            Ok(data) => serde_json::from_slice(&data).unwrap_or_else(|e| {
                tracing::warn!("ignoring unreadable {}: {e}", path.display());
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }
}
