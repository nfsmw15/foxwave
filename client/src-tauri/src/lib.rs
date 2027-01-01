//! Tauri client: owns the server connection and audio engine and mirrors the
//! server state to the web UI through events.

mod activity;
mod channel_files;
mod files;
mod identities;
mod migrate;
mod settings;
mod tray;
#[cfg(desktop)]
mod updates;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};
use foxwave_audio::{AudioEngine, FLAG_END};
use foxwave_client_core::protocol::*;
use foxwave_client_core::{connect, fetch_fingerprint, invite_link, parse_invite_link, ConnectError, Event, InviteLink, Session};

use settings::{load_json, save_json, Settings, TransmitMode};

/// A voice packet keeps its sender marked as speaking for this long.
const SPEAKING_TIMEOUT: Duration = Duration::from_millis(300);

#[derive(Clone, Serialize)]
struct GroupView {
    id: GroupId,
    name: String,
    /// Names from [`PERMISSION_NAMES`]; the raw u64 doesn't fit a JS number.
    permissions: Vec<&'static str>,
    /// Strictly below our own rights: we may rename, change or delete it.
    editable: bool,
    /// Within our own rights: we may assign it or create keys for it.
    assignable: bool,
    talk_power: u32,
    /// All rights (Admin): never restricted by channel rules.
    full: bool,
    icon: Icon,
}

/// Permission bits by the names the UI uses.
const PERMISSION_NAMES: [(Permissions, &str); 22] = [
    (Permissions::TALK, "talk"),
    (Permissions::SEND_TEXT, "send_text"),
    (Permissions::CREATE_CHANNEL, "create_channel"),
    (Permissions::EDIT_CHANNEL, "edit_channel"),
    (Permissions::DELETE_CHANNEL, "delete_channel"),
    (Permissions::MOVE_CLIENTS, "move_clients"),
    (Permissions::KICK_CLIENTS, "kick_clients"),
    (Permissions::BAN_CLIENTS, "ban_clients"),
    (Permissions::JOIN_WITHOUT_PASSWORD, "join_without_password"),
    (Permissions::ASSIGN_GROUPS, "assign_groups"),
    (Permissions::MANAGE_GROUPS, "manage_groups"),
    (Permissions::CREATE_INVITES, "create_invites"),
    (Permissions::UPLOAD_FILES, "upload_files"),
    (Permissions::GRANT_TALK, "grant_talk"),
    (Permissions::ASSIGN_CHANNEL_GROUPS, "assign_channel_groups"),
    (Permissions::DELETE_MESSAGES, "delete_messages"),
    (Permissions::CREATE_TEMPORARY_CHANNEL, "create_temporary_channel"),
    (Permissions::CREATE_TEMPORARY_SUBCHANNEL, "create_temporary_subchannel"),
    (Permissions::BROWSE_FILES, "browse_files"),
    (Permissions::UPLOAD_CHANNEL_FILES, "upload_channel_files"),
    (Permissions::MANAGE_FILES, "manage_files"),
    (Permissions::EDIT_SERVER, "edit_server"),
];

#[derive(Clone, Default, Serialize)]
struct PermView {
    talk: bool,
    send_text: bool,
    create_channel: bool,
    edit_channel: bool,
    delete_channel: bool,
    move_clients: bool,
    kick_clients: bool,
    ban_clients: bool,
    assign_groups: bool,
    join_without_password: bool,
    edit_server: bool,
    manage_groups: bool,
    create_invites: bool,
    upload_files: bool,
    grant_talk: bool,
    assign_channel_groups: bool,
    delete_messages: bool,
    create_temporary_channel: bool,
    browse_files: bool,
    upload_channel_files: bool,
    manage_files: bool,
}

impl From<Permissions> for PermView {
    fn from(p: Permissions) -> Self {
        Self {
            talk: p.contains(Permissions::TALK),
            send_text: p.contains(Permissions::SEND_TEXT),
            create_channel: p.contains(Permissions::CREATE_CHANNEL),
            edit_channel: p.contains(Permissions::EDIT_CHANNEL),
            delete_channel: p.contains(Permissions::DELETE_CHANNEL),
            move_clients: p.contains(Permissions::MOVE_CLIENTS),
            kick_clients: p.contains(Permissions::KICK_CLIENTS),
            ban_clients: p.contains(Permissions::BAN_CLIENTS),
            join_without_password: p.contains(Permissions::JOIN_WITHOUT_PASSWORD),
            assign_groups: p.contains(Permissions::ASSIGN_GROUPS),
            edit_server: p.contains(Permissions::EDIT_SERVER),
            manage_groups: p.contains(Permissions::MANAGE_GROUPS),
            create_invites: p.contains(Permissions::CREATE_INVITES),
            upload_files: p.contains(Permissions::UPLOAD_FILES),
            grant_talk: p.contains(Permissions::GRANT_TALK),
            assign_channel_groups: p.contains(Permissions::ASSIGN_CHANNEL_GROUPS),
            delete_messages: p.contains(Permissions::DELETE_MESSAGES),
            create_temporary_channel: p.contains(Permissions::CREATE_TEMPORARY_CHANNEL),
            browse_files: p.contains(Permissions::BROWSE_FILES),
            upload_channel_files: p.contains(Permissions::UPLOAD_CHANNEL_FILES),
            manage_files: p.contains(Permissions::MANAGE_FILES),
        }
    }
}

/// Everything the UI needs to render the server view.
#[derive(Clone, Default, Serialize)]
struct Snapshot {
    connected: bool,
    /// Full rights on every virtual server of this instance.
    instance_admin: bool,
    address: String,
    fingerprint: String,
    server_name: String,
    description: String,
    max_clients: usize,
    has_password: bool,
    /// Channels have file storage on this server.
    channel_files: bool,
    server_icon: Icon,
    my_id: ClientId,
    default_channel: ChannelId,
    channels: Vec<ChannelInfo>,
    clients: Vec<ClientInfo>,
    groups: Vec<GroupView>,
    perms: PermView,
    /// Enough talk power (or permission) to be heard in our channel.
    can_talk_here: bool,
    server_version: String,
    channel_groups: Vec<GroupView>,
    default_channel_group: GroupId,
    /// Our rights in each channel (server group plus channel group).
    channel_perms: HashMap<ChannelId, PermView>,
}

#[derive(Clone, Serialize)]
struct ChatEvent {
    /// 0 for lines the client makes up itself.
    id: MessageId,
    target: TextTarget,
    from: ClientId,
    from_name: String,
    text: String,
    time_ms: u64,
    system: bool,
    attachment: Option<Attachment>,
}

#[derive(Clone, Serialize)]
struct ChannelFilesEvent {
    channel: ChannelId,
    entries: Vec<ChannelFileInfo>,
    used: u64,
    capacity: u64,
    max_file: u64,
}

#[derive(Clone, Serialize)]
struct MessageRemovedEvent {
    id: MessageId,
    removed_by: Option<String>,
}

#[derive(Clone, Serialize)]
struct MessageEditedEvent {
    id: MessageId,
    text: String,
}

#[derive(Clone, Serialize)]
struct ChannelGroupMembersEvent {
    channel: ChannelId,
    members: Vec<ChannelGroupMember>,
}

#[derive(Clone, Serialize)]
struct KnownClientsEvent {
    total: u32,
    offset: u32,
    entries: Vec<KnownClient>,
}

#[derive(Clone, Serialize)]
struct GroupMembersEvent {
    group: GroupId,
    members: Vec<GroupMember>,
}

#[derive(Clone, Serialize)]
struct ChannelDescriptionEvent {
    channel: ChannelId,
    mark: u32,
    text: String,
}

#[derive(Clone, Serialize)]
struct ProfileEvent {
    client: ClientId,
    about: String,
    connected_secs: u64,
}

#[derive(Clone, Serialize)]
struct Notice {
    level: &'static str,
    text: String,
}

#[derive(Clone, Serialize)]
struct HistoryEvent {
    channel: Option<ChannelId>,
    entries: Vec<HistoryEntry>,
}

#[derive(Clone, Serialize)]
struct VServerListEvent {
    vservers: Vec<VServerInfo>,
    settings: InstanceSettings,
    admins: Vec<InstanceAdminInfo>,
}

#[derive(Clone, Serialize)]
struct VServerKeyEvent {
    id: u32,
    key: String,
}

#[derive(Clone, Serialize)]
struct PokeEvent {
    from: ClientId,
    from_name: String,
    message: String,
}

#[derive(Clone, Serialize)]
struct IconEvent {
    id: String,
    url: String,
}

#[derive(Serialize)]
struct Devices {
    inputs: Vec<DeviceView>,
    outputs: Vec<DeviceView>,
}

#[derive(Serialize)]
struct DeviceView {
    id: String,
    name: String,
}

#[derive(Serialize)]
struct Bootstrap {
    settings: Settings,
    uid: String,
    snapshot: Snapshot,
    tabs: TabsEvent,
}

struct Active {
    /// Identity this connection uses.
    identity: String,
    server_version: String,
    channel_groups: BTreeMap<GroupId, GroupInfo>,
    default_channel_group: GroupId,
    /// Our own channel group assignments.
    my_channel_groups: HashMap<ChannelId, GroupId>,
    generation: u64,
    session: Session,
    address: String,
    server: ServerInfo,
    instance_admin: bool,
    my_id: ClientId,
    default_channel: ChannelId,
    channels: BTreeMap<ChannelId, ChannelInfo>,
    clients: BTreeMap<ClientId, ClientInfo>,
    groups: BTreeMap<GroupId, GroupInfo>,
}

/// A live connection to send transfers over.
pub(crate) struct Connection {
    pub tab: TabId,
    pub generation: u64,
    pub session: Session,
}

impl Active {
    /// Tells servers apart whatever address was typed: the certificate and
    /// the virtual server.
    fn server_id(&self) -> String {
        let vserver = foxwave_client_core::split_vserver(&self.address).1.to_lowercase();
        format!("{}/{vserver}", self.session.fingerprint)
    }

    /// Voice may only come from people in our channel (or from ourselves,
    /// for the server echo test); a server can't invent speakers.
    fn may_speak_to_us(&self, from: ClientId) -> bool {
        let my_channel = self.clients.get(&self.my_id).map(|c| c.channel);
        from == self.my_id || self.clients.get(&from).is_some_and(|c| Some(c.channel) == my_channel)
    }

    /// Codec of the channel we're in.
    fn my_codec(&self) -> Codec {
        self.clients
            .get(&self.my_id)
            .and_then(|me| self.channels.get(&me.channel))
            .map(|ch| ch.codec)
            .unwrap_or_default()
    }

    /// Our channel group in a channel: assigned there or on a parent.
    fn my_channel_group(&self, channel: ChannelId) -> GroupId {
        let mut current = Some(channel);
        for _ in 0..=self.channels.len() {
            let Some(c) = current else { break };
            if let Some(g) = self.my_channel_groups.get(&c).filter(|g| self.channel_groups.contains_key(g)) {
                return *g;
            }
            current = self.channels.get(&c).and_then(|ch| ch.parent);
        }
        self.default_channel_group
    }

    /// Our rights in a channel: server group plus channel group (same rule as the server).
    fn perms_in(&self, server: Permissions, channel: ChannelId) -> Permissions {
        if server == Permissions::ALL {
            return server;
        }
        let granted = self
            .channel_groups
            .get(&self.my_channel_group(channel))
            .map_or(Permissions::NONE, |g| Permissions(g.permissions.0 & Permissions::CHANNEL_SCOPED.0));
        server.union(granted)
    }

