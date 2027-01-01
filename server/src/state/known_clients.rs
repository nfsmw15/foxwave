//! The client database: everyone who has been on this virtual server, with
//! first and last visit, number of visits and last address.

use super::*;

/// Identities remembered at most; beyond this the longest unseen go.
const MAX_KNOWN_CLIENTS: usize = 50_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct KnownClientRecord {
    pub nickname: String,
    pub first_seen: u64,
    pub last_seen: u64,
    pub connections: u32,
    pub last_ip: String,
}

/// Written to the database in the background, like the chat history.
#[derive(Default)]
pub struct KnownClients {
    pub map: HashMap<String, KnownClientRecord>,
    pub dirty: bool,
    /// How long the last address is kept, in seconds (see `Config::keep_ip_days`).
    pub keep_ip_secs: Option<u64>,
}

impl KnownClients {
    /// Reads a `clients.json` written by versions before the database.
    pub fn load_json(path: &std::path::Path) -> HashMap<String, KnownClientRecord> {
        std::fs::read(path)
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default()
    }

    pub fn new(map: HashMap<String, KnownClientRecord>, keep_ip_days: Option<u32>) -> Self {
        let mut me = Self {
            map,
            dirty: false,
            keep_ip_secs: keep_ip_days.map(|d| u64::from(d) * 24 * 3600),
        };
        me.forget_old_ips(&std::collections::HashSet::new());
        me
    }

    /// Drops addresses older than allowed (people online keep theirs).
    fn forget_old_ips(&mut self, online: &std::collections::HashSet<String>) {
        let Some(keep) = self.keep_ip_secs else { return };
        let cutoff = unix_now().saturating_sub(keep);
        for (uid, r) in &mut self.map {
            if !r.last_ip.is_empty() && (keep == 0 || r.last_seen < cutoff) && !online.contains(uid) {
                r.last_ip.clear();
                self.dirty = true;
            }
        }
    }
}

impl State {
    pub fn set_known_clients(&mut self, known: KnownClients) {
        self.known = known;
    }

    /// Records a connect (or, with `connect: false`, the last moment seen).
    pub(super) fn record_visit(&mut self, uid: &str, nickname: &str, ip: IpAddr, connect: bool) {
        let now = unix_now();
        if !self.known.map.contains_key(uid) && self.known.map.len() >= MAX_KNOWN_CLIENTS {
            if let Some(oldest) = self.known.map.iter().min_by_key(|(_, r)| r.last_seen).map(|(k, _)| k.clone()) {
                self.known.map.remove(&oldest);
            }
        }
        let record = self.known.map.entry(uid.to_string()).or_insert_with(|| KnownClientRecord {
            nickname: String::new(),
            first_seen: now,
            last_seen: now,
            connections: 0,
            last_ip: String::new(),
        });
        record.nickname = nickname.to_string();
        record.last_seen = now;
        if connect {
            record.connections = record.connections.saturating_add(1);
            if self.known.keep_ip_secs != Some(0) {
                record.last_ip = ip.to_canonical().to_string();
            }
        }
        self.known.dirty = true;
    }

    /// The database to write, if it changed since the last call.
    pub fn take_known_clients_snapshot(&mut self) -> Option<HashMap<String, KnownClientRecord>> {
        let online = self.sessions.values().map(|s| s.info.uid.clone()).collect();
        self.known.forget_old_ips(&online);
        if !self.known.dirty {
            return None;
        }
        self.known.dirty = false;
        Some(self.known.map.clone())
    }

    pub(super) fn send_known_clients(&mut self, id: ClientId, query: &str, offset: u32) -> Reply {
        let perms = self.permissions(id);
        if !perms.contains(Permissions::ASSIGN_GROUPS) && !perms.contains(Permissions::BAN_CLIENTS) {
            return deny(ErrorCode::PermissionDenied, "Dafür fehlen dir die Rechte");
        }
        self.rate(id, |s| &mut s.icon_fetches)?;
        let show_ip = perms.contains(Permissions::BAN_CLIENTS);
        let query: String = query.trim().to_lowercase().chars().take(64).collect();
        let online: std::collections::HashSet<&str> = self.sessions.values().map(|s| s.info.uid.as_str()).collect();
        let mut matches: Vec<(&String, &KnownClientRecord)> = self
            .known
            .map
            .iter()
            .filter(|(uid, r)| query.is_empty() || r.nickname.to_lowercase().contains(&query) || uid.contains(&query))
            .collect();
        // Online first, then most recently seen.
        matches.sort_by(|a, b| {
            let (oa, ob) = (online.contains(a.0.as_str()), online.contains(b.0.as_str()));
            ob.cmp(&oa).then(b.1.last_seen.cmp(&a.1.last_seen))
        });
        let total = matches.len() as u32;
        let entries = matches
            .into_iter()
            .skip(offset as usize)
            .take(KNOWN_CLIENTS_PAGE)
            .map(|(uid, r)| KnownClient {
                uid: uid.clone(),
                nickname: r.nickname.clone(),
                first_seen: r.first_seen,
                last_seen: r.last_seen,
                connections: r.connections,
                last_ip: show_ip.then(|| r.last_ip.clone()),
                group: self.db.users.get(uid).map_or(self.db.default_group, |u| u.group),
                online: online.contains(uid.as_str()),
            })
            .collect();
        self.send_to(id, ServerMsg::KnownClients { total, offset, entries });
        Ok(())
    }
}
