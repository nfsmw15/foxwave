//! In-memory server state and the handling of control messages.

mod channel_files;
mod channel_groups;
mod known_clients;
mod messages;

pub use known_clients::{KnownClientRecord, KnownClients};
use serde::{Deserialize, Serialize};

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::sync::mpsc;
use foxwave_protocol::*;

use crate::files::{FileStore, StoredFile};
use crate::limits::{ban_key, Bucket, FailureLimiter, MAX_CHANNEL_DEPTH};
use crate::persist::{
    Ban, ChatHistory, Invite, PasswordHash, Persisted, Persister, PrivilegeKey, ServerPassword, StoredChannel, StoredSettings,
    StoredUser, GROUP_ADMIN,
};

const LIFETIME_BELOW: &str = "Ein Kanal kann nicht länger bestehen als sein Oberkanal";

const TEMPORARY_SPACER: &str = "Trenner können nicht temporär sein";

/// Uploaded icons kept at most (each up to MAX_ICON_BYTES).
const MAX_STORED_ICONS: usize = 256;
/// Icon downloads per client: sustained rate and burst.
const ICON_FETCH_RATE: (f64, f64) = (5.0, 40.0);

/// Longest temporary ban; anything longer should be permanent.
const MAX_BAN_SECS: u64 = 10 * 365 * 24 * 3600;

/// Upload announcements per client: sustained rate and burst.
const UPLOAD_RATE: (f64, f64) = (0.2, 3.0);
/// File downloads per client: sustained rate and burst.
const DOWNLOAD_RATE: (f64, f64) = (2.0, 20.0);
/// An announced upload must start within this time.
const UPLOAD_START_TIMEOUT: Duration = Duration::from_secs(30);

/// Identities remembered as admitted through invites.
const MAX_ADMITTED: usize = 10_000;
/// Largest `max_uses` of an invite.
const MAX_INVITE_USES: u32 = 10_000;

pub(crate) fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Messages queued for one client. A client that stops reading fills this
/// and is disconnected instead of growing server memory.
pub const OUTBOX_CAPACITY: usize = 512;
/// Bytes queued for one client, so a few large messages (icons, long texts)
/// can't add up to megabytes per client either.
const MAX_QUEUED_BYTES: usize = 256 * 1024;
/// Lists a client asked for can be larger than that budget, so they count at
/// most this much: one or two may wait at a time, further ones are refused
/// (see `deliver`).
const MAX_LIST_CHARGE: usize = 120 * 1024;
/// Stored bans at most; keeps the ban list well within one frame.
const MAX_BANS: usize = 500;

/// Stored chat per virtual server; the oldest messages go first beyond this.
const MAX_HISTORY_BYTES: usize = 2 * 1024 * 1024;
/// One history batch, well inside the per-client outbox budget.
const HISTORY_SEND_BYTES: usize = 96 * 1024;

fn entry_size(e: &HistoryEntry) -> usize {
    e.text.len() + e.from_name.len() + e.from_uid.len() + e.attachment.as_ref().map_or(0, |a| a.name.len() + 64) + 16
}

/// A queued message and its approximate size, released by the writer.
pub type Outgoing = (ServerMsg, usize);

/// Replies that list many things at once.
fn is_list(msg: &ServerMsg) -> bool {
    matches!(
        msg,
        ServerMsg::BanList(_)
            | ServerMsg::PrivilegeKeys(_)
            | ServerMsg::Invites(_)
            | ServerMsg::GroupMembers { .. }
            | ServerMsg::ChannelGroupMembers { .. }
            | ServerMsg::KnownClients { .. }
            | ServerMsg::ChannelFiles { .. }
            | ServerMsg::VServerList { .. }
    )
}

/// What a message costs of the per-client byte budget.
fn charge(msg: &ServerMsg) -> usize {
    let size = approx_size(msg);
    if is_list(msg) {
        size.min(MAX_LIST_CHARGE)
    } else {
        size
    }
}

fn client_size(c: &ClientInfo) -> usize {
    let opt = |s: &Option<String>| s.as_ref().map_or(0, String::len);
    c.uid.len() + c.nickname.len() + c.status.len() + opt(&c.away) + opt(&c.talk_request) + opt(&c.avatar) + 64
}

/// Rough serialized size.
fn approx_size(msg: &ServerMsg) -> usize {
    match msg {
        ServerMsg::IconData { data, .. } | ServerMsg::AvatarData { data, .. } => data.len() + 96,
        ServerMsg::Profile { about, .. } => about.len() + 64,
        ServerMsg::ChannelDescription { text, .. } => text.len() + 64,
        ServerMsg::Text { text, from_name, attachment, .. } => {
            text.len() + from_name.len() + attachment.as_ref().map_or(0, |a| a.name.len() + 64) + 32
        }
        ServerMsg::BanList(list) => list.iter().map(|b| b.reason.len() + b.nickname.len() + b.banned_by.len() + 160).sum(),
        ServerMsg::ChannelFiles { entries, .. } => {
            entries
                .iter()
                .map(|e| e.name.len() + e.sha256.len() + e.uploader_uid.len() + e.uploader_name.len() + 48)
                .sum::<usize>()
                + 64
        }
        ServerMsg::VServerList { vservers, admins, .. } => (vservers.len() + admins.len()) * 256 + 64,
        ServerMsg::ClientJoined(c) | ServerMsg::ClientUpdated(c) => client_size(c),
        ServerMsg::MessageEdited { text, .. } => text.len() + 32,
        ServerMsg::Kicked { reason } | ServerMsg::KickedFromChannel { reason, .. } => reason.len() + 256,
        ServerMsg::PrivilegeKeys(list) => list.len() * 256 + 16,
        ServerMsg::Invites(list) => list.len() * 256 + 16,
        ServerMsg::GroupMembers { members, .. } => members.len() * 200 + 16,
        ServerMsg::ChannelGroupMembers { members, .. } => members.len() * 200 + 16,
        ServerMsg::KnownClients { entries, .. } => entries.len() * 260 + 16,
        ServerMsg::MyChannelGroups(list) => list.len() * 8 + 16,
        ServerMsg::History { entries, .. } => entries.iter().map(entry_size).sum::<usize>() + 16,
        ServerMsg::ServerUpdated(info) => info.name.len() + info.description.len() + 256,
        ServerMsg::ServerSettings(s) => s.name.len() + s.description.len() + 256,
        ServerMsg::ChannelCreated(c) | ServerMsg::ChannelUpdated(c) => c.name.len() + c.topic.len() + 640,
        _ => 512,
    }
}
/// Control messages a client may send: sustained rate and burst.
const CONTROL_RATE: (f64, f64) = (10.0, 30.0);
const TEXT_RATE: (f64, f64) = (2.0, 6.0);
const CHANNEL_OPS_RATE: (f64, f64) = (0.5, 5.0);
/// Channel password checks (Argon2), charged for right and wrong attempts alike.
const PASSWORD_CHECK_RATE: (f64, f64) = (1.0, 3.0);
/// Messages dropped for rate limiting before the client is disconnected.
const MAX_DROPPED: u32 = 200;

pub struct Session {
    pub info: ClientInfo,
    pub conn: quinn::Connection,
    tx: mpsc::Sender<Outgoing>,
    /// Full rights here and on every other virtual server of the instance.
    instance_admin: bool,
    /// Bytes queued but not yet written; shared with the connection's writer.
    queued: Arc<AtomicUsize>,
    ip: IpAddr,
    /// Voice goes back to the sender only (microphone test).
    echo_test: bool,
    control: Bucket,
    text: Bucket,
    channel_ops: Bucket,
    password_checks: Bucket,
    icon_fetches: Bucket,
    /// New passwords hashed for this client (see `may_hash`).
    hashes: Bucket,
    uploads: Bucket,
    downloads: Bucket,
    dropped: u32,
    last_rate_notice: Option<Instant>,
    /// Profile text, sent on request (`GetProfile`).
    about: String,
    connected_at: Instant,
}

/// Work that must not run while the state is locked. The connection task
/// performs it and reports back (see [`State::finish_join`]).
pub enum Deferred {
    CheckChannelPassword {
        channel: ChannelId,
        hash: PasswordHash,
        password: String,
    },
    /// Send a stored file to the client on a new stream.
    /// `size` bytes from `offset` on.
    SendFile { id: String, path: PathBuf, size: u64, offset: u64 },
}

/// Where an announced upload goes.
pub enum UploadDest {
    Chat(TextTarget),
    Channel {
        channel: ChannelId,
        folder: Option<FileEntryId>,
        sha256: String,
    },
}

/// An upload the client announced and may now send.
pub struct PendingUpload {
    pub client: ClientId,
    pub dest: UploadDest,
    pub name: String,
    pub size: u64,
    created: Instant,
    /// Space set aside once the data is coming (channel files).
    reservation: Option<crate::channel_files::Reservation>,
}

pub struct State {
    pub db: Persisted,
    persister: Persister,
    history: ChatHistory,
    history_bytes: usize,
    history_dirty: bool,
    /// Next id for a chat message (see `new_message_id`).
    next_message_id: MessageId,
    /// Recent messages, for deleting and editing them.
    recent: VecDeque<messages::RecentMessage>,
    /// Limits from the instance admin for this virtual server.
    quota: VServerQuota,
    icons: HashMap<String, Arc<Vec<u8>>>,
    icons_dir: PathBuf,
    /// Profile pictures of the clients online, by SHA-256; not stored.
    avatars: HashMap<String, Arc<Vec<u8>>>,
    sessions: HashMap<ClientId, Session>,
    next_id: ClientId,
    pub failures: FailureLimiter,
    files: FileStore,
    channel_files: crate::channel_files::ChannelFileStore,
    files_config: crate::ChannelFilesConfig,
    uploads: HashMap<u64, PendingUpload>,
    known: KnownClients,
    /// Hash of the new password in the message being handled, computed
    /// before the state was locked.
    new_password: Option<PasswordHash>,
}

type Reply = Result<(), (ErrorCode, String)>;

fn deny(code: ErrorCode, message: impl Into<String>) -> Reply {
    Err((code, message.into()))
}

/// Invisible or direction-changing characters that let a name look like
/// another one (e.g. right-to-left override, zero-width space).
fn is_deceptive(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{061C}' | '\u{115F}' | '\u{1160}' | '\u{180E}'
        | '\u{200B}'..='\u{200F}'
        | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{206F}'
        | '\u{3164}' | '\u{FEFF}' | '\u{FFA0}'
        | '\u{FFF9}'..='\u{FFFB}'
        | '\u{E0000}'..='\u{E007F}')
}

/// Comparison key for names: lookalike characters from any script map to the
/// same key (Unicode TS #39 skeleton), case-insensitively. "Admin", "admin"
/// and "Аdmin" (Cyrillic А) all compare equal.
pub fn name_key(name: &str) -> String {
    let lower = name.to_lowercase();
    unicode_security::skeleton(&lower).collect::<String>().to_lowercase()
}

pub fn clean_name(name: &str, max: usize) -> Option<String> {
    let name = name.trim();
    if name.is_empty()
        || name.chars().count() > max
        || name.chars().any(|c| c.is_control() || is_deceptive(c))
    {
        return None;
    }
    Some(name.to_string())
}

fn valid_topic(topic: &str) -> bool {
    topic.chars().count() <= MAX_TOPIC_LEN
        && !topic.chars().any(|c| (c.is_control() && c != '\n') || is_deceptive(c))
}

fn valid_description(text: &str) -> bool {
    text.chars().count() <= MAX_CHANNEL_DESCRIPTION_LEN
        // U+200D joins emoji such as families and flags.
        && !text.chars().any(|c| (c.is_control() && c != '\n') || (is_deceptive(c) && c != '\u{200D}'))
}

fn valid_style(style: &ChannelStyle) -> bool {
    style.is_valid() && !style.fill.chars().any(|c| c.is_control() || is_deceptive(c))
}

/// A file name safe to show and to suggest when saving: no paths, no
/// control or direction-changing characters, no leading dots.
pub fn clean_file_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = base
        .chars()
        .filter(|&c| !c.is_control() && !is_deceptive(c) && !matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        .take(MAX_FILE_NAME_LEN)
        .collect();
    cleaned.trim().trim_start_matches('.').trim().to_string()
}

fn sanitize_reason(reason: &str) -> String {
    reason
        .chars()
        .filter(|&c| !c.is_control() && !is_deceptive(c))
        .take(MAX_TOPIC_LEN)
        .collect()
}

fn ban_message(ban: &Ban) -> String {
    let until = match ban.expires_at {
        None => "dauerhaft".to_string(),
        Some(t) => {
            let mins = t.saturating_sub(unix_now()).div_ceil(60);
            match mins {
                0..=89 => format!("für {mins} Minuten"),
                90..=2879 => format!("für {} Stunden", mins.div_ceil(60)),
                _ => format!("für {} Tage", mins.div_ceil(1440)),
            }
        }
    };
    if ban.reason.is_empty() {
        format!("Du bist {until} gebannt")
    } else {
        format!("Du bist {until} gebannt: {}", ban.reason)
    }
}

fn valid_password(p: &Option<String>) -> bool {
    p.as_ref().is_none_or(|p| p.chars().count() <= MAX_PASSWORD_LEN)
}

/// Drops a client that can't keep up; its connection task then unregisters it.
fn deliver(s: &Session, msg: ServerMsg) {
    let size = charge(&msg);
    let over_budget = s.queued.load(Ordering::Relaxed) + size > MAX_QUEUED_BYTES;
    if over_budget && is_list(&msg) {
        // Asking for lists faster than the line can carry them is no reason
        // to disconnect, but no reason to pile them up either.
        let message = "Bitte kurz warten, die letzte Liste wird noch übertragen".into();
        return deliver(s, ServerMsg::Error { code: ErrorCode::RateLimited, message });
    }
    if over_budget {
        tracing::warn!(id = s.info.id, "client too slow (queue full), disconnecting");
        s.conn.close(2u32.into(), b"too slow");
        return;
    }
    s.queued.fetch_add(size, Ordering::Relaxed);
    if let Err(e) = s.tx.try_send((msg, size)) {
        s.queued.fetch_sub(size, Ordering::Relaxed);
        if let mpsc::error::TrySendError::Full(_) = e {
            tracing::warn!(id = s.info.id, "client too slow, disconnecting");
            s.conn.close(2u32.into(), b"too slow");
        }
    }
}

