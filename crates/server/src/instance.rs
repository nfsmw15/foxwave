//! Instance-wide data: the virtual servers, their quotas and the instance
//! admins. Stored as `instance.json` next to the `vservers/` directory.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::Context;
use serde::{Deserialize, Serialize};
use voicechat_protocol::{InstanceSettings, VServerQuota};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VServerEntry {
    pub id: u32,
    /// Name in addresses; empty for the default virtual server.
    pub slug: String,
    pub name: String,
    pub enabled: bool,
    pub quota: VServerQuota,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstanceData {
    pub vservers: Vec<VServerEntry>,
    pub next_id: u32,
    /// uids with instance admin rights.
    pub admins: HashSet<String>,
    /// Nickname of each admin when they claimed the rights (for display).
    #[serde(default)]
    pub admin_names: std::collections::HashMap<String, String>,
    /// One-time key to become instance admin, while nobody is.
    pub instance_key: Option<String>,
    /// Unix seconds; keys an admin creates for a new admin expire. The key
    /// for claiming an instance without admins doesn't.
    #[serde(default)]
    pub instance_key_expires: Option<u64>,
    pub settings: InstanceSettings,
}

impl InstanceData {
    pub fn new(first: VServerEntry) -> Self {
        Self {
            next_id: first.id + 1,
            vservers: vec![first],
            admins: HashSet::new(),
            admin_names: Default::default(),
            instance_key: None,
            instance_key_expires: None,
            settings: InstanceSettings {
                max_connections_per_ip: 4,
            },
        }
    }

    pub fn load(path: &Path) -> anyhow::Result<Option<Self>> {
        if !path.exists() {
            return Ok(None);
        }
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        Ok(Some(serde_json::from_str(&text).with_context(|| format!("parsing {}", path.display()))?))
    }

    /// Atomic and readable by the server's user only (holds the instance key).
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        let tmp = path.with_extension("json.tmp");
        crate::tls::write_private(&tmp, &serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    /// The instance key, created while no instance admin exists. (A key an
    /// admin created to invite another admin is kept but not returned.)
    pub fn ensure_instance_key(&mut self) -> Option<String> {
        if !self.admins.is_empty() {
            return None;
        }
        self.instance_key_expires = None;
        Some(
            self.instance_key
                .get_or_insert_with(|| hex::encode(rand::random::<[u8; 20]>()))
                .clone(),
        )
    }

    pub fn by_slug(&self, slug: &str) -> Option<&VServerEntry> {
        let slug = slug.trim().to_ascii_lowercase();
        self.vservers.iter().find(|v| v.slug == slug)
    }

    pub fn entry(&self, id: u32) -> Option<&VServerEntry> {
        self.vservers.iter().find(|v| v.id == id)
    }

    pub fn entry_mut(&mut self, id: u32) -> Option<&mut VServerEntry> {
        self.vservers.iter_mut().find(|v| v.id == id)
    }
}

pub fn vserver_dir(data_dir: &Path, id: u32) -> PathBuf {
    data_dir.join("vservers").join(id.to_string())
}

/// Quotas the instance admin may set; keeps every server within protocol caps.
pub fn valid_quota(q: &VServerQuota) -> bool {
    use voicechat_protocol::*;
    (1..=MAX_CONFIGURABLE_CLIENTS).contains(&q.max_clients)
        && (1..=MAX_CONFIGURABLE_CHANNELS).contains(&q.max_channels)
        && q.max_codec_quality <= MAX_CODEC_QUALITY
        && q.max_upload_bytes <= MAX_CONFIGURABLE_UPLOAD_BYTES
        && q.file_storage_bytes <= MAX_CONFIGURABLE_FILE_STORAGE
}
