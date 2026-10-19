//! Tauri client: owns the server connection and audio engine and mirrors the
//! server state to the web UI through events.

mod files;
mod settings;
mod tray;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};
use voicechat_audio::{AudioEngine, FLAG_END};
use voicechat_client_core::protocol::*;
use voicechat_client_core::{connect, fetch_fingerprint, invite_link, parse_invite_link, ConnectError, Event, Identity, InviteLink, Session};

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
}

/// Permission bits by the names the UI uses.
const PERMISSION_NAMES: [(Permissions, &str); 15] = [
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
    server_icon: Icon,
    my_id: ClientId,
    default_channel: ChannelId,
    channels: Vec<ChannelInfo>,
    clients: Vec<ClientInfo>,
    groups: Vec<GroupView>,
    perms: PermView,
    /// Enough talk power (or permission) to be heard in our channel.
    can_talk_here: bool,
}

#[derive(Clone, Serialize)]
struct ChatEvent {
    target: TextTarget,
    from: ClientId,
    from_name: String,
    text: String,
    time_ms: u64,
    system: bool,
    attachment: Option<Attachment>,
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
}

struct Active {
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

impl Active {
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

    /// Mirrors the server's rule, for showing it in the UI.
    fn can_talk_here(&self, perms: Permissions) -> bool {
        let Some(me) = self.clients.get(&self.my_id) else {
            return false;
        };
        if !perms.contains(Permissions::TALK) {
            return false;
        }
        if perms == Permissions::ALL || me.talker {
            return true;
        }
        let needed = self.channels.get(&me.channel).map_or(0, |c| c.needed_talk_power);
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
            my_id: self.my_id,
            default_channel: self.default_channel,
            channels: self.channels.values().cloned().collect(),
            clients: self.clients.values().cloned().collect(),
            groups: self
                .groups
                .values()
                .map(|g| GroupView {
                    id: g.id,
                    name: g.name.clone(),
                    permissions: PERMISSION_NAMES
                        .iter()
                        .filter(|(p, _)| g.permissions.contains(*p))
                        .map(|(_, n)| *n)
                        .collect(),
                    editable: g.permissions.is_subset_of(perms) && g.permissions != perms,
                    assignable: g.permissions.is_subset_of(perms)
                        && (g.permissions != perms || perms == Permissions::ALL),
                    talk_power: g.talk_power,
                    full: g.permissions == Permissions::ALL,
                })
                .collect(),
            perms: perms.into(),
            can_talk_here: self.can_talk_here(perms),
        }
    }
}

pub struct App {
    handle: AppHandle,
    identity: Identity,
    dir: PathBuf,
    settings: Mutex<Settings>,
    /// Pinned certificate fingerprints by server address.
    known_servers: Mutex<HashMap<String, String>>,
    conn: Mutex<Option<Active>>,
    generation: AtomicU64,
    audio: Mutex<Option<AudioEngine>>,
    /// Microphone test active; reapplied when the engine restarts.
    loopback: AtomicBool,
    /// Server echo test active for the current connection.
    echo_test: AtomicBool,
    speaking: Mutex<HashMap<ClientId, Instant>>,
    /// Custom icons as data URLs, keyed by content hash (valid across servers).
    icons: Mutex<HashMap<String, String>>,
    /// Icons we asked for; anything else a server sends is dropped.
    icon_requests: Mutex<HashSet<String>>,
    avatar_requests: Mutex<HashSet<String>>,
    /// Set while connected (or reconnecting) by the user's choice.
    resume: Mutex<Option<Resume>>,
    /// Bumped whenever the user connects or disconnects, cancelling a running reconnect loop.
    reconnect_epoch: AtomicU64,
    /// The server removed us on purpose; don't reconnect.
    kicked: AtomicBool,
    connected_since: Mutex<Option<Instant>>,
    /// Consecutive short-lived connections; the next backoff starts here.
    reconnect_streak: AtomicU32,
    /// The tray icon exists, so hiding the window on close is safe.
    tray_ok: AtomicBool,
    tray_state: Mutex<tray::TrayState>,
    #[cfg(target_os = "linux")]
    sni: Mutex<Option<ksni::Handle<tray::sni::SniTray>>>,
    window_focused: AtomicBool,
    /// An invite link that opened the app, until the UI picks it up.
    pending_link: Mutex<Option<String>>,
    /// Microphone state before going away, restored on return.
    muted_before_away: Mutex<Option<bool>>,
    transfers: files::Transfers,
}