/// The new password a message sets, if it needs hashing.
pub fn new_password(msg: &ClientMsg) -> Option<&str> {
    let password = match msg {
        ClientMsg::CreateChannel { password: Some(p), .. } | ClientMsg::EditChannel { password: Some(Some(p)), .. } => p,
        ClientMsg::SetServerSettings(ServerSettingsUpdate { password: PasswordChange::Set(p), .. }) => p,
        _ => return None,
    };
    (!password.is_empty() && password.chars().count() <= MAX_PASSWORD_LEN).then_some(password)
}

impl State {
    /// `db.settings` must be set (the server fills it in on first start).
    pub fn new(
        db: Persisted,
        persister: Persister,
        icons_dir: PathBuf,
        icons: HashMap<String, Arc<Vec<u8>>>,
    ) -> Self {
        assert!(db.settings.is_some(), "server settings missing");
        Self {
            db,
            persister,
            history: ChatHistory::default(),
            history_bytes: 0,
            history_dirty: false,
            next_message_id: 0,
            recent: VecDeque::new(),
            quota: VServerQuota::default(),
            icons,
            icons_dir,
            avatars: HashMap::new(),
            sessions: HashMap::new(),
            next_id: 1,
            failures: FailureLimiter::new(),
            files: FileStore::default(),
            channel_files: Default::default(),
            files_config: Default::default(),
            uploads: HashMap::new(),
            known: KnownClients::default(),
            new_password: None,
        }
    }

    pub fn set_files(&mut self, files: FileStore) {
        self.files = files;
        self.shrink_files();
    }

    fn shrink_files(&mut self) {
        let evicted = self.files.shrink(self.quota.file_storage_bytes);
        if !evicted.is_empty() {
            evicted.into_iter().for_each(|p| self.persister.remove_file(p));
            self.persister.save_chat_files(self.files.list());
        }
    }

    fn start_upload(&mut self, id: ClientId, target: TextTarget, name: String, size: u64) -> Reply {
        self.require(id, Permissions::UPLOAD_FILES)?;
        self.require(id, Permissions::SEND_TEXT)?;
        self.rate(id, |s| &mut s.uploads)?;
        let limit = self.quota.max_upload_bytes.min(self.quota.file_storage_bytes);
        if size == 0 || size > limit {
            let mib = limit as f64 / (1024.0 * 1024.0);
            return deny(ErrorCode::LimitReached, format!("Dateien dürfen höchstens {mib:.1} MiB groß sein"));
        }
        self.may_post(id, target)?;
        let name = clean_file_name(&name);
        if name.is_empty() {
            return deny(ErrorCode::InvalidRequest, "Ungültiger Dateiname");
        }
        // One announced upload per client; a new one replaces the old.
        let now = Instant::now();
        self.uploads
            .retain(|_, u| u.client != id && now.duration_since(u.created) < UPLOAD_START_TIMEOUT);
        let token = rand::random::<u64>();
        self.uploads.insert(
            token,
            PendingUpload {
                client: id,
                dest: UploadDest::Chat(target),
                name,
                size,
                created: now,
                reservation: None,
            },
        );
        self.send_to(id, ServerMsg::UploadReady { upload: token });
        Ok(())
    }

    /// The announced upload for this token, if it belongs to `id` and is recent.
    pub fn claim_upload(&mut self, id: ClientId, token: u64) -> Option<(PendingUpload, PathBuf)> {
        if self.uploads.get(&token)?.client != id {
            return None;
        }
        let mut upload = self.uploads.remove(&token)?;
        if upload.created.elapsed() >= UPLOAD_START_TIMEOUT {
            return None;
        }
        if let UploadDest::Channel { channel, .. } = upload.dest {
            match self.reserve_channel_space(id, channel, upload.size) {
                Ok(r) => upload.reservation = Some(r),
                Err((code, message)) => {
                    self.send_to(id, ServerMsg::Error { code, message });
                    return None;
                }
            }
        }
        let temp = match upload.dest {
            UploadDest::Chat(_) => self.files.temp_path(),
            UploadDest::Channel { .. } => self.channel_files.temp_path(),
        };
        Some((upload, temp))
    }

    /// Where a finished upload goes.
    pub fn file_path(&self, file_id: &str) -> PathBuf {
        self.files.path(file_id)
    }

    /// Stores a received file (already at `file_path(file_id)`) and posts it
    /// to the chat. False if the sender is gone or lost the right meanwhile;
    /// the caller then deletes the file.
    pub fn finish_upload(&mut self, id: ClientId, upload: PendingUpload, file_id: String, image: bool) -> bool {
        let UploadDest::Chat(target) = upload.dest else {
            return false;
        };
        let allowed = self.sessions.contains_key(&id)
            && self.permissions(id).contains(Permissions::UPLOAD_FILES.union(Permissions::SEND_TEXT));
        if !allowed {
            return false;
        }
        // Checked before storing: a file nobody gets to see must not take up
        // space or push out others' files.
        if let Err((code, message)) = self.may_post(id, target) {
            self.send_to(id, ServerMsg::Error { code, message });
            return false;
        }
        let file = StoredFile {
            id: file_id,
            name: upload.name,
            size: upload.size,
            image,
            uploaded_at: unix_now(),
        };
        let attachment = file.attachment();
        let evicted = self.files.insert(file, self.quota.file_storage_bytes);
        evicted.into_iter().for_each(|p| self.persister.remove_file(p));
        self.persister.save_chat_files(self.files.list());
        if let Err((code, message)) = self.post(id, target, String::new(), Some(attachment)) {
            self.send_to(id, ServerMsg::Error { code, message });
        }
        true
    }

    fn download(&mut self, id: ClientId, file: &str) -> Result<Deferred, (ErrorCode, String)> {
        self.rate(id, |s| &mut s.downloads)?;
        let Some(f) = self.files.get(file) else {
            return Err((ErrorCode::NotFound, "Die Datei ist nicht mehr verfügbar".into()));
        };
        Ok(Deferred::SendFile {
            id: f.id.clone(),
            path: self.files.path(&f.id),
            size: f.size,
            offset: 0,
        })
    }

    pub fn set_history(&mut self, history: ChatHistory) {
        // Channels deleted while the history wasn't saved yet: drop their part.
        let mut history = history;
        history.channels.retain(|id, _| self.db.channels.contains_key(id));
        self.history_bytes = history
            .server
            .iter()
            .chain(history.channels.values().flatten())
            .map(entry_size)
            .sum();
        self.history = history;
        self.trim_history();
        self.number_history();
    }

    /// The history to write, if it changed since last time.
    pub fn take_history_snapshot(&mut self) -> Option<ChatHistory> {
        if !self.history_dirty {
            return None;
        }
        self.history_dirty = false;
        Some(self.history.clone())
    }

    fn record_history(&mut self, channel: Option<ChannelId>, entry: HistoryEntry) {
        if !self.settings().chat_history {
            return;
        }
        self.history_bytes += entry_size(&entry);
        let queue = match channel {
            None => &mut self.history.server,
            Some(id) => self.history.channels.entry(id).or_default(),
        };
        queue.push_back(entry);
        if queue.len() > MAX_HISTORY_PER_TARGET {
            if let Some(old) = queue.pop_front() {
                self.history_bytes -= entry_size(&old);
            }
        }
        self.trim_history();
        self.history_dirty = true;
    }

    /// Evicts the oldest messages across all targets beyond the byte cap.
    fn trim_history(&mut self) {
        while self.history_bytes > MAX_HISTORY_BYTES {
            let oldest = std::iter::once((None, self.history.server.front()))
                .chain(self.history.channels.iter().map(|(id, q)| (Some(*id), q.front())))
                .filter_map(|(k, e)| e.map(|e| (k, e.time_ms)))
                .min_by_key(|(_, t)| *t)
                .map(|(k, _)| k);
            let Some(key) = oldest else { break };
            let queue = match key {
                None => &mut self.history.server,
                Some(id) => self.history.channels.get_mut(&id).expect("found above"),
            };
            if let Some(old) = queue.pop_front() {
                self.history_bytes -= entry_size(&old);
            }
        }
        self.history.channels.retain(|_, q| !q.is_empty());
    }

    /// Sends the newest messages of the server chat (`None`) or a channel.
    fn send_history(&self, id: ClientId, channel: Option<ChannelId>) {
        let queue = match channel {
            None => Some(&self.history.server),
            Some(c) => self.history.channels.get(&c),
        };
        let mut entries = Vec::new();
        let mut bytes = 0;
        for e in queue.into_iter().flatten().rev().take(HISTORY_SEND_COUNT) {
            bytes += entry_size(e);
            if bytes > HISTORY_SEND_BYTES {
                break;
            }
            entries.push(e.clone());
        }
        entries.reverse();
        self.send_to(id, ServerMsg::History { channel, entries });
    }

    fn clear_history(&mut self) {
        self.history = ChatHistory::default();
        self.history_bytes = 0;
        self.history_dirty = true;
    }

    pub fn server_info(&self) -> ServerInfo {
        self.settings().info(self.channel_files_enabled())
    }

    fn settings_view(&self) -> ServerSettings {
        self.settings()
            .admin_view(self.db.default_channel, self.quota, !self.files_config.enabled)
    }

    pub fn channel_files_used(&self) -> u64 {
        self.channel_files.used
    }

    pub fn set_channel_files(&mut self, store: crate::channel_files::ChannelFileStore, config: crate::ChannelFilesConfig) {
        self.channel_files = store;
        self.files_config = config;
    }

    pub fn settings(&self) -> &StoredSettings {
        self.db.settings.as_ref().expect("checked in State::new")
    }

    /// True if `uid` came in through an invite since the last password change.
    pub fn is_admitted(&self, uid: &str) -> bool {
        self.db.admitted.contains(uid)
    }

    /// Uses up one use of an invite and admits `uid` for good. False if the
    /// invite is unknown, expired or used up.
    pub fn redeem_invite(&mut self, token: &str, uid: &str) -> bool {
        self.prune_invites();
        let matches = |i: &&mut Invite| bool::from(subtle::ConstantTimeEq::ct_eq(i.token.as_bytes(), token.as_bytes()));
        let Some(invite) = self.db.invites.iter_mut().find(matches) else {
            return false;
        };
        invite.uses += 1;
        self.prune_invites();
        if self.db.admitted.len() < MAX_ADMITTED {
            self.db.admitted.insert(uid.to_string());
        }
        self.save();
        true
    }

    fn prune_invites(&mut self) {
        let now = unix_now();
        self.db.invites.retain(|i| !i.expired(now));
    }

    fn send_invites(&mut self, id: ClientId) {
        self.prune_invites();
        let list = self
            .db
            .invites
            .iter()
            .map(|i| InviteInfo {
                token: i.token.clone(),
                description: i.description.clone(),
                created_by: i.created_by.clone(),
                created_at: i.created_at,
                expires_at: i.expires_at,
                max_uses: i.max_uses,
                uses: i.uses,
            })
            .collect();
        self.send_to(id, ServerMsg::Invites(list));
    }

    fn create_invite(
        &mut self,
        id: ClientId,
        description: String,
        lifetime_secs: Option<u64>,
        max_uses: Option<u32>,
    ) -> Reply {
        self.require(id, Permissions::CREATE_INVITES)?;
        self.rate(id, |s| &mut s.channel_ops)?;
        let lifetime_ok = lifetime_secs.is_none_or(|s| (1..=MAX_INVITE_LIFETIME_SECS).contains(&s));
        let uses_ok = max_uses.is_none_or(|m| (1..=MAX_INVITE_USES).contains(&m));
        if !lifetime_ok || !uses_ok {
            return deny(ErrorCode::InvalidRequest, "Ein Wert liegt außerhalb des erlaubten Bereichs");
        }
        self.prune_invites();
        if self.db.invites.len() >= MAX_INVITES {
            return deny(ErrorCode::LimitReached, "Maximale Anzahl an Einladungen erreicht");
        }
        let now = unix_now();
        let token = hex::encode(rand::random::<[u8; 16]>());
        self.db.invites.push(Invite {
            token: token.clone(),
            description: sanitize_reason(&description).chars().take(MAX_KEY_DESCRIPTION_LEN).collect(),
            created_by: self.sessions[&id].info.nickname.clone(),
            created_at: now,
            expires_at: lifetime_secs.map(|s| now + s),
            max_uses,
            uses: 0,
        });
        self.save();
        self.send_to(id, ServerMsg::InviteCreated { token });
        self.send_invites(id);
        Ok(())
    }

    /// Replaces an old SHA-256 server password with its Argon2 hash, unless
    /// an admin changed the password meanwhile.
    pub fn upgrade_salted_password(&mut self, hash: PasswordHash) {
        let settings = self.db.settings.as_mut().expect("checked in State::new");
        if matches!(settings.password, Some(ServerPassword::Salted { .. })) {
            settings.password = Some(ServerPassword::Argon2(hash));
            self.save();
        }
    }

    /// Queues a snapshot for the background writer; no disk I/O under the lock.
    fn save(&self) {
        self.persister.save(&self.db);
    }

    fn broadcast(&self, msg: &ServerMsg) {
        for s in self.sessions.values() {
            deliver(s, msg.clone());
        }
    }

    fn send_to(&self, id: ClientId, msg: ServerMsg) {
        if let Some(s) = self.sessions.get(&id) {
            deliver(s, msg);
        }
    }

