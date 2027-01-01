//! Server data that survives restarts: the in-memory model, and the
//! background writer that puts changes into the database (`db.rs`). JSON
//! files of older versions are only read once, to import them.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use anyhow::Context;
use argon2::{Algorithm, Argon2, Params, PasswordHasher, PasswordVerifier, Version};
use serde::{Deserialize, Serialize};

use crate::channel_files::ChannelFileEntry;
use crate::db::Store;
use crate::files::StoredFile;
use crate::instance::InstanceData;
use crate::state::KnownClientRecord;
use foxwave_protocol::{BanInfo, ChannelAccess, ChannelLifetime, ChannelStyle, ChannelId, ChannelInfo, Codec, Icon, VServerQuota, GroupId, GroupInfo, Permissions, ServerInfo, ServerSettings};

pub const GROUP_ADMIN: GroupId = 1;
pub const GROUP_MODERATOR: GroupId = 2;
pub const GROUP_NORMAL: GroupId = 3;
pub const CHANNEL_GROUP_ADMIN: GroupId = 1;
pub const CHANNEL_GROUP_OPERATOR: GroupId = 2;
pub const CHANNEL_GROUP_GUEST: GroupId = 3;

/// Someone's channel group in one channel.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChannelMembership {
    pub group: GroupId,
    /// Nickname when assigned or last seen, for lists while they're offline.
    pub nickname: String,
}

fn channel_group_guest() -> GroupId {
    CHANNEL_GROUP_GUEST
}

fn channel_group_admin() -> GroupId {
    CHANNEL_GROUP_ADMIN
}

/// The TeamSpeak-like defaults: channel admin, operator, guest.
pub fn default_channel_groups() -> BTreeMap<GroupId, GroupInfo> {
    let admin = Permissions::CREATE_CHANNEL
        .union(Permissions::EDIT_CHANNEL)
        .union(Permissions::DELETE_CHANNEL)
        .union(Permissions::MOVE_CLIENTS)
        .union(Permissions::KICK_CLIENTS)
        .union(Permissions::JOIN_WITHOUT_PASSWORD)
        .union(Permissions::GRANT_TALK)
        .union(Permissions::ASSIGN_CHANNEL_GROUPS)
        .union(Permissions::DELETE_MESSAGES)
        .union(Permissions::CREATE_TEMPORARY_CHANNEL)
        .union(Permissions::BROWSE_FILES)
        .union(Permissions::UPLOAD_CHANNEL_FILES)
        .union(Permissions::MANAGE_FILES);
    let operator = Permissions::MOVE_CLIENTS
        .union(Permissions::KICK_CLIENTS)
        .union(Permissions::JOIN_WITHOUT_PASSWORD)
        .union(Permissions::GRANT_TALK)
        .union(Permissions::DELETE_MESSAGES)
        .union(Permissions::BROWSE_FILES)
        .union(Permissions::UPLOAD_CHANNEL_FILES);
    [
        (CHANNEL_GROUP_ADMIN, "Kanal-Admin", admin, 50, Icon::Builtin("star".into())),
        (CHANNEL_GROUP_OPERATOR, "Operator", operator, 40, Icon::Builtin("bolt".into())),
        (CHANNEL_GROUP_GUEST, "Gast", Permissions::NONE, 0, Icon::Default),
    ]
    .into_iter()
    .map(|(id, name, permissions, talk_power, icon)| {
        (
            id,
            GroupInfo {
                id,
                name: name.into(),
                permissions,
                talk_power,
                icon,
            },
        )
    })
    .collect()
}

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
    #[serde(default)]
    pub needed_talk_power: u32,
    #[serde(default)]
    pub access: ChannelAccess,
    /// Only permanent channels are ever stored, so this is never written.
    #[serde(default, skip_serializing)]
    pub lifetime: ChannelLifetime,
    #[serde(default)]
    pub style: ChannelStyle,
    #[serde(default)]
    pub description: String,
}

/// Tells clients when a description they fetched is out of date; 0: none.
fn description_mark(text: &str) -> u32 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    if text.is_empty() {
        return 0;
    }
    let mut h = DefaultHasher::new();
    text.hash(&mut h);
    (h.finish() as u32).max(1)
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
            needed_talk_power: self.needed_talk_power,
            access: self.access.clone(),
            lifetime: self.lifetime,
            style: self.style.clone(),
            description: description_mark(&self.description),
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

/// The server password, stored as Argon2id so stolen server data doesn't
/// make weak passwords easy to recover. Checked only after the client has
/// authenticated, with few checks at once and a failure limit per network.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ServerPassword {
    Argon2(PasswordHash),
    /// Salted SHA-256 written by versions 0.6–0.10; replaced by an Argon2
    /// hash at the next successful login.
    Salted { salt: String, sha256: String },
}