    /// Our rights in a channel for the UI. The two rights to create channels
    /// mean creating below it there, with the channel's access list applied
    /// (same rule as the server).
    fn channel_view(&self, server: Permissions, my_group: Option<GroupId>, channel: ChannelId) -> PermView {
        let mut view = PermView::from(self.perms_in(server, channel));
        if server == Permissions::ALL {
            return view;
        }
        let in_channel = self.perms_in(Permissions::NONE, channel);
        let list = self.channels.get(&channel).and_then(|c| c.access.subchannels.as_ref());
        let listed = list.is_some_and(|groups| my_group.is_some_and(|g| groups.contains(&g)));
        let (mut temporary, every) = Permissions::may_create_below(server, in_channel, listed);
        // 1.0.0-beta.5 doesn't know the separate right yet.
        if self.server_version == "1.0.0-beta.5" {
            temporary |= server.contains(Permissions::CREATE_TEMPORARY_CHANNEL);
        }
        // The list doesn't limit what the channel group grants.
        let open = list.is_none() || listed;
        view.create_channel = (every && open) || in_channel.contains(Permissions::CREATE_CHANNEL);
        view.create_temporary_channel = (temporary && open)
            || view.create_channel
            || in_channel.contains(Permissions::CREATE_TEMPORARY_CHANNEL);
        view
    }

    fn group_view(g: &GroupInfo, perms: Permissions) -> GroupView {
        GroupView {
            id: g.id,
            name: g.name.clone(),
            permissions: PERMISSION_NAMES
                .iter()
                .filter(|(p, _)| g.permissions.contains(*p))
                .map(|(_, n)| *n)
                .collect(),
            // Strictly below us; a full admin may also restyle full-rights groups.
            editable: (g.permissions.is_subset_of(perms) && g.permissions != perms)
                || (perms == Permissions::ALL && g.permissions == Permissions::ALL),
            assignable: g.permissions.is_subset_of(perms) && (g.permissions != perms || perms == Permissions::ALL),
            talk_power: g.talk_power,
            full: g.permissions == Permissions::ALL,
            icon: g.icon.clone(),
        }
    }

    /// Mirrors the server's rule, for showing it in the UI.
    fn can_talk_here(&self, perms: Permissions) -> bool {
        let Some(me) = self.clients.get(&self.my_id) else {
            return false;
        };
        if !perms.contains(Permissions::TALK) {
            return false;
        }
        let needed = self.channels.get(&me.channel).map_or(0, |c| c.needed_talk_power);
        if needed == SILENT_CHANNEL {
            return false;
        }
        if perms == Permissions::ALL || me.talker {
            return true;
        }
        self.groups.get(&me.group).map_or(0, |g| g.talk_power) >= needed
    }

    fn snapshot(&self) -> Snapshot {
        let my_group = self.clients.get(&self.my_id).map(|c| c.group);
        let perms = if self.instance_admin {
            Permissions::ALL
        } else {
            my_group
                .and_then(|g| self.groups.get(&g))
                .map(|g| g.permissions)
                .unwrap_or_default()
        };
        Snapshot {
            connected: true,
            instance_admin: self.instance_admin,
            address: self.address.clone(),
            fingerprint: self.session.fingerprint.clone(),
            server_name: self.server.name.clone(),
            description: self.server.description.clone(),
            max_clients: self.server.max_clients,
            has_password: self.server.has_password,
            server_icon: self.server.icon.clone(),
            channel_files: self.server.channel_files,
            my_id: self.my_id,
            default_channel: self.default_channel,
            channels: self.channels.values().cloned().collect(),
            clients: self.clients.values().cloned().collect(),
            groups: self.groups.values().map(|g| Self::group_view(g, perms)).collect(),
            perms: perms.into(),
            can_talk_here: self.can_talk_here(perms),
            server_version: self.server_version.clone(),
            channel_groups: self
                .channel_groups
                .values()
                .map(|g| {
                    let mut v = Self::group_view(g, perms);
                    // Channel groups only need to be within our rights to be edited.
                    v.editable = perms == Permissions::ALL || g.permissions.is_subset_of(perms);
                    v
                })
                .collect(),
            default_channel_group: self.default_channel_group,
            channel_perms: self
                .channels
                .keys()
                .map(|c| (*c, self.channel_view(perms, my_group, *c)))
                .collect(),
        }
    }
}

/// What a global key does.
#[derive(Clone, Copy, Debug)]
enum Hotkey {
    Ptt,
    Mute,
    Deafen,
    Away,
}

/// Server tabs are numbered from 1; 0 never names a tab.
pub type TabId = u32;

/// One server tab: its connection (or a reconnect in progress) and state.
#[derive(Default)]
struct Tab {
    active: Option<Active>,
    /// Set while connected (or reconnecting) by the user's choice.
    resume: Option<Resume>,
    /// Bumped whenever the user connects or disconnects in this tab,
    /// cancelling its reconnect loop.
    epoch: u64,
    /// The server removed us on purpose; don't reconnect.
    kicked: bool,
    connected_since: Option<Instant>,
    /// Consecutive short-lived connections; the next backoff starts here.
    reconnect_streak: u32,
    /// Microphone state before going away, restored on return.
    muted_before_away: Option<bool>,
    connection: ConnectionState,
    /// Cuts the wait before the next reconnect attempt short.
    wake: Arc<tokio::sync::Notify>,
}

impl Tab {
    fn info(&self, id: TabId) -> TabInfo {
        let title = match (&self.active, &self.resume) {
            (Some(a), _) if !a.server.name.is_empty() => a.server.name.clone(),
            (Some(a), _) => a.address.clone(),
            (None, Some(r)) => r.address.clone(),
            (None, None) => "Nicht verbunden".into(),
        };
        TabInfo {
            id,
            title,
            connection: self.connection.clone(),
            server_icon: self.active.as_ref().map(|a| a.server.icon.clone()).unwrap_or_default(),
        }
    }
}

#[derive(Clone, Serialize)]
struct TabInfo {
    id: TabId,
    title: String,
    connection: ConnectionState,
    server_icon: Icon,
}

#[derive(Clone, Serialize)]
struct TabsEvent {
    tabs: Vec<TabInfo>,
    focused: TabId,
}

/// An event that belongs to one tab.
#[derive(Clone, Serialize)]
struct TabPayload<T> {
    tab: TabId,
    data: T,
}

/// Speakers of all tabs share one audio engine; their ids are kept apart
/// by putting the tab number in the high bits.
fn speaker_key(tab: TabId, client: ClientId) -> u32 {
    ((tab & 0xFFF) << 20) | (client & 0xF_FFFF)
}

pub struct App {
    handle: AppHandle,
    identities: Mutex<identities::Identities>,
    dir: PathBuf,
    settings: Mutex<Settings>,
    /// Pinned certificate fingerprints by server address.
    known_servers: Mutex<HashMap<String, String>>,
    /// Lock order: `tabs`, then `audio`; never the other way round.
    tabs: Mutex<BTreeMap<TabId, Tab>>,
    /// The tab in front: the only one we talk in.
    focused: AtomicU32,
    next_tab: AtomicU32,
    generation: AtomicU64,
    audio: Mutex<Option<AudioEngine>>,
    /// Where captured voice goes: the focused tab's session. Read by the
    /// audio thread, so it never needs the `tabs` lock.
    voice_target: Arc<Mutex<Option<Session>>>,
    /// Settings dialog wants the microphone level without a connection.
    preview: AtomicBool,
    /// Microphone test active; reapplied when the engine restarts.
    loopback: AtomicBool,
    /// Server echo test active in the focused tab.
    echo_test: AtomicBool,
    speaking: Mutex<HashMap<(TabId, ClientId), Instant>>,
    /// Custom icons as data URLs, keyed by content hash (valid across servers).
    icons: Mutex<HashMap<String, String>>,
    /// Icons we asked for; anything else a server sends is dropped.
    icon_requests: Mutex<HashSet<String>>,
    avatar_requests: Mutex<HashSet<String>>,
    /// The tray icon exists, so hiding the window on close is safe.
    tray_ok: AtomicBool,
    tray_state: Mutex<tray::TrayState>,
    #[cfg(target_os = "linux")]
    sni: Mutex<Option<ksni::Handle<tray::sni::SniTray>>>,
    window_focused: AtomicBool,
    /// An invite link that opened the app, until the UI picks it up.
    pending_link: Mutex<Option<String>>,
    /// Registered global keys by shortcut id.
    hotkeys: Mutex<HashMap<u32, Hotkey>>,
    transfers: files::Transfers,
    /// Uploads and downloads of channel files.
    file_queue: channel_files::Queue,
    /// Status text for what's running right now, shown instead of our own.
    activity: Mutex<Option<String>>,
    /// The settings for it changed.
    activity_changed: tokio::sync::Notify,
    #[cfg(desktop)]
    updates: updates::Updates,
}

/// What's needed to reconnect after the connection drops.
#[derive(Clone)]
struct Resume {
    /// Identity the tab is connected with.
    identity: String,
    address: String,
    nickname: String,
    password: Option<String>,
    channel: Option<ChannelId>,
    /// Passwords the user entered for channels, to rejoin after reconnecting.
    channel_passwords: HashMap<ChannelId, String>,
    muted: bool,
    deafened: bool,
}

/// Connection state shown in the status bar and on the tab.
#[derive(Clone, Default, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum ConnectionState {
    Connected,
    Reconnecting {
        attempt: u32,
        delay_secs: u64,
    },
    #[default]
    Disconnected,
}

struct ConnectFailure {
    message: String,
    /// Retrying can't help (ban, wrong password, changed certificate, old version).
    fatal: bool,
}

/// Longest wait between reconnect attempts.
const MAX_RECONNECT_DELAY_SECS: u64 = 30;
/// A connection must hold this long before the reconnect backoff resets, so
/// a server that drops us right after connecting can't force a tight loop.
const STABLE_CONNECTION: Duration = Duration::from_secs(30);
/// Server tabs open at once.
const MAX_TABS: usize = 16;

/// Cached custom icons at most (each up to ~22 KB as data URL).
const MAX_CACHED_ICONS: usize = 512;

/// True if `text` mentions `nickname` as "@nickname" (case-insensitive) and
/// the name isn't just the start of a longer word ("@Max" doesn't match "@Maxi").
fn mentions(text: &str, nickname: &str) -> bool {
    if nickname.is_empty() {
        return false;
    }
    let text = text.to_lowercase();
    let needle = format!("@{}", nickname.to_lowercase());
    let mut from = 0;
    while let Some(pos) = text[from..].find(&needle) {
        let end = from + pos + needle.len();
        if text[end..].chars().next().is_none_or(|c| !c.is_alphanumeric() && c != '_') {
            return true;
        }
        from = end;
    }
    false
}

