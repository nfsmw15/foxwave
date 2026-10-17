//! In-memory server state and the handling of control messages.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use tokio::sync::mpsc;
use voicechat_protocol::*;

use crate::persist::{PasswordHash, Persisted, StoredChannel, StoredUser};

pub struct Session {
    pub info: ClientInfo,
    pub conn: quinn::Connection,
    pub tx: mpsc::UnboundedSender<ServerMsg>,
    /// Voice goes back to the sender only (microphone test).
    pub echo_test: bool,
}

pub struct State {
    pub db: Persisted,
    db_path: PathBuf,
    pub sessions: HashMap<ClientId, Session>,
    next_id: ClientId,
    server_name: String,
    welcome_message: String,
}

type Reply = Result<(), (ErrorCode, String)>;

fn deny(code: ErrorCode, message: impl Into<String>) -> Reply {
    Err((code, message.into()))
}

fn clean_name(name: &str, max: usize) -> Option<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > max || name.chars().any(char::is_control) {
        return None;
    }
    Some(name.to_string())
}

impl State {
    pub fn new(db: Persisted, db_path: PathBuf, server_name: String, welcome_message: String) -> Self {
        Self {
            db,
            db_path,
            sessions: HashMap::new(),
            next_id: 1,
            server_name,
            welcome_message,
        }
    }

    fn save(&self) {
        if let Err(e) = self.db.save(&self.db_path) {
            tracing::error!("saving server data failed: {e:#}");
        }
    }

    fn broadcast(&self, msg: &ServerMsg) {
        for s in self.sessions.values() {
            let _ = s.tx.send(msg.clone());
        }
    }

    fn send_to(&self, id: ClientId, msg: ServerMsg) {
        if let Some(s) = self.sessions.get(&id) {
            let _ = s.tx.send(msg);
        }
    }

    pub fn permissions(&self, id: ClientId) -> Permissions {
        self.sessions
            .get(&id)
            .map(|s| self.db.group_permissions(s.info.group))
            .unwrap_or(Permissions::NONE)
    }

    fn require(&self, id: ClientId, perm: Permissions) -> Reply {
        if self.permissions(id).contains(perm) {
            Ok(())
        } else {
            deny(ErrorCode::PermissionDenied, "Dafür fehlen dir die Rechte")
        }
    }

    /// The actor may only act on targets that don't outrank them.
    fn require_rank(&self, actor: ClientId, target: ClientId) -> Reply {
        if self.permissions(target).is_subset_of(self.permissions(actor)) {
            Ok(())
        } else {
            deny(ErrorCode::PermissionDenied, "Ziel hat einen höheren Rang")
        }
    }

    fn unique_nickname(&self, wanted: &str) -> String {
        let taken = |n: &str| self.sessions.values().any(|s| s.info.nickname == n);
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
        conn: quinn::Connection,
        tx: mpsc::UnboundedSender<ServerMsg>,
    ) -> Result<(ClientId, Welcome), (ErrorCode, String)> {
        let Some(nickname) = clean_name(nickname, MAX_NICKNAME_LEN) else {
            return Err((ErrorCode::InvalidRequest, "Ungültiger Nickname".into()));
        };
        let nickname = self.unique_nickname(&nickname);
        let default_group = self.db.default_group;
        let user = self.db.users.entry(uid.clone()).or_insert(StoredUser {
            group: default_group,
            last_nickname: nickname.clone(),
        });
        user.last_nickname = nickname.clone();
        let group = user.group;
        self.save();

        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let info = ClientInfo {
            id,
            uid,
            nickname,
            channel: self.db.default_channel,
            group,
            muted: false,
            deafened: false,
        };
        self.broadcast(&ServerMsg::ClientJoined(info.clone()));
        self.sessions.insert(
            id,
            Session {
                info,
                conn,
                tx,
                echo_test: false,
            },
        );

        let welcome = Welcome {
            your_id: id,
            server_name: self.server_name.clone(),
            welcome_message: self.welcome_message.clone(),
            default_channel: self.db.default_channel,
            channels: self.db.channels.values().map(StoredChannel::info).collect(),
            clients: self.sessions.values().map(|s| s.info.clone()).collect(),
            groups: self.db.groups.values().cloned().collect(),
        };
        Ok((id, welcome))
    }