    pub fn permissions(&self, id: ClientId) -> Permissions {
        match self.sessions.get(&id) {
            Some(s) if s.instance_admin => Permissions::ALL,
            Some(s) => self.db.group_permissions(s.info.group),
            None => Permissions::NONE,
        }
    }

    pub fn is_instance_admin(&self, id: ClientId) -> bool {
        self.sessions.get(&id).is_some_and(|s| s.instance_admin)
    }

    pub fn set_instance_admin(&mut self, id: ClientId) {
        if let Some(s) = self.sessions.get_mut(&id) {
            s.instance_admin = true;
        }
    }

    /// Takes instance rights from every session of that identity on this server.
    pub fn revoke_instance_admin(&mut self, uid: &str) {
        let ids: Vec<ClientId> = self
            .sessions
            .values_mut()
            .filter(|s| s.info.uid == uid && s.instance_admin)
            .map(|s| {
                s.instance_admin = false;
                s.info.id
            })
            .collect();
        for id in ids {
            self.send_to(id, ServerMsg::InstanceAdmin(false));
        }
    }

    /// Applies the instance's limits, lowering channels above the codec quality cap.
    pub fn set_quota(&mut self, quota: VServerQuota) {
        let files_before = self.channel_files_enabled();
        self.quota = quota;
        if self.channel_files_enabled() != files_before {
            self.broadcast(&ServerMsg::ServerUpdated(self.server_info()));
        }
        let mut changed = Vec::new();
        for ch in self.db.channels.values_mut() {
            if ch.codec.quality > quota.max_codec_quality {
                ch.codec.quality = quota.max_codec_quality;
                changed.push(ch.info());
            }
        }
        if !changed.is_empty() {
            self.save();
            for info in changed {
                self.broadcast(&ServerMsg::ChannelUpdated(info));
            }
        }
        self.shrink_files();
    }

    pub fn online(&self) -> usize {
        self.sessions.len()
    }

    pub fn session_ip(&self, id: ClientId) -> Option<IpAddr> {
        self.sessions.get(&id).map(|s| s.ip)
    }

    pub fn reply(&self, id: ClientId, msg: ServerMsg) {
        self.send_to(id, msg);
    }

    /// Rate limit for instance administration (shares the channel-ops budget).
    pub fn rate_admin(&mut self, id: ClientId) -> Result<(), (ErrorCode, String)> {
        if !self.sessions.contains_key(&id) {
            return deny(ErrorCode::NotFound, "Sitzung beendet");
        }
        self.rate(id, |s| &mut s.channel_ops)
    }

    /// Disconnects everyone, e.g. when the virtual server is disabled.
    pub fn close_all(&mut self, reason: &str) {
        let ids: Vec<ClientId> = self.sessions.keys().copied().collect();
        for id in ids {
            self.remove_client(id, reason.to_string(), LeaveReason::Kicked);
        }
    }

    /// A one-time key for this server's Admin group (instance administration).
    pub fn create_admin_key(&mut self, created_by: &str) -> String {
        let key = hex::encode(rand::random::<[u8; 20]>());
        self.db.privilege_keys.push(PrivilegeKey {
            key: key.clone(),
            group: GROUP_ADMIN,
            description: "VServer-Admin".into(),
            created_by: created_by.into(),
            created_at: unix_now(),
        });
        self.save();
        key
    }

    pub fn nickname(&self, id: ClientId) -> String {
        self.sessions.get(&id).map(|s| s.info.nickname.clone()).unwrap_or_default()
    }

    /// Effective client limit: the server setting, capped by the quota.
    fn max_clients(&self) -> usize {
        self.settings().max_clients.min(self.quota.max_clients)
    }

    fn require(&self, id: ClientId, perm: Permissions) -> Reply {
        if self.permissions(id).contains(perm) {
            Ok(())
        } else {
            deny(ErrorCode::PermissionDenied, "Dafür fehlen dir die Rechte")
        }
    }

    /// The actor may only act on clients of strictly lower rank: fewer
    /// permissions than their own. Equals (two moderators) can't act on each other.
    fn require_rank(&self, actor: ClientId, target: ClientId) -> Reply {
        // Instance admins outrank everyone else, but not each other.
        match (self.is_instance_admin(actor), self.is_instance_admin(target)) {
            (true, false) => return Ok(()),
            (_, true) => return deny(ErrorCode::PermissionDenied, "Ziel ist Instanz-Admin"),
            (false, false) => {}
        }
        let (a, t) = (self.permissions(actor), self.permissions(target));
        if t.is_subset_of(a) && t != a {
            Ok(())
        } else {
            deny(ErrorCode::PermissionDenied, "Ziel hat denselben oder einen höheren Rang")
        }
    }

    /// Takes a token from one of the session's buckets.
    fn rate(&mut self, id: ClientId, pick: fn(&mut Session) -> &mut Bucket) -> Reply {
        let s = self.sessions.get_mut(&id).expect("dispatch checks the session exists");
        if pick(s).take() {
            Ok(())
        } else {
            deny(ErrorCode::RateLimited, "Zu viele Anfragen, bitte kurz warten")
        }
    }

    fn ip_of(&self, id: ClientId) -> IpAddr {
        self.sessions[&id].ip
    }

    /// Guards password and privilege-key checks against guessing.
    /// Whether the actor may hand out (create, assign, key) a group with these
    /// permissions: only groups strictly below themselves, so nobody can mint
    /// peers they couldn't remove again. Only a full admin may create equals
    /// (co-admins).
    fn may_grant(&self, id: ClientId, group_perms: Permissions) -> bool {
        let mine = self.permissions(id);
        group_perms.is_subset_of(mine) && (group_perms != mine || mine == Permissions::ALL)
    }

    fn require_attempt_allowed(&mut self, id: ClientId) -> Reply {
        let ip = self.ip_of(id);
        if self.failures.allowed(ip) {
            Ok(())
        } else {
            deny(ErrorCode::RateLimited, "Zu viele Fehlversuche, bitte später erneut versuchen")
        }
    }

    fn unique_nickname(&self, wanted: &str) -> String {
        let taken = |n: &str| {
            let key = name_key(n);
            self.sessions.values().any(|s| name_key(&s.info.nickname) == key)
        };
        if !taken(wanted) {
            return wanted.to_string();
        }
        (1..)
            .map(|i| format!("{wanted}{i}"))
            .find(|n| !taken(n))
            .expect("infinite iterator")
    }

    pub fn register(
        &mut self,
        uid: String,
        nickname: &str,
        ip: IpAddr,
        conn: quinn::Connection,
        tx: mpsc::Sender<Outgoing>,
        queued: Arc<AtomicUsize>,
        instance_admin: bool,
    ) -> Result<(ClientId, Welcome), (ErrorCode, String)> {
        // Server admins always get in, so a full or misconfigured server can
        // still be fixed from the client.
        let is_server_admin = self
            .db
            .users
            .get(&uid)
            .is_some_and(|u| self.db.group_permissions(u.group).contains(Permissions::EDIT_SERVER));
        // Server admins may exceed their own setting, but never the instance's
        // quota (they could otherwise promote helpers to get around it).
        let limit = if is_server_admin { self.quota.max_clients } else { self.max_clients() };
        if self.sessions.len() >= limit && !instance_admin {
            return Err((ErrorCode::ServerFull, "Der Server ist voll".into()));
        }
        let Some(nickname) = clean_name(nickname, MAX_NICKNAME_LEN) else {
            return Err((ErrorCode::InvalidRequest, "Ungültiger Nickname".into()));
        };
        let nickname = self.unique_nickname(&nickname);
        let group = match self.db.users.get_mut(&uid) {
            Some(user) => {
                if user.last_nickname != nickname {
                    user.last_nickname = nickname.clone();
                    let group = user.group;
                    self.save();
                    group
                } else {
                    user.group
                }
            }
            None => self.db.default_group,
        };

        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let channel_group = self.channel_group_of(&uid, self.db.default_channel);
        let my_channel_groups = self.my_channel_groups(&uid);
        self.record_visit(&uid, &nickname, ip, true);
        let info = ClientInfo {
            channel_group,
            id,
            uid,
            nickname,
            channel: self.db.default_channel,
            group,
            muted: false,
            deafened: false,
            away: None,
            talker: false,
            talk_request: None,
            status: String::new(),
            avatar: None,
        };
        self.broadcast(&ServerMsg::ClientJoined(info.clone()));
        self.sessions.insert(
            id,
            Session {
                info,
                conn,
                tx,
                instance_admin,
                queued,
                ip,
                echo_test: false,
                control: Bucket::new(CONTROL_RATE.0, CONTROL_RATE.1),
                text: Bucket::new(TEXT_RATE.0, TEXT_RATE.1),
                channel_ops: Bucket::new(CHANNEL_OPS_RATE.0, CHANNEL_OPS_RATE.1),
                password_checks: Bucket::new(PASSWORD_CHECK_RATE.0, PASSWORD_CHECK_RATE.1),
                icon_fetches: Bucket::new(ICON_FETCH_RATE.0, ICON_FETCH_RATE.1),
                hashes: Bucket::new(CHANNEL_OPS_RATE.0, CHANNEL_OPS_RATE.1),
                uploads: Bucket::new(UPLOAD_RATE.0, UPLOAD_RATE.1),
                downloads: Bucket::new(DOWNLOAD_RATE.0, DOWNLOAD_RATE.1),
                dropped: 0,
                last_rate_notice: None,
                about: String::new(),
                connected_at: Instant::now(),
            },
        );

        // Queued behind the Welcome, which the writer sends first.
        let start_channel = self.db.default_channel;
        self.send_history(id, None);
        self.send_history(id, Some(start_channel));

        let welcome = Welcome {
            your_id: id,
            server: self.server_info(),
            instance_admin,
            default_channel: self.db.default_channel,
            channels: self.db.channels.values().map(StoredChannel::info).collect(),
            clients: self.sessions.values().map(|s| s.info.clone()).collect(),
            groups: self.db.groups.values().cloned().collect(),
            server_version: env!("CARGO_PKG_VERSION").to_string(),
            channel_groups: self.db.channel_groups.values().cloned().collect(),
            default_channel_group: self.db.default_channel_group,
            my_channel_groups,
            server_protocol: PROTOCOL_VERSION,
            capabilities: Capabilities::ALL,
        };
        Ok((id, welcome))
    }

    /// Removes a session. Safe to call twice (kick, then connection teardown).
    pub fn unregister(&mut self, id: ClientId, reason: LeaveReason) {
        self.uploads.retain(|_, u| u.client != id);
        if let Some(s) = self.sessions.get(&id) {
            let (uid, nickname, ip) = (s.info.uid.clone(), s.info.nickname.clone(), s.ip);
            self.record_visit(&uid, &nickname, ip, false);
        }
        if self.sessions.remove(&id).is_some() {
            self.broadcast(&ServerMsg::ClientLeft { id, reason });
        }
        self.collect_avatars();
        self.collect_temporary_channels();
    }

    /// Drops pictures no online client uses any more.
    fn collect_avatars(&mut self) {
        let used: std::collections::HashSet<&String> =
            self.sessions.values().filter_map(|s| s.info.avatar.as_ref()).collect();
        self.avatars.retain(|id, _| used.contains(id));
    }

    /// Full rights: channel restrictions and talk power don't apply.
    fn unrestricted(&self, id: ClientId) -> bool {
        self.permissions(id) == Permissions::ALL
    }

    fn group_of(&self, id: ClientId) -> GroupId {
        self.sessions.get(&id).map_or(self.db.default_group, |s| s.info.group)
    }

    fn talk_power(&self, id: ClientId) -> u32 {
        if self.unrestricted(id) {
            return MAX_TALK_POWER;
        }
        let server = self.db.groups.get(&self.group_of(id)).map_or(0, |g| g.talk_power);
        server.max(self.channel_talk_power(id))
    }

    /// May speak where they are: the TALK permission, and enough talk power
    /// for the channel or a moderator's permission.
    fn can_talk(&self, id: ClientId) -> bool {
        let Some(s) = self.sessions.get(&id) else {
            return false;
        };
        if !self.permissions(id).contains(Permissions::TALK) {
            return false;
        }
        let needed = self.db.channels.get(&s.info.channel).map_or(0, |c| c.needed_talk_power);
        if needed == SILENT_CHANNEL {
            return false; // nobody talks here, whatever their rights
        }
        s.info.talker || self.talk_power(id) >= needed
    }

    /// Group ids in an access list that exist; `None` stays "everyone".
    fn clean_access(&self, access: ChannelAccess) -> Result<ChannelAccess, (ErrorCode, String)> {
        if !access.is_valid() {
            return Err((ErrorCode::InvalidRequest, "Zu viele Gruppen in den Kanalrechten".into()));
        }
        let keep = |list: Option<Vec<GroupId>>| {
            list.map(|mut groups| {
                groups.retain(|g| self.db.groups.contains_key(g));
                groups.sort_unstable();
                groups.dedup();
                groups
            })
        };
        Ok(ChannelAccess {
            join: keep(access.join),
            text: keep(access.text),
            subchannels: keep(access.subchannels),
        })
    }

    fn set_profile(&mut self, id: ClientId, status: String, about: String, avatar: Option<Vec<u8>>) -> Reply {
        self.rate(id, |s| &mut s.channel_ops)?;
        let status: String = sanitize_reason(&status).chars().take(MAX_STATUS_LEN).collect();
        let about: String = about
            .chars()
            .filter(|&c| (!c.is_control() || c == '\n') && !is_deceptive(c))
            .take(MAX_ABOUT_LEN)
            .collect();
        let avatar = match avatar {
            Some(data) => {
                if let Err(e) = validate_avatar(&data) {
                    return deny(ErrorCode::InvalidRequest, e);
                }
                use sha2::{Digest, Sha256};
                let hash = hex::encode(Sha256::digest(&data));
                self.avatars.entry(hash.clone()).or_insert_with(|| Arc::new(data));
                Some(hash)
            }
            None => None,
        };
        if let Some(s) = self.sessions.get_mut(&id) {
            s.about = about.trim().to_string();
        }
        self.update_client(id, |c| {
            c.status = status.trim().to_string();
            c.avatar = avatar;
        });
        self.collect_avatars();
        Ok(())
    }

