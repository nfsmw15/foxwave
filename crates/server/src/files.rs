//! Files shared in the chat, per virtual server: the data in `files/<id>`,
//! the index in the database. When the storage quota is full the oldest go.

use std::collections::VecDeque;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use voicechat_protocol::{is_file_id, Attachment};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoredFile {
    pub id: String,
    pub name: String,
    pub size: u64,
    pub image: bool,
    /// Unix seconds.
    pub uploaded_at: u64,
}

impl StoredFile {
    pub fn attachment(&self) -> Attachment {
        Attachment {
            id: self.id.clone(),
            name: self.name.clone(),
            size: self.size,
            image: self.image,
        }
    }
}

#[derive(Default)]
pub struct FileStore {
    dir: PathBuf,
    /// Oldest first.
    files: VecDeque<StoredFile>,
    total: u64,
}

impl FileStore {
    /// Reads a `files/index.json` written by versions before the database.
    pub fn load_json_index(dir: &std::path::Path) -> VecDeque<StoredFile> {
        std::fs::read(dir.join("index.json"))
            .ok()
            .and_then(|data| serde_json::from_slice(&data).ok())
            .unwrap_or_default()
    }

    /// Takes the stored index and cleans up: entries whose file is gone are
    /// dropped, files nobody knows (e.g. interrupted uploads) are deleted.
    pub fn open(dir: PathBuf, index: VecDeque<StoredFile>) -> std::io::Result<Self> {
        std::fs::create_dir_all(&dir)?;
        let files: VecDeque<StoredFile> = index
            .into_iter()
            .filter(|f| is_file_id(&f.id))
            .filter(|f| std::fs::metadata(dir.join(&f.id)).is_ok_and(|m| m.len() == f.size))
            .collect();
        for entry in std::fs::read_dir(&dir)?.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !files.iter().any(|f| f.id == name) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        let total = files.iter().map(|f| f.size).sum();
        Ok(Self { dir, files, total })
    }

    pub fn get(&self, id: &str) -> Option<&StoredFile> {
        self.files.iter().find(|f| f.id == id)
    }

    pub fn path(&self, id: &str) -> PathBuf {
        self.dir.join(id)
    }

    /// Where an upload is written before it is complete.
    pub fn temp_path(&self) -> PathBuf {
        self.dir.join(format!("tmp-{}", hex::encode(rand::random::<[u8; 8]>())))
    }

    /// Records a file that is already in place. Returns the files evicted to
    /// stay within `capacity`; the caller deletes them.
    pub fn insert(&mut self, file: StoredFile, capacity: u64) -> Vec<PathBuf> {
        let mut evicted = Vec::new();
        while self.total + file.size > capacity {
            let Some(old) = self.files.pop_front() else { break };
            self.total -= old.size;
            evicted.push(self.path(&old.id));
        }
        self.total += file.size;
        self.files.push_back(file);
        evicted
    }

    /// Forgets a file; returns its path for the caller to delete.
    pub fn remove(&mut self, id: &str) -> Option<PathBuf> {
        let pos = self.files.iter().position(|f| f.id == id)?;
        let file = self.files.remove(pos)?;
        self.total -= file.size;
        Some(self.path(&file.id))
    }

    /// Drops the oldest files beyond `capacity` (after a quota change).
    pub fn shrink(&mut self, capacity: u64) -> Vec<PathBuf> {
        let mut evicted = Vec::new();
        while self.total > capacity {
            let Some(old) = self.files.pop_front() else { break };
            self.total -= old.size;
            evicted.push(self.path(&old.id));
        }
        evicted
    }

    /// The index to store, oldest first.
    pub fn list(&self) -> Vec<StoredFile> {
        self.files.iter().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(id: u8, size: u64) -> StoredFile {
        StoredFile {
            id: format!("{id:032x}"),
            name: "x".into(),
            size,
            image: false,
            uploaded_at: 0,
        }
    }

    #[test]
    fn oldest_files_make_room() {
        let mut store = FileStore::default();
        assert!(store.insert(file(1, 40), 100).is_empty());
        assert!(store.insert(file(2, 40), 100).is_empty());
        let evicted = store.insert(file(3, 40), 100);
        assert_eq!(evicted, vec![store.path(&format!("{:032x}", 1))]);
        assert!(store.get(&format!("{:032x}", 1)).is_none());
        assert_eq!(store.total, 80);
        assert_eq!(store.shrink(50).len(), 1);
        assert_eq!(store.total, 40);
    }
}
