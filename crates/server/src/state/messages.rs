//! Message ids, and deleting and editing chat messages.

use super::*;

/// Messages remembered for deleting and editing, also with the history off
/// and for private messages (which the server doesn't store).
const MAX_RECENT_MESSAGES: usize = 10_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Scope {
    Server,
    Channel(ChannelId),
    /// Between two identities.
    Private { from: String, to: String },
}

#[derive(Clone, Debug)]
pub(super) struct RecentMessage {
    pub id: MessageId,
    /// Author's uid.
    pub author: String,
    pub scope: Scope,
    /// File id of an attachment.
    pub attachment: Option<String>,
    /// Removed by a moderator.
    pub removed: bool,
}

impl State {
    /// Unique and increasing, also across restarts: derived from the clock
    /// (milliseconds × 1000), never below the last one handed out.
    pub(super) fn new_message_id(&mut self) -> MessageId {
        let now_ms = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        self.next_message_id = self.next_message_id.max(now_ms.saturating_mul(1000));
        let id = self.next_message_id;
        self.next_message_id += 1;
        id
    }

    /// Gives stored messages without an id (from older versions) one.
    pub(super) fn number_history(&mut self) {
        let max = self
            .history
            .server
            .iter()
            .chain(self.history.channels.values().flatten())
            .map(|e| e.id)
            .max()
            .unwrap_or(0);
        self.next_message_id = self.next_message_id.max(max + 1);
        let mut next = self.next_message_id;
        for e in self.history.server.iter_mut().chain(self.history.channels.values_mut().flatten()) {
            if e.id == 0 {
                e.id = next;
                next += 1;
                self.history_dirty = true;
            }
        }
        self.next_message_id = next;
    }

    pub(super) fn remember_message(&mut self, m: RecentMessage) {
        if self.recent.len() >= MAX_RECENT_MESSAGES {
            self.recent.pop_front();
        }
        self.recent.push_back(m);
    }

    /// Who wrote a message and where: from the recent messages, else from
    /// the stored history (messages from before a restart).
    fn find_message(&self, msg: MessageId) -> Option<RecentMessage> {
        if let Some(m) = self.recent.iter().rev().find(|m| m.id == msg) {
            return Some(m.clone());
        }
        let in_server = self.history.server.iter().find(|e| e.id == msg).map(|e| (Scope::Server, e));
        let found = in_server.or_else(|| {
            self.history
                .channels
                .iter()
                .find_map(|(c, q)| q.iter().find(|e| e.id == msg).map(|e| (Scope::Channel(*c), e)))
        });
        found.map(|(scope, e)| RecentMessage {
            id: msg,
            author: e.from_uid.clone(),
            scope,
            attachment: e.attachment.as_ref().map(|a| a.id.clone()),
            removed: e.removed_by.is_some(),
        })
    }

    /// Changes a stored message, keeping the history's size count right.
    fn update_history(&mut self, msg: MessageId, change: impl FnOnce(&mut HistoryEntry)) -> bool {
        let entry = self
            .history
            .server
            .iter_mut()
            .chain(self.history.channels.values_mut().flatten())
            .find(|e| e.id == msg);
        let Some(entry) = entry else { return false };
        let before = entry_size(entry);
        change(entry);
        self.history_bytes = self.history_bytes - before + entry_size(entry);
        self.history_dirty = true;
        true
    }

    fn remove_from_history(&mut self, msg: MessageId) {
        let queues = std::iter::once(&mut self.history.server).chain(self.history.channels.values_mut());
        for queue in queues {
            if let Some(pos) = queue.iter().position(|e| e.id == msg) {
                let old = queue.remove(pos).expect("position is valid");
                self.history_bytes -= entry_size(&old);
                self.history_dirty = true;
                break;
            }
        }
        self.history.channels.retain(|_, q| !q.is_empty());
    }

    /// Everyone who should hear about a change to a message. Removals go to
    /// everyone (they carry no text); edits only to who could read it.
    fn audience(&self, scope: &Scope, edit: bool) -> Vec<ClientId> {
        self.sessions
            .values()
            .filter(|s| match scope {
                Scope::Server => true,
                Scope::Channel(c) => !edit || s.info.channel == *c,
                Scope::Private { from, to } => s.info.uid == *from || s.info.uid == *to,
            })
            .map(|s| s.info.id)
            .collect()
    }