    /// Charges one control message to the client's budget; floods are
    /// dropped and persistent flooders disconnected. Every message from a
    /// client passes here first, including instance requests.
    pub fn admit(&mut self, id: ClientId) -> bool {
        // A kicked client's connection may still deliver queued messages.
        let Some(session) = self.sessions.get_mut(&id) else {
            return false;
        };
        if session.control.take() {
            return true;
        }
        session.dropped += 1;
        if session.dropped > MAX_DROPPED {
            tracing::warn!(id, "client flooding, disconnecting");
            session.conn.close(3u32.into(), b"flooding");
            return false;
        }
        // Tell the client, but at most once per second.
        let notify = session
            .last_rate_notice
            .is_none_or(|t| t.elapsed() >= Duration::from_secs(1));
        if notify {
            session.last_rate_notice = Some(Instant::now());
            self.send_to(
                id,
                ServerMsg::Error {
                    code: ErrorCode::RateLimited,
                    message: "Zu viele Anfragen, bitte kurz warten".into(),
                },
            );
        }
        false
    }

    /// Whether to hash a new password for this client now; charged up front.
    pub fn may_hash(&mut self, id: ClientId) -> bool {
        self.sessions
            .get_mut(&id)
            .is_some_and(|s| s.control.has_token() && s.hashes.take())
    }

    /// The hash of the new password in the current message.
    fn take_new_password(&mut self) -> Result<PasswordHash, (ErrorCode, String)> {
        self.new_password
            .take()
            .ok_or((ErrorCode::RateLimited, "Zu viele Anfragen, bitte kurz warten".into()))
    }

    /// `new_password`: hash of the password in `msg`, if it sets one (see
    /// [`new_password`]). Hashing is slow, so it happens before locking.
    pub fn handle(&mut self, id: ClientId, msg: ClientMsg, new_password: Option<PasswordHash>) -> Option<Deferred> {
        self.new_password = new_password;
        let deferred = self.handle_admitted(id, msg);
        self.new_password = None;
        deferred
    }

    fn handle_admitted(&mut self, id: ClientId, msg: ClientMsg) -> Option<Deferred> {
        if !self.admit(id) {
            return None;
        }
        let result = match msg {
            ClientMsg::JoinChannel { channel, password } => match self.prepare_join(id, channel, password) {
                Ok(deferred) => return deferred,
                Err(e) => Err(e),
            },
            ClientMsg::Download { id: file } => match self.download(id, &file) {
                Ok(deferred) => return Some(deferred),
                Err(e) => Err(e),
            },
            ClientMsg::DownloadChannelFile { channel, id: entry, offset } => {
                match self.download_channel_file(id, channel, entry, offset) {
                    Ok(deferred) => return Some(deferred),
                    Err(e) => Err(e),
                }
            }
            msg => self.dispatch(id, msg),
        };
        if let Err((code, message)) = result {
            self.send_to(id, ServerMsg::Error { code, message });
        }
        None
    }

    fn dispatch(&mut self, id: ClientId, msg: ClientMsg) -> Reply {
        match msg {
            ClientMsg::Hello { .. } | ClientMsg::Auth { .. } => {
                deny(ErrorCode::InvalidRequest, "Bereits angemeldet")
            }
            ClientMsg::Ping { nonce } => {
                self.send_to(id, ServerMsg::Pong { nonce });
                Ok(())
            }
            ClientMsg::JoinChannel { .. } | ClientMsg::Download { .. } | ClientMsg::DownloadChannelFile { .. } => {
                unreachable!("handled in handle()")
            }
            ClientMsg::StartUpload { target, name, size } => self.start_upload(id, target, name, size),
            ClientMsg::ListChannelFiles { channel } => self.list_channel_files(id, channel),
            ClientMsg::CreateFileFolder { channel, parent, name } => self.create_file_folder(id, channel, parent, name),
            ClientMsg::RenameChannelFile { channel, id: entry, name } => {
                self.rename_channel_file(id, channel, entry, name)
            }
            ClientMsg::DeleteChannelFile { channel, id: entry } => self.delete_channel_file(id, channel, entry),
            ClientMsg::StartChannelUpload {
                channel,
                folder,
                name,
                size,
                sha256,
            } => self.start_channel_upload(id, channel, folder, name, size, sha256),
            // Routed to the instance by the connection task before reaching here.
            ClientMsg::UseInstanceKey { .. }
            | ClientMsg::ListVServers
            | ClientMsg::CreateVServer { .. }
            | ClientMsg::UpdateVServer { .. }
            | ClientMsg::DeleteVServer { .. }
            | ClientMsg::CreateVServerAdminKey { .. }
            | ClientMsg::SetInstanceSettings(_)
            | ClientMsg::CreateInstanceKey
            | ClientMsg::RemoveInstanceAdmin { .. } => deny(ErrorCode::InvalidRequest, "Nicht unterstützt"),
            ClientMsg::SendText { target, text } => self.send_text(id, target, text),
            ClientMsg::DeleteMessage { id: msg } => self.delete_message(id, msg),
            ClientMsg::EditMessage { id: msg, text } => self.edit_message(id, msg, text),
            ClientMsg::CreateChannel {
                parent,
                name,
                topic,
                password,
                codec,
                icon,
                needed_talk_power,
                access,
                lifetime,
                style,
            } => self.create_channel(
                id, parent, name, topic, password, codec, icon, needed_talk_power, access, lifetime, style,
            ),
            ClientMsg::EditChannel {
                channel,
                name,
                topic,
                password,
                codec,
                icon,
                needed_talk_power,
                access,
                lifetime,
                style,
            } => self.edit_channel(
                id, channel, name, topic, password, codec, icon, needed_talk_power, access, lifetime, style,
            ),
            ClientMsg::GetChannelDescription { channel } => {
                self.rate(id, |s| &mut s.icon_fetches)?;
                let Some(ch) = self.db.channels.get(&channel) else {
                    return deny(ErrorCode::NotFound, "Kanal existiert nicht");
                };
                let (mark, text) = (ch.info().description, ch.description.clone());
                self.send_to(id, ServerMsg::ChannelDescription { channel, mark, text });
                Ok(())
            }
            ClientMsg::SetChannelDescription { channel, text } => self.set_channel_description(id, channel, text),
            ClientMsg::DeleteChannel { channel } => self.delete_channel(id, channel),
            ClientMsg::MoveChannel { channel, parent, after } => self.move_channel(id, channel, parent, after),
            ClientMsg::MoveClient { client, channel } => {
                // Rights where they are now (e.g. a channel admin of that channel).
                let Some(from) = self.sessions.get(&client).map(|s| s.info.channel) else {
                    return deny(ErrorCode::NotFound, "Client existiert nicht");
                };
                self.require_in(id, from, Permissions::MOVE_CLIENTS)?;
                // And where they go: a channel admin can't use moving to get
                // people (or themselves) past passwords elsewhere.
                if channel != self.db.default_channel {
                    self.require_in(id, channel, Permissions::MOVE_CLIENTS)?;
                }
                if client != id {
                    self.require_rank_in(id, client, from)?;
                }
                self.move_client(client, channel)
            }
            ClientMsg::KickFromChannel { client, reason } => self.kick_from_channel(id, client, reason),
            ClientMsg::CreateChannelGroup {
                name,
                permissions,
                talk_power,
                icon,
            } => self.create_channel_group(id, name, permissions, talk_power, icon),
            ClientMsg::EditChannelGroup {
                group,
                name,
                permissions,
                talk_power,
                icon,
            } => self.edit_channel_group(id, group, name, permissions, talk_power, icon),
            ClientMsg::DeleteChannelGroup { group } => self.delete_channel_group(id, group),
            ClientMsg::SetChannelGroup { channel, uid, group } => self.set_channel_group(id, channel, &uid, group),
            ClientMsg::ListKnownClients { query, offset } => self.send_known_clients(id, &query, offset),
            ClientMsg::ListChannelGroupMembers { channel } => {
                self.rate(id, |s| &mut s.icon_fetches)?;
                self.send_channel_members(id, channel)
            }
            ClientMsg::KickClient { client, reason } => self.kick(id, client, reason),
            ClientMsg::BanClient {
                client,
                reason,
                duration_secs,
                ban_ip,
            } => self.ban(id, client, reason, duration_secs, ban_ip),
            ClientMsg::ListBans => {
                self.require(id, Permissions::BAN_CLIENTS)?;
                self.send_ban_list(id);
                Ok(())
            }
            ClientMsg::Unban { ban } => self.unban(id, ban),
            ClientMsg::GetServerSettings => {
                self.require(id, Permissions::EDIT_SERVER)?;
                let view = self.settings_view();
                self.send_to(id, ServerMsg::ServerSettings(view));
                Ok(())
            }
            ClientMsg::SetServerSettings(update) => self.set_server_settings(id, update),
            ClientMsg::UploadIcon { data } => self.upload_icon(id, data),
            ClientMsg::CreateGroup {
                name,
                permissions,
                talk_power,
                icon,
            } => self.create_group(id, name, permissions, talk_power, icon),
            ClientMsg::EditGroup {
                group,
                name,
                permissions,
                talk_power,
                icon,
            } => self.edit_group(id, group, name, permissions, talk_power, icon),
            ClientMsg::DeleteGroup { group } => self.delete_group(id, group),
            ClientMsg::CreatePrivilegeKey { group, description } => self.create_key(id, group, description),
            ClientMsg::ListPrivilegeKeys => {
                self.require(id, Permissions::ASSIGN_GROUPS)?;
                self.send_keys(id);
                Ok(())
            }
            ClientMsg::DeletePrivilegeKey { key } => self.delete_key(id, &key),
            ClientMsg::CreateInvite {
                description,
                lifetime_secs,
                max_uses,
            } => self.create_invite(id, description, lifetime_secs, max_uses),
            ClientMsg::ListInvites => {
                self.require(id, Permissions::CREATE_INVITES)?;
                self.send_invites(id);
                Ok(())
            }
            ClientMsg::DeleteInvite { token } => {
                self.require(id, Permissions::CREATE_INVITES)?;
                self.rate(id, |s| &mut s.channel_ops)?;
                let before = self.db.invites.len();
                self.db.invites.retain(|i| i.token != token);
                if self.db.invites.len() == before {
                    return deny(ErrorCode::NotFound, "Einladung existiert nicht");
                }
                self.save();
                self.send_invites(id);
                Ok(())
            }
            ClientMsg::RequestTalk { message } => {
                self.rate(id, |s| &mut s.text)?;
                let message: Option<String> =
                    message.map(|m| sanitize_reason(&m).chars().take(MAX_TALK_REQUEST_LEN).collect());
                if message.is_some() && self.can_talk(id) {
                    return deny(ErrorCode::InvalidRequest, "Du darfst hier schon sprechen");
                }
                let channel = self.sessions[&id].info.channel;
                let silent = self.db.channels.get(&channel).is_some_and(|c| c.needed_talk_power == SILENT_CHANNEL);
                if message.is_some() && silent {
                    return deny(ErrorCode::InvalidRequest, "In diesem Kanal spricht niemand");
                }
                self.update_client(id, |c| c.talk_request = message);
                Ok(())
            }
            ClientMsg::SetTalker { client, talker } => {
                self.rate(id, |s| &mut s.channel_ops)?;
                let Some(channel) = self.sessions.get(&client).map(|s| s.info.channel) else {
                    return deny(ErrorCode::NotFound, "Client existiert nicht");
                };
                self.require_in(id, channel, Permissions::GRANT_TALK)?;
                if client != id {
                    self.require_rank_in(id, client, channel)?;
                }
                self.update_client(client, |c| {
                    c.talker = talker;
                    c.talk_request = None;
                });
                Ok(())
            }
            ClientMsg::SetProfile { status, about, avatar } => self.set_profile(id, status, about, avatar),
            ClientMsg::ListGroupMembers { group } => {
                let p = self.permissions(id);
                if !p.contains(Permissions::ASSIGN_GROUPS) && !p.contains(Permissions::MANAGE_GROUPS) {
                    return deny(ErrorCode::PermissionDenied, "Keine Berechtigung");
                }
                self.rate(id, |s| &mut s.icon_fetches)?;
                self.send_members(id, group)
            }
            ClientMsg::SetUserGroup { uid, group } => self.set_user_group(id, &uid, group),
            ClientMsg::GetProfile { client } => {
                self.rate(id, |s| &mut s.icon_fetches)?;
                let Some(s) = self.sessions.get(&client) else {
                    return deny(ErrorCode::NotFound, "Client existiert nicht");
                };
                let msg = ServerMsg::Profile {
                    client,
                    about: s.about.clone(),
                    connected_secs: s.connected_at.elapsed().as_secs(),
                };
                self.send_to(id, msg);
                Ok(())
            }
            ClientMsg::GetAvatar { id: avatar } => {
                self.rate(id, |s| &mut s.icon_fetches)?;
                let Some(data) = self.avatars.get(&avatar) else {
                    return deny(ErrorCode::NotFound, "Profilbild nicht vorhanden");
                };
                let data = data.as_ref().clone();
                self.send_to(id, ServerMsg::AvatarData { id: avatar, data });
                Ok(())
            }
            ClientMsg::SetAway { message } => {
                self.rate(id, |s| &mut s.text)?;
                let away = message.map(|m| sanitize_reason(&m).chars().take(MAX_AWAY_MESSAGE_LEN).collect());
                self.update_client(id, |c| c.away = away);
                Ok(())
            }
            ClientMsg::Poke { client, message } => {
                self.require(id, Permissions::SEND_TEXT)?;
                self.rate(id, |s| &mut s.text)?;
                if client == id || !self.sessions.contains_key(&client) {
                    return deny(ErrorCode::NotFound, "Client existiert nicht");
                }
                let message = sanitize_reason(&message).chars().take(MAX_POKE_LEN).collect();
                let from_name = self.sessions[&id].info.nickname.clone();
                self.send_to(client, ServerMsg::Poked { from: id, from_name, message });
                Ok(())
            }
            ClientMsg::GetIcon { id: icon } => {
                self.rate(id, |s| &mut s.icon_fetches)?;
                let data = is_icon_id(&icon).then(|| self.icons.get(&icon)).flatten();
                let Some(data) = data else {
                    return deny(ErrorCode::NotFound, "Icon existiert nicht");
                };
                let data = data.as_ref().clone();
                self.send_to(id, ServerMsg::IconData { id: icon, data });
                Ok(())
            }
            ClientMsg::SetClientGroup { client, group } => self.set_group(id, client, group),
            ClientMsg::UsePrivilegeKey { key } => self.use_privilege_key(id, &key),
            ClientMsg::SetEchoTest { on } => {
                if let Some(s) = self.sessions.get_mut(&id) {
                    s.echo_test = on;
                }
                Ok(())
            }
            ClientMsg::SetVoiceState { muted, deafened } => {
                self.update_client(id, |c| {
                    c.muted = muted;
                    c.deafened = deafened;
                });
                Ok(())
            }
        }
    }

