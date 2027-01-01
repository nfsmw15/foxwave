//! Client settings and trusted server fingerprints, stored as JSON in the app config dir.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use foxwave_audio::{AudioSettings, TransmitMode as AudioMode};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TransmitMode {
    VoiceActivation,
    PushToTalk,
    Continuous,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Bookmark {
    pub name: String,
    pub address: String,
    pub nickname: String,
    /// Remembered server password (settings file is private to the user).
    #[serde(default)]
    pub password: Option<String>,
    /// Channel path ("Gaming/CS") to join after connecting.
    #[serde(default)]
    pub default_channel: Option<String>,
    /// Folder in the favorites list; `None` for the top level.
    #[serde(default)]
    pub folder: Option<String>,
    /// Identity to connect with; `None` for the default one.
    #[serde(default)]
    pub identity: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub nickname: String,
    pub last_address: String,
    pub bookmarks: Vec<Bookmark>,
    pub input_device: Option<String>,
    pub output_device: Option<String>,
    pub transmit_mode: TransmitMode,
    pub vad_threshold_db: f32,
    pub noise_suppression: bool,
    pub echo_cancellation: bool,
    pub auto_gain: bool,
    pub input_gain: f32,
    pub output_volume: f32,
    /// Accelerator string like "F8" or "Ctrl+KeyT".
    pub ptt_shortcut: String,
    /// Per-user playback volume, keyed by uid so it survives reconnects.
    pub user_volumes: HashMap<String, f32>,
    pub sounds_enabled: bool,
    pub sounds_volume: f32,
    /// Closing the window keeps the client running in the tray.
    pub close_to_tray: bool,
    /// No taskbar button, only the tray icon.
    pub hide_from_taskbar: bool,
    /// Users (by uid) we don't want to hear, independent of the server.
    pub local_mutes: HashSet<String>,
    /// Favorites folders in their order (also empty ones).
    pub bookmark_folders: Vec<String>,
    /// Profile sent to every server we connect to.
    pub profile: Profile,
    /// Hear the servers in background tabs (we only ever talk in the front one).
    pub hear_background: bool,
    /// Global keys for toggles; empty = none.
    pub hotkeys: Hotkeys,
    /// "dark", "light" or "system".
    pub theme: String,
    /// Where the chat sits: "side" (next to the channel tree) or "bottom".
    pub chat_layout: String,
    /// Text size factor (0.9, 1.0, 1.15).
    pub font_scale: f32,
    /// Desktop notifications for mentions and pokes while the window isn't in front.
    pub desktop_notifications: bool,
    /// Identity used unless a favorite names another one.
    pub default_identity: String,
    /// While connected, a favorite opens in a new tab (else it replaces the current server).
    pub favorites_new_tab: bool,
    /// Ask GitHub once a day whether there is a new version.
    pub check_updates: bool,
    /// Status from games and programs.
    pub activity: Activity,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Hotkeys {
    pub mute: String,
    pub deafen: String,
    pub away: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub status: String,
    pub about: String,
    /// PNG or JPEG, base64.
    pub avatar: Option<String>,
}

/// Stands for the game in the template.
pub const GAME_PLACEHOLDER: &str = "{spiel}";

/// Shows what's running instead of the own status.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Activity {
    pub enabled: bool,
    /// Text for games, with `{spiel}` for the name.
    pub template: String,
    /// Programs with a text of their own, the first running one counts.
    pub programs: Vec<ActivityProgram>,
    /// Games (by name) that are never shown.
    pub hidden: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ActivityProgram {
    pub program: String,
    /// The whole status, or with `game` the name for the template
    /// (empty: the program's own name).
    pub text: String,
    pub game: bool,
}

impl Default for Activity {
    fn default() -> Self {
        Self {
            enabled: false,
            template: format!("Spielt {GAME_PLACEHOLDER}"),
            programs: Vec::new(),
            hidden: Vec::new(),
        }
    }
}

impl Profile {
    pub fn is_empty(&self) -> bool {
        self.status.is_empty() && self.about.is_empty() && self.avatar.is_none()
    }
}

impl Default for Settings {
    fn default() -> Self {
        let audio = AudioSettings::default();
        Self {
            nickname: String::new(),
            last_address: String::new(),
            bookmarks: Vec::new(),
            input_device: None,
            output_device: None,
            transmit_mode: TransmitMode::VoiceActivation,
            vad_threshold_db: audio.vad_threshold_db,
            noise_suppression: audio.noise_suppression,
            echo_cancellation: audio.echo_cancellation,
            auto_gain: audio.auto_gain,
            input_gain: audio.input_gain,
            output_volume: audio.output_volume,
            ptt_shortcut: "F8".into(),
            user_volumes: HashMap::new(),
            sounds_enabled: true,
            sounds_volume: 0.5,
            close_to_tray: true,
            hide_from_taskbar: false,
            local_mutes: HashSet::new(),
            bookmark_folders: Vec::new(),
            profile: Profile::default(),
            hear_background: true,
            hotkeys: Hotkeys::default(),
            theme: "dark".into(),
            chat_layout: "side".into(),
            font_scale: 1.0,
            desktop_notifications: true,
            default_identity: "standard".into(),
            favorites_new_tab: true,
            check_updates: true,
            activity: Activity::default(),
        }
    }
}

impl Settings {
    /// Playback volume for a user: 0 if locally muted, else their own volume.
    pub fn volume_for(&self, uid: &str) -> Option<f32> {
        if self.local_mutes.contains(uid) {
            Some(0.0)
        } else {
            self.user_volumes.get(uid).copied()
        }
    }

    pub fn audio(&self) -> AudioSettings {
        AudioSettings {
            input_device: self.input_device.clone(),
            output_device: self.output_device.clone(),
            mode: match self.transmit_mode {
                TransmitMode::VoiceActivation => AudioMode::VoiceActivation,
                TransmitMode::PushToTalk => AudioMode::PushToTalk,
                TransmitMode::Continuous => AudioMode::Continuous,
            },
            vad_threshold_db: self.vad_threshold_db,
            noise_suppression: self.noise_suppression,
            echo_cancellation: self.echo_cancellation,
            auto_gain: self.auto_gain,
            input_gain: self.input_gain,
            output_volume: self.output_volume,
        }
    }
}

pub fn load_json<T: DeserializeOwned + Default>(path: &Path) -> T {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
            // Keep it: the next save would overwrite favorites, or the
            // certificates we trust, for good.
            let aside = path.with_extension("json.defekt");
            tracing::warn!("{} is unreadable ({e}), kept as {}", path.display(), aside.display());
            let _ = std::fs::copy(path, aside);
            T::default()
        }),
        Err(_) => T::default(),
    }
}

pub fn save_json<T: Serialize>(path: &Path, value: &T) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    write_private(&tmp, &serde_json::to_vec_pretty(value)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Readable by the current user only (settings may hold server passwords).
#[cfg(unix)]
fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    // `mode` only applies to new files; tighten an existing one too.
    f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    f.write_all(data)
}

#[cfg(not(unix))]
fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, data)
}
