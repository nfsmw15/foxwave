//! Server data that survives restarts, stored as JSON in the data directory.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use anyhow::Context;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use voicechat_protocol::{ChannelId, ChannelInfo, GroupId, GroupInfo, Permissions};

pub const GROUP_ADMIN: GroupId = 1;
pub const GROUP_MODERATOR: GroupId = 2;
pub const GROUP_NORMAL: GroupId = 3;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PasswordHash {
    salt: String,
    hash: String,
}

impl PasswordHash {
    pub fn new(password: &str) -> Self {
        let salt = hex::encode(rand::random::<[u8; 16]>());
        let hash = Self::digest(&salt, password);
        Self { salt, hash }
    }

    pub fn verify(&self, password: &str) -> bool {
        Self::digest(&self.salt, password) == self.hash
    }

    fn digest(salt: &str, password: &str) -> String {
        hex::encode(Sha256::digest(format!("{salt}:{password}")))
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
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoredUser {
    pub group: GroupId,
    pub last_nickname: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PrivilegeKey {
    pub key: String,
    pub group: GroupId,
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
            .union(Permissions::JOIN_WITHOUT_PASSWORD);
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
        };
        Self {
            channels: BTreeMap::from([(1, lobby)]),
            groups,
            users: HashMap::new(),
            privilege_keys: Vec::new(),
            default_channel: 1,
            default_group: GROUP_NORMAL,
            next_channel_id: 2,
        }
    }

    pub fn load_or_create(path: &Path) -> anyhow::Result<Self> {
        if path.exists() {
            let text = std::fs::read_to_string(path)
                .with_context(|| format!("reading {}", path.display()))?;
            return serde_json::from_str(&text)
                .with_context(|| format!("parsing {}", path.display()));
        }
        let fresh = Self::fresh();
        fresh.save(path)?;
        Ok(fresh)
    }

    /// Writes atomically via a temp file so a crash never leaves a half-written file.
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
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
        });
        Some(key)
    }
}