    /// The actor must outrank the author: by server group, plus the channel
    /// group in `channel`. Works for authors who are offline.
    fn require_rank_over_uid(&self, actor: ClientId, uid: &str, channel: Option<ChannelId>) -> Reply {
        let target_instance_admin = self.sessions.values().any(|s| s.info.uid == uid && s.instance_admin);
        match (self.is_instance_admin(actor), target_instance_admin) {
            (true, false) => return Ok(()),
            (_, true) => return deny(ErrorCode::PermissionDenied, "Die Nachricht ist von einem Instanz-Admin"),
            (false, false) => {}
        }
        let mine = channel.map_or(self.permissions(actor), |c| self.perms_in(actor, c));
        let mut theirs = self.server_perms_of_uid(uid);
        if let Some(c) = channel {
            if theirs != Permissions::ALL {
                theirs = theirs.union(self.channel_group_perms(self.channel_group_of(uid, c)));
            }
        }
        if theirs.is_subset_of(mine) && theirs != mine {
            Ok(())
        } else {
            deny(ErrorCode::PermissionDenied, "Die Nachricht ist von jemandem mit gleichem oder höherem Rang")
        }
    }

    pub(super) fn delete_message(&mut self, id: ClientId, msg: MessageId) -> Reply {
        self.rate(id, |s| &mut s.text)?;
        let Some(m) = self.find_message(msg) else {
            return deny(ErrorCode::NotFound, "Die Nachricht gibt es nicht mehr");
        };
        let me = &self.sessions[&id].info;
        let own = m.author == me.uid;
        let my_name = me.nickname.clone();
        if !own {
            let channel = match &m.scope {
                Scope::Private { .. } => {
                    return deny(ErrorCode::PermissionDenied, "Private Nachrichten anderer lassen sich nicht löschen")
                }
                Scope::Server => None,
                Scope::Channel(c) => Some(*c),
            };
            if m.removed {
                return deny(ErrorCode::InvalidRequest, "Die Nachricht ist schon entfernt");
            }
            let mine = channel.map_or(self.permissions(id), |c| self.perms_in(id, c));
            if !mine.contains(Permissions::DELETE_MESSAGES) {
                return deny(ErrorCode::PermissionDenied, "Dafür fehlen dir die Rechte");
            }
            self.require_rank_over_uid(id, &m.author, channel)?;
        }

        let removed_by = (!own).then_some(my_name);
        if own {
            self.remove_from_history(msg);
            self.recent.retain(|r| r.id != msg);
        } else {
            let by = removed_by.clone();
            self.update_history(msg, |e| {
                e.text.clear();
                e.attachment = None;
                e.removed_by = by;
            });
            if let Some(r) = self.recent.iter_mut().find(|r| r.id == msg) {
                r.removed = true;
                r.attachment = None;
            }
        }
        // The shared file goes too, freeing its space.
        if let Some(file) = &m.attachment {
            if let Some(path) = self.files.remove(file) {
                self.persister.remove_file(path);
                self.persister.save_chat_files(self.files.list());
            }
        }
        let note = ServerMsg::MessageRemoved { id: msg, removed_by };
        for r in self.audience(&m.scope, false) {
            self.send_to(r, note.clone());
        }
        Ok(())
    }

    pub(super) fn edit_message(&mut self, id: ClientId, msg: MessageId, text: String) -> Reply {
        self.require(id, Permissions::SEND_TEXT)?;
        self.rate(id, |s| &mut s.text)?;
        let text = text.trim().to_string();
        if text.is_empty() || text.chars().count() > MAX_TEXT_LEN {
            return deny(ErrorCode::InvalidRequest, "Nachricht leer oder zu lang");
        }
        let Some(m) = self.find_message(msg) else {
            return deny(ErrorCode::NotFound, "Die Nachricht gibt es nicht mehr");
        };
        if m.author != self.sessions[&id].info.uid {
            return deny(ErrorCode::PermissionDenied, "Nur eigene Nachrichten lassen sich bearbeiten");
        }
        if m.removed {
            return deny(ErrorCode::InvalidRequest, "Die Nachricht wurde entfernt");
        }
        // Editing is writing: not where they may no longer write.
        if let Scope::Channel(c) = m.scope {
            self.may_write_in(id, c)?;
        }
        if m.attachment.is_some() {
            return deny(ErrorCode::InvalidRequest, "Nachrichten mit Dateien lassen sich nicht bearbeiten");
        }
        let new_text = text.clone();
        self.update_history(msg, |e| {
            e.text = new_text;
            e.edited = true;
        });
        let note = ServerMsg::MessageEdited { id: msg, text };
        for r in self.audience(&m.scope, true) {
            self.send_to(r, note.clone());
        }
        Ok(())
    }
}