    fn update_client(&mut self, id: ClientId, f: impl FnOnce(&mut ClientInfo)) {
        let Some(s) = self.sessions.get_mut(&id) else {
            return;
        };
        f(&mut s.info);
        let msg = ServerMsg::ClientUpdated(s.info.clone());
        self.broadcast(&msg);
    }

    /// Joins directly, or hands back the password check, which is too slow
    /// (Argon2) to run while every other client waits for the lock.
    fn prepare_join(
        &mut self,
        id: ClientId,
        channel: ChannelId,
        password: Option<String>,
    ) -> Result<Option<Deferred>, (ErrorCode, String)> {
        let Some(ch) = self.db.channels.get(&channel) else {
            return Err((ErrorCode::NotFound, "Kanal existiert nicht".into()));
        };
        if self.sessions[&id].info.channel == channel {
            return Ok(None); // already there; nothing to check
        }
        if !self.unrestricted(id) && !ChannelAccess::allows(&ch.access.join, self.group_of(id)) {
            return Err((ErrorCode::PermissionDenied, "Deine Gruppe darf diesen Kanal nicht betreten".into()));
        }
        let needs_password =
            ch.password.is_some() && !self.perms_in(id, channel).contains(Permissions::JOIN_WITHOUT_PASSWORD);
        if !needs_password {
            self.move_client(id, channel)?;
            return Ok(None);
        }
        let hash = ch.password.clone().expect("checked above");
        self.require_attempt_allowed(id)?;
        self.rate(id, |s| &mut s.password_checks)?;
        match password.filter(|p| !p.is_empty() && p.chars().count() <= MAX_PASSWORD_LEN) {
            Some(password) => Ok(Some(Deferred::CheckChannelPassword {
                channel,
                hash,
                password,
            })),
            None => {
                let ip = self.ip_of(id);
                self.failures.record_failure(ip);
                Err((ErrorCode::WrongPassword, "Falsches Kanal-Passwort".into()))
            }
        }
    }

    /// Completes a join after the password was checked outside the lock.
    pub fn finish_join(&mut self, id: ClientId, channel: ChannelId, checked: &PasswordHash, ok: bool) {
        if !self.sessions.contains_key(&id) {
            return;
        }
        let result = if !ok {
            let ip = self.ip_of(id);
            self.failures.record_failure(ip);
            deny(ErrorCode::WrongPassword, "Falsches Kanal-Passwort")
        } else if self.db.channels.get(&channel).and_then(|c| c.password.as_ref()) != Some(checked) {
            // Deleted or password changed while we were checking.
            deny(ErrorCode::WrongPassword, "Das Kanal-Passwort wurde gerade geändert")
        } else {
            self.move_client(id, channel)
        };
        if let Err((code, message)) = result {
            self.send_to(id, ServerMsg::Error { code, message });
        }
    }

    fn move_client(&mut self, client: ClientId, channel: ChannelId) -> Reply {
        if !self.db.channels.contains_key(&channel) {
            return deny(ErrorCode::NotFound, "Kanal existiert nicht");
        }
        if !self.sessions.contains_key(&client) {
            return deny(ErrorCode::NotFound, "Client existiert nicht");
        }
        let moved = self.sessions.get(&client).is_some_and(|s| s.info.channel != channel);
        if !moved {
            return Ok(());
        }
        // Speaking permission, requests and the channel group belong to the
        // channel left behind.
        let uid = self.sessions[&client].info.uid.clone();
        let channel_group = self.channel_group_of(&uid, channel);
        self.update_client(client, |c| {
            c.channel = channel;
            c.talker = false;
            c.talk_request = None;
            c.channel_group = channel_group;
        });
        self.send_history(client, Some(channel));
        self.collect_temporary_channels();
        Ok(())
    }

    fn send_text(&mut self, id: ClientId, target: TextTarget, text: String) -> Reply {
        self.require(id, Permissions::SEND_TEXT)?;
        self.rate(id, |s| &mut s.text)?;
        let text = text.trim().to_string();
        if text.is_empty() || text.chars().count() > MAX_TEXT_LEN {
            return deny(ErrorCode::InvalidRequest, "Nachricht leer oder zu lang");
        }
        self.post(id, target, text, None)
    }

    /// Delivers a chat message (checked by the caller) and records it.
    /// Whether the channel's access list lets them write there.
    fn may_write_in(&self, id: ClientId, channel: ChannelId) -> Reply {
        let list = self.db.channels.get(&channel).and_then(|c| c.access.text.as_ref());
        let allowed = list.is_none_or(|l| l.contains(&self.group_of(id)));
        if allowed || self.unrestricted(id) {
            Ok(())
        } else {
            deny(ErrorCode::PermissionDenied, "Deine Gruppe darf in diesem Kanal nicht schreiben")
        }
    }

    fn may_post(&self, id: ClientId, target: TextTarget) -> Reply {
        match target {
            TextTarget::Server => Ok(()),
            TextTarget::Channel => self.may_write_in(id, self.sessions[&id].info.channel),
            TextTarget::Client(other) if self.sessions.contains_key(&other) => Ok(()),
            TextTarget::Client(_) => deny(ErrorCode::NotFound, "Client existiert nicht"),
        }
    }