/// "2026-10-20 06:33:13 UTC" without a date library.
fn utc_timestamp() -> String {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (days, rest) = (secs / 86_400, secs % 86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Certificates belong to the instance, so pins ignore the virtual server name.
fn server_key(address: &str) -> String {
    foxwave_client_core::split_vserver(address).0.to_lowercase()
}

impl App {
    fn new(handle: AppHandle) -> anyhow::Result<Self> {
        let dir = handle.path().app_config_dir()?;
        std::fs::create_dir_all(&dir)?;
        let identities = identities::Identities::load(&dir)?;
        let settings: Settings = load_json(&dir.join("settings.json"));
        let known_servers = load_json(&dir.join("known_servers.json"));
        Ok(Self {
            handle,
            identities: Mutex::new(identities),
            dir,
            settings: Mutex::new(settings),
            known_servers: Mutex::new(known_servers),
            tabs: Mutex::new(BTreeMap::from([(1, Tab::default())])),
            focused: AtomicU32::new(1),
            next_tab: AtomicU32::new(2),
            generation: AtomicU64::new(0),
            audio: Mutex::new(None),
            voice_target: Arc::new(Mutex::new(None)),
            preview: AtomicBool::new(false),
            loopback: AtomicBool::new(false),
            echo_test: AtomicBool::new(false),
            speaking: Mutex::new(HashMap::new()),
            icons: Mutex::new(HashMap::new()),
            icon_requests: Mutex::new(HashSet::new()),
            avatar_requests: Mutex::new(HashSet::new()),
            tray_ok: AtomicBool::new(false),
            tray_state: Mutex::new(tray::TrayState::default()),
            #[cfg(target_os = "linux")]
            sni: Mutex::new(None),
            window_focused: AtomicBool::new(true),
            pending_link: Mutex::new(None),
            hotkeys: Mutex::new(HashMap::new()),
            transfers: files::Transfers::default(),
            file_queue: channel_files::Queue::default(),
            activity: Mutex::new(None),
            activity_changed: tokio::sync::Notify::new(),
            #[cfg(desktop)]
            updates: updates::Updates::default(),
        })
    }

    fn emit<S: Serialize + Clone>(&self, event: &str, payload: S) {
        if let Err(e) = self.handle.emit(event, payload) {
            tracing::warn!("emit {event}: {e}");
        }
    }

    fn emit_tab<S: Serialize + Clone>(&self, tab: TabId, event: &str, data: S) {
        self.emit(event, TabPayload { tab, data });
    }

    fn notice(&self, level: &'static str, text: impl Into<String>) {
        self.emit("notice", Notice { level, text: text.into() });
    }

    fn focused(&self) -> TabId {
        self.focused.load(Ordering::SeqCst)
    }

    /// Runs `f` on a tab's live connection, if it has one.
    fn with_active<R>(&self, tab: TabId, f: impl FnOnce(&mut Active) -> R) -> Option<R> {
        self.tabs.lock().unwrap().get_mut(&tab).and_then(|t| t.active.as_mut()).map(f)
    }

    /// A connection to this very server, preferably in `tab`.
    fn connection_to(&self, server_id: &str, tab: TabId) -> Option<Connection> {
        let tabs = self.tabs.lock().unwrap();
        let connection = |(id, t): (&TabId, &Tab)| {
            let a = t.active.as_ref().filter(|a| a.server_id() == server_id)?;
            Some(Connection { tab: *id, generation: a.generation, session: a.session.clone() })
        };
        tabs.get_key_value(&tab).and_then(connection).or_else(|| tabs.iter().find_map(connection))
    }

    /// The servers connected right now.
    fn connected_servers(&self) -> HashSet<String> {
        self.tabs.lock().unwrap().values().filter_map(|t| t.active.as_ref()).map(Active::server_id).collect()
    }

    fn snapshot(&self, tab: TabId) -> Snapshot {
        self.with_active(tab, |a| a.snapshot()).unwrap_or_default()
    }

    fn emit_snapshot(&self, tab: TabId) {
        let snap = self.snapshot(tab);
        self.emit_tab(tab, "snapshot", snap);
    }

    fn tabs_event(&self) -> TabsEvent {
        let tabs = self.tabs.lock().unwrap();
        TabsEvent {
            tabs: tabs.iter().map(|(id, t)| t.info(*id)).collect(),
            focused: self.focused(),
        }
    }

    fn emit_tabs(&self) {
        let ev = self.tabs_event();
        self.emit("tabs", ev);
    }

    fn set_connection(&self, tab: TabId, state: ConnectionState) {
        if let Some(t) = self.tabs.lock().unwrap().get_mut(&tab) {
            t.connection = state.clone();
        }
        self.emit_tab(tab, "connection", state);
        self.emit_tabs();
    }

    fn system_chat(&self, tab: TabId, text: String) {
        self.emit_tab(
            tab,
            "chat",
            ChatEvent {
                id: 0,
                target: TextTarget::Server,
                from: 0,
                from_name: String::new(),
                text,
                time_ms: now_ms(),
                system: true,
                attachment: None,
            },
        );
    }

    /// Appends a line to `connection.log` in the config folder, so failed
    /// connections can be looked at afterwards (kept small: one old file).
    fn log_connection(&self, text: &str) {
        use std::io::Write;
        let path = self.dir.join("connection.log");
        if std::fs::metadata(&path).is_ok_and(|m| m.len() > 256 * 1024) {
            let _ = std::fs::rename(&path, self.dir.join("connection.log.old"));
        }
        let line = format!("{} {}\n", utc_timestamp(), text.replace('\n', " "));
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
            let _ = f.write_all(line.as_bytes());
        }
        tracing::info!("{text}");
    }

    fn save_settings_file(&self) {
        let settings = self.settings.lock().unwrap().clone();
        if let Err(e) = save_json(&self.dir.join("settings.json"), &settings) {
            self.notice("error", format!("Einstellungen nicht gespeichert: {e:#}"));
        }
    }

    /// (Re)starts the audio engine. Voice goes to whatever `voice_target`
    /// names, so switching tabs never needs a restart.
    fn start_audio(&self) {
        // Release the devices before reopening them.
        let old = self.audio.lock().unwrap().take();
        drop(old);
        let settings = self.settings.lock().unwrap().clone();
        let volumes: Vec<(u32, f32)> = self
            .tabs
            .lock()
            .unwrap()
            .iter()
            .flat_map(|(tab, t)| {
                t.active.iter().flat_map(move |a| {
                    a.clients.values().map(move |c| (*tab, c.id, c.uid.clone())).collect::<Vec<_>>()
                })
            })
            .filter_map(|(tab, id, uid)| settings.volume_for(&uid).map(|v| (speaker_key(tab, id), v)))
            .collect();
        let target = self.voice_target.clone();
        let engine = AudioEngine::start(&settings.audio(), move |frame| {
            if let Some(s) = target.lock().unwrap().as_ref() {
                let _ = s.send_voice(frame.seq, frame.flags, frame.opus);
            }
        });
        match engine {
            Ok(engine) => {
                for (key, v) in volumes {
                    engine.set_user_volume(key, v);
                }
                engine.set_loopback(self.loopback.load(Ordering::Relaxed));
                engine.set_echo_test(self.echo_test.load(Ordering::Relaxed));
                *self.audio.lock().unwrap() = Some(engine);
                self.apply_focus_to_audio();
            }
            Err(e) => {
                self.notice("error", format!("Audio konnte nicht gestartet werden: {e:#}"));
            }
        }
    }

    fn stop_audio(&self) {
        // Stopping waits for the devices: not while holding the lock, or the
        // window freezes with a slow one.
        let old = self.audio.lock().unwrap().take();
        drop(old);
        self.speaking.lock().unwrap().clear();
    }

    /// Runs the engine while any tab is connected (or the settings preview
    /// needs it) and points it at the focused tab.
    fn sync_audio(&self) {
        let any = self.tabs.lock().unwrap().values().any(|t| t.active.is_some());
        let running = self.audio.lock().unwrap().is_some();
        if (any || self.preview.load(Ordering::Relaxed)) && !running {
            self.start_audio();
        } else if !any && running && !self.preview.load(Ordering::Relaxed) {
            *self.voice_target.lock().unwrap() = None;
            self.stop_audio();
        } else {
            self.apply_focus_to_audio();
        }
    }

    /// Microphone, mute state and codec follow the focused tab. Without a
    /// connection there, nothing is sent.
    fn apply_focus_to_audio(&self) {
        let focused = self.focused();
        let state = self.with_active(focused, |a| {
            let me = a.clients.get(&a.my_id).cloned();
            let silent = me
                .as_ref()
                .and_then(|m| a.channels.get(&m.channel))
                .is_some_and(|c| c.needed_talk_power == SILENT_CHANNEL);
            (a.session.clone(), me, a.my_codec(), silent)
        });
        let (session, muted, deafened, codec) = match state {
            // In a silent channel nothing is sent (the server would drop it anyway).
            Some((_, me, codec, true)) => (None, true, me.as_ref().is_some_and(|m| m.deafened), codec),
            Some((session, me, codec, false)) => (
                Some(session),
                me.as_ref().is_some_and(|m| m.muted),
                me.as_ref().is_some_and(|m| m.deafened),
                codec,
            ),
            // Nothing is sent without a session; the meter keeps working.
            None => (None, false, false, Codec::DEFAULT),
        };
        *self.voice_target.lock().unwrap() = session;
        if let Some(audio) = self.audio.lock().unwrap().as_ref() {
            audio.set_muted(muted);
            audio.set_deafened(deafened);
            audio.set_codec(codec.kind == CodecKind::Music, codec.bitrate());
        }
    }

    /// Opens an empty tab and brings it to the front.
    fn new_tab(&self) -> Result<TabId, String> {
        let id = {
            let mut tabs = self.tabs.lock().unwrap();
            if tabs.len() >= MAX_TABS {
                return Err(format!("Höchstens {MAX_TABS} Server-Tabs"));
            }
            let id = self.next_tab.fetch_add(1, Ordering::SeqCst);
            tabs.insert(id, Tab::default());
            id
        };
        self.focus_tab(id);
        Ok(id)
    }

    /// Brings a tab to the front: from now on we talk there.
    fn focus_tab(&self, tab: TabId) {
        if !self.tabs.lock().unwrap().contains_key(&tab) {
            return;
        }
        let old = self.focused.swap(tab, Ordering::SeqCst);
        if old != tab {
            close_tab_windows(&self.handle);
        }
        if old != tab && self.echo_test.swap(false, Ordering::Relaxed) {
            // The echo test belongs to the tab we leave.
            let _ = self.send_to(old, ClientMsg::SetEchoTest { on: false });
            if let Some(audio) = self.audio.lock().unwrap().as_ref() {
                audio.set_echo_test(false);
            }
        }
        self.apply_focus_to_audio();
        self.emit_tabs();
    }

    /// Disconnects and removes a tab; there is always at least one.
    fn close_tab(&self, tab: TabId) {
        self.disconnect(tab);
        let next = {
            let mut tabs = self.tabs.lock().unwrap();
            if tabs.len() > 1 {
                tabs.remove(&tab);
            }
            let after = tabs.range(tab..).next().or_else(|| tabs.range(..tab).next_back());
            after.map(|(id, _)| *id)
        };
        if self.focused() == tab || !self.tabs.lock().unwrap().contains_key(&self.focused()) {
            if let Some(next) = next {
                self.focus_tab(next);
            }
        }
        self.emit_tabs();
    }

    /// Connects on the user's request; cancels any reconnect in progress.
    async fn connect(
        self: &Arc<Self>,
        tab: TabId,
        address: String,
        nickname: String,
        password: Option<String>,
        fingerprint: Option<String>,
        invite: Option<String>,
        identity: Option<String>,
    ) -> Result<(), String> {
        // The favorite's identity, else the default one.
        let identity = identity
            .filter(|id| self.identities.lock().unwrap().exists(id))
            .unwrap_or_else(|| self.settings.lock().unwrap().default_identity.clone());
        let epoch = {
            let mut tabs = self.tabs.lock().unwrap();
            let t = tabs.get_mut(&tab).ok_or("Tab existiert nicht")?;
            t.epoch += 1;
            t.reconnect_streak = 0;
            t.resume = None;
            t.epoch
        };
        self.drop_connection(tab);
        let address = address.trim().to_string();
        // From an invite link: the expected certificate, if none is pinned yet.
        let fingerprint = fingerprint
            .map(|f| f.trim().to_ascii_lowercase())
            .filter(|f| f.len() == 64 && f.bytes().all(|b| b.is_ascii_hexdigit()));
        // First contact without a fingerprint from an invite link: the user
        // confirms the certificate before password or identity go out.
        let known = self.known_servers.lock().unwrap().contains_key(&server_key(&address));
        if !known && fingerprint.is_none() {
            let seen = fetch_fingerprint(&address).await.map_err(|e| format!("{e:#}"))?;
            return Err(format!("NEW_SERVER:{seen}"));
        }
        if let Err(f) = self
            .connect_inner(tab, epoch, &identity, address.clone(), nickname.clone(), password.clone(), fingerprint, invite)
            .await
        {
            self.log_connection(&format!("Verbinden mit {address} fehlgeschlagen: {}", f.message));
            return Err(f.message);
        }
        self.log_connection(&format!("Verbunden mit {address}"));
        if let Some(t) = self.tabs.lock().unwrap().get_mut(&tab).filter(|t| t.epoch == epoch) {
            t.resume = Some(Resume {
                identity,
                address,
                nickname,
                password,
                channel: None,
                channel_passwords: HashMap::new(),
                muted: false,
                deafened: false,
            });
        }
        self.emit_tabs();
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn connect_inner(
        self: &Arc<Self>,
        tab: TabId,
        epoch: u64,
        identity_id: &str,
        address: String,
        nickname: String,
        password: Option<String>,
        link_fingerprint: Option<String>,
        invite: Option<String>,
    ) -> Result<(), ConnectFailure> {
        let key = server_key(&address);
        let known = self.known_servers.lock().unwrap().get(&key).cloned();
        let newly_pinned = known.is_none();
        let pinned = known.or(link_fingerprint);
        let identity = self.identities.lock().unwrap().get(identity_id).map_err(|e| ConnectFailure {
            message: format!("{e:#}"),
            fatal: true,
        })?;
        let counter_before = identity.counter();
        let result = connect(
            &address,
            &nickname,
            &identity,
            pinned.as_deref(),
            password.as_deref(),
            invite.as_deref(),
        )
        .await;
        // The server may have made us raise our identity's security level.
        if identity.counter() != counter_before {
            if let Err(e) = self.identities.lock().unwrap().save(identity_id, &identity) {
                tracing::warn!("saving identity: {e:#}");
            }
        }
        let connected = result.map_err(|e| match e {
            ConnectError::FingerprintMismatch { actual, .. } => ConnectFailure {
                message: format!("FINGERPRINT_MISMATCH:{actual}"),
                fatal: true,
            },
            ConnectError::Rejected { code, message } => ConnectFailure {
                fatal: matches!(
                    code,
                    ErrorCode::Banned
                        | ErrorCode::WrongServerPassword
                        | ErrorCode::VersionMismatch
                        | ErrorCode::AuthFailed
                        | ErrorCode::SecurityLevelTooLow(_)
                        | ErrorCode::InvalidRequest
                        | ErrorCode::InvalidInvite
                ),
                message: match code {
                    ErrorCode::VersionMismatch => message,
                    _ => format!("Server lehnt ab: {message}"),
                },
            },
            other => ConnectFailure {
                message: format!("{other:#}"),
                fatal: false,
            },
        })?;

        if newly_pinned {
            let mut known = self.known_servers.lock().unwrap();
            known.insert(key, connected.session.fingerprint.clone());
            if let Err(e) = save_json(&self.dir.join("known_servers.json"), &*known) {
                tracing::warn!("saving known servers: {e:#}");
            }
        }
        {
            let mut s = self.settings.lock().unwrap();
            s.nickname = nickname;
            s.last_address = address.clone();
        }
        self.save_settings_file();

        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let w = connected.welcome;
        let installed = {
            let mut tabs = self.tabs.lock().unwrap();
            match tabs.get_mut(&tab).filter(|t| t.epoch == epoch) {
                Some(t) => {
                    t.kicked = false;
                    t.connected_since = Some(Instant::now());
                    t.active = Some(Active {
                        identity: identity_id.to_string(),
                        server_version: w.server_version.clone(),
                        channel_groups: w.channel_groups.iter().map(|g| (g.id, g.clone())).collect(),
                        default_channel_group: w.default_channel_group,
                        my_channel_groups: w.my_channel_groups.iter().copied().collect(),
                        generation,
                        session: connected.session.clone(),
                        address,
                        server: w.server.clone(),
                        instance_admin: w.instance_admin,
                        my_id: w.your_id,
                        default_channel: w.default_channel,
                        channels: w.channels.into_iter().map(|c| (c.id, c)).collect(),
                        clients: w.clients.into_iter().map(|c| (c.id, c)).collect(),
                        groups: w.groups.into_iter().map(|g| (g.id, g)).collect(),
                    });
                    true
                }
                None => false,
            }
        };
        if !installed {
            // The user closed the tab, disconnected or chose another server
            // while we were connecting.
            connected.session.close();
            return Err(ConnectFailure {
                message: "Verbinden abgebrochen".into(),
                fatal: true,
            });
        }
        self.sync_audio();
        self.send_profile(tab, false);
        self.emit_snapshot(tab);
        self.set_connection(tab, ConnectionState::Connected);
        if !w.server.description.is_empty() {
            self.system_chat(tab, w.server.description);
        }

        let app = self.clone();
        let mut events = connected.events;
        tauri::async_runtime::spawn(async move {
            while let Some(ev) = events.recv().await {
                if !app.handle_event(tab, generation, ev) {
                    break;
                }
            }
        });
        // Transfers may have been waiting for this server.
        channel_files::pump(self);
        Ok(())
    }

    /// An invite link arrived (start argument, browser, second launch):
    /// show the window and offer it in the connect dialog.
    fn open_invite_link(&self, url: &str) {
        if parse_invite_link(url).is_none() {
            return;
        }
        *self.pending_link.lock().unwrap() = Some(url.trim().to_string());
        show_main_window(&self.handle);
        self.emit("invite-link", ());
    }

    /// Disconnects a tab on the user's request; stops reconnecting.
    fn disconnect(&self, tab: TabId) {
        if let Some(t) = self.tabs.lock().unwrap().get_mut(&tab) {
            t.epoch += 1;
            t.resume = None;
        }
        self.drop_connection(tab);
        self.set_connection(tab, ConnectionState::Disconnected);
    }

    /// True if a tab is connected (or reconnecting) with this identity.
    fn identity_in_use(&self, id: &str) -> bool {
        self.tabs.lock().unwrap().values().any(|t| {
            t.active.as_ref().is_some_and(|a| a.identity == id) || t.resume.as_ref().is_some_and(|r| r.identity == id)
        })
    }

    fn disconnect_all(&self) {
        let ids: Vec<TabId> = self.tabs.lock().unwrap().keys().copied().collect();
        for tab in ids {
            self.disconnect(tab);
        }
    }

    fn drop_connection(&self, tab: TabId) {
        let old = self.tabs.lock().unwrap().get_mut(&tab).and_then(|t| t.active.take());
        // Nothing announced to one server may go to another.
        self.transfers.connection_lost(tab);
        channel_files::connection_lost(&files::app_arc(self), tab);
        if let Some(a) = old {
            a.session.close();
            self.speaking.lock().unwrap().retain(|(t, _), _| *t != tab);
            if let Some(audio) = self.audio.lock().unwrap().as_ref() {
                for id in a.clients.keys() {
                    audio.remove_speaker(speaker_key(tab, *id));
                }
            }
            self.sync_audio();
            self.emit_snapshot(tab);
        }
    }

    fn tab_epoch(&self, tab: TabId) -> Option<u64> {
        self.tabs.lock().unwrap().get(&tab).map(|t| t.epoch)
    }

    /// Retries with growing delays until it works, the user cancels, or the
    /// server refuses for good.
    async fn reconnect_loop(self: Arc<Self>, tab: TabId, epoch: u64) {
        let (mut attempt, wake) = match self.tabs.lock().unwrap().get(&tab) {
            Some(t) => (t.reconnect_streak, t.wake.clone()),
            None => return,
        };
        loop {
            let delay_secs = (1u64 << attempt.min(5)).min(MAX_RECONNECT_DELAY_SECS);
            self.set_connection(
                tab,
                ConnectionState::Reconnecting {
                    attempt: attempt + 1,
                    delay_secs,
                },
            );
            // Wait, unless the user asks to try right away.
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(delay_secs)) => {}
                _ = wake.notified() => {}
            }
            // `current` locks `tabs` itself: never call it while holding them.
            let current = || self.tab_epoch(tab) == Some(epoch);
            let resume = {
                let tabs = self.tabs.lock().unwrap();
                tabs.get(&tab).filter(|t| t.epoch == epoch).and_then(|t| t.resume.clone())
            };
            let Some(resume) = resume else {
                return;
            };
            match self
                .connect_inner(
                    tab,
                    epoch,
                    &resume.identity,
                    resume.address.clone(),
                    resume.nickname.clone(),
                    resume.password.clone(),
                    None,
                    None,
                )
                .await
            {
                Ok(()) if !current() => {
                    // The user disconnected while we were connecting.
                    self.drop_connection(tab);
                    return;
                }
                Ok(()) => {
                    self.log_connection(&format!("Wieder verbunden mit {}", resume.address));
                    self.restore_session(tab, &resume);
                    self.notice("info", "Wieder verbunden");
                    return;
                }
                Err(f) if f.fatal => {
                    self.log_connection(&format!(
                        "Neu verbinden mit {} aufgegeben: {}",
                        resume.address, f.message
                    ));
                    if let Some(t) = self.tabs.lock().unwrap().get_mut(&tab) {
                        t.resume = None;
                    }
                    self.set_connection(tab, ConnectionState::Disconnected);
                    self.notice("error", format!("Neu verbinden nicht möglich: {}", f.message));
                    return;
                }
                Err(f) => {
                    self.log_connection(&format!(
                        "Neu verbinden mit {} (Versuch {}) fehlgeschlagen: {}",
                        resume.address,
                        attempt + 1,
                        f.message
                    ));
                    attempt += 1;
                }
            }
        }
    }

    /// Back to the previous channel and voice state after reconnecting.
    fn restore_session(&self, tab: TabId, resume: &Resume) {
        if let Some(channel) = resume.channel {
            let password = resume.channel_passwords.get(&channel).cloned();
            let _ = self.send_to(tab, ClientMsg::JoinChannel { channel, password });
        }
        if resume.muted || resume.deafened {
            let _ = self.set_voice_state_in(tab, resume.muted, resume.deafened);
        }
    }

    /// Returns false once this connection is gone.
    fn handle_event(self: &Arc<Self>, tab: TabId, generation: u64, ev: Event) -> bool {
        match ev {
            Event::Voice(p) => {
                let focused = tab == self.focused();
                let hear_background = self.settings.lock().unwrap().hear_background;
                let allowed = self.with_active(tab, |a| {
                    a.generation == generation
                        && a.may_speak_to_us(p.from)
                        && (focused || (hear_background && !a.clients.get(&a.my_id).is_some_and(|m| m.deafened)))
                });
                if allowed != Some(true) {
                    return true;
                }
                if let Some(audio) = self.audio.lock().unwrap().as_ref() {
                    audio.push_packet(speaker_key(tab, p.from), p.seq, p.flags, &p.payload);
                }
                let mut speaking = self.speaking.lock().unwrap();
                if p.flags & FLAG_END != 0 {
                    speaking.remove(&(tab, p.from));
                } else {
                    speaking.insert((tab, p.from), Instant::now());
                }
                true
            }
            Event::Disconnected(reason) => {
                let lost = {
                    let mut tabs = self.tabs.lock().unwrap();
                    match tabs.get_mut(&tab) {
                        Some(t) if t.active.as_ref().is_some_and(|a| a.generation == generation) => {
                            t.active = None;
                            let kicked = std::mem::take(&mut t.kicked);
                            let stable = t.connected_since.is_some_and(|s| s.elapsed() >= STABLE_CONNECTION);
                            if stable {
                                t.reconnect_streak = 0;
                            } else {
                                t.reconnect_streak += 1;
                            }
                            let resume = !kicked && t.resume.is_some();
                            if !resume {
                                t.resume = None;
                            }
                            Some((kicked, resume, t.epoch))
                        }
                        _ => None,
                    }
                };
                if let Some((kicked, resume, epoch)) = lost {
                    self.log_connection(&format!("Verbindung getrennt (Tab {tab}): {reason}"));
                    self.transfers.connection_lost(tab);
                    channel_files::connection_lost(self, tab);
                    self.speaking.lock().unwrap().retain(|(t, _), _| *t != tab);
                    self.sync_audio();
                    self.emit_snapshot(tab);
                    if resume {
                        self.notice("error", format!("Verbindung verloren ({reason}), verbinde neu …"));
                        tauri::async_runtime::spawn(self.clone().reconnect_loop(tab, epoch));
                    } else {
                        self.set_connection(tab, ConnectionState::Disconnected);
                        if !kicked {
                            self.notice("error", format!("Verbindung getrennt: {reason}"));
                        }
                    }
                }
                false
            }
            Event::Message(msg) => self.handle_message(tab, generation, msg),
            Event::File { id, size, stream } => {
                match self.with_active(tab, |a| (a.generation == generation).then(|| a.server_id())).flatten() {
                    Some(server) => files::receive(self.clone(), tab, server, id, size, stream),
                    None => return false,
                }
                true
            }
        }
    }

    fn handle_message(&self, tab: TabId, generation: u64, msg: ServerMsg) -> bool {
        let focused = tab == self.focused();
        let mut tabs = self.tabs.lock().unwrap();
        let Some(Tab {
            active: Some(a),
            resume,
            kicked,
            ..
        }) = tabs.get_mut(&tab)
        else {
            return false;
        };
        if a.generation != generation {
            return false;
        }
        let mut changed = true;
        let mut tabs_changed = false;
        // The server refused something; handled once `tabs` is unlocked,
        // because the next transfer that starts then needs it.
        let mut refused = None;
        match msg {
            ServerMsg::ChannelCreated(c) | ServerMsg::ChannelUpdated(c) => {
                a.channels.insert(c.id, c);
            }
            ServerMsg::ChannelDeleted { id } => {
                a.channels.remove(&id);
            }
            ServerMsg::ClientJoined(c) => {
                let volume = self.settings.lock().unwrap().volume_for(&c.uid);
                if let (Some(v), Some(audio)) = (volume, self.audio.lock().unwrap().as_ref()) {
                    audio.set_user_volume(speaker_key(tab, c.id), v);
                }
                self.system_chat(tab, format!("{} hat den Server betreten", c.nickname));
                a.clients.insert(c.id, c);
            }
            ServerMsg::ClientUpdated(c) if c.id == a.my_id => {
                if let Some(r) = resume.as_mut() {
                    r.channel = Some(c.channel);
                    r.muted = c.muted;
                    r.deafened = c.deafened;
                }
                if let Some(audio) = self.audio.lock().unwrap().as_ref() {
                    if a.clients.get(&c.id).is_some_and(|old| old.channel != c.channel) {
                        audio.remove_speaker(speaker_key(tab, c.id));
                    }
                }
                a.clients.insert(c.id, c);
            }
            ServerMsg::ClientUpdated(c) => {
                if let Some(old) = a.clients.get(&c.id) {
                    if old.channel != c.channel {
                        if let Some(audio) = self.audio.lock().unwrap().as_ref() {
                            audio.remove_speaker(speaker_key(tab, c.id));
                        }
                    }
                }
                a.clients.insert(c.id, c);
            }
            ServerMsg::ClientLeft { id, reason } => {
                if let Some(c) = a.clients.remove(&id) {
                    let how = match reason {
                        LeaveReason::Kicked => "wurde gekickt",
                        LeaveReason::Banned => "wurde gebannt",
                        LeaveReason::Disconnected => "hat den Server verlassen",
                    };
                    self.system_chat(tab, format!("{} {how}", c.nickname));
                }
                if let Some(audio) = self.audio.lock().unwrap().as_ref() {
                    audio.remove_speaker(speaker_key(tab, id));
                }
                self.speaking.lock().unwrap().remove(&(tab, id));
            }
            ServerMsg::Text {
                id,
                from,
                from_name,
                target,
                text,
                attachment,
            } => {
                changed = false;
                if from != a.my_id {
                    self.notify_unread();
                    let me = a.clients.get(&a.my_id).map(|c| c.nickname.clone()).unwrap_or_default();
                    if mentions(&text, &me) && !self.window_focused.load(Ordering::Relaxed) {
                        self.desktop_notification(&format!("{from_name} hat dich erwähnt"), &text);
                    }
                }
                self.emit_tab(
                    tab,
                    "chat",
                    ChatEvent {
                        id,
                        target,
                        from,
                        from_name,
                        text,
                        time_ms: now_ms(),
                        system: false,
                        attachment,
                    },
                );
            }
            ServerMsg::MessageRemoved { id, removed_by } => {
                changed = false;
                self.emit_tab(tab, "message-removed", MessageRemovedEvent { id, removed_by });
            }
            ServerMsg::MessageEdited { id, text } => {
                changed = false;
                self.emit_tab(tab, "message-edited", MessageEditedEvent { id, text });
            }
            ServerMsg::ChannelUploadReady { upload } => {
                changed = false;
                // Gets the session handed over: `tabs` is locked here.
                channel_files::upload_ready(&files::app_arc(self), tab, generation, a.session.clone(), upload);
            }
            ServerMsg::ChannelFiles { channel, entries, used, capacity, max_file } => {
                changed = false;
                self.emit_tab(tab, "channel-files", ChannelFilesEvent { channel, entries, used, capacity, max_file });
            }
            ServerMsg::ChannelDescription { channel, mark, text } => {
                changed = false;
                self.emit_tab(tab, "channel-description", ChannelDescriptionEvent { channel, mark, text });
            }
            ServerMsg::ChannelFilesChanged { channel } => {
                changed = false;
                self.emit_tab(tab, "channel-files-changed", channel);
            }
            ServerMsg::UploadReady { upload } => {
                changed = false;
                files::start_upload(files::app_arc(self), tab, a.session.clone(), upload);
            }
            ServerMsg::Error { message, .. } => {
                changed = false;
                // If it was the answer to an announced upload, that upload is off.
                self.transfers.reset(tab);
                refused = Some(message.clone());
                self.notice("error", message);
            }
            ServerMsg::ServerUpdated(info) => {
                if info.name != a.server.name {
                    self.system_chat(tab, format!("Der Server heißt jetzt „{}“", info.name));
                }
                a.server = info;
                tabs_changed = true;
            }
            ServerMsg::InstanceAdmin(yes) => {
                a.instance_admin = yes;
                if yes {
                    self.notice("info", "Du bist jetzt Instanz-Admin (Menü „Server“: „Instanz verwalten“)");
                } else {
                    self.notice("info", "Deine Instanz-Admin-Rechte wurden entfernt");
                }
            }
            ServerMsg::VServerList {
                vservers,
                settings,
                admins,
            } => {
                changed = false;
                self.emit("vservers", VServerListEvent { vservers, settings, admins });
            }
            ServerMsg::InstanceKey { key } => {
                changed = false;
                self.emit("instance-key", key);
            }
            ServerMsg::History { channel, entries } => {
                changed = false;
                self.emit_tab(tab, "history", HistoryEvent { channel, entries });
            }
            ServerMsg::VServerAdminKey { id, key } => {
                changed = false;
                self.emit("vserver-key", VServerKeyEvent { id, key });
            }
            ServerMsg::Poked {
                from,
                from_name,
                message,
            } => {
                changed = false;
                self.notify_unread();
                if !self.window_focused.load(Ordering::Relaxed) {
                    self.desktop_notification(&format!("{from_name} stupst dich an"), &message);
                }
                self.emit("poke", PokeEvent { from, from_name, message });
            }
            ServerMsg::DefaultChannelChanged { channel } => {
                a.default_channel = channel;
            }
            ServerMsg::GroupCreated(g) | ServerMsg::GroupUpdated(g) => {
                a.groups.insert(g.id, g);
            }
            ServerMsg::GroupDeleted { id } => {
                a.groups.remove(&id);
            }
            ServerMsg::PrivilegeKeyCreated { key } => {
                changed = false;
                self.emit("key-created", key);
            }
            ServerMsg::PrivilegeKeys(keys) => {
                changed = false;
                self.emit("keys", keys);
            }
            ServerMsg::ChannelGroupCreated(g) | ServerMsg::ChannelGroupUpdated(g) => {
                a.channel_groups.insert(g.id, g);
            }
            ServerMsg::ChannelGroupDeleted { id } => {
                a.channel_groups.remove(&id);
            }
            ServerMsg::MyChannelGroups(list) => {
                a.my_channel_groups = list.into_iter().collect();
            }
            ServerMsg::ChannelGroupMembers { channel, members } => {
                changed = false;
                self.emit("channel-group-members", ChannelGroupMembersEvent { channel, members });
            }
            ServerMsg::KickedFromChannel { by, reason } => {
                let text = if reason.is_empty() {
                    format!("{by} hat dich aus dem Kanal geworfen")
                } else {
                    format!("{by} hat dich aus dem Kanal geworfen: {reason}")
                };
                self.notice("error", text);
            }
            ServerMsg::KnownClients { total, offset, entries } => {
                changed = false;
                self.emit("known-clients", KnownClientsEvent { total, offset, entries });
            }
            ServerMsg::GroupMembers { group, members } => {
                changed = false;
                self.emit("group-members", GroupMembersEvent { group, members });
            }
            ServerMsg::InviteCreated { token } => {
                changed = false;
                self.emit("invite-created", token);
            }
            ServerMsg::Invites(list) => {
                changed = false;
                self.emit("invites", list);
            }
            ServerMsg::IconUploaded { id } => {
                changed = false;
                self.emit("icon-uploaded", id);
            }
            ServerMsg::IconData { id, data } => {
                changed = false;
                // Never trust the server: same checks as on upload, and the
                // content must match the id it claims to be.
                use sha2::Digest;
                let requested = self.icon_requests.lock().unwrap().remove(&id);
                let matches = hex::encode(sha2::Sha256::digest(&data)) == id;
                if requested && matches && validate_icon_png(&data).is_ok() {
                    use base64::Engine;
                    let url = format!(
                        "data:image/png;base64,{}",
                        base64::engine::general_purpose::STANDARD.encode(&data)
                    );
                    let mut icons = self.icons.lock().unwrap();
                    if icons.len() >= MAX_CACHED_ICONS {
                        icons.clear(); // rare; visible icons are simply fetched again
                    }
                    icons.insert(id.clone(), url.clone());
                    drop(icons);
                    self.emit("icon", IconEvent { id, url });
                }
            }
            ServerMsg::ServerSettings(settings) => {
                changed = false;
                self.emit("server-settings", settings);
            }
            ServerMsg::AvatarData { id, data } => {
                changed = false;
                // Same distrust as for icons: asked for, matching hash, valid picture.
                use sha2::Digest;
                let requested = self.avatar_requests.lock().unwrap().remove(&id);
                let matches = hex::encode(sha2::Sha256::digest(&data)) == id;
                let mime = image_mime(&data);
                if requested && matches && validate_avatar(&data).is_ok() {
                    use base64::Engine;
                    let url = format!(
                        "data:{};base64,{}",
                        mime.unwrap_or("image/png"),
                        base64::engine::general_purpose::STANDARD.encode(&data)
                    );
                    let mut icons = self.icons.lock().unwrap();
                    if icons.len() >= MAX_CACHED_ICONS {
                        icons.clear();
                    }
                    icons.insert(id.clone(), url.clone());
                    drop(icons);
                    self.emit("avatar", IconEvent { id, url });
                }
            }
            ServerMsg::Profile {
                client,
                about,
                connected_secs,
            } => {
                changed = false;
                self.emit("profile", ProfileEvent { client, about, connected_secs });
            }
            ServerMsg::BanList(list) => {
                changed = false;
                self.emit("banlist", list);
            }
            ServerMsg::Kicked { reason } => {
                changed = false;
                *kicked = true;
                let text = if reason.contains("gebannt") {
                    reason
                } else if reason.is_empty() {
                    "Du wurdest vom Server gekickt".to_string()
                } else {
                    format!("Du wurdest vom Server gekickt: {reason}")
                };
                self.notice("error", text);
            }
            ServerMsg::Challenge { .. } | ServerMsg::Welcome(_) | ServerMsg::Pong { .. } => {
                changed = false;
            }
        }
        let snap = changed.then(|| a.snapshot());
        drop(tabs);
        if let Some(message) = refused {
            channel_files::server_error(&files::app_arc(self), tab, &message);
        }
        if let Some(s) = snap {
            self.emit_tab(tab, "snapshot", s);
            // Our channel or its codec may have changed.
            if focused {
                self.apply_focus_to_audio();
            }
        }
        if tabs_changed {
            self.emit_tabs();
        }
        true
    }

    /// Sends to the focused tab.
    fn send(&self, msg: ClientMsg) -> Result<(), String> {
        self.send_to(self.focused(), msg)
    }

    fn send_to(&self, tab: TabId, msg: ClientMsg) -> Result<(), String> {
        if let ClientMsg::SetAway { message } = &msg {
            self.away_changed(tab, message.is_some())?;
        }
        let mut tabs = self.tabs.lock().unwrap();
        let t = tabs.get_mut(&tab).ok_or("Nicht verbunden")?;
        if let ClientMsg::JoinChannel {
            channel,
            password: Some(p),
        } = &msg
        {
            if let Some(r) = t.resume.as_mut() {
                r.channel_passwords.insert(*channel, p.clone());
            }
        }
        let a = t.active.as_ref().ok_or("Nicht verbunden")?;
        a.session.send(msg).map_err(|e| e.to_string())
    }

    /// Going away mutes the microphone; coming back restores what it was.
    fn away_changed(&self, tab: TabId, away: bool) -> Result<(), String> {
        let (muted, deafened, restore) = {
            let mut tabs = self.tabs.lock().unwrap();
            let t = tabs.get_mut(&tab).ok_or("Nicht verbunden")?;
            let a = t.active.as_ref().ok_or("Nicht verbunden")?;
            let me = a.clients.get(&a.my_id).ok_or("Nicht verbunden")?;
            let (muted, deafened, was_away) = (me.muted, me.deafened, me.away.is_some());
            let restore = if away && !was_away {
                t.muted_before_away = Some(muted);
                Some(true)
            } else if !away {
                t.muted_before_away.take()
            } else {
                None
            };
            (muted, deafened, restore)
        };
        match restore {
            Some(target) if target != muted => self.set_voice_state_in(tab, target, deafened),
            _ => Ok(()),
        }
    }

    /// Mute/deafen in the focused tab.
    fn set_voice_state(&self, muted: bool, deafened: bool) -> Result<(), String> {
        self.set_voice_state_in(self.focused(), muted, deafened)
    }

    fn set_voice_state_in(&self, tab: TabId, muted: bool, deafened: bool) -> Result<(), String> {
        if tab == self.focused() {
            if let Some(audio) = self.audio.lock().unwrap().as_ref() {
                audio.set_muted(muted);
                audio.set_deafened(deafened);
            }
        }
        self.send_to(tab, ClientMsg::SetVoiceState { muted, deafened })
    }

    /// Changes the tray icon's state and redraws it if anything changed.
    fn update_tray(&self, f: impl FnOnce(&mut tray::TrayState)) {
        let new = {
            let mut st = self.tray_state.lock().unwrap();
            let before = *st;
            f(&mut st);
            if *st == before {
                return;
            }
            *st
        };
        #[cfg(target_os = "linux")]
        if let Some(handle) = self.sni.lock().unwrap().clone() {
            tauri::async_runtime::spawn(async move {
                handle.update(move |t| t.state = new).await;
            });
            return;
        }
        #[cfg(desktop)]
        if let Some(icon) = self.handle.tray_by_id("main") {
            let size = 32;
            let image = tauri::image::Image::new_owned(tray::draw_rgba(size, new), size, size);
            // Handed to the main thread without waiting for it: `set_icon`
            // waits, and the caller may hold a lock (`tabs`) that a command
            // on the main thread is waiting for. Both would hang forever.
            let _ = self.handle.run_on_main_thread(move || {
                let _ = icon.set_icon(Some(image));
                let _ = icon.set_tooltip(Some(tray::tooltip(new)));
            });
        }
    }

    fn desktop_notification(&self, title: &str, body: &str) {
        use tauri_plugin_notification::NotificationExt;
        if !self.settings.lock().unwrap().desktop_notifications {
            return;
        }
        // Text from the server: some Linux notification daemons interpret
        // markup (links, images), so it is shown as plain text only.
        let plain = |text: &str, max: usize| -> String {
            text.chars()
                .take(max)
                .filter(|c| !c.is_control())
                .collect::<String>()
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;")
        };
        let (title, body) = (plain(title, 100), plain(body, 200));
        if let Err(e) = self.handle.notification().builder().title(title).body(body).show() {
            tracing::debug!("desktop notification failed: {e}");
        }
    }

    /// Unread marker in the tray while the window isn't in front.
    fn notify_unread(&self) {
        if !self.window_focused.load(Ordering::Relaxed) {
            self.update_tray(|s| s.unread = true);
        }
    }

    /// Mute/deafen toggles for the tray menu, based on the focused tab.
    fn toggle_voice(&self, mute: bool) {
        let me = self.with_active(self.focused(), |a| a.clients.get(&a.my_id).map(|c| (c.muted, c.deafened)));
        if let Some(Some((muted, deafened))) = me {
            let result = if mute {
                self.set_voice_state(!muted, deafened)
            } else {
                self.set_voice_state(muted, !deafened)
            };
            if let Err(e) = result {
                self.notice("error", e);
            }
        }
    }

    fn set_ptt(&self, pressed: bool) {
        if let Some(audio) = self.audio.lock().unwrap().as_ref() {
            audio.set_ptt(pressed);
        }
    }

    fn apply_settings(&self, new: Settings) -> Result<(), String> {
        let old = std::mem::replace(&mut *self.settings.lock().unwrap(), new.clone());
        self.save_settings_file();
        // Every window shows the same settings.
        self.emit("settings", new.clone());
        if old.profile != new.profile {
            self.send_profile_everywhere();
        }
        #[cfg(desktop)]
        if old.hide_from_taskbar != new.hide_from_taskbar {
            if let Some(main) = self.handle.get_webview_window("main") {
                let _ = main.set_skip_taskbar(self.skip_taskbar());
            }
        }
        if old.activity != new.activity {
            self.activity_changed.notify_one();
        }
        let devices_changed = old.input_device != new.input_device || old.output_device != new.output_device;
        let running = self.audio.lock().unwrap().is_some();
        if running && devices_changed {
            self.start_audio();
        } else if let Some(audio) = self.audio.lock().unwrap().as_ref() {
            audio.apply(&new.audio());
        }
        self.register_ptt()
    }

    /// Whether our windows stay out of the taskbar. Never without a tray
    /// icon: there would be no way back to them.
    #[cfg(desktop)]
    fn skip_taskbar(&self) -> bool {
        // On Linux the fallback tray claims to work even if nothing shows it.
        #[cfg(target_os = "linux")]
        let tray = self.sni.lock().unwrap().is_some();
        #[cfg(not(target_os = "linux"))]
        let tray = self.tray_ok.load(Ordering::Relaxed);
        tray && self.settings.lock().unwrap().hide_from_taskbar
    }

    /// Shows a status for what's running, or our own again.
    #[cfg(desktop)]
    fn set_activity(&self, text: Option<String>) {
        let old = std::mem::replace(&mut *self.activity.lock().unwrap(), text.clone());
        if old != text {
            self.send_profile_everywhere();
        }
    }

    fn send_profile_everywhere(&self) {
        let ids: Vec<TabId> = self.tabs.lock().unwrap().keys().copied().collect();
        for tab in ids {
            self.send_profile(tab, true);
        }
    }

    /// Tells a server our profile (after connecting, unless there is none,
    /// and whenever it changes).
    fn send_profile(&self, tab: TabId, changed: bool) {
        let mut profile = self.settings.lock().unwrap().profile.clone();
        if let Some(text) = self.activity.lock().unwrap().clone() {
            profile.status = text;
        }
        if (profile.is_empty() && !changed) || self.with_active(tab, |_| ()).is_none() {
            return;
        }
        use base64::Engine;
        let avatar = profile
            .avatar
            .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok())
            .filter(|data| validate_avatar(data).is_ok());
        let _ = self.send_to(
            tab,
            ClientMsg::SetProfile {
                status: profile.status,
                about: profile.about,
                avatar,
            },
        );
    }

    /// Grabs the global keys: push-to-talk (only in that mode, so the key
    /// stays usable in other programs otherwise) and the toggle keys.
    #[cfg(desktop)]
    fn register_ptt(&self) -> Result<(), String> {
        use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut};
        let s = self.settings.lock().unwrap().clone();
        let gs = self.handle.global_shortcut();
        let _ = gs.unregister_all();
        let mut actions = HashMap::new();
        let mut errors = Vec::new();
        let wanted = [
            (Hotkey::Ptt, if s.transmit_mode == TransmitMode::PushToTalk { s.ptt_shortcut.as_str() } else { "" }, "Push-to-Talk"),
            (Hotkey::Mute, s.hotkeys.mute.as_str(), "Mikrofon an/aus"),
            (Hotkey::Deafen, s.hotkeys.deafen.as_str(), "Ton an/aus"),
            (Hotkey::Away, s.hotkeys.away.as_str(), "Abwesend"),
        ];
        for (action, keys, label) in wanted {
            if keys.trim().is_empty() {
                continue;
            }
            let shortcut: Shortcut = match keys.parse() {
                Ok(sc) => sc,
                Err(e) => {
                    errors.push(format!("{label}: „{keys}“ ist keine gültige Taste ({e})"));
                    continue;
                }
            };
            if actions.contains_key(&shortcut.id()) {
                errors.push(format!("{label}: „{keys}“ ist schon belegt"));
                continue;
            }
            match gs.register(shortcut) {
                Ok(()) => {
                    actions.insert(shortcut.id(), action);
                }
                Err(e) => errors.push(format!("{label}: „{keys}“ konnte nicht registriert werden: {e}")),
            }
        }
        *self.hotkeys.lock().unwrap() = actions;
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }

    /// A global key was pressed or released.
    fn hotkey(&self, id: u32, pressed: bool) {
        let action = self.hotkeys.lock().unwrap().get(&id).copied();
        match action {
            Some(Hotkey::Ptt) => {
                self.set_ptt(pressed);
                self.emit("ptt", pressed);
            }
            Some(Hotkey::Mute) if pressed => self.toggle_voice(true),
            Some(Hotkey::Deafen) if pressed => self.toggle_voice(false),
            Some(Hotkey::Away) if pressed => self.toggle_away(),
            _ => {}
        }
    }

    /// Away on/off in the focused tab (by hotkey: without a message).
    fn toggle_away(&self) {
        let away = self.with_active(self.focused(), |a| a.clients.get(&a.my_id).map(|c| c.away.is_some()));
        if let Some(Some(away)) = away {
            let message = if away { None } else { Some(String::new()) };
            if let Err(e) = self.send(ClientMsg::SetAway { message }) {
                self.notice("error", e);
            }
        }
    }

    #[cfg(mobile)]
    fn register_ptt(&self) -> Result<(), String> {
        Ok(())
    }

    /// Periodically pushes speaking indicators (of the focused tab) and the
    /// input level to the UI.
    async fn ticker(self: Arc<Self>) {
        let mut last: Vec<ClientId> = Vec::new();
        let mut ticks: u64 = 0;
        let mut interval = tokio::time::interval(Duration::from_millis(100));
        loop {
            interval.tick().await;
            ticks += 1;
            let focused = self.focused();
            let (me, rtt, any_connected) = {
                let tabs = self.tabs.lock().unwrap();
                let active = tabs.get(&focused).and_then(|t| t.active.as_ref());
                (
                    active.and_then(|a| a.clients.get(&a.my_id).map(|c| (c.id, c.muted))),
                    active.map(|a| a.session.rtt()),
                    tabs.values().any(|t| t.active.is_some()),
                )
            };
            if ticks.is_multiple_of(10) {
                if let Some(rtt) = rtt {
                    self.emit("ping", rtt.as_millis() as u64);
                }
            }
            let (transmitting, level) = match self.audio.lock().unwrap().as_ref() {
                Some(a) => (a.is_transmitting(), Some(a.input_level_db())),
                None => (false, None),
            };
            self.update_tray(|s| {
                s.connected = any_connected;
                s.muted = me.is_some_and(|(_, muted)| muted);
                s.transmitting = transmitting && me.is_some();
            });
            let mut now: Vec<ClientId> = {
                let mut speaking = self.speaking.lock().unwrap();
                speaking.retain(|_, t| t.elapsed() < SPEAKING_TIMEOUT);
                speaking.keys().filter(|(t, _)| *t == focused).map(|(_, c)| *c).collect()
            };
            if let (true, Some((id, _))) = (transmitting, me) {
                now.push(id);
            }
            now.sort_unstable();
            if now != last {
                self.emit("speaking", now.clone());
                last = now;
            }
            if let Some(db) = level {
                self.emit("level", db);
            }
        }
    }
}

