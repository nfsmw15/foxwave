//! Files in channels: the content in `<dir>/<vserver id>/<blob>`, the index
//! (names, folders, uploader, checksum) in the database.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use parking_lot::Mutex;
use voicechat_protocol::{is_file_id, ChannelFileInfo, ChannelId, FileEntryId};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChannelFileEntry {
    pub id: FileEntryId,
    pub channel: ChannelId,
    pub parent: Option<FileEntryId>,
    pub name: String,
    pub folder: bool,
    pub size: u64,
    /// File name of the content; empty for folders.
    pub blob: String,
    pub sha256: String,
    pub uploader_uid: String,
    pub uploader_name: String,
    pub uploaded_at: u64,
}

impl ChannelFileEntry {
    pub fn info(&self) -> ChannelFileInfo {
        ChannelFileInfo {
            id: self.id,
            parent: self.parent,
            name: self.name.clone(),
            folder: self.folder,
            size: self.size,
            sha256: self.sha256.clone(),
            uploader_uid: self.uploader_uid.clone(),
            uploader_name: self.uploader_name.clone(),
            uploaded_at: self.uploaded_at,
        }
    }
}

/// One virtual server's channel files.
#[derive(Default)]
pub struct ChannelFileStore {
    dir: PathBuf,
    entries: BTreeMap<FileEntryId, ChannelFileEntry>,
    next_id: FileEntryId,
    /// Bytes this server uses.
    pub used: u64,
    /// Space this server's unfinished uploads will need.
    reserved: Arc<Mutex<Vec<Claim>>>,
    /// Bytes all virtual servers use or have reserved together (shared counter).
    total: Arc<AtomicU64>,
}

/// Space set aside for an upload; given back when dropped.
pub struct Reservation {
    claim: Claim,
    server: Arc<Mutex<Vec<Claim>>>,
    total: Arc<AtomicU64>,
}

/// What an unfinished upload will need, and for whom and where.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Claim {
    uid: String,
    channel: ChannelId,
    size: u64,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut claims = self.server.lock();
        // Equal claims are interchangeable, so any one of them will do.
        if let Some(i) = claims.iter().position(|c| *c == self.claim) {
            claims.swap_remove(i);
        }
        self.total.fetch_sub(self.claim.size, Ordering::Relaxed);
    }
}

