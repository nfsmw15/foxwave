//! Channel groups (TeamSpeak style): rights that apply in one channel and
//! its subchannels, on top of the server group.

use super::*;
use crate::persist::ChannelMembership;

/// Channel group assignments kept per channel and in total.
const MAX_MEMBERS_PER_CHANNEL: usize = 500;
const MAX_MEMBERS_TOTAL: usize = 20_000;

impl State {
    /// Channel group of `uid` in `channel`: assigned there, else on the
    /// nearest parent, else the default group.
    pub(super) fn channel_group_of(&self, uid: &str, channel: ChannelId) -> GroupId {
        let mut current = Some(channel);
        // Bounded, so a corrupted parent cycle can't loop forever.
        for _ in 0..=self.db.channels.len() {
            let Some(c) = current else { break };
            if let Some(m) = self.db.channel_members.get(&c).and_then(|m| m.get(uid)) {
                if self.db.channel_groups.contains_key(&m.group) {
                    return m.group;
                }
            }
            current = self.db.channels.get(&c).and_then(|ch| ch.parent);
        }
        self.db.default_channel_group
    }

    pub(super) fn channel_group_perms(&self, group: GroupId) -> Permissions {
        self.db
            .channel_groups
            .get(&group)
            .map_or(Permissions::NONE, |g| Permissions(g.permissions.0 & Permissions::CHANNEL_SCOPED.0))
    }

    /// Server rights plus what the channel group grants in `channel`.
    pub(super) fn perms_in(&self, id: ClientId, channel: ChannelId) -> Permissions {
        let server = self.permissions(id);
        if server == Permissions::ALL {
            return server;
        }
        let Some(s) = self.sessions.get(&id) else {
            return Permissions::NONE;
        };
        server.union(self.channel_group_perms(self.channel_group_of(&s.info.uid, channel)))
    }

    pub(super) fn require_in(&self, id: ClientId, channel: ChannelId, perm: Permissions) -> Reply {
        if self.perms_in(id, channel).contains(perm) {
            Ok(())
        } else {
            deny(ErrorCode::PermissionDenied, "Dafür fehlen dir die Rechte")
        }
    }

    /// Like `require_rank`, but with the rights both have in `channel`.
    pub(super) fn require_rank_in(&self, actor: ClientId, target: ClientId, channel: ChannelId) -> Reply {
        match (self.is_instance_admin(actor), self.is_instance_admin(target)) {
            (true, false) => return Ok(()),
            (_, true) => return deny(ErrorCode::PermissionDenied, "Ziel ist Instanz-Admin"),
            (false, false) => {}
        }
        let (a, t) = (self.perms_in(actor, channel), self.perms_in(target, channel));
        if t.is_subset_of(a) && t != a {
            Ok(())
        } else {
            deny(ErrorCode::PermissionDenied, "Ziel hat denselben oder einen höheren Rang")
        }
    }

    /// Talk power from the channel group in the client's current channel.
    pub(super) fn channel_talk_power(&self, id: ClientId) -> u32 {
        let Some(s) = self.sessions.get(&id) else {
            return 0;
        };
        let group = self.channel_group_of(&s.info.uid, s.info.channel);
        self.db.channel_groups.get(&group).map_or(0, |g| g.talk_power)
    }

    /// Direct assignments of `uid`, for that client to work out its rights.
    pub(super) fn my_channel_groups(&self, uid: &str) -> Vec<(ChannelId, GroupId)> {
        let mut list: Vec<(ChannelId, GroupId)> = self
            .db
            .channel_members
            .iter()
            .filter_map(|(c, m)| m.get(uid).map(|m| (*c, m.group)))
            .collect();
        list.sort_unstable();
        list
    }