type AppState<'a> = State<'a, Arc<App>>;

#[tauri::command]
fn bootstrap(app: AppState) -> Bootstrap {
    let tabs = app.tabs_event();
    // One lock at a time: a guard used inside the struct literal would live
    // until its end, and locking the settings twice there deadlocks.
    let settings = app.settings.lock().unwrap().clone();
    let uid = {
        let mut ids = app.identities.lock().unwrap();
        ids.get(&settings.default_identity)
            .or_else(|_| ids.get(identities::STANDARD))
            .map(|i| i.uid())
            .unwrap_or_default()
    };
    Bootstrap {
        settings,
        uid,
        snapshot: app.snapshot(tabs.focused),
        tabs,
    }
}

#[tauri::command]
fn list_devices() -> Devices {
    let d = foxwave_audio::list_devices();
    let view = |v: Vec<foxwave_audio::DeviceInfo>| {
        v.into_iter()
            .map(|d| DeviceView { id: d.id, name: d.name })
            .collect()
    };
    Devices {
        inputs: view(d.inputs),
        outputs: view(d.outputs),
    }
}

#[tauri::command]
fn save_settings(app: AppState, settings: Settings) -> Result<(), String> {
    app.apply_settings(settings)
}

/// Connects in the focused tab, or in a new one.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn connect_server(
    app: AppState<'_>,
    address: String,
    nickname: String,
    password: Option<String>,
    fingerprint: Option<String>,
    invite: Option<String>,
    new_tab: bool,
    identity: Option<String>,
) -> Result<(), String> {
    let app = app.inner().clone();
    let tab = if new_tab { app.new_tab()? } else { app.focused() };
    let result = app.connect(tab, address, nickname, password, fingerprint, invite, identity).await;
    if result.is_err() && new_tab && app.with_active(tab, |_| ()).is_none() {
        // Don't leave an empty tab behind for a failed attempt.
        app.close_tab(tab);
    }
    result
}