impl ServerPassword {
    pub fn new(password: &str) -> Self {
        Self::Argon2(PasswordHash::new(password))
    }

    /// Constant-time check of an old salted SHA-256 password.
    pub fn verify_salted(salt: &str, sha256: &str, password: &str) -> bool {
        use sha2::{Digest, Sha256};
        use subtle::ConstantTimeEq;
        let mut h = Sha256::new();
        h.update(salt.as_bytes());
        h.update([0]);
        h.update(password.as_bytes());
        let expected = hex::decode(sha256).unwrap_or_default();
        bool::from(h.finalize().as_slice().ct_eq(&expected))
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
    #[serde(default = "enabled")]
    pub channel_files: bool,
}

fn enabled() -> bool {
    true
}

impl StoredSettings {
    /// `channel_files`: whether channels have file storage right now.
    pub fn info(&self, channel_files: bool) -> ServerInfo {
        ServerInfo {
            name: self.name.clone(),
            description: self.description.clone(),
            max_clients: self.max_clients,
            has_password: self.password.is_some(),
            icon: self.icon.clone(),
            channel_files,
        }
    }

    pub fn admin_view(&self, default_channel: ChannelId, quota: VServerQuota, files_off_by_operator: bool) -> ServerSettings {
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
            channel_files: self.channel_files,
            quota,
            channel_files_disabled_by_operator: files_off_by_operator,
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
    /// Channel group definitions (empty in data files from before them).
    #[serde(default)]
    pub channel_groups: BTreeMap<GroupId, GroupInfo>,
    /// Channel group assignments: channel -> uid -> membership. Only groups
    /// other than the default are stored.
    #[serde(default)]
    pub channel_members: HashMap<ChannelId, HashMap<String, ChannelMembership>>,
    #[serde(default = "channel_group_guest")]
    pub default_channel_group: GroupId,
    /// Given to whoever creates a channel.
    #[serde(default = "channel_group_admin")]
    pub channel_admin_group: GroupId,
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
            .union(Permissions::UPLOAD_FILES)
            .union(Permissions::GRANT_TALK)
            .union(Permissions::DELETE_MESSAGES)
            .union(Permissions::CREATE_TEMPORARY_CHANNEL)
            .union(Permissions::CREATE_TEMPORARY_SUBCHANNEL)
            .union(Permissions::BROWSE_FILES)
            .union(Permissions::UPLOAD_CHANNEL_FILES)
            .union(Permissions::MANAGE_FILES);
        // EDIT_SERVER stays with Admin (ALL).
        let groups = [
            (GROUP_ADMIN, "Admin", Permissions::ALL, 100, Icon::Builtin("crown".into())),
            (GROUP_MODERATOR, "Moderator", moderator, 50, Icon::Builtin("shield".into())),
            (
                GROUP_NORMAL,
                "Normal",
                Permissions::TALK
                    .union(Permissions::SEND_TEXT)
                    .union(Permissions::CREATE_TEMPORARY_CHANNEL)
                    .union(Permissions::BROWSE_FILES),
                0,
                Icon::Default,
            ),
        ]
        .into_iter()
        .map(|(id, name, permissions, talk_power, icon)| {
            (
                id,
                GroupInfo {
                    id,
                    name: name.into(),
                    permissions,
                    talk_power,
                    icon,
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
            needed_talk_power: 0,
            access: ChannelAccess::default(),
            lifetime: ChannelLifetime::Permanent,
            style: ChannelStyle::default(),
            description: String::new(),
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
            channel_groups: default_channel_groups(),
            channel_members: HashMap::new(),
            default_channel_group: CHANNEL_GROUP_GUEST,
            channel_admin_group: CHANNEL_GROUP_ADMIN,
        }
    }

    /// Reads a `server.json` written by versions before the database.
    pub fn load_json(path: &Path) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let mut db: Self = serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        db.upgrade();
        Ok(db)
    }

    /// Brings data written by older versions up to date.
    pub fn upgrade(&mut self) {
        // Only users with a non-default group are worth remembering.
        let default_group = self.default_group;
        self.users.retain(|_, u| u.group != default_group);
        // IP bans used to store the exact address; IPv6 bans now cover the /64.
        for ban in &mut self.bans {
            if let Some(ip) = ban.ip.as_deref().and_then(|s| s.parse::<std::net::IpAddr>().ok()) {
                ban.ip = Some(crate::limits::ban_key(ip));
            }
        }
        if self.channel_groups.is_empty() {
            self.channel_groups = default_channel_groups();
            self.default_channel_group = CHANNEL_GROUP_GUEST;
            self.channel_admin_group = CHANNEL_GROUP_ADMIN;
        }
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

/// What a queued job writes. Jobs for the same target replace each other.
#[derive(Clone, PartialEq, Eq)]
enum Target {
    File(PathBuf),
    /// Database jobs, by store (address) and virtual server.
    Instance(usize),
    Server(usize, u32),
    History(usize, u32),
    Known(usize, u32),
    ChatFiles(usize, u32),
    ChannelFiles(usize, u32),
}

enum Op {
    Instance(Arc<Store>, Box<InstanceData>),
    Server(Arc<Store>, u32, Box<Persisted>),
    History(Arc<Store>, u32, Box<ChatHistory>),
    Known(Arc<Store>, u32, HashMap<String, KnownClientRecord>),
    ChatFiles(Arc<Store>, u32, Vec<StoredFile>),
    ChannelFiles(Arc<Store>, u32, Vec<ChannelFileEntry>),
    Write(PathBuf, Arc<Vec<u8>>),
    Remove(PathBuf),
}

impl Op {
    fn run(self) {
        let result = match self {
            Op::Instance(store, data) => store.save_instance(&data),
            Op::Server(store, vs, db) => store.save_vserver(vs, &db),
            Op::History(store, vs, h) => store.save_history(vs, &h),
            Op::Known(store, vs, k) => store.save_known(vs, &k),
            Op::ChatFiles(store, vs, f) => store.save_chat_files(vs, &f),
            Op::ChannelFiles(store, vs, f) => store.save_channel_files(vs, &f),
            Op::Write(path, data) => {
                // Temp file + rename: a crash never leaves a truncated file.
                let tmp = path.with_extension("tmp");
                crate::tls::write_private(&tmp, &data)
                    .and_then(|()| std::fs::rename(&tmp, &path))
                    .with_context(|| format!("writing {}", path.display()))
            }
            Op::Remove(path) => {
                if let Err(e) = std::fs::remove_file(&path) {
                    tracing::warn!("removing {} failed: {e}", path.display());
                }
                Ok(())
            }
        };
        if let Err(e) = result {
            tracing::error!("saving failed: {e:#}");
        }
    }
}

/// Pending work, at most one job per target: a newer save replaces an older
/// one that hasn't run yet. So the queue never holds more entries than there
/// are targets, however fast changes come in.
#[derive(Default)]
struct Queue {
    ops: Vec<(Target, Op)>,
    acks: Vec<mpsc::Sender<()>>,
}

struct Writer {
    queue: std::sync::Mutex<Queue>,
    wake: std::sync::Condvar,
}

impl Writer {
    fn push(&self, target: Target, op: Op) {
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        match q.ops.iter_mut().find(|(t, _)| *t == target) {
            Some(entry) => entry.1 = op,
            None => q.ops.push((target, op)),
        }
        self.wake.notify_one();
    }

    fn run(&self) {
        loop {
            let (ops, acks) = {
                let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
                while q.ops.is_empty() && q.acks.is_empty() {
                    q = self.wake.wait(q).unwrap_or_else(|e| e.into_inner());
                }
                (std::mem::take(&mut q.ops), std::mem::take(&mut q.acks))
            };
            for (_, op) in ops {
                op.run();
            }
            for ack in acks {
                let _ = ack.send(());
            }
        }
    }
}

/// One writer thread for all virtual servers (a thread per server would hit
/// the service's task limit with many servers).
fn writer() -> std::io::Result<&'static Writer> {
    static WRITER: std::sync::OnceLock<&'static Writer> = std::sync::OnceLock::new();
    static STARTED: std::sync::Mutex<bool> = std::sync::Mutex::new(false);
    let mut started = STARTED.lock().unwrap_or_else(|e| e.into_inner());
    if !*started {
        let w: &'static Writer = Box::leak(Box::new(Writer {
            queue: Default::default(),
            wake: std::sync::Condvar::new(),
        }));
        std::thread::Builder::new().name("persist".into()).spawn(move || w.run())?;
        let _ = WRITER.set(w);
        *started = true;
    }
    Ok(WRITER.get().expect("set above"))
}

/// Writes a server's data on the shared background thread, so database and
/// disk I/O never happen while the server state is locked.
#[derive(Clone)]
pub struct Persister {
    writer: &'static Writer,
    store: Arc<Store>,
    vserver: u32,
}

impl Persister {
    /// For one virtual server (`vserver` is ignored by `save_instance`).
    pub fn start(store: Arc<Store>, vserver: u32) -> std::io::Result<Self> {
        Ok(Self {
            writer: writer()?,
            store,
            vserver,
        })
    }