/// What's needed to reconnect after the connection drops.
#[derive(Clone)]
struct Resume {
    address: String,
    nickname: String,
    password: Option<String>,
    channel: Option<ChannelId>,
    /// Passwords the user entered for channels, to rejoin after reconnecting.
    channel_passwords: HashMap<ChannelId, String>,
    muted: bool,
    deafened: bool,
}

/// Connection state shown in the status bar.
#[derive(Clone, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum ConnectionState {
    Connected,
    Reconnecting { attempt: u32, delay_secs: u64 },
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

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Certificates belong to the instance, so pins ignore the virtual server name.
fn server_key(address: &str) -> String {
    voicechat_client_core::split_vserver(address).0.to_lowercase()
}

impl App {
    fn new(handle: AppHandle) -> anyhow::Result<Self> {
        let dir = handle.path().app_config_dir()?;
        std::fs::create_dir_all(&dir)?;
        let identity = Identity::load_or_create(&dir.join("identity.key"))?;
        let settings: Settings = load_json(&dir.join("settings.json"));
        let known_servers = load_json(&dir.join("known_servers.json"));
        Ok(Self {
            handle,
            identity,
            dir,
            settings: Mutex::new(settings),
            known_servers: Mutex::new(known_servers),
            conn: Mutex::new(None),
            generation: AtomicU64::new(0),
            audio: Mutex::new(None),
            loopback: AtomicBool::new(false),
            echo_test: AtomicBool::new(false),
            speaking: Mutex::new(HashMap::new()),
            icons: Mutex::new(HashMap::new()),
            icon_requests: Mutex::new(HashSet::new()),
            avatar_requests: Mutex::new(HashSet::new()),
            resume: Mutex::new(None),
            reconnect_epoch: AtomicU64::new(0),
            kicked: AtomicBool::new(false),
            connected_since: Mutex::new(None),
            reconnect_streak: AtomicU32::new(0),
            tray_ok: AtomicBool::new(false),
            tray_state: Mutex::new(tray::TrayState::default()),
            #[cfg(target_os = "linux")]
            sni: Mutex::new(None),
            window_focused: AtomicBool::new(true),
            pending_link: Mutex::new(None),
            muted_before_away: Mutex::new(None),
            transfers: files::Transfers::default(),
        })
    }

    fn emit<S: Serialize + Clone>(&self, event: &str, payload: S) {
        if let Err(e) = self.handle.emit(event, payload) {
            tracing::warn!("emit {event}: {e}");
        }
    }

    fn notice(&self, level: &'static str, text: impl Into<String>) {
        self.emit("notice", Notice { level, text: text.into() });
    }

    fn snapshot(&self) -> Snapshot {
        self.conn
            .lock()
            .unwrap()
            .as_ref()
            .map(Active::snapshot)
            .unwrap_or_default()
    }

    fn emit_snapshot(&self) {
        let snap = self.snapshot();
        self.emit("snapshot", snap);
    }