/// Tries to reconnect the focused tab right away instead of waiting.
#[tauri::command]
fn reconnect_now(app: AppState) {
    if let Some(t) = app.tabs.lock().unwrap().get(&app.focused()) {
        t.wake.notify_one();
    }
}

#[tauri::command]
fn new_tab(app: AppState) -> Result<TabId, String> {
    app.new_tab()
}

#[tauri::command]
fn focus_tab(app: AppState, tab: TabId) {
    app.focus_tab(tab);
}

#[tauri::command]
fn close_tab(app: AppState, tab: TabId) {
    app.close_tab(tab);
}

/// Current state of a tab (after switching to it).
#[tauri::command]
fn tab_snapshot(app: AppState, tab: TabId) -> Snapshot {
    app.snapshot(tab)
}

#[tauri::command]
fn parse_link(text: String) -> Option<InviteLink> {
    parse_invite_link(&text)
}

/// The invite link that opened the app, once.
#[tauri::command]
fn take_invite_link(app: AppState) -> Option<String> {
    app.pending_link.lock().unwrap().take()
}

/// A link to the focused tab's server; with a token it also gets past the password.
#[tauri::command]
fn make_invite_link(app: AppState, token: Option<String>) -> Result<String, String> {
    app.with_active(app.focused(), |a| invite_link(&a.address, &a.session.fingerprint, token.as_deref()))
        .ok_or_else(|| "Nicht verbunden".to_string())
}