/// Name comparison for siblings: case doesn't make a different file.
fn same_name(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

impl ChannelFileStore {
    /// Takes the stored index and cleans up: entries of channels that are
    /// gone, files whose content is missing, folders whose parent is gone;
    /// content nobody refers to (e.g. interrupted uploads) is deleted.
    pub fn open(
        dir: PathBuf,
        stored: Vec<ChannelFileEntry>,
        channels: &HashSet<ChannelId>,
        total: Arc<AtomicU64>,
    ) -> std::io::Result<Self> {
        std::fs::create_dir_all(&dir)?;
        let mut entries: BTreeMap<FileEntryId, ChannelFileEntry> = stored
            .into_iter()
            .filter(|e| channels.contains(&e.channel))
            .filter(|e| {
                e.folder
                    || (is_file_id(&e.blob) && std::fs::metadata(dir.join(&e.blob)).is_ok_and(|m| m.len() == e.size))
            })
            .map(|e| (e.id, e))
            .collect();
        // Entries whose folder vanished go too (repeatedly, for nested ones).
        loop {
            let orphans: Vec<FileEntryId> = entries
                .values()
                .filter(|e| {
                    e.parent
                        .is_some_and(|p| entries.get(&p).is_none_or(|f| !f.folder || f.channel != e.channel))
                })
                .map(|e| e.id)
                .collect();
            if orphans.is_empty() {
                break;
            }
            for id in orphans {
                entries.remove(&id);
            }
        }
        let blobs: HashSet<&str> = entries.values().map(|e| e.blob.as_str()).collect();
        for item in std::fs::read_dir(&dir)?.flatten() {
            let name = item.file_name().to_string_lossy().into_owned();
            if !blobs.contains(name.as_str()) {
                let _ = std::fs::remove_file(item.path());
            }
        }
        let used = entries.values().map(|e| e.size).sum();
        total.fetch_add(used, Ordering::Relaxed);
        let next_id = entries.keys().max().map_or(1, |m| m + 1);
        Ok(Self {
            dir,
            entries,
            next_id,
            used,
            reserved: Default::default(),
            total,
        })
    }

    /// Bytes used or reserved on this virtual server.
    pub fn claimed(&self) -> u64 {
        self.used + self.reserved.lock().iter().map(|c| c.size).sum::<u64>()
    }

    /// Bytes used or reserved by one user, in all channels.
    pub fn claimed_by(&self, uid: &str) -> u64 {
        let stored: u64 = self.entries.values().filter(|e| e.uploader_uid == uid).map(|e| e.size).sum();
        stored + self.reserved.lock().iter().filter(|c| c.uid == uid).map(|c| c.size).sum::<u64>()
    }

    /// Bytes used or reserved in the channels `which` accepts.
    pub fn claimed_in(&self, which: impl Fn(ChannelId) -> bool) -> u64 {
        let stored: u64 = self.entries.values().filter(|e| which(e.channel)).map(|e| e.size).sum();
        stored + self.reserved.lock().iter().filter(|c| which(c.channel)).map(|c| c.size).sum::<u64>()
    }

    /// Bytes used or reserved on all virtual servers together.
    pub fn total_claimed(&self) -> u64 {
        self.total.load(Ordering::Relaxed)
    }

    pub fn reserve(&self, uid: &str, channel: ChannelId, size: u64) -> Reservation {
        let claim = Claim {
            uid: uid.to_string(),
            channel,
            size,
        };
        self.reserved.lock().push(claim.clone());
        self.total.fetch_add(size, Ordering::Relaxed);
        Reservation {
            claim,
            server: self.reserved.clone(),
            total: self.total.clone(),
        }
    }

    pub fn path(&self, blob: &str) -> PathBuf {
        self.dir.join(blob)
    }

    /// Where an upload is written before it is complete (same disk as the
    /// files, so finishing is a rename).
    pub fn temp_path(&self) -> PathBuf {
        self.dir.join(format!("tmp-{}", hex::encode(rand::random::<[u8; 8]>())))
    }

    pub fn get(&self, id: FileEntryId) -> Option<&ChannelFileEntry> {
        self.entries.get(&id)
    }

    pub fn list(&self, channel: ChannelId) -> Vec<ChannelFileInfo> {
        self.entries.values().filter(|e| e.channel == channel).map(ChannelFileEntry::info).collect()
    }

    pub fn count(&self, channel: ChannelId) -> usize {
        self.entries.values().filter(|e| e.channel == channel).count()
    }

    /// Folder levels above an entry placed in `parent` (0 at the top).
    pub fn depth(&self, mut parent: Option<FileEntryId>) -> usize {
        let mut depth = 0;
        while let Some(p) = parent {
            depth += 1;
            if depth > self.entries.len() {
                break;
            }
            parent = self.entries.get(&p).and_then(|e| e.parent);
        }
        depth
    }

    pub fn name_taken(
        &self,
        channel: ChannelId,
        parent: Option<FileEntryId>,
        name: &str,
        except: Option<FileEntryId>,
    ) -> bool {
        self.entries.values().any(|e| {
            e.channel == channel && e.parent == parent && Some(e.id) != except && same_name(&e.name, name)
        })
    }

    /// The entry and everything inside it (for folders).
    pub fn subtree(&self, id: FileEntryId) -> Vec<FileEntryId> {
        let mut found = vec![id];
        let mut i = 0;
        while i < found.len() {
            let parent = found[i];
            found.extend(self.entries.values().filter(|e| e.parent == Some(parent)).map(|e| e.id));
            i += 1;
        }
        found
    }

    pub fn rename(&mut self, id: FileEntryId, name: String) {
        if let Some(e) = self.entries.get_mut(&id) {
            e.name = name;
        }
    }

    /// Adds an entry (its id is assigned here) and returns the id.
    pub fn insert(&mut self, mut entry: ChannelFileEntry) -> FileEntryId {
        entry.id = self.next_id;
        self.next_id += 1;
        self.used += entry.size;
        self.total.fetch_add(entry.size, Ordering::Relaxed);
        let id = entry.id;
        self.entries.insert(id, entry);
        id
    }

    /// Removes entries; returns the content files for the caller to delete.
    pub fn remove(&mut self, ids: &[FileEntryId]) -> Vec<PathBuf> {
        let mut blobs = Vec::new();
        for id in ids {
            if let Some(e) = self.entries.remove(id) {
                self.used -= e.size;
                self.total.fetch_sub(e.size, Ordering::Relaxed);
                if !e.folder {
                    blobs.push(self.dir.join(&e.blob));
                }
            }
        }
        blobs
    }

    /// Everything of a channel (when the channel is deleted).
    pub fn remove_channel(&mut self, channel: ChannelId) -> Vec<PathBuf> {
        let ids: Vec<FileEntryId> = self.entries.values().filter(|e| e.channel == channel).map(|e| e.id).collect();
        self.remove(&ids)
    }

    /// The index to store.
    pub fn all(&self) -> Vec<ChannelFileEntry> {
        self.entries.values().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(channel: ChannelId, parent: Option<FileEntryId>, name: &str, folder: bool) -> ChannelFileEntry {
        ChannelFileEntry {
            id: 0,
            channel,
            parent,
            name: name.into(),
            folder,
            size: if folder { 0 } else { 10 },
            blob: if folder { String::new() } else { "0".repeat(32) },
            sha256: String::new(),
            uploader_uid: "u".into(),
            uploader_name: "anna".into(),
            uploaded_at: 0,
        }
    }

    #[test]
    fn folders_names_and_usage() {
        let total = Arc::new(AtomicU64::new(0));
        let mut store = ChannelFileStore {
            total: total.clone(),
            next_id: 1,
            ..Default::default()
        };
        let folder = store.insert(entry(1, None, "Bilder", true));
        let file = store.insert(entry(1, Some(folder), "a.png", false));
        store.insert(entry(2, None, "b.png", false));
        assert!(store.name_taken(1, Some(folder), "A.PNG", None));
        assert!(!store.name_taken(1, None, "a.png", None));
        assert_eq!(store.depth(Some(folder)), 1);
        assert_eq!(store.subtree(folder), vec![folder, file]);
        assert_eq!((store.used, total.load(Ordering::Relaxed)), (20, 20));
        let reserved = store.reserve("u", 2, 5);
        let other = store.reserve("v", 3, 7);
        assert_eq!((store.claimed(), store.total_claimed()), (32, 32));
        assert_eq!((store.claimed_by("u"), store.claimed_by("v")), (25, 7));
        assert_eq!((store.claimed_in(|c| c == 2), store.claimed_in(|c| c == 3)), (15, 7));
        drop(reserved);
        assert_eq!((store.claimed_by("u"), store.claimed_by("v")), (20, 7));
        drop(other);
        assert_eq!((store.claimed(), store.total_claimed()), (20, 20));
        assert_eq!(store.remove(&store.subtree(folder)).len(), 1);
        assert_eq!((store.used, store.count(1), store.count(2)), (10, 0, 1));
        assert_eq!(store.remove_channel(2).len(), 1);
        assert_eq!(total.load(Ordering::Relaxed), 0);
    }
}