    /// After assignments changed: correct `channel_group` of the identity's
    /// sessions and tell them their assignments.
    pub(super) fn refresh_channel_groups_of(&mut self, uid: &str) {
        let ids: Vec<(ClientId, ChannelId)> = self
            .sessions
            .values()
            .filter(|s| s.info.uid == uid)
            .map(|s| (s.info.id, s.info.channel))
            .collect();
        let mine = self.my_channel_groups(uid);
        for (id, channel) in ids {
            let group = self.channel_group_of(uid, channel);
            if self.sessions.get(&id).is_some_and(|s| s.info.channel_group != group) {
                self.update_client(id, |c| c.channel_group = group);
            }
            self.send_to(id, ServerMsg::MyChannelGroups(mine.clone()));
        }
    }

    pub(super) fn refresh_all_channel_groups(&mut self) {
        let mut uids: Vec<String> = self.sessions.values().map(|s| s.info.uid.clone()).collect();
        uids.sort();
        uids.dedup();
        for uid in uids {
            self.refresh_channel_groups_of(&uid);
        }
    }

    /// Records the creator of a channel as its channel admin.
    pub(super) fn make_channel_admin(&mut self, id: ClientId, channel: ChannelId) {
        let Some(info) = self.sessions.get(&id).map(|s| s.info.clone()) else {
            return;
        };
        let group = self.db.channel_admin_group;
        if !self.db.channel_groups.contains_key(&group) || self.total_members() >= MAX_MEMBERS_TOTAL {
            return;
        }
        self.db.channel_members.entry(channel).or_default().insert(
            info.uid.clone(),
            ChannelMembership {
                group,
                nickname: info.nickname,
            },
        );
        self.refresh_channel_groups_of(&info.uid);
    }

    fn total_members(&self) -> usize {
        self.db.channel_members.values().map(HashMap::len).sum()
    }

    /// Server rights of an identity, online or not.
    pub(super) fn server_perms_of_uid(&self, uid: &str) -> Permissions {
        if let Some(s) = self.sessions.values().find(|s| s.info.uid == uid) {
            return self.permissions(s.info.id);
        }
        let group = self.db.users.get(uid).map_or(self.db.default_group, |u| u.group);
        self.db.group_permissions(group)
    }

    pub(super) fn set_channel_group(&mut self, id: ClientId, channel: ChannelId, uid: &str, group: GroupId) -> Reply {
        self.rate(id, |s| &mut s.channel_ops)?;
        if !self.db.channels.contains_key(&channel) {
            return deny(ErrorCode::NotFound, "Kanal existiert nicht");
        }
        if !self.db.channel_groups.contains_key(&group) {
            return deny(ErrorCode::NotFound, "Kanalgruppe existiert nicht");
        }
        if uid.len() != 64 || !uid.bytes().all(|b| b.is_ascii_hexdigit()) {
            return deny(ErrorCode::InvalidRequest, "Ungültige Identität");
        }
        self.require_in(id, channel, Permissions::ASSIGN_CHANNEL_GROUPS)?;
        let mine = self.perms_in(id, channel);
        let full = mine == Permissions::ALL;
        // Only groups within one's own rights here, and only for people who
        // don't outrank one (by their channel group or their server group).
        let current = self.channel_group_of(uid, channel);
        let target_online_admin = self.sessions.values().any(|s| s.info.uid == uid && s.instance_admin);
        let allowed = full
            || (self.channel_group_perms(group).is_subset_of(mine)
                && self.channel_group_perms(current).is_subset_of(mine)
                && self.server_perms_of_uid(uid).is_subset_of(mine)
                && !target_online_admin);
        if !allowed && !self.is_instance_admin(id) {
            return deny(ErrorCode::PermissionDenied, "Dafür reicht dein Rang in diesem Kanal nicht");
        }
        let nickname = self
            .sessions
            .values()
            .find(|s| s.info.uid == uid)
            .map(|s| s.info.nickname.clone())
            .or_else(|| self.db.users.get(uid).map(|u| u.last_nickname.clone()))
            .or_else(|| {
                self.db
                    .channel_members
                    .values()
                    .find_map(|m| m.get(uid).map(|m| m.nickname.clone()))
            })
            .unwrap_or_default();
        if group == self.db.default_channel_group {
            if let Some(m) = self.db.channel_members.get_mut(&channel) {
                m.remove(uid);
                if m.is_empty() {
                    self.db.channel_members.remove(&channel);
                }
            }
        } else {
            let here = self.db.channel_members.get(&channel).map_or(0, HashMap::len);
            let new = !self.db.channel_members.get(&channel).is_some_and(|m| m.contains_key(uid));
            if new && (here >= MAX_MEMBERS_PER_CHANNEL || self.total_members() >= MAX_MEMBERS_TOTAL) {
                return deny(ErrorCode::LimitReached, "Zu viele Kanalgruppen-Zuweisungen");
            }
            self.db
                .channel_members
                .entry(channel)
                .or_default()
                .insert(uid.to_string(), ChannelMembership { group, nickname });
        }
        self.save();
        self.refresh_channel_groups_of(uid);
        self.send_channel_members(id, channel)
    }