#[tauri::command]
fn trust_fingerprint(app: AppState, address: String, fingerprint: String) -> Result<(), String> {
    let mut known = app.known_servers.lock().unwrap();
    known.insert(server_key(&address), fingerprint);
    save_json(&app.dir.join("known_servers.json"), &*known).map_err(|e| format!("{e:#}"))
}

/// Leaves all servers and ends the program (also when it would stay in the tray).
#[tauri::command]
fn quit_app(app: AppState) {
    app.disconnect_all();
    app.handle.exit(0);
}

/// Disconnects the focused tab.
#[tauri::command]
fn disconnect(app: AppState) {
    app.disconnect(app.focused());
}

#[tauri::command]
fn send(app: AppState, msg: ClientMsg) -> Result<(), String> {
    app.send(msg)
}

#[tauri::command]
fn set_voice_state(app: AppState, muted: bool, deafened: bool) -> Result<(), String> {
    app.set_voice_state(muted, deafened)
}

#[tauri::command]
fn set_ptt(app: AppState, pressed: bool) {
    app.set_ptt(pressed);
}

/// Applies a per-user volume to every tab where that identity is online.
fn apply_user_volume(app: &App, uid: &str, volume: f32) {
    let keys: Vec<u32> = app
        .tabs
        .lock()
        .unwrap()
        .iter()
        .flat_map(|(tab, t)| {
            t.active
                .iter()
                .flat_map(|a| a.clients.values().filter(|c| c.uid == uid).map(|c| speaker_key(*tab, c.id)))
                .collect::<Vec<_>>()
        })
        .collect();
    if let Some(audio) = app.audio.lock().unwrap().as_ref() {
        for key in keys {
            audio.set_user_volume(key, volume);
        }
    }
}