    fn system_chat(&self, text: String) {
        self.emit(
            "chat",
            ChatEvent {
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

    fn save_settings_file(&self) {
        let settings = self.settings.lock().unwrap().clone();
        if let Err(e) = save_json(&self.dir.join("settings.json"), &settings) {
            self.notice("error", format!("Einstellungen nicht gespeichert: {e:#}"));
        }
    }

    /// (Re)starts the audio engine, sending voice to the current session if any.
    /// Lock order everywhere is conn -> audio, so `audio` is never held while taking `conn`.
    fn start_audio(&self) {
        // Release the devices before reopening them.
        let old = self.audio.lock().unwrap().take();
        drop(old);
        let settings = self.settings.lock().unwrap().clone();
        let (session, me, volumes, codec) = {
            let conn = self.conn.lock().unwrap();
            match conn.as_ref() {
                Some(a) => {
                    let volumes: Vec<(ClientId, f32)> = a
                        .clients
                        .values()
                        .filter_map(|c| settings.volume_for(&c.uid).map(|v| (c.id, v)))
                        .collect();
                    (Some(a.session.clone()), a.clients.get(&a.my_id).cloned(), volumes, a.my_codec())
                }
                None => (None, None, Vec::new(), Codec::DEFAULT),
            }
        };
        let engine = AudioEngine::start(&settings.audio(), move |frame| {
            if let Some(s) = &session {
                let _ = s.send_voice(frame.seq, frame.flags, frame.opus);
            }
        });
        match engine {
            Ok(engine) => {
                if let Some(me) = me {
                    engine.set_muted(me.muted);
                    engine.set_deafened(me.deafened);
                }
                for (id, v) in volumes {
                    engine.set_user_volume(id, v);
                }
                engine.set_codec(codec.kind == CodecKind::Music, codec.bitrate());
                engine.set_loopback(self.loopback.load(Ordering::Relaxed));
                engine.set_echo_test(self.echo_test.load(Ordering::Relaxed));
                *self.audio.lock().unwrap() = Some(engine);
            }
            Err(e) => {
                self.notice("error", format!("Audio konnte nicht gestartet werden: {e:#}"));
            }
        }
    }

    fn stop_audio(&self) {
        *self.audio.lock().unwrap() = None;
        self.speaking.lock().unwrap().clear();
    }

    /// Connects on the user's request; cancels any reconnect in progress.
    async fn connect(
        self: &Arc<Self>,
        address: String,
        nickname: String,
        password: Option<String>,
        fingerprint: Option<String>,
        invite: Option<String>,
    ) -> Result<(), String> {
        self.reconnect_epoch.fetch_add(1, Ordering::SeqCst);
        self.reconnect_streak.store(0, Ordering::SeqCst);
        *self.resume.lock().unwrap() = None;
        self.drop_connection();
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
        self.connect_inner(address.clone(), nickname.clone(), password.clone(), fingerprint, invite)
            .await
            .map_err(|f| f.message)?;
        *self.resume.lock().unwrap() = Some(Resume {
            address,
            nickname,
            password,
            channel: None,
            channel_passwords: HashMap::new(),
            muted: false,
            deafened: false,
        });
        Ok(())
    }

    async fn connect_inner(
        self: &Arc<Self>,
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
        let counter_before = self.identity.counter();
        let result = connect(
            &address,
            &nickname,
            &self.identity,
            pinned.as_deref(),
            password.as_deref(),
            invite.as_deref(),
        )
        .await;
        // The server may have made us raise our identity's security level.
        if self.identity.counter() != counter_before {
            if let Err(e) = self.identity.save(&self.dir.join("identity.key")) {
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
                message: format!("Server lehnt ab: {message}"),
            },
            other => ConnectFailure {
                message: format!("{other:#}"),
                fatal: false,
            },
        })?;
        self.kicked.store(false, Ordering::SeqCst);
        *self.connected_since.lock().unwrap() = Some(Instant::now());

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

        self.echo_test.store(false, Ordering::Relaxed);
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let w = connected.welcome;
        *self.conn.lock().unwrap() = Some(Active {
            generation,
            session: connected.session,
            address,
            server: w.server.clone(),
            instance_admin: w.instance_admin,
            my_id: w.your_id,
            default_channel: w.default_channel,
            channels: w.channels.into_iter().map(|c| (c.id, c)).collect(),
            clients: w.clients.into_iter().map(|c| (c.id, c)).collect(),
            groups: w.groups.into_iter().map(|g| (g.id, g)).collect(),
        });
        self.start_audio();
        self.send_profile(false);
        self.emit_snapshot();
        self.emit("connection", ConnectionState::Connected);
        if !w.server.description.is_empty() {
            self.system_chat(w.server.description);
        }

        let app = self.clone();
        let mut events = connected.events;
        tauri::async_runtime::spawn(async move {
            while let Some(ev) = events.recv().await {
                if !app.handle_event(generation, ev) {
                    break;
                }
            }
        });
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

    /// Disconnects on the user's request; stops reconnecting.
    fn disconnect(&self) {
        self.reconnect_epoch.fetch_add(1, Ordering::SeqCst);
        *self.resume.lock().unwrap() = None;
        self.drop_connection();
        self.emit("connection", ConnectionState::Disconnected);
    }

    fn drop_connection(&self) {
        // Nothing announced to one server may go to another.
        self.transfers.reset();
        let old = self.conn.lock().unwrap().take();
        if let Some(a) = old {
            a.session.close();
            self.stop_audio();
            self.emit_snapshot();
        }
    }

    /// Retries with growing delays until it works, the user cancels, or the
    /// server refuses for good.
    async fn reconnect_loop(self: Arc<Self>, epoch: u64) {
        let mut attempt = self.reconnect_streak.load(Ordering::SeqCst);
        loop {
            let delay_secs = (1u64 << attempt.min(5)).min(MAX_RECONNECT_DELAY_SECS);
            self.emit(
                "connection",
                ConnectionState::Reconnecting {
                    attempt: attempt + 1,
                    delay_secs,
                },
            );
            tokio::time::sleep(Duration::from_secs(delay_secs)).await;
            let current = || self.reconnect_epoch.load(Ordering::SeqCst) == epoch;
            let Some(resume) = self.resume.lock().unwrap().clone().filter(|_| current()) else {
                return;
            };
            match self
                .connect_inner(resume.address.clone(), resume.nickname.clone(), resume.password.clone(), None, None)
                .await
            {
                Ok(()) if !current() => {
                    // The user disconnected while we were connecting.
                    self.drop_connection();
                    return;
                }
                Ok(()) => {
                    self.restore_session(&resume);
                    self.notice("info", "Wieder verbunden");
                    return;
                }
                Err(f) if f.fatal => {
                    *self.resume.lock().unwrap() = None;
                    self.emit("connection", ConnectionState::Disconnected);
                    self.notice("error", format!("Neu verbinden nicht möglich: {}", f.message));
                    return;
                }
                Err(_) => attempt += 1,
            }
        }
    }

    /// Back to the previous channel and voice state after reconnecting.
    fn restore_session(&self, resume: &Resume) {
        if let Some(channel) = resume.channel {
            let password = resume.channel_passwords.get(&channel).cloned();
            let _ = self.send(ClientMsg::JoinChannel { channel, password });
        }
        if resume.muted || resume.deafened {
            let _ = self.set_voice_state(resume.muted, resume.deafened);
        }
    }

    /// Returns false once this connection is gone.
    fn handle_event(self: &Arc<Self>, generation: u64, ev: Event) -> bool {
        match ev {
            Event::Voice(p) => {
                let allowed = self
                    .conn
                    .lock()
                    .unwrap()
                    .as_ref()
                    .is_some_and(|a| a.generation == generation && a.may_speak_to_us(p.from));
                if !allowed {
                    return true;
                }
                if let Some(audio) = self.audio.lock().unwrap().as_ref() {
                    audio.push_packet(p.from, p.seq, p.flags, &p.payload);
                }
                let mut speaking = self.speaking.lock().unwrap();
                if p.flags & FLAG_END != 0 {
                    speaking.remove(&p.from);
                } else {
                    speaking.insert(p.from, Instant::now());
                }
                true
            }
            Event::Disconnected(reason) => {
                let mut conn = self.conn.lock().unwrap();
                if conn.as_ref().is_some_and(|a| a.generation == generation) {
                    *conn = None;
                    drop(conn);
                    self.stop_audio();
                    self.emit_snapshot();
                    let kicked = self.kicked.swap(false, Ordering::SeqCst);
                    let stable = self
                        .connected_since
                        .lock()
                        .unwrap()
                        .is_some_and(|t| t.elapsed() >= STABLE_CONNECTION);
                    if stable {
                        self.reconnect_streak.store(0, Ordering::SeqCst);
                    } else {
                        self.reconnect_streak.fetch_add(1, Ordering::SeqCst);
                    }
                    if !kicked && self.resume.lock().unwrap().is_some() {
                        self.notice("error", format!("Verbindung verloren ({reason}), verbinde neu …"));
                        let epoch = self.reconnect_epoch.load(Ordering::SeqCst);
                        tauri::async_runtime::spawn(self.clone().reconnect_loop(epoch));
                    } else {
                        *self.resume.lock().unwrap() = None;
                        self.emit("connection", ConnectionState::Disconnected);
                        if !kicked {
                            self.notice("error", format!("Verbindung getrennt: {reason}"));
                        }
                    }
                }
                false
            }
            Event::Message(msg) => self.handle_message(generation, msg),
            Event::File { id, size, stream } => {
                files::receive(self.clone(), id, size, stream);
                true
            }
        }
    }

    fn handle_message(&self, generation: u64, msg: ServerMsg) -> bool {
        let mut conn = self.conn.lock().unwrap();
        let Some(a) = conn.as_mut().filter(|a| a.generation == generation) else {
            return false;
        };
        let mut changed = true;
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
                    audio.set_user_volume(c.id, v);
                }
                self.system_chat(format!("{} hat den Server betreten", c.nickname));
                a.clients.insert(c.id, c);
            }
            ServerMsg::ClientUpdated(c) if c.id == a.my_id => {
                if let Some(r) = self.resume.lock().unwrap().as_mut() {
                    r.channel = Some(c.channel);
                    r.muted = c.muted;
                    r.deafened = c.deafened;
                }
                if let Some(audio) = self.audio.lock().unwrap().as_ref() {
                    if a.clients.get(&c.id).is_some_and(|old| old.channel != c.channel) {
                        audio.remove_speaker(c.id);
                    }
                }
                a.clients.insert(c.id, c);
            }
            ServerMsg::ClientUpdated(c) => {
                if let Some(old) = a.clients.get(&c.id) {
                    if old.channel != c.channel {
                        if let Some(audio) = self.audio.lock().unwrap().as_ref() {
                            audio.remove_speaker(c.id);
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
                    self.system_chat(format!("{} {how}", c.nickname));
                }
                if let Some(audio) = self.audio.lock().unwrap().as_ref() {
                    audio.remove_speaker(id);
                }
                self.speaking.lock().unwrap().remove(&id);
            }
            ServerMsg::Text {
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
                self.emit(
                    "chat",
                    ChatEvent {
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
            ServerMsg::UploadReady { upload } => {
                changed = false;
                files::start_upload(files::app_arc(self), a.session.clone(), upload);
            }
            ServerMsg::Error { message, .. } => {
                changed = false;
                // If it was the answer to an announced upload, that upload is off.
                self.transfers.cancel_upload();
                self.notice("error", message);
            }
            ServerMsg::ServerUpdated(info) => {
                if info.name != a.server.name {
                    self.system_chat(format!("Der Server heißt jetzt „{}“", info.name));
                }
                a.server = info;
            }
            ServerMsg::InstanceAdmin(yes) => {
                a.instance_admin = yes;
                if yes {
                    self.notice("info", "Du bist jetzt Instanz-Admin (Rechtsklick auf den Server: „Instanz verwalten“)");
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
                self.emit("history", HistoryEvent { channel, entries });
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
                self.kicked.store(true, Ordering::SeqCst);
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
        if changed {
            // Our channel or its codec may have changed.
            if let Some(audio) = self.audio.lock().unwrap().as_ref() {
                let codec = a.my_codec();
                audio.set_codec(codec.kind == CodecKind::Music, codec.bitrate());
            }
        }
        let snap = changed.then(|| a.snapshot());
        drop(conn);
        if let Some(s) = snap {
            self.emit("snapshot", s);
        }
        true
    }

    fn send(&self, msg: ClientMsg) -> Result<(), String> {
        if let ClientMsg::SetAway { message } = &msg {
            self.away_changed(message.is_some())?;
        }
        if let ClientMsg::JoinChannel {
            channel,
            password: Some(p),
        } = &msg
        {
            if let Some(r) = self.resume.lock().unwrap().as_mut() {
                r.channel_passwords.insert(*channel, p.clone());
            }
        }
        let conn = self.conn.lock().unwrap();
        let a = conn.as_ref().ok_or("Nicht verbunden")?;
        a.session.send(msg).map_err(|e| e.to_string())
    }

    /// Going away mutes the microphone; coming back restores what it was.
    fn away_changed(&self, away: bool) -> Result<(), String> {
        let (muted, deafened, was_away) = {
            let conn = self.conn.lock().unwrap();
            let a = conn.as_ref().ok_or("Nicht verbunden")?;
            let me = a.clients.get(&a.my_id).ok_or("Nicht verbunden")?;
            (me.muted, me.deafened, me.away.is_some())
        };
        let mut before = self.muted_before_away.lock().unwrap();
        if away && !was_away {
            *before = Some(muted);
            drop(before);
            if !muted {
                self.set_voice_state(true, deafened)?;
            }
        } else if !away {
            if let Some(prev) = before.take() {
                drop(before);
                if prev != muted {
                    self.set_voice_state(prev, deafened)?;
                }
            }
        }
        Ok(())
    }

    fn set_voice_state(&self, muted: bool, deafened: bool) -> Result<(), String> {
        if let Some(audio) = self.audio.lock().unwrap().as_ref() {
            audio.set_muted(muted);
            audio.set_deafened(deafened);
        }
        self.send(ClientMsg::SetVoiceState { muted, deafened })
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
            let _ = icon.set_icon(Some(image));
            let _ = icon.set_tooltip(Some(tray::tooltip(new)));
        }
    }

    fn desktop_notification(&self, title: &str, body: &str) {
        use tauri_plugin_notification::NotificationExt;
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

    /// Mute/deafen toggles for the tray menu, based on our current state.
    fn toggle_voice(&self, mute: bool) {
        let me = self
            .conn
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|a| a.clients.get(&a.my_id).map(|c| (c.muted, c.deafened)));
        if let Some((muted, deafened)) = me {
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
        if old.profile != new.profile {
            self.send_profile(true);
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

    /// Tells the server our profile (after connecting, unless there is none,
    /// and whenever it changes).
    fn send_profile(&self, changed: bool) {
        let profile = self.settings.lock().unwrap().profile.clone();
        if (profile.is_empty() && !changed) || self.conn.lock().unwrap().is_none() {
            return;
        }
        use base64::Engine;
        let avatar = profile
            .avatar
            .and_then(|b| base64::engine::general_purpose::STANDARD.decode(b).ok())
            .filter(|data| validate_avatar(data).is_ok());
        let _ = self.send(ClientMsg::SetProfile {
            status: profile.status,
            about: profile.about,
            avatar,
        });
    }

    /// The global hotkey is only grabbed in push-to-talk mode, so the key
    /// stays usable in other programs otherwise.
    #[cfg(desktop)]
    fn register_ptt(&self) -> Result<(), String> {
        use tauri_plugin_global_shortcut::GlobalShortcutExt;
        let (mode, shortcut) = {
            let s = self.settings.lock().unwrap();
            (s.transmit_mode, s.ptt_shortcut.clone())
        };
        let gs = self.handle.global_shortcut();
        let _ = gs.unregister_all();
        if mode != TransmitMode::PushToTalk || shortcut.trim().is_empty() {
            return Ok(());
        }
        gs.register(shortcut.as_str())
            .map_err(|e| format!("Push-to-Talk-Taste „{shortcut}“ konnte nicht registriert werden: {e}"))
    }

    #[cfg(mobile)]
    fn register_ptt(&self) -> Result<(), String> {
        Ok(())
    }

    /// Periodically pushes speaking indicators and the input level to the UI.
    async fn ticker(self: Arc<Self>) {
        let mut last: Vec<ClientId> = Vec::new();
        let mut ticks: u64 = 0;
        let mut interval = tokio::time::interval(Duration::from_millis(100));
        loop {
            interval.tick().await;
            ticks += 1;
            let (my_id, rtt) = match self.conn.lock().unwrap().as_ref() {
                Some(a) => (Some(a.my_id), Some(a.session.rtt())),
                None => (None, None),
            };
            if ticks % 10 == 0 {
                if let Some(rtt) = rtt {
                    self.emit("ping", rtt.as_millis() as u64);
                }
            }
            let (transmitting, level) = match self.audio.lock().unwrap().as_ref() {
                Some(a) => (a.is_transmitting(), Some(a.input_level_db())),
                None => (false, None),
            };
            let muted = self
                .conn
                .lock()
                .unwrap()
                .as_ref()
                .and_then(|a| a.clients.get(&a.my_id).map(|c| c.muted));
            self.update_tray(|s| {
                s.connected = muted.is_some();
                s.muted = muted.unwrap_or(false);
                s.transmitting = transmitting;
            });
            let mut now: Vec<ClientId> = {
                let mut speaking = self.speaking.lock().unwrap();
                speaking.retain(|_, t| t.elapsed() < SPEAKING_TIMEOUT);
                speaking.keys().copied().collect()
            };
            if let (true, Some(id)) = (transmitting, my_id) {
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
    Bootstrap {
        settings: app.settings.lock().unwrap().clone(),
        uid: app.identity.uid(),
        snapshot: app.snapshot(),
    }
}

#[tauri::command]
fn list_devices() -> Devices {
    let d = voicechat_audio::list_devices();
    let view = |v: Vec<voicechat_audio::DeviceInfo>| {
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

#[tauri::command]
async fn connect_server(
    app: AppState<'_>,
    address: String,
    nickname: String,
    password: Option<String>,
    fingerprint: Option<String>,
    invite: Option<String>,
) -> Result<(), String> {
    let app = app.inner().clone();
    app.connect(address, nickname, password, fingerprint, invite).await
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

/// A link to the current server; with a token it also gets past the password.
#[tauri::command]
fn make_invite_link(app: AppState, token: Option<String>) -> Result<String, String> {
    let conn = app.conn.lock().unwrap();
    let a = conn.as_ref().ok_or("Nicht verbunden")?;
    Ok(invite_link(&a.address, &a.session.fingerprint, token.as_deref()))
}

#[tauri::command]
fn trust_fingerprint(app: AppState, address: String, fingerprint: String) -> Result<(), String> {
    let mut known = app.known_servers.lock().unwrap();
    known.insert(server_key(&address), fingerprint);
    save_json(&app.dir.join("known_servers.json"), &*known).map_err(|e| format!("{e:#}"))
}

/// Leaves the server and ends the program (also when it would stay in the tray).
#[tauri::command]
fn quit_app(app: AppState) {
    app.disconnect();
    app.handle.exit(0);
}

#[tauri::command]
fn disconnect(app: AppState) {
    app.disconnect();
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

#[tauri::command]
fn set_user_volume(app: AppState, client: ClientId, uid: String, volume: f32) {
    let effective = {
        let mut s = app.settings.lock().unwrap();
        s.user_volumes.insert(uid.clone(), volume);
        s.volume_for(&uid).unwrap_or(volume)
    };
    if let Some(audio) = app.audio.lock().unwrap().as_ref() {
        audio.set_user_volume(client, effective);
    }
    app.save_settings_file();
}

/// Mutes a user for us only; the server and others don't know.
#[tauri::command]
fn set_local_mute(app: AppState, client: ClientId, uid: String, muted: bool) {
    let volume = {
        let mut s = app.settings.lock().unwrap();
        if muted {
            s.local_mutes.insert(uid.clone());
        } else {
            s.local_mutes.remove(&uid);
        }
        s.volume_for(&uid).unwrap_or(1.0)
    };
    if let Some(audio) = app.audio.lock().unwrap().as_ref() {
        audio.set_user_volume(client, volume);
    }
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
    if app.conn.lock().unwrap().is_none() {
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
        if pending.len() < MAX_CACHED_ICONS && pending.insert(id.clone()) {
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
        if pending.len() < MAX_CACHED_ICONS && pending.insert(id.clone()) {
            drop(pending);
            let _ = app.send(ClientMsg::GetAvatar { id });
        }
    }
    None
}

/// Opens the audio devices without a connection so the settings dialog can show the input level.
#[tauri::command]
fn audio_preview(app: AppState, on: bool) {
    if app.conn.lock().unwrap().is_some() {
        return;
    }
    if on {
        app.start_audio();
    } else {
        app.stop_audio();
    }
}

pub(crate) fn show_main_window(handle: &AppHandle) {
    if let Some(w) = handle.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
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
        .tooltip("VoiceChat")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|handle, event| {
            let app = handle.state::<Arc<App>>();
            match event.id.as_ref() {
                "show" => show_main_window(handle),
                "mute" => app.toggle_voice(true),
                "deafen" => app.toggle_voice(false),
                "disconnect" => app.disconnect(),
                "quit" => {
                    app.disconnect();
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
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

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
                .with_handler(|handle, _shortcut, event| {
                    let pressed = event.state() == ShortcutState::Pressed;
                    handle.state::<Arc<App>>().set_ptt(pressed);
                    let _ = handle.emit("ptt", pressed);
                })
                .build(),
        );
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
            tauri::async_runtime::spawn(app.ticker());
            Ok(())
        })
        .on_window_event(|window, event| {
            // Keep running in the tray instead of quitting, if enabled.
            if let tauri::WindowEvent::Focused(focused) = event {
                let app = window.state::<Arc<App>>();
                app.window_focused.store(*focused, Ordering::Relaxed);
                if *focused {
                    app.update_tray(|s| s.unread = false);
                }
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
            parse_link,
            take_invite_link,
            make_invite_link,
            files::share_file,
            files::fetch_image,
            files::save_attachment,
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
            audio_preview
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    use super::mentions;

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
