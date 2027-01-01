//! File storage in channels: listing, folders, renaming, deleting, and the
//! checks for uploads and downloads (the transfer itself runs outside the lock).

use super::*;
use crate::channel_files::{ChannelFileEntry, Reservation};

/// One user's files, and all files in channels that aren't permanent, may
/// each take up one part in this many of a server's space.
const FILE_SHARE: u64 = 4;

impl State {
    /// Allowed by the operator, the instance (a quota) and the server admin.
    pub(super) fn channel_files_enabled(&self) -> bool {
        self.files_config.enabled && self.quota.channel_files_bytes > 0 && self.settings().channel_files
    }

    /// Largest file that may be uploaded now (by quota and configuration).
    fn max_channel_file(&self) -> u64 {
        let mut max = self.quota.max_channel_file_bytes;
        if let Some(m) = self.files_config.max_file_bytes {
            max = max.min(m);
        }
        max
    }

    fn file_capacity(&self) -> u64 {
        self.quota.channel_files_bytes
    }

    /// Right `perm` in the channel, and the channel itself open to them:
    /// its files are as private as the channel (join list, password).
    fn require_files(&self, id: ClientId, channel: ChannelId, perm: Permissions) -> Reply {
        if !self.channel_files_enabled() {
            return deny(ErrorCode::PermissionDenied, "Auf diesem Server gibt es keine Dateiablage");
        }
        let Some(ch) = self.db.channels.get(&channel) else {
            return deny(ErrorCode::NotFound, "Kanal existiert nicht");
        };
        self.require_in(id, channel, perm)?;
        if self.unrestricted(id) {
            return Ok(());
        }
        if !ChannelAccess::allows(&ch.access.join, self.group_of(id)) {
            return deny(ErrorCode::PermissionDenied, "Deine Gruppe darf diesen Kanal nicht betreten");
        }
        let inside = self.sessions.get(&id).is_some_and(|s| s.info.channel == channel);
        if ch.password.is_some() && !inside && !self.perms_in(id, channel).contains(Permissions::JOIN_WITHOUT_PASSWORD) {
            return deny(ErrorCode::PermissionDenied, "Die Dateien dieses Kanals sieht nur, wer im Kanal ist");
        }
        Ok(())
    }

    fn files_changed(&mut self, channel: ChannelId) {
        self.persister.save_channel_files(self.channel_files.all());
        self.broadcast(&ServerMsg::ChannelFilesChanged { channel });
    }

    /// May rename or delete: one's own entries, others' with MANAGE_FILES.
    fn may_manage(&self, id: ClientId, channel: ChannelId, entries: &[FileEntryId]) -> bool {
        if self.perms_in(id, channel).contains(Permissions::MANAGE_FILES) {
            return true;
        }
        let me = &self.sessions[&id].info.uid;
        entries
            .iter()
            .all(|e| self.channel_files.get(*e).is_some_and(|e| e.uploader_uid == *me))
    }

    fn entry_in(&self, channel: ChannelId, id: FileEntryId) -> Result<&ChannelFileEntry, (ErrorCode, String)> {
        match self.channel_files.get(id) {
            Some(e) if e.channel == channel => Ok(e),
            _ => Err((ErrorCode::NotFound, "Die Datei gibt es nicht mehr".into())),
        }
    }

    /// A folder to put something in: `None` (top) or a folder of the channel.
    fn check_folder(&self, channel: ChannelId, folder: Option<FileEntryId>) -> Reply {
        if let Some(f) = folder {
            if !self.entry_in(channel, f)?.folder {
                return deny(ErrorCode::InvalidRequest, "Das ist kein Ordner");
            }
        }
        Ok(())
    }

    fn check_new_name(&self, channel: ChannelId, parent: Option<FileEntryId>, name: &str, except: Option<FileEntryId>) -> Result<String, (ErrorCode, String)> {
        let name = clean_file_name(name);
        if name.is_empty() || name == "." || name == ".." {
            return Err((ErrorCode::InvalidRequest, "Ungültiger Name".into()));
        }
        if self.channel_files.name_taken(channel, parent, &name, except) {
            return Err((ErrorCode::NameInUse, format!("„{name}“ gibt es hier schon")));
        }
        Ok(name)
    }

    pub(super) fn list_channel_files(&mut self, id: ClientId, channel: ChannelId) -> Reply {
        self.require_files(id, channel, Permissions::BROWSE_FILES)?;
        self.rate(id, |s| &mut s.icon_fetches)?;
        let msg = ServerMsg::ChannelFiles {
            channel,
            entries: self.channel_files.list(channel),
            used: self.channel_files.used,
            capacity: self.file_capacity(),
            max_file: self.max_channel_file(),
        };
        self.send_to(id, msg);
        Ok(())
    }