    fn key(&self) -> usize {
        Arc::as_ptr(&self.store) as usize
    }

    pub fn save(&self, db: &Persisted) {
        let op = Op::Server(self.store.clone(), self.vserver, Box::new(db.clone()));
        self.writer.push(Target::Server(self.key(), self.vserver), op);
    }

    pub fn save_instance(&self, data: &InstanceData) {
        let op = Op::Instance(self.store.clone(), Box::new(data.clone()));
        self.writer.push(Target::Instance(self.key()), op);
    }

    pub fn save_history(&self, history: ChatHistory) {
        let op = Op::History(self.store.clone(), self.vserver, Box::new(history));
        self.writer.push(Target::History(self.key(), self.vserver), op);
    }

    pub fn save_known(&self, known: HashMap<String, KnownClientRecord>) {
        let op = Op::Known(self.store.clone(), self.vserver, known);
        self.writer.push(Target::Known(self.key(), self.vserver), op);
    }

    pub fn save_chat_files(&self, files: Vec<StoredFile>) {
        let op = Op::ChatFiles(self.store.clone(), self.vserver, files);
        self.writer.push(Target::ChatFiles(self.key(), self.vserver), op);
    }

    pub fn save_channel_files(&self, entries: Vec<ChannelFileEntry>) {
        let op = Op::ChannelFiles(self.store.clone(), self.vserver, entries);
        self.writer.push(Target::ChannelFiles(self.key(), self.vserver), op);
    }