    /// Removes a session. Safe to call twice (kick, then connection teardown).
    pub fn unregister(&mut self, id: ClientId, reason: LeaveReason) {
        if self.sessions.remove(&id).is_some() {
            self.broadcast(&ServerMsg::ClientLeft { id, reason });
        }
    }

    pub fn handle(&mut self, id: ClientId, msg: ClientMsg) {
        if let Err((code, message)) = self.dispatch(id, msg) {
            self.send_to(id, ServerMsg::Error { code, message });
        }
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
            ClientMsg::JoinChannel { channel, password } => self.join(id, channel, password),
            ClientMsg::SendText { target, text } => self.send_text(id, target, text),
            ClientMsg::CreateChannel {
                parent,
                name,
                topic,
                password,
            } => self.create_channel(id, parent, name, topic, password),
            ClientMsg::EditChannel {
                channel,
                name,
                topic,
                password,
            } => self.edit_channel(id, channel, name, topic, password),
            ClientMsg::DeleteChannel { channel } => self.delete_channel(id, channel),
            ClientMsg::MoveClient { client, channel } => {
                self.require(id, Permissions::MOVE_CLIENTS)?;
                self.require_rank(id, client)?;
                self.move_client(client, channel)
            }
            ClientMsg::KickClient { client, reason } => self.kick(id, client, reason),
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

    fn join(&mut self, id: ClientId, channel: ChannelId, password: Option<String>) -> Reply {
        let Some(ch) = self.db.channels.get(&channel) else {
            return deny(ErrorCode::NotFound, "Kanal existiert nicht");
        };
        if let Some(hash) = &ch.password {
            let bypass = self.permissions(id).contains(Permissions::JOIN_WITHOUT_PASSWORD);
            let ok = password.as_deref().is_some_and(|p| hash.verify(p));
            if !bypass && !ok {
                return deny(ErrorCode::WrongPassword, "Falsches Kanal-Passwort");
            }
        }
        self.move_client(id, channel)
    }

    fn move_client(&mut self, client: ClientId, channel: ChannelId) -> Reply {
        if !self.db.channels.contains_key(&channel) {
            return deny(ErrorCode::NotFound, "Kanal existiert nicht");
        }
        if !self.sessions.contains_key(&client) {
            return deny(ErrorCode::NotFound, "Client existiert nicht");
        }
        self.update_client(client, |c| c.channel = channel);
        Ok(())
    }

    fn send_text(&mut self, id: ClientId, target: TextTarget, text: String) -> Reply {
        self.require(id, Permissions::SEND_TEXT)?;
        let text = text.trim().to_string();
        if text.is_empty() || text.chars().count() > MAX_TEXT_LEN {
            return deny(ErrorCode::InvalidRequest, "Nachricht leer oder zu lang");
        }
        let sender = &self.sessions[&id].info;
        let msg = ServerMsg::Text {
            from: id,
            from_name: sender.nickname.clone(),
            target,
            text,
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
        for r in recipients {
            self.send_to(r, msg.clone());
        }
        Ok(())
    }

    fn sibling_name_taken(&self, parent: Option<ChannelId>, name: &str, except: Option<ChannelId>) -> bool {
        self.db
            .channels
            .values()
            .any(|c| c.parent == parent && Some(c.id) != except && c.name.eq_ignore_ascii_case(name))
    }

    fn create_channel(
        &mut self,
        id: ClientId,
        parent: Option<ChannelId>,
        name: String,
        topic: String,
        password: Option<String>,
    ) -> Reply {
        self.require(id, Permissions::CREATE_CHANNEL)?;
        if let Some(p) = parent {
            if !self.db.channels.contains_key(&p) {
                return deny(ErrorCode::NotFound, "Oberkanal existiert nicht");
            }
        }
        let Some(name) = clean_name(&name, MAX_CHANNEL_NAME_LEN) else {
            return deny(ErrorCode::InvalidRequest, "Ungültiger Kanalname");
        };
        if topic.chars().count() > MAX_TOPIC_LEN {
            return deny(ErrorCode::InvalidRequest, "Thema zu lang");
        }
        if self.sibling_name_taken(parent, &name, None) {
            return deny(ErrorCode::NameInUse, "Kanalname existiert bereits");
        }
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
            password: password.filter(|p| !p.is_empty()).map(|p| PasswordHash::new(&p)),
            order,
        };
        self.db.next_channel_id += 1;
        let info = channel.info();
        self.db.channels.insert(channel.id, channel);
        self.save();
        self.broadcast(&ServerMsg::ChannelCreated(info));
        Ok(())
    }

    fn edit_channel(
        &mut self,
        id: ClientId,
        channel: ChannelId,
        name: Option<String>,
        topic: Option<String>,
        password: Option<Option<String>>,
    ) -> Reply {
        self.require(id, Permissions::EDIT_CHANNEL)?;
        let Some(parent) = self.db.channels.get(&channel).map(|c| c.parent) else {
            return deny(ErrorCode::NotFound, "Kanal existiert nicht");
        };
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
        if topic.as_ref().is_some_and(|t| t.chars().count() > MAX_TOPIC_LEN) {
            return deny(ErrorCode::InvalidRequest, "Thema zu lang");
        }
        let ch = self.db.channels.get_mut(&channel).expect("checked above");
        if let Some(n) = name {
            ch.name = n;
        }
        if let Some(t) = topic {
            ch.topic = t;
        }
        if let Some(p) = password {
            ch.password = p.filter(|p| !p.is_empty()).map(|p| PasswordHash::new(&p));
        }
        let info = ch.info();
        self.save();
        self.broadcast(&ServerMsg::ChannelUpdated(info));
        Ok(())
    }

    fn delete_channel(&mut self, id: ClientId, channel: ChannelId) -> Reply {
        self.require(id, Permissions::DELETE_CHANNEL)?;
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
        self.db.channels.remove(&channel);
        self.save();
        self.broadcast(&ServerMsg::ChannelDeleted { id: channel });
        Ok(())
    }

    fn kick(&mut self, id: ClientId, client: ClientId, reason: String) -> Reply {
        self.require(id, Permissions::KICK_CLIENTS)?;
        if client == id {
            return deny(ErrorCode::InvalidRequest, "Du kannst dich nicht selbst kicken");
        }
        self.require_rank(id, client)?;
        let Some(session) = self.sessions.get(&client) else {
            return deny(ErrorCode::NotFound, "Client existiert nicht");
        };
        let _ = session.tx.send(ServerMsg::Kicked { reason });
        // Give the writer a moment to deliver the Kicked message before closing.
        let conn = session.conn.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(500)).await;
            conn.close(1u32.into(), b"kicked");
        });
        self.unregister(client, LeaveReason::Kicked);
        Ok(())
    }

    fn set_group(&mut self, id: ClientId, client: ClientId, group: GroupId) -> Reply {
        self.require(id, Permissions::ASSIGN_GROUPS)?;
        if client == id {
            return deny(ErrorCode::InvalidRequest, "Eigene Gruppe kann nicht geändert werden");
        }
        let Some(target_perms) = self.db.groups.get(&group).map(|g| g.permissions) else {
            return deny(ErrorCode::NotFound, "Gruppe existiert nicht");
        };
        if !target_perms.is_subset_of(self.permissions(id)) {
            return deny(ErrorCode::PermissionDenied, "Gruppe ist höher als deine eigene");
        }
        self.require_rank(id, client)?;
        self.assign_group(client, group)
    }

    fn assign_group(&mut self, client: ClientId, group: GroupId) -> Reply {
        let Some(uid) = self.sessions.get(&client).map(|s| s.info.uid.clone()) else {
            return deny(ErrorCode::NotFound, "Client existiert nicht");
        };
        if let Some(user) = self.db.users.get_mut(&uid) {
            user.group = group;
        }
        self.save();
        self.update_client(client, |c| c.group = group);
        Ok(())
    }

    fn use_privilege_key(&mut self, id: ClientId, key: &str) -> Reply {
        let Some(pos) = self.db.privilege_keys.iter().position(|k| k.key == key.trim()) else {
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
        if me.muted || !self.permissions(id).contains(Permissions::TALK) {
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