    pub(super) fn create_file_folder(
        &mut self,
        id: ClientId,
        channel: ChannelId,
        parent: Option<FileEntryId>,
        name: String,
    ) -> Reply {
        self.require_files(id, channel, Permissions::UPLOAD_CHANNEL_FILES)?;
        self.rate(id, |s| &mut s.channel_ops)?;
        self.check_folder(channel, parent)?;
        if self.channel_files.depth(parent) >= MAX_FILE_FOLDER_DEPTH {
            return deny(ErrorCode::LimitReached, "Ordner dürfen nicht so tief verschachtelt werden");
        }
        if self.channel_files.count(channel) >= MAX_FILES_PER_CHANNEL {
            return deny(ErrorCode::LimitReached, "In diesem Kanal liegen schon zu viele Dateien");
        }
        let name = self.check_new_name(channel, parent, &name, None)?;
        let me = &self.sessions[&id].info;
        let entry = ChannelFileEntry {
            id: 0,
            channel,
            parent,
            name,
            folder: true,
            size: 0,
            blob: String::new(),
            sha256: String::new(),
            uploader_uid: me.uid.clone(),
            uploader_name: me.nickname.clone(),
            uploaded_at: unix_now(),
        };
        self.channel_files.insert(entry);
        self.files_changed(channel);
        Ok(())
    }

    pub(super) fn rename_channel_file(&mut self, id: ClientId, channel: ChannelId, entry: FileEntryId, name: String) -> Reply {
        self.require_files(id, channel, Permissions::BROWSE_FILES)?;
        self.rate(id, |s| &mut s.channel_ops)?;
        let parent = self.entry_in(channel, entry)?.parent;
        if !self.may_manage(id, channel, &[entry]) {
            return deny(ErrorCode::PermissionDenied, "Nur eigene Dateien, oder mit dem Recht „Fremde Dateien verwalten“");
        }
        let name = self.check_new_name(channel, parent, &name, Some(entry))?;
        self.channel_files.rename(entry, name);
        self.files_changed(channel);
        Ok(())
    }

    pub(super) fn delete_channel_file(&mut self, id: ClientId, channel: ChannelId, entry: FileEntryId) -> Reply {
        self.require_files(id, channel, Permissions::BROWSE_FILES)?;
        self.rate(id, |s| &mut s.channel_ops)?;
        self.entry_in(channel, entry)?;
        // A folder goes with everything in it, so all of it must be deletable.
        let all = self.channel_files.subtree(entry);
        if !self.may_manage(id, channel, &all) {
            return deny(ErrorCode::PermissionDenied, "Nur eigene Dateien, oder mit dem Recht „Fremde Dateien verwalten“");
        }
        for blob in self.channel_files.remove(&all) {
            self.persister.remove_file(blob);
        }
        self.files_changed(channel);
        Ok(())
    }

    /// Deletes a channel's files with the channel.
    pub(super) fn drop_channel_files(&mut self, channel: ChannelId) {
        let blobs = self.channel_files.remove_channel(channel);
        if !blobs.is_empty() {
            for blob in blobs {
                self.persister.remove_file(blob);
            }
            self.persister.save_channel_files(self.channel_files.all());
        }
    }

    /// Room for `size` more bytes, besides what is stored and what others are
    /// uploading right now.
    fn check_space(&self, id: ClientId, channel: ChannelId, size: u64) -> Reply {
        if self.channel_files.claimed().saturating_add(size) > self.file_capacity() {
            return deny(ErrorCode::LimitReached, "Der Speicherplatz dieses Servers für Dateien ist voll");
        }
        let total = self.channel_files.total_claimed().saturating_add(size);
        if self.files_config.max_total_bytes.is_some_and(|t| total > t) {
            return deny(ErrorCode::LimitReached, "Der Speicherplatz für Dateien ist auf diesem Rechner voll");
        }
        // Nobody fills the server alone. Whoever may tidy up all files on the
        // server is exempt; channel admins aren't, since anyone becomes one by
        // creating a channel.
        if self.permissions(id).contains(Permissions::MANAGE_FILES) {
            return Ok(());
        }
        let share = self.file_capacity() / FILE_SHARE;
        let uid = self.sessions.get(&id).map_or("", |s| s.info.uid.as_str());
        if self.channel_files.claimed_by(uid).saturating_add(size) > share {
            return Err((
                ErrorCode::LimitReached,
                format!("Deine Dateien dürfen auf diesem Server zusammen höchstens {} belegen", format_size(share)),
            ));
        }
        // New identities are cheap, so channels anyone can open are also
        // limited together: the lasting channels always keep their room.
        let short_lived =
            |c: ChannelId| self.db.channels.get(&c).is_some_and(|c| c.lifetime != ChannelLifetime::Permanent);
        if short_lived(channel) && self.channel_files.claimed_in(short_lived).saturating_add(size) > share {
            return Err((
                ErrorCode::LimitReached,
                format!("Dateien in temporären Kanälen dürfen zusammen höchstens {} belegen", format_size(share)),
            ));
        }
        Ok(())
    }

