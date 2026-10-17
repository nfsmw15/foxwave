//! Client settings and trusted server fingerprints, stored as JSON in the app config dir.

use std::collections::HashMap;
use std::path::Path;

use serde::{de::DeserializeOwned, Deserialize, Serialize};
use voicechat_audio::{AudioSettings, TransmitMode as AudioMode};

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
        }
    }
}

impl Settings {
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
            tracing::warn!("ignoring unreadable {}: {e}", path.display());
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
    std::fs::write(&tmp, serde_json::to_vec_pretty(value)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}