#[tauri::command]
fn set_user_volume(app: AppState, uid: String, volume: f32) {
    let effective = {
        let mut s = app.settings.lock().unwrap();
        s.user_volumes.insert(uid.clone(), volume);
        s.volume_for(&uid).unwrap_or(volume)
    };
    apply_user_volume(&app, &uid, effective);
    app.save_settings_file();
}

/// Mutes a user for us only; the server and others don't know.
#[tauri::command]
fn set_local_mute(app: AppState, uid: String, muted: bool) {
    let volume = {
        let mut s = app.settings.lock().unwrap();
        if muted {
            s.local_mutes.insert(uid.clone());
        } else {
            s.local_mutes.remove(&uid);
        }
        s.volume_for(&uid).unwrap_or(1.0)
    };
    apply_user_volume(&app, &uid, volume);
    app.save_settings_file();
}

/// Copies text to the system clipboard (the web clipboard API is blocked in
/// the Linux webview).
#[tauri::command]
fn copy_text(handle: AppHandle, text: String) -> Result<(), String> {
    use tauri_plugin_clipboard_manager::ClipboardExt;
    handle.clipboard().write_text(text).map_err(|e| e.to_string())
}

/// Opens a chat link in the default browser. Only web links: a link must not
/// be able to start programs or open local files.
#[tauri::command]
fn open_link(url: String) -> Result<(), String> {
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("https://") || lower.starts_with("http://")) || url.chars().any(char::is_control) {
        return Err("Nur Web-Links (http/https) können geöffnet werden".into());
    }
    tauri_plugin_opener::open_url(&url, None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
fn set_loopback(app: AppState, on: bool) {
    app.loopback.store(on, Ordering::Relaxed);
    if let Some(audio) = app.audio.lock().unwrap().as_ref() {
        audio.set_loopback(on);
    }
}

#[tauri::command]
fn set_echo_test(app: AppState, on: bool) -> Result<(), String> {
    if app.with_active(app.focused(), |_| ()).is_none() {
        app.echo_test.store(false, Ordering::Relaxed);
        return if on { Err("Nicht verbunden".into()) } else { Ok(()) };
    }
    app.send(ClientMsg::SetEchoTest { on })?;
    app.echo_test.store(on, Ordering::Relaxed);
    if let Some(audio) = app.audio.lock().unwrap().as_ref() {
        audio.set_echo_test(on);
    }
    Ok(())
}

/// Returns a cached custom icon, or asks the server for it (arrives as an "icon" event).
#[tauri::command]
fn request_icon(app: AppState, id: String) -> Option<String> {
    if let Some(url) = app.icons.lock().unwrap().get(&id) {
        return Some(url.clone());
    }
    if is_icon_id(&id) {
        let mut pending = app.icon_requests.lock().unwrap();
        if pending.len() >= MAX_CACHED_ICONS {
            pending.clear(); // never answered; don't let them block new ones
        }
        if pending.insert(id.clone()) {
            drop(pending);
            let _ = app.send(ClientMsg::GetIcon { id });
        }
    }
    None
}

/// Returns a cached profile picture, or asks the server for it (arrives as an "avatar" event).
#[tauri::command]
fn request_avatar(app: AppState, id: String) -> Option<String> {
    if let Some(url) = app.icons.lock().unwrap().get(&id) {
        return Some(url.clone());
    }
    if is_icon_id(&id) {
        let mut pending = app.avatar_requests.lock().unwrap();
        if pending.len() >= MAX_CACHED_ICONS {
            pending.clear();
        }
        if pending.insert(id.clone()) {
            drop(pending);
            let _ = app.send(ClientMsg::GetAvatar { id });
        }
    }
    None
}

/// Opens the audio devices without a connection so the settings dialog can show the input level.
#[tauri::command]
fn audio_preview(app: AppState, on: bool) {
    app.preview.store(on, Ordering::Relaxed);
    app.sync_audio();
}

/// Dialogs that open as their own window: kind, title, size, and whether
/// they belong to the server tab they were opened for.
const WINDOWS: &[(&str, &str, f64, f64, bool)] = &[
    ("settings", "Einstellungen", 800.0, 760.0, false),
    ("profile", "Mein Profil", 760.0, 700.0, false),
    ("favorites", "Favoriten", 780.0, 560.0, false),
    ("license", "Lizenz", 720.0, 720.0, false),
    ("thirdparty", "Drittanbieter-Lizenzen", 760.0, 720.0, false),
    ("about", "Über Foxwave", 460.0, 320.0, false),
    ("update", "Updates", 520.0, 460.0, false),
    ("channel", "Kanal", 560.0, 720.0, true),
    ("description", "Kanalbeschreibung", 980.0, 640.0, true),
    ("server", "Server bearbeiten", 600.0, 760.0, true),
    ("groups", "Gruppen & Rechte", 1060.0, 680.0, true),
    ("keys", "Berechtigungsschlüssel", 720.0, 560.0, true),
    ("clients", "Nutzerliste", 980.0, 660.0, true),
    ("banlist", "Bannliste", 720.0, 520.0, true),
    ("instance", "Instanz verwalten", 800.0, 700.0, true),
    ("invite", "Einladen", 680.0, 600.0, true),
    ("files", "Dateien", 900.0, 640.0, true),
];

/// Opens a dialog in its own window (or brings an open one to the front).
/// `params` is already URL-encoded by the UI.
///
/// Async on purpose: on Windows, creating a window in a synchronous command
/// (which runs on the main thread) freezes the whole app.
#[tauri::command]
async fn open_window(app: AppState<'_>, kind: String, params: Option<String>) -> Result<(), String> {
    let &(kind, title, width, height, _) =
        WINDOWS.iter().find(|w| w.0 == kind).ok_or("Unbekanntes Fenster")?;
    let label = format!("dlg-{kind}");
    if let Some(existing) = app.handle.get_webview_window(&label) {
        if params.is_none() {
            let _ = existing.unminimize();
            return existing.set_focus().map_err(|e| e.to_string());
        }
        // Same kind with other content (e.g. another channel): replace it.
        let _ = existing.destroy();
    }
    let params = params.unwrap_or_default();
    if !params.bytes().all(|b| b.is_ascii_alphanumeric() || b"%-_.~".contains(&b)) {
        return Err("Ungültige Fensterdaten".into());
    }
    let url = format!("index.html#window={kind}&p={params}");
    let mut builder = tauri::WebviewWindowBuilder::new(&app.handle, label, tauri::WebviewUrl::App(url.into()))
        .title(title)
        .inner_size(width, height)
        .min_inner_size(width.min(420.0), height.min(320.0))
        // Shown by the page once its content is ready (`show_window`), so it
        // never appears empty; dark meanwhile instead of white.
        .visible(false)
        .background_color(tauri::window::Color(30, 33, 40, 255));
    // Otherwise nothing can be dragged within the page there (favorites).
    #[cfg(windows)]
    {
        builder = builder.disable_drag_drop_handler();
    }
    #[cfg(desktop)]
    if let Some(main) = app.handle.get_webview_window("main") {
        builder = builder.parent(&main).map_err(|e| e.to_string())?.skip_taskbar(app.skip_taskbar());
    }
    let dialog = builder.build().map_err(|e| e.to_string())?;
    #[cfg(desktop)]
    place_over_main(&app.handle, &dialog, (width, height));
    #[cfg(not(desktop))]
    let _ = dialog;
    Ok(())
}

/// Puts a new dialog in the middle of the main window. Without a position
/// Windows opens it on the primary monitor, wherever the main window is.
#[cfg(desktop)]
fn place_over_main(handle: &AppHandle, dialog: &tauri::WebviewWindow, (width, height): (f64, f64)) {
    let Some(main) = handle.get_webview_window("main") else { return };
    let (Ok(pos), Ok(size), Ok(Some(monitor))) = (main.outer_position(), main.outer_size(), main.current_monitor())
    else {
        return;
    };
    // The dialog takes on the scale of the monitor it moves to.
    let scale = monitor.scale_factor();
    let area = monitor.work_area();
    let centered = |pos: i32, size: u32, want: f64, area_pos: i32, area_size: u32| {
        centered_within(pos, size as i32, (want * scale) as i32, area_pos, area_size as i32)
    };
    let x = centered(pos.x, size.width, width, area.position.x, area.size.width);
    let y = centered(pos.y, size.height, height, area.position.y, area.size.height);
    let _ = dialog.set_position(tauri::PhysicalPosition::new(x, y));
}

/// Start of something `want` long, centered on `pos..pos + size` but kept
/// within the area; if it doesn't fit, its start stays visible.
#[cfg(desktop)]
fn centered_within(pos: i32, size: i32, want: i32, area_pos: i32, area_size: i32) -> i32 {
    (pos + (size - want) / 2).min(area_pos + area_size - want).max(area_pos)
}

/// The dialog window that calls it has rendered its content: show it.
#[tauri::command]
fn show_window(window: tauri::WebviewWindow) {
    let _ = window.show();
    #[cfg(desktop)]
    keep_off_taskbar(&window);
    let _ = window.set_focus();
}

/// Closes the dialog window that calls it.
#[tauri::command]
fn close_window(window: tauri::WebviewWindow) {
    if window.label() != "main" {
        let _ = window.close();
    }
}

/// Dialogs about one server close when another tab comes to the front, so
/// they never act on the wrong server.
fn close_tab_windows(handle: &AppHandle) {
    for (kind, .., per_tab) in WINDOWS {
        if *per_tab {
            if let Some(w) = handle.get_webview_window(&format!("dlg-{kind}")) {
                let _ = w.close();
            }
        }
    }
}

pub(crate) fn show_main_window(handle: &AppHandle) {
    if let Some(w) = handle.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        #[cfg(desktop)]
        keep_off_taskbar(&w);
        let _ = w.set_focus();
    }
}