    /// Sets space aside while an upload is coming in, so several at once
    /// can't exceed the limits together.
    pub(super) fn reserve_channel_space(&self, id: ClientId, channel: ChannelId, size: u64) -> Result<Reservation, (ErrorCode, String)> {
        self.check_space(id, channel, size)?;
        let uid = self.sessions.get(&id).map_or("", |s| s.info.uid.as_str());
        Ok(self.channel_files.reserve(uid, channel, size))
    }

    /// Checks done when announcing an upload, and again when it arrived.
    fn check_upload(&self, id: ClientId, channel: ChannelId, folder: Option<FileEntryId>, name: &str, size: u64) -> Result<String, (ErrorCode, String)> {
        self.require_files(id, channel, Permissions::UPLOAD_CHANNEL_FILES)?;
        self.check_folder(channel, folder)?;
        let max = self.max_channel_file();
        if size == 0 || size > max {
            return Err((ErrorCode::LimitReached, format!("Dateien dürfen hier höchstens {} groß sein", format_size(max))));
        }
        self.check_space(id, channel, size)?;
        if self.channel_files.count(channel) >= MAX_FILES_PER_CHANNEL {
            return Err((ErrorCode::LimitReached, "In diesem Kanal liegen schon zu viele Dateien".into()));
        }
        self.check_new_name(channel, folder, name, None)
    }

    pub(super) fn start_channel_upload(
        &mut self,
        id: ClientId,
        channel: ChannelId,
        folder: Option<FileEntryId>,
        name: String,
        size: u64,
        sha256: String,
    ) -> Reply {
        self.rate(id, |s| &mut s.uploads)?;
        if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return deny(ErrorCode::InvalidRequest, "Ungültige Prüfsumme");
        }
        let name = self.check_upload(id, channel, folder, &name, size)?;
        let now = Instant::now();
        self.uploads
            .retain(|_, u| u.client != id && now.duration_since(u.created) < UPLOAD_START_TIMEOUT);
        let token = rand::random::<u64>();
        self.uploads.insert(
            token,
            PendingUpload {
                client: id,
                dest: UploadDest::Channel {
                    channel,
                    folder,
                    sha256: sha256.to_ascii_lowercase(),
                },
                name,
                size,
                created: now,
                reservation: None,
            },
        );
        self.send_to(id, ServerMsg::ChannelUploadReady { upload: token });
        Ok(())
    }

    /// Where a finished channel upload goes.
    pub fn channel_file_path(&self, blob: &str) -> PathBuf {
        self.channel_files.path(blob)
    }

    /// Records an arrived file (already at `channel_file_path(blob)`). False
    /// if it may not stay (rights, space or name changed meanwhile); the
    /// caller then deletes it.
    pub fn finish_channel_upload(&mut self, id: ClientId, upload: PendingUpload, blob: String, sha256: String) -> bool {
        // Its reserved space becomes used space below.
        drop(upload.reservation);
        let UploadDest::Channel { channel, folder, .. } = upload.dest else {
            return false;
        };
        if !self.sessions.contains_key(&id) {
            return false;
        }
        let name = match self.check_upload(id, channel, folder, &upload.name, upload.size) {
            Ok(name) => name,
            Err((code, message)) => {
                self.send_to(id, ServerMsg::Error { code, message });
                return false;
            }
        };
        let me = &self.sessions[&id].info;
        let entry = ChannelFileEntry {
            id: 0,
            channel,
            parent: folder,
            name,
            folder: false,
            size: upload.size,
            blob,
            sha256,
            uploader_uid: me.uid.clone(),
            uploader_name: me.nickname.clone(),
            uploaded_at: unix_now(),
        };
        self.channel_files.insert(entry);
        self.files_changed(channel);
        true
    }

    pub(super) fn download_channel_file(
        &mut self,
        id: ClientId,
        channel: ChannelId,
        entry: FileEntryId,
        offset: u64,
    ) -> Result<Deferred, (ErrorCode, String)> {
        self.require_files(id, channel, Permissions::BROWSE_FILES)?;
        self.rate(id, |s| &mut s.downloads)?;
        let e = self.entry_in(channel, entry)?;
        if e.folder {
            return Err((ErrorCode::InvalidRequest, "Ordner lassen sich nicht herunterladen".into()));
        }
        if offset > e.size {
            return Err((ErrorCode::InvalidRequest, "Ungültige Position".into()));
        }
        Ok(Deferred::SendFile {
            // Named by the entry, which the client knows (not the blob).
            id: channel_file_stream_id(entry),
            path: self.channel_files.path(&e.blob),
            size: e.size - offset,
            offset,
        })
    }
}

/// "1,5 GB" style, for messages.
pub(super) fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit]).replace('.', ",")
    }
}