    /// Writes a file (e.g. an uploaded icon) on the background thread.
    pub fn write_file(&self, path: PathBuf, data: Arc<Vec<u8>>) {
        self.writer.push(Target::File(path.clone()), Op::Write(path, data));
    }

    pub fn remove_file(&self, path: PathBuf) {
        self.writer.push(Target::File(path.clone()), Op::Remove(path));
    }

    /// Blocks until everything queued so far is written.
    pub fn flush(&self) {
        let (ack, done) = mpsc::channel();
        {
            let mut q = self.writer.queue.lock().unwrap_or_else(|e| e.into_inner());
            q.acks.push(ack);
        }
        self.writer.wake.notify_one();
        let _ = done.recv_timeout(Duration::from_secs(5));
    }
}

/// Loads stored icons, skipping anything whose name or content is not valid.
pub fn load_icons(dir: &Path) -> anyhow::Result<HashMap<String, Arc<Vec<u8>>>> {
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
        if !foxwave_protocol::is_icon_id(&name) || !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let Ok(data) = std::fs::read(entry.path()) else {
            continue;
        };
        use sha2::{Digest, Sha256};
        let intact = hex::encode(Sha256::digest(&data)) == name;
        if intact && foxwave_protocol::validate_icon_png(&data).is_ok() {
            icons.insert(name, std::sync::Arc::new(data));
        } else {
            tracing::warn!("ignoring damaged icon file {name}");
        }
    }
    Ok(icons)
}

/// Server and channel chat kept for people who join later.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ChatHistory {
    pub server: std::collections::VecDeque<foxwave_protocol::HistoryEntry>,
    pub channels: HashMap<ChannelId, std::collections::VecDeque<foxwave_protocol::HistoryEntry>>,
}

impl ChatHistory {
    /// Reads a `history.json` written by versions before the database.
    pub fn load_json(path: &Path) -> Self {
        match std::fs::read(path) {
            Ok(data) => serde_json::from_slice(&data).unwrap_or_else(|e| {
                tracing::warn!("ignoring unreadable {}: {e}", path.display());
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }
}

#[cfg(test)]
mod password_tests {
    use super::*;

    #[test]
    fn old_and_new_server_passwords_load() {
        let new = ServerPassword::new("geheim");
        let json = serde_json::to_string(&new).unwrap();
        let back: ServerPassword = serde_json::from_str(&json).unwrap();
        let ServerPassword::Argon2(hash) = back else { panic!("expected argon2") };
        assert!(hash.verify("geheim") && !hash.verify("falsch"));

        // Format of 0.6–0.10: salt + SHA-256("salt" 0 "password").
        use sha2::{Digest, Sha256};
        let digest = hex::encode(Sha256::digest(b"abc\0geheim"));
        let json = format!(r#"{{"salt":"abc","sha256":"{digest}"}}"#);
        let old: ServerPassword = serde_json::from_str(&json).unwrap();
        let ServerPassword::Salted { salt, sha256 } = old else { panic!("expected salted") };
        assert!(ServerPassword::verify_salted(&salt, &sha256, "geheim"));
        assert!(!ServerPassword::verify_salted(&salt, &sha256, "falsch"));
    }
}