/// Windows adds the taskbar button again whenever a window appears.
#[cfg(desktop)]
fn keep_off_taskbar(window: &tauri::WebviewWindow) {
    if window.state::<Arc<App>>().skip_taskbar() {
        let _ = window.set_skip_taskbar(true);
    }
}

/// Tray icon: click shows the window, the menu offers the most common actions.
#[cfg(desktop)]
fn setup_tray(app: &tauri::App) -> tauri::Result<()> {
    use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
    use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    let item = |id: &str, label: &str| MenuItem::with_id(app, id, label, true, None::<&str>);
    let menu = Menu::with_items(
        app,
        &[
            &item("show", "Anzeigen")?,
            &PredefinedMenuItem::separator(app)?,
            &item("mute", "Mikrofon an/aus")?,
            &item("deafen", "Ton an/aus")?,
            &item("disconnect", "Trennen")?,
            &PredefinedMenuItem::separator(app)?,
            &item("quit", "Beenden")?,
        ],
    )?;
    let mut tray = TrayIconBuilder::with_id("main")
        .tooltip("Foxwave")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|handle, event| {
            let app = handle.state::<Arc<App>>();
            match event.id.as_ref() {
                "show" => show_main_window(handle),
                "mute" => app.toggle_voice(true),
                "deafen" => app.toggle_voice(false),
                "disconnect" => app.disconnect(app.focused()),
                "quit" => {
                    app.disconnect_all();
                    handle.exit(0);
                }
                _ => {}
            }
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        });
    let size = 32;
    tray = tray.icon(tauri::image::Image::new_owned(
        tray::draw_rgba(size, tray::TrayState::default()),
        size,
        size,
    ));
    tray.build(app)?;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // With some graphics drivers (seen after a WebKitGTK update) the window
    // stays empty when the page is handed over as a DMA-BUF. Must be set
    // before any thread starts; whoever sets it themselves keeps their value.
    #[cfg(target_os = "linux")]
    if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
        std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
    }
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    if let Err(e) = migrate::adopt_old_data() {
        tracing::error!("taking over the data of the old version failed: {e}");
        std::process::exit(1);
    }

    let mut builder = tauri::Builder::default();
    #[cfg(desktop)]
    {
        // Must come first: a second start (e.g. clicking an invite link) hands
        // its link to the running app and exits.
        builder = builder.plugin(tauri_plugin_single_instance::init(|handle, _argv, _cwd| {
            show_main_window(handle);
        }));
        use tauri_plugin_global_shortcut::ShortcutState;
        builder = builder.plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|handle, shortcut, event| {
                    let pressed = event.state() == ShortcutState::Pressed;
                    handle.state::<Arc<App>>().hotkey(shortcut.id(), pressed);
                })
                .build(),
        );
        builder = builder.plugin(tauri_plugin_updater::Builder::new().build());
    }
    builder
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(|tauri_app| {
            let app = Arc::new(App::new(tauri_app.handle().clone())?);
            tauri_app.manage(app.clone());
            {
                use tauri_plugin_deep_link::DeepLinkExt;
                let deep_link = tauri_app.deep_link();
                if let Ok(Some(urls)) = deep_link.get_current() {
                    for url in urls {
                        app.open_invite_link(url.as_str());
                    }
                }
                let app = app.clone();
                deep_link.on_open_url(move |event| {
                    for url in event.urls() {
                        app.open_invite_link(url.as_str());
                    }
                });
            }
            if let Err(e) = app.register_ptt() {
                tracing::warn!("{e}");
            }
            // Linux: StatusNotifierItem (left click opens, right click menu);
            // falls back to Tauri's tray if the desktop has no SNI host.
            #[cfg(target_os = "linux")]
            {
                use ksni::TrayMethods;
                let sni = tray::sni::SniTray {
                    handle: tauri_app.handle().clone(),
                    state: tray::TrayState::default(),
                };
                match tauri::async_runtime::block_on(sni.spawn()) {
                    Ok(handle) => {
                        *app.sni.lock().unwrap() = Some(handle);
                        app.tray_ok.store(true, Ordering::Relaxed);
                    }
                    Err(e) => tracing::warn!("StatusNotifierItem unavailable, using fallback tray: {e}"),
                }
            }
            #[cfg(desktop)]
            if !app.tray_ok.load(Ordering::Relaxed) {
                match setup_tray(tauri_app) {
                    Ok(()) => app.tray_ok.store(true, Ordering::Relaxed),
                    // Not every desktop has a tray; the app works without it.
                    Err(e) => tracing::warn!("tray icon unavailable: {e}"),
                }
            }
            #[cfg(desktop)]
            if let Some(main) = tauri_app.get_webview_window("main") {
                keep_off_taskbar(&main);
            }
            #[cfg(desktop)]
            tauri::async_runtime::spawn(updates::run(app.clone()));
            #[cfg(desktop)]
            tauri::async_runtime::spawn(activity::run(app.clone()));
            tauri::async_runtime::spawn(app.ticker());
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() != "main" {
                // The settings window may have left the microphone tests or
                // the level preview running; closing it ends them.
                if window.label() == "dlg-settings" && matches!(event, tauri::WindowEvent::Destroyed) {
                    let app = window.state::<Arc<App>>();
                    app.preview.store(false, Ordering::Relaxed);
                    app.loopback.store(false, Ordering::Relaxed);
                    if let Some(audio) = app.audio.lock().unwrap().as_ref() {
                        audio.set_loopback(false);
                    }
                    if app.echo_test.swap(false, Ordering::Relaxed) {
                        let _ = app.send(ClientMsg::SetEchoTest { on: false });
                        if let Some(audio) = app.audio.lock().unwrap().as_ref() {
                            audio.set_echo_test(false);
                        }
                    }
                    app.sync_audio();
                }
                return; // dialog windows simply close
            }
            // Keep running in the tray instead of quitting, if enabled.
            if let tauri::WindowEvent::Focused(focused) = event {
                let app = window.state::<Arc<App>>();
                app.window_focused.store(*focused, Ordering::Relaxed);
                if *focused {
                    app.update_tray(|s| s.unread = false);
                }
            }
            // Without a taskbar button a minimized window would be left as a
            // stub above the taskbar: it goes to the tray instead.
            #[cfg(windows)]
            if matches!(event, tauri::WindowEvent::Resized(_))
                && window.is_minimized().unwrap_or(false)
                && window.state::<Arc<App>>().skip_taskbar()
            {
                let _ = window.hide();
            }
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                let app = window.state::<Arc<App>>();
                let to_tray = app.tray_ok.load(Ordering::Relaxed) && app.settings.lock().unwrap().close_to_tray;
                if to_tray {
                    api.prevent_close();
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            bootstrap,
            list_devices,
            save_settings,
            connect_server,
            new_tab,
            reconnect_now,
            focus_tab,
            close_tab,
            tab_snapshot,
            open_window,
            identities::list_identities,
            identities::create_identity,
            identities::rename_identity,
            identities::delete_identity,
            identities::set_default_identity,
            identities::export_identity_file,
            identities::pick_identity_file,
            identities::import_identity_file,
            close_window,
            show_window,
            parse_link,
            take_invite_link,
            make_invite_link,
            files::share_file,
            files::share_dropped,
            files::fetch_image,
            files::save_attachment,
            channel_files::channel_files_upload,
            channel_files::channel_files_download,
            channel_files::transfers_list,
            channel_files::transfer_cancel,
            channel_files::transfer_retry,
            channel_files::transfers_clear,
            trust_fingerprint,
            disconnect,
            quit_app,
            send,
            set_voice_state,
            set_ptt,
            set_user_volume,
            set_loopback,
            set_echo_test,
            request_icon,
            request_avatar,
            set_local_mute,
            open_link,
            copy_text,
            audio_preview,
            activity::running_programs,
            #[cfg(desktop)]
            updates::update_status,
            #[cfg(desktop)]
            updates::update_check,
            #[cfg(desktop)]
            updates::update_install
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    use super::{centered_within, mentions, utc_timestamp};

    #[test]
    fn dialogs_open_over_the_main_window() {
        // Second monitor to the right, main window in its middle.
        assert_eq!(centered_within(2300, 1100, 900, 1920, 1920), 2400);
        // A monitor to the left has negative coordinates.
        assert_eq!(centered_within(-1500, 1000, 600, -1920, 1920), -1300);
        // Main window partly outside: the dialog stays on the monitor.
        assert_eq!(centered_within(1700, 1000, 900, 0, 1920), 1020);
        assert_eq!(centered_within(-400, 800, 700, 0, 1920), 0);
        // Larger than the monitor: its title bar stays reachable.
        assert_eq!(centered_within(100, 720, 1200, 0, 1000), 0);
    }

    #[test]
    fn timestamps_look_like_dates() {
        let t = utc_timestamp();
        assert_eq!(t.len(), "2026-10-20 06:33:13 UTC".len(), "{t}");
        assert!(t.starts_with("20"), "{t}");
    }

    #[test]
    fn mentions_match_whole_names_case_insensitively() {
        assert!(mentions("hey @Max, kommst du?", "max"));
        assert!(mentions("@Max Mustermann bitte", "Max Mustermann"));
        assert!(mentions("ende @max", "Max"));
        assert!(!mentions("hey @Maxi", "Max"));
        assert!(!mentions("max ohne at", "Max"));
        assert!(!mentions("@max_power", "max"));
        assert!(!mentions("irgendwas", ""));
    }
}