    /// Assignments made directly on a channel, for its admins.
    pub(super) fn send_channel_members(&mut self, id: ClientId, channel: ChannelId) -> Reply {
        let p = self.perms_in(id, channel);
        if !p.contains(Permissions::ASSIGN_CHANNEL_GROUPS) && !p.contains(Permissions::EDIT_CHANNEL) {
            return deny(ErrorCode::PermissionDenied, "Dafür fehlen dir die Rechte");
        }
        let mut members: Vec<ChannelGroupMember> = self
            .db
            .channel_members
            .get(&channel)
            .map(|m| {
                m.iter()
                    .map(|(uid, m)| {
                        let online = self.sessions.values().find(|s| &s.info.uid == uid);
                        ChannelGroupMember {
                            uid: uid.clone(),
                            nickname: online.map_or_else(|| m.nickname.clone(), |s| s.info.nickname.clone()),
                            online: online.is_some(),
                            group: m.group,
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        members.sort_by(|a, b| a.nickname.to_lowercase().cmp(&b.nickname.to_lowercase()));
        self.send_to(id, ServerMsg::ChannelGroupMembers { channel, members });
        Ok(())
    }

    /// Sends someone back to the default channel; they stay on the server.
    pub(super) fn kick_from_channel(&mut self, id: ClientId, client: ClientId, reason: String) -> Reply {
        self.rate(id, |s| &mut s.channel_ops)?;
        let Some(channel) = self.sessions.get(&client).map(|s| s.info.channel) else {
            return deny(ErrorCode::NotFound, "Client existiert nicht");
        };
        if channel == self.db.default_channel {
            return deny(ErrorCode::InvalidRequest, "Ist schon im Standardkanal");
        }
        self.require_in(id, channel, Permissions::KICK_CLIENTS)?;
        if client != id {
            self.require_rank_in(id, client, channel)?;
        }
        let target = self.db.default_channel;
        self.move_client(client, target)?;
        let by = self.sessions[&id].info.nickname.clone();
        let reason = sanitize_reason(&reason);
        self.send_to(client, ServerMsg::KickedFromChannel { by, reason });
        Ok(())
    }

    fn channel_group_name_taken(&self, name: &str, except: Option<GroupId>) -> bool {
        self.db
            .channel_groups
            .values()
            .any(|g| Some(g.id) != except && name_key(&g.name) == name_key(name))
    }

    /// Managers may only hand out channel rights they have themselves.
    fn check_channel_group_perms(&self, id: ClientId, perms: Permissions) -> Reply {
        let mine = self.permissions(id);
        if mine == Permissions::ALL || perms.is_subset_of(mine) {
            Ok(())
        } else {
            deny(ErrorCode::PermissionDenied, "Die Kanalgruppe hätte Rechte, die du nicht hast")
        }
    }

    pub(super) fn create_channel_group(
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
        if self.channel_group_name_taken(&name, None) {
            return deny(ErrorCode::NameInUse, "Kanalgruppe existiert bereits");
        }
        if self.db.channel_groups.len() >= MAX_GROUPS {
            return deny(ErrorCode::LimitReached, "Maximale Anzahl an Kanalgruppen erreicht");
        }
        let permissions = Permissions(permissions.0 & Permissions::CHANNEL_SCOPED.0);
        self.check_channel_group_perms(id, permissions)?;
        self.check_talk_power(id, talk_power)?;
        if !self.valid_icon(&icon) {
            return deny(ErrorCode::InvalidRequest, "Unbekanntes Icon");
        }
        let group = GroupInfo {
            id: self.db.channel_groups.keys().max().copied().unwrap_or(0) + 1,
            name,
            permissions,
            talk_power,
            icon,
        };
        self.db.channel_groups.insert(group.id, group.clone());
        self.save();
        self.broadcast(&ServerMsg::ChannelGroupCreated(group));
        Ok(())
    }

    pub(super) fn edit_channel_group(
        &mut self,
        id: ClientId,
        group: GroupId,
        name: Option<String>,
        permissions: Option<Permissions>,
        talk_power: Option<u32>,
        icon: Option<Icon>,
    ) -> Reply {
        self.require(id, Permissions::MANAGE_GROUPS)?;
        self.rate(id, |s| &mut s.channel_ops)?;
        let Some(current) = self.db.channel_groups.get(&group).map(|g| g.permissions) else {
            return deny(ErrorCode::NotFound, "Kanalgruppe existiert nicht");
        };
        self.check_channel_group_perms(id, current)?;
        let name = match name {
            Some(n) => {
                let Some(n) = clean_name(&n, MAX_GROUP_NAME_LEN) else {
                    return deny(ErrorCode::InvalidRequest, "Ungültiger Gruppenname");
                };
                if self.channel_group_name_taken(&n, Some(group)) {
                    return deny(ErrorCode::NameInUse, "Kanalgruppe existiert bereits");
                }
                Some(n)
            }
            None => None,
        };
        let permissions = permissions.map(|p| Permissions(p.0 & Permissions::CHANNEL_SCOPED.0));
        if let Some(p) = permissions {
            self.check_channel_group_perms(id, p)?;
        }
        if let Some(p) = talk_power {
            self.check_talk_power(id, p)?;
        }
        if icon.as_ref().is_some_and(|i| !self.valid_icon(i)) {
            return deny(ErrorCode::InvalidRequest, "Unbekanntes Icon");
        }
        let g = self.db.channel_groups.get_mut(&group).expect("checked above");
        if let Some(n) = name {
            g.name = n;
        }
        if let Some(p) = permissions {
            g.permissions = p;
        }
        if let Some(p) = talk_power {
            g.talk_power = p;
        }
        if let Some(i) = icon {
            g.icon = i;
        }
        let info = g.clone();
        self.save();
        self.broadcast(&ServerMsg::ChannelGroupUpdated(info));
        Ok(())
    }

    pub(super) fn delete_channel_group(&mut self, id: ClientId, group: GroupId) -> Reply {
        self.require(id, Permissions::MANAGE_GROUPS)?;
        self.rate(id, |s| &mut s.channel_ops)?;
        let Some(current) = self.db.channel_groups.get(&group).map(|g| g.permissions) else {
            return deny(ErrorCode::NotFound, "Kanalgruppe existiert nicht");
        };
        self.check_channel_group_perms(id, current)?;
        if group == self.db.default_channel_group || group == self.db.channel_admin_group {
            return deny(ErrorCode::InvalidRequest, "Diese Kanalgruppe kann nicht gelöscht werden");
        }
        self.db.channel_groups.remove(&group);
        for members in self.db.channel_members.values_mut() {
            members.retain(|_, m| m.group != group);
        }
        self.db.channel_members.retain(|_, m| !m.is_empty());
        self.save();
        self.broadcast(&ServerMsg::ChannelGroupDeleted { id: group });
        self.refresh_all_channel_groups();
        Ok(())
    }
}