    fn post(&mut self, id: ClientId, target: TextTarget, text: String, attachment: Option<Attachment>) -> Reply {
        self.may_post(id, target)?;
        let msg_id = self.new_message_id();
        let sender = &self.sessions[&id].info;
        let entry = HistoryEntry {
            id: msg_id,
            edited: false,
            removed_by: None,
            from_name: sender.nickname.clone(),
            from_uid: sender.uid.clone(),
            text: text.clone(),
            time_ms: SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0),
            attachment: attachment.clone(),
        };
        let history_target = match target {
            TextTarget::Server => Some(None),
            TextTarget::Channel => Some(Some(sender.channel)),
            TextTarget::Client(_) => None, // private messages stay with the clients
        };
        let msg = ServerMsg::Text {
            id: msg_id,
            from: id,
            from_name: sender.nickname.clone(),
            target,
            text,
            attachment,
        };
        let recipients: Vec<ClientId> = match target {
            TextTarget::Server => self.sessions.keys().copied().collect(),
            TextTarget::Channel => self
                .sessions
                .values()
                .filter(|s| s.info.channel == sender.channel)
                .map(|s| s.info.id)
                .collect(),
            TextTarget::Client(other) => {
                if !self.sessions.contains_key(&other) {
                    return deny(ErrorCode::NotFound, "Client existiert nicht");
                }
                if other == id {
                    vec![id]
                } else {
                    vec![id, other]
                }
            }
        };
        let scope = match target {
            TextTarget::Server => messages::Scope::Server,
            TextTarget::Channel => messages::Scope::Channel(sender.channel),
            TextTarget::Client(other) => messages::Scope::Private {
                from: sender.uid.clone(),
                to: self.sessions[&other].info.uid.clone(),
            },
        };
        let recent = messages::RecentMessage {
            id: msg_id,
            author: sender.uid.clone(),
            scope,
            attachment: entry.attachment.as_ref().map(|a| a.id.clone()),
            removed: false,
        };
        for r in recipients {
            self.send_to(r, msg.clone());
        }
        self.remember_message(recent);
        if let Some(channel) = history_target {
            self.record_history(channel, entry);
        }
        Ok(())
    }

    fn sibling_name_taken(&self, parent: Option<ChannelId>, name: &str, except: Option<ChannelId>) -> bool {
        self.db
            .channels
            .values()
            .any(|c| c.parent == parent && Some(c.id) != except && name_key(&c.name) == name_key(name))
    }

    /// Depth of a channel: 1 for top level. Bounded by the channel count, so
    /// a corrupted parent cycle in the data file cannot loop forever.
    fn depth(&self, mut channel: Option<ChannelId>) -> usize {
        let mut depth = 0;
        while let Some(id) = channel {
            depth += 1;
            if depth > self.db.channels.len() {
                break;
            }
            channel = self.db.channels.get(&id).and_then(|c| c.parent);
        }
        depth
    }

    fn create_channel(
        &mut self,
        id: ClientId,
        parent: Option<ChannelId>,
        name: String,
        topic: String,
        password: Option<String>,
        codec: Codec,
        icon: Icon,
        needed_talk_power: u32,
        access: ChannelAccess,
        lifetime: ChannelLifetime,
        style: ChannelStyle,
    ) -> Reply {
        // Below a channel, its channel admins may create too.
        self.create_permission(id, parent, lifetime)?;
        self.rate(id, |s| &mut s.channel_ops)?;
        if let Some(p) = parent {
            let Some(parent) = self.db.channels.get(&p) else {
                return deny(ErrorCode::NotFound, "Oberkanal existiert nicht");
            };
            if !lifetime.fits_below(parent.lifetime) {
                return deny(ErrorCode::InvalidRequest, LIFETIME_BELOW);
            }
            self.may_put_below(id, p, lifetime)?;
        }
        if !valid_needed_talk_power(needed_talk_power) {
            return deny(ErrorCode::InvalidRequest, "Sprechkraft zu hoch");
        }
        if !valid_style(&style) {
            return deny(ErrorCode::InvalidRequest, "Ungültiges Aussehen");
        }
        let access = self.clean_access(access)?;
        if self.db.channels.len() >= self.settings().max_channels.min(self.quota.max_channels) {
            return deny(ErrorCode::LimitReached, "Maximale Anzahl an Kanälen erreicht");
        }
        if self.depth(parent) + 1 > MAX_CHANNEL_DEPTH {
            return deny(ErrorCode::LimitReached, "Kanäle dürfen nicht so tief verschachtelt werden");
        }
        let Some(name) = clean_name(&name, MAX_CHANNEL_NAME_LEN) else {
            return deny(ErrorCode::InvalidRequest, "Ungültiger Kanalname");
        };
        if lifetime == ChannelLifetime::Temporary && parse_spacer(&name).is_some() {
            return deny(ErrorCode::InvalidRequest, TEMPORARY_SPACER);
        }
        if !valid_topic(&topic) {
            return deny(ErrorCode::InvalidRequest, "Ungültiges Thema");
        }
        if !valid_password(&password) {
            return deny(ErrorCode::InvalidRequest, "Passwort zu lang");
        }
        if !codec.is_valid() {
            return deny(ErrorCode::InvalidRequest, "Ungültige Codec-Einstellung");
        }
        if codec.quality > self.quota.max_codec_quality {
            return deny(
                ErrorCode::PermissionDenied,
                format!("Höchstens Qualitätsstufe {} erlaubt (Vorgabe der Instanz)", self.quota.max_codec_quality),
            );
        }
        if !self.valid_icon(&icon) {
            return deny(ErrorCode::InvalidRequest, "Unbekanntes Icon");
        }
        if self.sibling_name_taken(parent, &name, None) {
            return deny(ErrorCode::NameInUse, "Kanalname existiert bereits");
        }
        let password = match password.filter(|p| !p.is_empty()) {
            Some(_) => Some(self.take_new_password()?),
            None => None,
        };
        let order = self
            .db
            .channels
            .values()
            .filter(|c| c.parent == parent)
            .map(|c| c.order + 1)
            .max()
            .unwrap_or(0);
        let channel = StoredChannel {
            id: self.db.next_channel_id,
            parent,
            name,
            topic,
            password,
            order,
            codec,
            icon,
            needed_talk_power,
            access,
            lifetime,
            style,
            description: String::new(),
        };
        self.db.next_channel_id += 1;
        let info = channel.info();
        let new_id = channel.id;
        self.db.channels.insert(channel.id, channel);
        self.broadcast(&ServerMsg::ChannelCreated(info));
        // Like TeamSpeak: whoever creates a channel is its channel admin.
        self.make_channel_admin(id, new_id);
        self.save();
        // A temporary channel would be gone at once without anyone in it:
        // its creator goes in.
        if lifetime == ChannelLifetime::Temporary {
            self.move_client(id, new_id)?;
        }
        Ok(())
    }

    /// The parent's access list for subchannels. It limits server groups; a
    /// channel group that grants creating here (the parent's channel admin)
    /// isn't limited by it.
    fn may_put_below(&self, id: ClientId, parent: ChannelId, lifetime: ChannelLifetime) -> Reply {
        let Some(ch) = self.db.channels.get(&parent) else {
            return deny(ErrorCode::NotFound, "Oberkanal existiert nicht");
        };
        let uid = &self.sessions[&id].info.uid;
        let group_perms = self.channel_group_perms(self.channel_group_of(uid, parent));
        let by_channel_group = group_perms.contains(Permissions::CREATE_CHANNEL)
            || (lifetime == ChannelLifetime::Temporary && group_perms.contains(Permissions::CREATE_TEMPORARY_CHANNEL));
        if self.unrestricted(id) || by_channel_group || ChannelAccess::allows(&ch.access.subchannels, self.group_of(id)) {
            Ok(())
        } else {
            deny(ErrorCode::PermissionDenied, "Deine Gruppe darf hier keine Unterkanäle anlegen")
        }
    }

    /// Creating a channel of this kind under `parent`, see
    /// `Permissions::may_create_below`; at the top level CREATE_CHANNEL allows
    /// every kind, CREATE_TEMPORARY_CHANNEL only temporary ones.
    fn create_permission(&self, id: ClientId, parent: Option<ChannelId>, lifetime: ChannelLifetime) -> Reply {
        let server = self.permissions(id);
        let (temporary, every) = match parent {
            Some(p) => {
                let in_channel = self.channel_group_perms(self.channel_group_of(&self.sessions[&id].info.uid, p));
                let listed = self
                    .db
                    .channels
                    .get(&p)
                    .and_then(|c| c.access.subchannels.as_ref())
                    .is_some_and(|groups| groups.contains(&self.group_of(id)));
                Permissions::may_create_below(server, in_channel, listed)
            }
            None => (
                server.contains(Permissions::CREATE_TEMPORARY_CHANNEL),
                server.contains(Permissions::CREATE_CHANNEL),
            ),
        };
        if every || (temporary && lifetime == ChannelLifetime::Temporary) {
            Ok(())
        } else {
            deny(ErrorCode::PermissionDenied, "Dafür fehlen dir die Rechte")
        }
    }

    /// Deletes temporary channels nobody is in (nor in their subchannels),
    /// parents after their last subchannel.
    pub(super) fn collect_temporary_channels(&mut self) {
        loop {
            let empty: Vec<ChannelId> = self
                .db
                .channels
                .values()
                .filter(|c| {
                    c.lifetime == ChannelLifetime::Temporary
                        && c.id != self.db.default_channel
                        && !self.sessions.values().any(|s| s.info.channel == c.id)
                        && !self.db.channels.values().any(|x| x.parent == Some(c.id))
                })
                .map(|c| c.id)
                .collect();
            if empty.is_empty() {
                break;
            }
            for channel in empty {
                self.remove_channel(channel);
            }
        }
    }

    fn set_channel_description(&mut self, id: ClientId, channel: ChannelId, text: String) -> Reply {
        self.require_in(id, channel, Permissions::EDIT_CHANNEL)?;
        self.rate(id, |s| &mut s.channel_ops)?;
        if !valid_description(&text) {
            return deny(ErrorCode::InvalidRequest, "Ungültige oder zu lange Beschreibung");
        }
        let Some(ch) = self.db.channels.get_mut(&channel) else {
            return deny(ErrorCode::NotFound, "Kanal existiert nicht");
        };
        ch.description = text.trim_end().to_string();
        let info = ch.info();
        self.save();
        self.broadcast(&ServerMsg::ChannelUpdated(info));
        Ok(())
    }

    fn edit_channel(
        &mut self,
        id: ClientId,
        channel: ChannelId,
        name: Option<String>,
        topic: Option<String>,
        password: Option<Option<String>>,
        codec: Option<Codec>,
        icon: Option<Icon>,
        needed_talk_power: Option<u32>,
        access: Option<ChannelAccess>,
        lifetime: Option<ChannelLifetime>,
        style: Option<ChannelStyle>,
    ) -> Reply {
        self.require_in(id, channel, Permissions::EDIT_CHANNEL)?;
        self.rate(id, |s| &mut s.channel_ops)?;
        let Some((parent, current)) = self.db.channels.get(&channel).map(|c| (c.parent, c.lifetime)) else {
            return deny(ErrorCode::NotFound, "Kanal existiert nicht");
        };
        let lifetime = lifetime.filter(|l| *l != current);
        if let Some(l) = lifetime {
            if channel == self.db.default_channel && l != ChannelLifetime::Permanent {
                return deny(ErrorCode::InvalidRequest, "Der Standardkanal muss dauerhaft sein");
            }
            // Making it last longer is like creating it as such.
            self.create_permission(id, parent, l)?;
            if parent.is_some_and(|p| !l.fits_below(self.db.channels[&p].lifetime)) {
                return deny(ErrorCode::InvalidRequest, LIFETIME_BELOW);
            }
            if self.db.channels.values().any(|c| c.parent == Some(channel) && !c.lifetime.fits_below(l)) {
                return deny(ErrorCode::InvalidRequest, "Erst die Unterkanäle ändern: sie dürfen nicht länger bestehen");
            }
        }
        let name = match name {
            Some(n) => {
                let Some(n) = clean_name(&n, MAX_CHANNEL_NAME_LEN) else {
                    return deny(ErrorCode::InvalidRequest, "Ungültiger Kanalname");
                };
                if self.sibling_name_taken(parent, &n, Some(channel)) {
                    return deny(ErrorCode::NameInUse, "Kanalname existiert bereits");
                }
                Some(n)
            }
            None => None,
        };
        if (name.is_some() || lifetime.is_some())
            && lifetime.unwrap_or(current) == ChannelLifetime::Temporary
            && parse_spacer(name.as_deref().unwrap_or(&self.db.channels[&channel].name)).is_some()
        {
            return deny(ErrorCode::InvalidRequest, TEMPORARY_SPACER);
        }
        if topic.as_deref().is_some_and(|t| !valid_topic(t)) {
            return deny(ErrorCode::InvalidRequest, "Ungültiges Thema");
        }
        if password.as_ref().is_some_and(|p| !valid_password(p)) {
            return deny(ErrorCode::InvalidRequest, "Passwort zu lang");
        }
        if codec.is_some_and(|c| !c.is_valid()) {
            return deny(ErrorCode::InvalidRequest, "Ungültige Codec-Einstellung");
        }
        if codec.is_some_and(|c| c.quality > self.quota.max_codec_quality) {
            return deny(
                ErrorCode::PermissionDenied,
                format!("Höchstens Qualitätsstufe {} erlaubt (Vorgabe der Instanz)", self.quota.max_codec_quality),
            );
        }
        if icon.as_ref().is_some_and(|i| !self.valid_icon(i)) {
            return deny(ErrorCode::InvalidRequest, "Unbekanntes Icon");
        }
        if needed_talk_power.is_some_and(|p| !valid_needed_talk_power(p)) {
            return deny(ErrorCode::InvalidRequest, "Sprechkraft zu hoch");
        }
        if style.as_ref().is_some_and(|s| !valid_style(s)) {
            return deny(ErrorCode::InvalidRequest, "Ungültiges Aussehen");
        }
        let access = access.map(|a| self.clean_access(a)).transpose()?;
        if channel == self.db.default_channel && access.as_ref().is_some_and(|a| a.join.is_some()) {
            return deny(ErrorCode::InvalidRequest, "Den Standardkanal müssen alle betreten dürfen");
        }
        let password = match password {
            Some(Some(p)) if !p.is_empty() => Some(Some(self.take_new_password()?)),
            Some(_) => Some(None),
            None => None,
        };
        let ch = self.db.channels.get_mut(&channel).expect("checked above");
        if let Some(p) = needed_talk_power {
            ch.needed_talk_power = p;
        }
        if let Some(a) = access {
            ch.access = a;
        }
        if let Some(n) = name {
            ch.name = n;
        }
        if let Some(t) = topic {
            ch.topic = t;
        }
        if let Some(p) = password {
            ch.password = p;
        }
        if let Some(c) = codec {
            ch.codec = c;
        }
        if let Some(i) = icon {
            ch.icon = i;
        }
        if let Some(l) = lifetime {
            ch.lifetime = l;
        }
        if let Some(s) = style {
            ch.style = s;
        }
        let info = ch.info();
        self.save();
        self.broadcast(&ServerMsg::ChannelUpdated(info));
        self.collect_temporary_channels();
        Ok(())
    }

    /// How many levels a channel and its subchannels span (1: no subchannels).
    fn subtree_height(&self, channel: ChannelId) -> usize {
        let mut height = 1;
        let mut level = vec![channel];
        // Bounded by the channel count, like `depth`.
        for _ in 0..self.db.channels.len() {
            let next: Vec<ChannelId> = self
                .db
                .channels
                .values()
                .filter(|c| c.parent.is_some_and(|p| level.contains(&p)))
                .map(|c| c.id)
                .collect();
            if next.is_empty() {
                break;
            }
            height += 1;
            level = next;
        }
        height
    }

    /// True if `channel` is `ancestor` or lies below it.
    fn is_within(&self, mut channel: Option<ChannelId>, ancestor: ChannelId) -> bool {
        for _ in 0..=self.db.channels.len() {
            match channel {
                Some(c) if c == ancestor => return true,
                Some(c) => channel = self.db.channels.get(&c).and_then(|ch| ch.parent),
                None => return false,
            }
        }
        false
    }

    fn move_channel(
        &mut self,
        id: ClientId,
        channel: ChannelId,
        parent: Option<ChannelId>,
        after: Option<ChannelId>,
    ) -> Reply {
        let Some(old_parent) = self.db.channels.get(&channel).map(|c| c.parent) else {
            return deny(ErrorCode::NotFound, "Kanal existiert nicht");
        };
        self.require_in(id, channel, Permissions::EDIT_CHANNEL)?;
        if parent != old_parent {
            match parent {
                Some(p) => self.require_in(id, p, Permissions::CREATE_CHANNEL)?,
                None => self.require(id, Permissions::CREATE_CHANNEL)?,
            }
        }
        self.rate(id, |s| &mut s.channel_ops)?;
        if let Some(p) = parent {
            if !self.db.channels.contains_key(&p) {
                return deny(ErrorCode::NotFound, "Oberkanal existiert nicht");
            }
            if self.is_within(Some(p), channel) {
                return deny(ErrorCode::InvalidRequest, "Ein Kanal kann nicht in sich selbst verschoben werden");
            }
            let lifetime = self.db.channels[&channel].lifetime;
            if !lifetime.fits_below(self.db.channels[&p].lifetime) {
                return deny(ErrorCode::InvalidRequest, LIFETIME_BELOW);
            }
            if parent != old_parent {
                self.may_put_below(id, p, lifetime)?;
            }
        }
        if self.depth(parent) + self.subtree_height(channel) > MAX_CHANNEL_DEPTH {
            return deny(ErrorCode::LimitReached, "Kanäle dürfen nicht so tief verschachtelt werden");
        }
        let name = self.db.channels[&channel].name.clone();
        if parent != old_parent && self.sibling_name_taken(parent, &name, Some(channel)) {
            return deny(ErrorCode::NameInUse, "Dort gibt es schon einen Kanal mit diesem Namen");
        }
        // New sibling order: everyone else in their current order, the moved
        // channel right after `after`.
        let mut siblings: Vec<(i32, String, ChannelId)> = self
            .db
            .channels
            .values()
            .filter(|c| c.parent == parent && c.id != channel)
            .map(|c| (c.order, c.name.clone(), c.id))
            .collect();
        siblings.sort();
        let mut order: Vec<ChannelId> = siblings.into_iter().map(|(_, _, c)| c).collect();
        let at = match after {
            None => 0,
            Some(a) => match order.iter().position(|c| *c == a) {
                Some(pos) => pos + 1,
                None => return deny(ErrorCode::InvalidRequest, "Ungültige Position"),
            },
        };
        order.insert(at, channel);
        let mut changed = Vec::new();
        for (pos, c) in order.into_iter().enumerate() {
            let ch = self.db.channels.get_mut(&c).expect("listed above");
            let (new_parent, new_order) = (parent, pos as i32);
            if ch.parent != new_parent || ch.order != new_order {
                ch.parent = new_parent;
                ch.order = new_order;
                changed.push(ch.info());
            }
        }
        self.save();
        for info in changed {
            self.broadcast(&ServerMsg::ChannelUpdated(info));
        }
        if parent != old_parent {
            // Channel groups are inherited from parents, so they may change.
            self.refresh_all_channel_groups();
        }
        Ok(())
    }

    fn delete_channel(&mut self, id: ClientId, channel: ChannelId) -> Reply {
        self.require_in(id, channel, Permissions::DELETE_CHANNEL)?;
        self.rate(id, |s| &mut s.channel_ops)?;
        if !self.db.channels.contains_key(&channel) {
            return deny(ErrorCode::NotFound, "Kanal existiert nicht");
        }
        if channel == self.db.default_channel {
            return deny(ErrorCode::InvalidRequest, "Der Standardkanal kann nicht gelöscht werden");
        }
        let occupied = self.sessions.values().any(|s| s.info.channel == channel);
        let has_children = self.db.channels.values().any(|c| c.parent == Some(channel));
        if occupied || has_children {
            return deny(ErrorCode::ChannelNotEmpty, "Kanal ist nicht leer");
        }
        self.remove_channel(channel);
        Ok(())
    }

    /// Removes an empty channel without subchannels.
    fn remove_channel(&mut self, channel: ChannelId) {
        self.drop_channel_files(channel);
        self.db.channels.remove(&channel);
        self.db.channel_members.remove(&channel);
        if let Some(q) = self.history.channels.remove(&channel) {
            self.history_bytes -= q.iter().map(entry_size).sum::<usize>();
            self.history_dirty = true;
        }
        self.save();
        self.broadcast(&ServerMsg::ChannelDeleted { id: channel });
    }

    fn kick(&mut self, id: ClientId, client: ClientId, reason: String) -> Reply {
        self.require(id, Permissions::KICK_CLIENTS)?;
        if client == id {
            return deny(ErrorCode::InvalidRequest, "Du kannst dich nicht selbst kicken");
        }
        self.require_rank(id, client)?;
        if !self.sessions.contains_key(&client) {
            return deny(ErrorCode::NotFound, "Client existiert nicht");
        }
        self.remove_client(client, sanitize_reason(&reason), LeaveReason::Kicked);
        Ok(())
    }

    /// Tells a client why it is removed, then closes its connection.
    fn remove_client(&mut self, client: ClientId, reason: String, how: LeaveReason) {
        let Some(session) = self.sessions.get(&client) else {
            return;
        };
        deliver(session, ServerMsg::Kicked { reason });
        // Give the writer a moment to deliver the Kicked message before closing.
        let conn = session.conn.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            conn.close(1u32.into(), b"kicked");
        });
        self.unregister(client, how);
    }

    fn ban(&mut self, id: ClientId, client: ClientId, reason: String, duration: Option<u64>, ban_ip: bool) -> Reply {
        self.require(id, Permissions::BAN_CLIENTS)?;
        if client == id {
            return deny(ErrorCode::InvalidRequest, "Du kannst dich nicht selbst bannen");
        }
        self.require_rank(id, client)?;
        self.rate(id, |s| &mut s.channel_ops)?;
        if !self.sessions.contains_key(&client) {
            return deny(ErrorCode::NotFound, "Client existiert nicht");
        }
        if duration.is_some_and(|d| d == 0 || d > MAX_BAN_SECS) {
            return deny(ErrorCode::InvalidRequest, "Ungültige Bann-Dauer");
        }
        self.prune_bans();
        if self.db.bans.len() >= MAX_BANS {
            return deny(ErrorCode::LimitReached, "Maximale Anzahl an Banns erreicht");
        }
        let target = &self.sessions[&client];
        let now = unix_now();
        let ban = Ban {
            id: self.db.next_ban_id,
            uid: Some(target.info.uid.clone()),
            ip: ban_ip.then(|| ban_key(target.ip)),
            nickname: target.info.nickname.clone(),
            reason: sanitize_reason(&reason),
            banned_by: self.sessions[&id].info.nickname.clone(),
            created_at: now,
            expires_at: duration.map(|d| now + d),
        };
        self.db.next_ban_id += 1;
        let (uid, key) = (target.info.uid.clone(), ban_key(target.ip));
        let message = ban_message(&ban);
        self.db.bans.push(ban);
        self.save();

        // Remove every session the ban matches, e.g. a second client of the same person.
        let affected: Vec<ClientId> = self
            .sessions
            .values()
            .filter(|s| s.info.uid == uid || (ban_ip && ban_key(s.ip) == key))
            .map(|s| s.info.id)
            .filter(|&c| c != id)
            .collect();
        for c in affected {
            self.remove_client(c, message.clone(), LeaveReason::Banned);
        }
        Ok(())
    }

    fn upload_icon(&mut self, id: ClientId, data: Vec<u8>) -> Reply {
        let perms = self.permissions(id);
        if !perms.contains(Permissions::EDIT_CHANNEL) && !perms.contains(Permissions::EDIT_SERVER) {
            return deny(ErrorCode::PermissionDenied, "Dafür fehlen dir die Rechte");
        }
        if !self.quota.custom_icons && !self.is_instance_admin(id) {
            return deny(ErrorCode::PermissionDenied, "Eigene Icons sind für diesen Server nicht freigegeben");
        }
        self.rate(id, |s| &mut s.channel_ops)?;
        if let Err(why) = validate_icon_png(&data) {
            return deny(ErrorCode::InvalidRequest, why);
        }
        use sha2::Digest;
        let icon = hex::encode(sha2::Sha256::digest(&data));
        if !self.icons.contains_key(&icon) {
            if self.icons.len() >= MAX_STORED_ICONS {
                self.collect_unused_icons();
            }
            if self.icons.len() >= MAX_STORED_ICONS {
                return deny(ErrorCode::LimitReached, "Maximale Anzahl eigener Icons erreicht");
            }
            let data = Arc::new(data);
            // The file name is our own hash, never anything the client sent.
            self.persister.write_file(self.icons_dir.join(&icon), data.clone());
            self.icons.insert(icon.clone(), data);
        }
        self.send_to(id, ServerMsg::IconUploaded { id: icon });
        Ok(())
    }

    /// Deletes uploaded icons that no channel and not the server uses.
    fn collect_unused_icons(&mut self) {
        let mut used = std::collections::HashSet::new();
        let icons = self
            .db
            .channels
            .values()
            .map(|c| &c.icon)
            .chain(self.db.groups.values().map(|g| &g.icon))
            .chain(self.db.channel_groups.values().map(|g| &g.icon))
            .chain(std::iter::once(&self.settings().icon));
        for icon in icons {
            if let Icon::Custom(id) = icon {
                used.insert(id.clone());
            }
        }
        let unused: Vec<String> = self.icons.keys().filter(|id| !used.contains(*id)).cloned().collect();
        for id in unused {
            self.icons.remove(&id);
            self.persister.remove_file(self.icons_dir.join(&id));
        }
    }

    fn valid_icon(&self, icon: &Icon) -> bool {
        match icon {
            Icon::Default => true,
            Icon::Builtin(name) => BUILTIN_ICONS.contains(&name.as_str()),
            Icon::Custom(id) => self.icons.contains_key(id),
        }
    }

    fn set_server_settings(&mut self, id: ClientId, u: ServerSettingsUpdate) -> Reply {
        self.require(id, Permissions::EDIT_SERVER)?;
        self.rate(id, |s| &mut s.channel_ops)?;
        let Some(name) = clean_name(&u.name, MAX_SERVER_NAME_LEN) else {
            return deny(ErrorCode::InvalidRequest, "Ungültiger Servername");
        };
        let description = u.description.trim().to_string();
        if description.chars().count() > MAX_DESCRIPTION_LEN
            || description.chars().any(|c| (c.is_control() && c != '\n') || is_deceptive(c))
        {
            return deny(ErrorCode::InvalidRequest, "Ungültige Beschreibung");
        }
        let in_range = (1..=MAX_CONFIGURABLE_CLIENTS).contains(&u.max_clients)
            && (1..=MAX_CONFIGURABLE_CHANNELS).contains(&u.max_channels)
            && u.min_security_level <= MAX_CONFIGURABLE_SECURITY_LEVEL;
        if !in_range {
            return deny(ErrorCode::InvalidRequest, "Ein Wert liegt außerhalb des erlaubten Bereichs");
        }
        // The instance admin decides what this server's admins may change.
        let instance_admin = self.is_instance_admin(id);
        let q = self.quota;
        if u.max_clients > q.max_clients || u.max_channels > q.max_channels {
            return deny(
                ErrorCode::PermissionDenied,
                format!(
                    "Höchstens {} Nutzer und {} Kanäle erlaubt (Vorgabe der Instanz)",
                    q.max_clients, q.max_channels
                ),
            );
        }
        if !instance_admin && !q.rename && name != self.settings().name {
            return deny(ErrorCode::PermissionDenied, "Umbenennen ist für diesen Server nicht freigegeben");
        }
        if !instance_admin && !q.server_password && !matches!(u.password, PasswordChange::Keep) {
            return deny(ErrorCode::PermissionDenied, "Das Server-Passwort ist für diesen Server nicht freigegeben");
        }
        if !self.valid_icon(&u.icon) {
            return deny(ErrorCode::InvalidRequest, "Unbekanntes Icon");
        }
        if !self.db.channels.contains_key(&u.default_channel) {
            return deny(ErrorCode::NotFound, "Standardkanal existiert nicht");
        }
        if self.db.channels[&u.default_channel].lifetime != ChannelLifetime::Permanent {
            return deny(ErrorCode::InvalidRequest, "Der Standardkanal muss dauerhaft sein");
        }
        let password_changed = !matches!(u.password, PasswordChange::Keep);
        let password = match u.password {
            PasswordChange::Keep => self.settings().password.clone(),
            PasswordChange::Remove => None,
            PasswordChange::Set(p) => {
                if p.is_empty() || p.chars().count() > MAX_PASSWORD_LEN {
                    return deny(ErrorCode::InvalidRequest, "Passwort leer oder zu lang");
                }
                Some(ServerPassword::Argon2(self.take_new_password()?))
            }
        };
        // Everything validated; only now change state.
        if password_changed {
            // A new password locks out everyone an invite let in before,
            // and old invite links stop working too.
            self.db.admitted.clear();
            self.db.invites.clear();
        }
        let default_changed = u.default_channel != self.db.default_channel;
        self.db.default_channel = u.default_channel;
        self.db.settings = Some(StoredSettings {
            name,
            description,
            max_clients: u.max_clients,
            max_channels: u.max_channels,
            min_security_level: u.min_security_level,
            password,
            icon: u.icon,
            chat_history: u.chat_history,
            channel_files: u.channel_files,
        });
        if !u.chat_history {
            self.clear_history();
        }
        self.save();
        let (info, view) = (self.server_info(), self.settings_view());
        self.broadcast(&ServerMsg::ServerUpdated(info));
        if default_changed {
            let channel = self.db.default_channel;
            self.broadcast(&ServerMsg::DefaultChannelChanged { channel });
        }
        self.send_to(id, ServerMsg::ServerSettings(view));
        Ok(())
    }

    fn group_name_taken(&self, name: &str, except: Option<GroupId>) -> bool {
        self.db
            .groups
            .values()
            .any(|g| Some(g.id) != except && name_key(&g.name) == name_key(name))
    }

    /// Talk power a manager may give a group: up to their own.
    fn check_talk_power(&self, id: ClientId, power: u32) -> Reply {
        if power > MAX_TALK_POWER || power > self.talk_power(id) {
            return deny(ErrorCode::PermissionDenied, "Höchstens so viel Sprechkraft wie deine eigene");
        }
        Ok(())
    }

    fn create_group(
        &mut self,
        id: ClientId,
        name: String,
        permissions: Permissions,
        talk_power: u32,
        icon: Icon,
    ) -> Reply {
        self.require(id, Permissions::MANAGE_GROUPS)?;
        self.rate(id, |s| &mut s.channel_ops)?;
        let Some(name) = clean_name(&name, MAX_GROUP_NAME_LEN) else {
            return deny(ErrorCode::InvalidRequest, "Ungültiger Gruppenname");
        };
        if self.group_name_taken(&name, None) {
            return deny(ErrorCode::NameInUse, "Gruppenname existiert bereits");
        }
        if self.db.groups.len() >= MAX_GROUPS {
            return deny(ErrorCode::LimitReached, "Maximale Anzahl an Gruppen erreicht");
        }
        let permissions = Permissions(permissions.0 & Permissions::KNOWN.0);
        if !self.may_grant(id, permissions) {
            return deny(ErrorCode::PermissionDenied, "Die Gruppe hätte so viele Rechte wie du oder mehr");
        }
        self.check_talk_power(id, talk_power)?;
        if !self.valid_icon(&icon) {
            return deny(ErrorCode::InvalidRequest, "Unbekanntes Icon");
        }
        let group = GroupInfo {
            id: self.db.groups.keys().max().copied().unwrap_or(0) + 1,
            name,
            permissions,
            talk_power,
            icon,
        };
        self.db.groups.insert(group.id, group.clone());
        self.save();
        self.broadcast(&ServerMsg::GroupCreated(group));
        Ok(())
    }

    /// Groups the actor may change: strictly below their own permissions.
    fn require_group_rank(&self, id: ClientId, group: GroupId) -> Reply {
        let Some(g) = self.db.groups.get(&group) else {
            return deny(ErrorCode::NotFound, "Gruppe existiert nicht");
        };
        let mine = self.permissions(id);
        if g.permissions.is_subset_of(mine) && g.permissions != mine {
            Ok(())
        } else {
            deny(ErrorCode::PermissionDenied, "Diese Gruppe steht nicht unter deinem Rang")
        }
    }

    fn edit_group(
        &mut self,
        id: ClientId,
        group: GroupId,
        name: Option<String>,
        permissions: Option<Permissions>,
        talk_power: Option<u32>,
        icon: Option<Icon>,
    ) -> Reply {
        self.require(id, Permissions::MANAGE_GROUPS)?;
        if icon.as_ref().is_some_and(|i| !self.valid_icon(i)) {
            return deny(ErrorCode::InvalidRequest, "Unbekanntes Icon");
        }
        self.rate(id, |s| &mut s.channel_ops)?;
        // A full admin may restyle groups of their own rank (name, icon, talk
        // power), but their rights stay fixed, so nobody can lock admins out.
        let full_group = self.db.group_permissions(group) == Permissions::ALL;
        if full_group && self.permissions(id) == Permissions::ALL {
            if permissions.is_some() {
                return deny(ErrorCode::PermissionDenied, "Die Rechte der Admin-Gruppe sind fest");
            }
        } else {
            self.require_group_rank(id, group)?;
        }
        let name = match name {
            Some(n) => {
                let Some(n) = clean_name(&n, MAX_GROUP_NAME_LEN) else {
                    return deny(ErrorCode::InvalidRequest, "Ungültiger Gruppenname");
                };
                if self.group_name_taken(&n, Some(group)) {
                    return deny(ErrorCode::NameInUse, "Gruppenname existiert bereits");
                }
                Some(n)
            }
            None => None,
        };
        let permissions = permissions.map(|p| Permissions(p.0 & Permissions::KNOWN.0));
        if let Some(p) = permissions {
            let mine = self.permissions(id);
            // Strictly below: you can't lift a group to your own level either.
            if !p.is_subset_of(mine) || p == mine {
                return deny(ErrorCode::PermissionDenied, "Die Gruppe hätte so viele Rechte wie du oder mehr");
            }
        }
        if let Some(p) = talk_power {
            self.check_talk_power(id, p)?;
        }
        let g = self.db.groups.get_mut(&group).expect("checked by require_group_rank");
        if let Some(p) = talk_power {
            g.talk_power = p;
        }
        if let Some(i) = icon {
            g.icon = i;
        }
        if let Some(n) = name {
            g.name = n;
        }
        if let Some(p) = permissions {
            g.permissions = p;
        }
        let info = g.clone();
        self.save();
        self.broadcast(&ServerMsg::GroupUpdated(info));
        Ok(())
    }

    fn delete_group(&mut self, id: ClientId, group: GroupId) -> Reply {
        self.require(id, Permissions::MANAGE_GROUPS)?;
        self.rate(id, |s| &mut s.channel_ops)?;
        self.require_group_rank(id, group)?;
        let default = self.db.default_group;
        if group == default || group == GROUP_ADMIN {
            return deny(ErrorCode::InvalidRequest, "Diese Gruppe kann nicht gelöscht werden");
        }
        self.db.groups.remove(&group);
        // Members fall back to the default group, which is never stored.
        self.db.users.retain(|_, u| u.group != group);
        self.db.privilege_keys.retain(|k| k.group != group);
        let mut changed = Vec::new();
        for ch in self.db.channels.values_mut() {
            let before = ch.access.clone();
            for groups in [&mut ch.access.join, &mut ch.access.text, &mut ch.access.subchannels]
                .into_iter()
                .flatten()
            {
                groups.retain(|g| *g != group);
            }
            if ch.access != before {
                changed.push(ch.info());
            }
        }
        for info in changed {
            self.broadcast(&ServerMsg::ChannelUpdated(info));
        }
        self.save();
        let members: Vec<ClientId> =
            self.sessions.values().filter(|s| s.info.group == group).map(|s| s.info.id).collect();
        self.broadcast(&ServerMsg::GroupDeleted { id: group });
        for c in members {
            self.update_client(c, |info| info.group = default);
        }
        Ok(())
    }

    /// Keys for groups within the actor's own permissions.
    fn visible_keys(&self, id: ClientId) -> Vec<PrivilegeKeyInfo> {
        self.db
            .privilege_keys
            .iter()
            .filter(|k| self.may_grant(id, self.db.group_permissions(k.group)))
            .map(|k| PrivilegeKeyInfo {
                key: k.key.clone(),
                group: k.group,
                description: k.description.clone(),
                created_by: k.created_by.clone(),
                created_at: k.created_at,
            })
            .collect()
    }

    fn send_keys(&mut self, id: ClientId) {
        let keys = self.visible_keys(id);
        self.send_to(id, ServerMsg::PrivilegeKeys(keys));
    }

    fn create_key(&mut self, id: ClientId, group: GroupId, description: String) -> Reply {
        self.require(id, Permissions::ASSIGN_GROUPS)?;
        self.rate(id, |s| &mut s.channel_ops)?;
        let Some(perms) = self.db.groups.get(&group).map(|g| g.permissions) else {
            return deny(ErrorCode::NotFound, "Gruppe existiert nicht");
        };
        if !self.may_grant(id, perms) {
            return deny(ErrorCode::PermissionDenied, "Gruppe steht nicht unter deinem Rang");
        }
        if group == self.db.default_group {
            return deny(ErrorCode::InvalidRequest, "Für die Standardgruppe braucht es keinen Schlüssel");
        }
        let description = sanitize_reason(&description).chars().take(MAX_KEY_DESCRIPTION_LEN).collect();
        if self.db.privilege_keys.len() >= MAX_PRIVILEGE_KEYS {
            return deny(ErrorCode::LimitReached, "Maximale Anzahl an Schlüsseln erreicht");
        }
        let key = hex::encode(rand::random::<[u8; 20]>());
        self.db.privilege_keys.push(PrivilegeKey {
            key: key.clone(),
            group,
            description,
            created_by: self.sessions[&id].info.nickname.clone(),
            created_at: unix_now(),
        });
        self.save();
        self.send_to(id, ServerMsg::PrivilegeKeyCreated { key });
        self.send_keys(id);
        Ok(())
    }

    fn delete_key(&mut self, id: ClientId, key: &str) -> Reply {
        self.require(id, Permissions::ASSIGN_GROUPS)?;
        self.rate(id, |s| &mut s.channel_ops)?;
        let Some(pos) = self.db.privilege_keys.iter().position(|k| k.key == key) else {
            return deny(ErrorCode::NotFound, "Schlüssel existiert nicht");
        };
        if !self.may_grant(id, self.db.group_permissions(self.db.privilege_keys[pos].group)) {
            return deny(ErrorCode::PermissionDenied, "Gruppe steht nicht unter deinem Rang");
        }
        self.db.privilege_keys.remove(pos);
        self.save();
        self.send_keys(id);
        Ok(())
    }

    fn unban(&mut self, id: ClientId, ban: u32) -> Reply {
        self.require(id, Permissions::BAN_CLIENTS)?;
        self.rate(id, |s| &mut s.channel_ops)?;
        let before = self.db.bans.len();
        self.db.bans.retain(|b| b.id != ban);
        if self.db.bans.len() == before {
            return deny(ErrorCode::NotFound, "Bann existiert nicht");
        }
        self.save();
        self.send_ban_list(id);
        Ok(())
    }

    fn send_ban_list(&mut self, id: ClientId) {
        self.prune_bans();
        let list = self.db.bans.iter().map(Ban::info).collect();
        self.send_to(id, ServerMsg::BanList(list));
    }

    fn prune_bans(&mut self) {
        let now = unix_now();
        let before = self.db.bans.len();
        self.db.bans.retain(|b| !b.expired(now));
        if self.db.bans.len() != before {
            self.save();
        }
    }

    /// Reason shown to a banned client, or `None` if it may join. IP bans do
    /// not apply to users who may ban themselves, so a moderator sharing an
    /// address with someone they banned (same household, NAT) isn't locked out.
    pub fn ban_check(&mut self, uid: &str, ip: IpAddr) -> Option<String> {
        self.prune_bans();
        let key = ban_key(ip);
        let exempt_from_ip_bans = self
            .db
            .users
            .get(uid)
            .is_some_and(|u| self.db.group_permissions(u.group).contains(Permissions::BAN_CLIENTS));
        self.db
            .bans
            .iter()
            .find(|b| {
                b.uid.as_deref() == Some(uid)
                    || (!exempt_from_ip_bans && b.ip.as_deref() == Some(key.as_str()))
            })
            .map(ban_message)
    }

    fn set_group(&mut self, id: ClientId, client: ClientId, group: GroupId) -> Reply {
        self.require(id, Permissions::ASSIGN_GROUPS)?;
        if client == id {
            return deny(ErrorCode::InvalidRequest, "Eigene Gruppe kann nicht geändert werden");
        }
        let Some(target_perms) = self.db.groups.get(&group).map(|g| g.permissions) else {
            return deny(ErrorCode::NotFound, "Gruppe existiert nicht");
        };
        if !self.may_grant(id, target_perms) {
            return deny(ErrorCode::PermissionDenied, "Gruppe steht nicht unter deinem Rang");
        }
        self.require_rank(id, client)?;
        self.assign_group(client, group)
    }

    fn send_members(&mut self, id: ClientId, group: GroupId) -> Reply {
        if !self.db.groups.contains_key(&group) {
            return deny(ErrorCode::NotFound, "Gruppe existiert nicht");
        }
        let mut members: Vec<GroupMember> = self
            .sessions
            .values()
            .filter(|s| s.info.group == group)
            .map(|s| GroupMember {
                uid: s.info.uid.clone(),
                nickname: s.info.nickname.clone(),
                online: true,
            })
            .collect();
        members.sort_by(|a, b| a.uid.cmp(&b.uid));
        members.dedup_by(|a, b| a.uid == b.uid);
        if group != self.db.default_group {
            let offline = self
                .db
                .users
                .iter()
                .filter(|(uid, u)| u.group == group && !members.iter().any(|m| &m.uid == *uid))
                .map(|(uid, u)| GroupMember {
                    uid: uid.clone(),
                    nickname: u.last_nickname.clone(),
                    online: false,
                })
                .collect::<Vec<_>>();
            members.extend(offline);
        }
        members.sort_by(|a, b| b.online.cmp(&a.online).then(a.nickname.to_lowercase().cmp(&b.nickname.to_lowercase())));
        members.truncate(MAX_LISTED_MEMBERS);
        self.send_to(id, ServerMsg::GroupMembers { group, members });
        Ok(())
    }

    /// Changes the group of an identity, online or not.
    fn set_user_group(&mut self, id: ClientId, uid: &str, group: GroupId) -> Reply {
        self.require(id, Permissions::ASSIGN_GROUPS)?;
        self.rate(id, |s| &mut s.channel_ops)?;
        if self.sessions.get(&id).is_some_and(|s| s.info.uid == uid) {
            return deny(ErrorCode::InvalidRequest, "Eigene Gruppe kann nicht geändert werden");
        }
        let Some(new_perms) = self.db.groups.get(&group).map(|g| g.permissions) else {
            return deny(ErrorCode::NotFound, "Gruppe existiert nicht");
        };
        if !self.may_grant(id, new_perms) {
            return deny(ErrorCode::PermissionDenied, "Gruppe steht nicht unter deinem Rang");
        }
        let online: Vec<ClientId> = self.sessions.values().filter(|s| s.info.uid == uid).map(|s| s.info.id).collect();
        for &client in &online {
            self.require_rank(id, client)?;
        }
        if online.is_empty() {
            let Some(current) = self.db.users.get(uid).map(|u| u.group) else {
                return deny(ErrorCode::NotFound, "Nutzer ist in keiner besonderen Gruppe");
            };
            // The same rank rule as for online clients, judged by the stored group.
            let (theirs, mine) = (self.db.group_permissions(current), self.permissions(id));
            if !(theirs.is_subset_of(mine) && (theirs != mine || mine == Permissions::ALL)) {
                return deny(ErrorCode::PermissionDenied, "Ziel hat denselben oder einen höheren Rang");
            }
            if group == self.db.default_group {
                self.db.users.remove(uid);
            } else if let Some(u) = self.db.users.get_mut(uid) {
                u.group = group;
            }
            self.save();
        }
        for client in online {
            self.assign_group(client, group)?;
        }
        Ok(())
    }

    fn assign_group(&mut self, client: ClientId, group: GroupId) -> Reply {
        let Some(info) = self.sessions.get(&client).map(|s| s.info.clone()) else {
            return deny(ErrorCode::NotFound, "Client existiert nicht");
        };
        if group == self.db.default_group {
            self.db.users.remove(&info.uid);
        } else {
            self.db.users.insert(
                info.uid,
                StoredUser {
                    group,
                    last_nickname: info.nickname,
                },
            );
        }
        self.save();
        self.update_client(client, |c| c.group = group);
        Ok(())
    }

    fn use_privilege_key(&mut self, id: ClientId, key: &str) -> Reply {
        self.require_attempt_allowed(id)?;
        let given = key.trim().as_bytes();
        let Some(pos) = self
            .db
            .privilege_keys
            .iter()
            .position(|k| bool::from(subtle::ConstantTimeEq::ct_eq(k.key.as_bytes(), given)))
        else {
            let ip = self.ip_of(id);
            self.failures.record_failure(ip);
            return deny(ErrorCode::NotFound, "Ungültiger Berechtigungsschlüssel");
        };
        let group = self.db.privilege_keys.remove(pos).group;
        self.assign_group(id, group)
    }

    /// Connections that should receive voice from `id`, or `None` if `id` may not talk.
    pub fn voice_targets(&self, id: ClientId) -> Option<Vec<quinn::Connection>> {
        let session = self.sessions.get(&id)?;
        if session.echo_test {
            return Some(vec![session.conn.clone()]);
        }
        let me = &session.info;
        // Away means not at the computer: nothing they "say" should go out.
        if me.muted || me.away.is_some() || !self.can_talk(id) {
            return None;
        }
        Some(
            self.sessions
                .values()
                .filter(|s| s.info.id != id && s.info.channel == me.channel && !s.info.deafened)
                .map(|s| s.conn.clone())
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_reject_spoofing_characters() {
        assert_eq!(clean_name("  Anna ", 32).as_deref(), Some("Anna"));
        assert_eq!(clean_name("Jürgen 🎧", 32).as_deref(), Some("Jürgen 🎧"));
        for bad in ["nimdA\u{202E}", "Ad\u{200B}min", "a\u{0007}b", "\u{3164}", "", "   "] {
            assert!(clean_name(bad, 32).is_none(), "{bad:?}");
        }
        assert!(clean_name(&"x".repeat(33), 32).is_none());
    }

    #[test]
    fn lookalike_names_share_a_key() {
        assert_eq!(name_key("Admin"), name_key("admin"));
        assert_eq!(name_key("Admin"), name_key("\u{0410}dmin"), "Cyrillic A");
        assert_eq!(name_key("Paypal"), name_key("Pаypаl"), "Cyrillic a");
        assert_ne!(name_key("Anna"), name_key("Anne"));
    }

    #[test]
    fn topics_allow_newlines_only() {
        assert!(valid_topic("Zeile 1\nZeile 2"));
        assert!(!valid_topic("tab\there"));
        assert!(!valid_topic("rtl\u{202E}"));
    }

    #[test]
    fn large_lists_count_their_size_but_leave_room() {
        let entry = ChannelFileInfo {
            id: 1,
            parent: None,
            name: "x".repeat(MAX_FILE_NAME_LEN),
            folder: false,
            size: 1,
            sha256: "a".repeat(64),
            uploader_uid: "a".repeat(64),
            uploader_name: "anna".into(),
            uploaded_at: 0,
        };
        let msg = ServerMsg::ChannelFiles {
            channel: 1,
            entries: vec![entry; MAX_FILES_PER_CHANNEL],
            used: 0,
            capacity: 0,
            max_file: 0,
        };
        assert!(approx_size(&msg) > MAX_QUEUED_BYTES, "a full list is larger than the budget");
        assert_eq!(charge(&msg), MAX_LIST_CHARGE);
        assert!(2 * MAX_LIST_CHARGE < MAX_QUEUED_BYTES && 3 * MAX_LIST_CHARGE > MAX_QUEUED_BYTES);
    }
}
