//! Several identities: the original `identity.key` ("Standard") plus any
//! number in `identities/`, listed with their names in `identities.json`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tauri_plugin_dialog::DialogExt;
use voicechat_client_core::backup::{export_identity, import_identity, BackupError};
use voicechat_client_core::Identity;

use crate::settings::save_json;
use crate::AppState;

/// The identity every installation starts with, stored as `identity.key`.
pub const STANDARD: &str = "standard";
const MAX_IDENTITIES: usize = 50;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IdentityEntry {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Serialize)]
pub struct IdentityView {
    id: String,
    name: String,
    uid: String,
    security_level: u8,
    is_default: bool,
}

pub struct Identities {
    dir: PathBuf,
    entries: Vec<IdentityEntry>,
    loaded: HashMap<String, Arc<Identity>>,
}

impl Identities {
    pub fn load(dir: &Path) -> anyhow::Result<Self> {
        let mut entries: Vec<IdentityEntry> = std::fs::read(dir.join("identities.json"))
            .ok()
            .and_then(|d| serde_json::from_slice(&d).ok())
            .unwrap_or_default();
        if !entries.iter().any(|e| e.id == STANDARD) {
            entries.insert(
                0,
                IdentityEntry {
                    id: STANDARD.into(),
                    name: "Standard".into(),
                },
            );
        }
        let mut me = Self {
            dir: dir.to_path_buf(),
            entries,
            loaded: HashMap::new(),
        };
        // The standard identity is created on first start, as before.
        me.get(STANDARD)?;
        Ok(me)
    }

    fn path(&self, id: &str) -> PathBuf {
        if id == STANDARD {
            self.dir.join("identity.key")
        } else {
            self.dir.join("identities").join(format!("{id}.key"))
        }
    }

    fn save_list(&self) -> anyhow::Result<()> {
        save_json(&self.dir.join("identities.json"), &self.entries)
    }

    pub fn get(&mut self, id: &str) -> anyhow::Result<Arc<Identity>> {
        if let Some(i) = self.loaded.get(id) {
            return Ok(i.clone());
        }
        if !self.entries.iter().any(|e| e.id == id) {
            anyhow::bail!("Identität existiert nicht");
        }
        let identity = Arc::new(Identity::load_or_create(&self.path(id))?);
        self.loaded.insert(id.to_string(), identity.clone());
        Ok(identity)
    }

    /// Writes an identity back (its security level may have been raised).
    pub fn save(&self, id: &str, identity: &Identity) -> anyhow::Result<()> {
        identity.save(&self.path(id))
    }

    pub fn exists(&self, id: &str) -> bool {
        self.entries.iter().any(|e| e.id == id)
    }

    fn add(&mut self, name: &str, identity: Identity) -> anyhow::Result<String> {
        if self.entries.len() >= MAX_IDENTITIES {
            anyhow::bail!("Höchstens {MAX_IDENTITIES} Identitäten");
        }
        let id = hex::encode(rand::random::<[u8; 6]>());
        identity.save(&self.path(&id))?;
        self.entries.push(IdentityEntry {
            id: id.clone(),
            name: clean_name(name),
        });
        self.loaded.insert(id.clone(), Arc::new(identity));
        self.save_list()?;
        Ok(id)
    }

    fn views(&mut self, default: &str) -> Vec<IdentityView> {
        let entries = self.entries.clone();
        entries
            .into_iter()
            .filter_map(|e| {
                let identity = self.get(&e.id).ok()?;
                Some(IdentityView {
                    is_default: e.id == default,
                    uid: identity.uid(),
                    security_level: identity.security_level(),
                    id: e.id,
                    name: e.name,
                })
            })
            .collect()
    }
}

fn clean_name(name: &str) -> String {
    let name: String = name.chars().filter(|c| !c.is_control()).take(48).collect();
    let name = name.trim();
    if name.is_empty() {
        "Identität".into()
    } else {
        name.to_string()
    }
}

#[tauri::command]
pub fn list_identities(app: AppState) -> Vec<IdentityView> {
    let default = app.settings.lock().unwrap().default_identity.clone();
    app.identities.lock().unwrap().views(&default)
}

#[tauri::command]
pub async fn create_identity(app: AppState<'_>, name: String) -> Result<String, String> {
    // Generating includes a little proof of work: done off the UI thread.
    let identity = tokio::task::spawn_blocking(Identity::generate)
        .await
        .map_err(|e| e.to_string())?;
    app.identities.lock().unwrap().add(&name, identity).map_err(|e| format!("{e:#}"))
}

#[tauri::command]
pub fn rename_identity(app: AppState, id: String, name: String) -> Result<(), String> {
    let mut ids = app.identities.lock().unwrap();
    let entry = ids.entries.iter_mut().find(|e| e.id == id).ok_or("Identität existiert nicht")?;
    entry.name = clean_name(&name);
    ids.save_list().map_err(|e| format!("{e:#}"))
}

/// Removes an identity for good (its key file is deleted).
#[tauri::command]
pub fn delete_identity(app: AppState, id: String) -> Result<(), String> {
    if id == STANDARD {
        return Err("Die Standard-Identität kann nicht gelöscht werden".into());
    }
    if app.settings.lock().unwrap().default_identity == id {
        return Err("Erst eine andere Identität als Standard wählen".into());
    }
    if app.identity_in_use(&id) {
        return Err("Mit dieser Identität bist du gerade verbunden".into());
    }
    let mut ids = app.identities.lock().unwrap();
    let path = ids.path(&id);
    ids.entries.retain(|e| e.id != id);
    ids.loaded.remove(&id);
    ids.save_list().map_err(|e| format!("{e:#}"))?;
    let _ = std::fs::remove_file(path);
    Ok(())
}

#[tauri::command]
pub fn set_default_identity(app: AppState, id: String) -> Result<(), String> {
    if !app.identities.lock().unwrap().exists(&id) {
        return Err("Identität existiert nicht".into());
    }
    let settings = {
        let mut s = app.settings.lock().unwrap();
        s.default_identity = id;
        s.clone()
    };
    app.apply_settings(settings)
}

/// Asks where to save, then writes the backup (encrypted with `password` if given).
#[tauri::command]
pub async fn export_identity_file(app: AppState<'_>, id: String, password: Option<String>) -> Result<bool, String> {
    let (identity, name) = {
        let mut ids = app.identities.lock().unwrap();
        let name = ids.entries.iter().find(|e| e.id == id).map(|e| e.name.clone()).ok_or("Identität existiert nicht")?;
        (ids.get(&id).map_err(|e| format!("{e:#}"))?, name)
    };
    let text = export_identity(&identity, &name, password.as_deref()).map_err(|e| format!("{e:#}"))?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.handle
        .dialog()
        .file()
        .set_title("Identität sichern")
        .set_file_name(format!("{}.vcid", name.replace(['/', '\\'], "_")))
        .save_file(move |p| {
            let _ = tx.send(p);
        });
    let Some(picked) = rx.await.ok().flatten() else {
        return Ok(false);
    };
    let path = picked.into_path().map_err(|e| e.to_string())?;
    write_private(&path, text.as_bytes()).map_err(|e| format!("Speichern fehlgeschlagen: {e}"))?;
    Ok(true)
}

#[cfg(unix)]
fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?
        .write_all(data)
}

#[cfg(not(unix))]
fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, data)
}

/// Lets the user pick a backup file; returns its path.
#[tauri::command]
pub async fn pick_identity_file(app: AppState<'_>) -> Result<Option<String>, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.handle
        .dialog()
        .file()
        .set_title("Identität einlesen")
        .add_filter("Identität", &["vcid", "json"])
        .pick_file(move |p| {
            let _ = tx.send(p);
        });
    let Some(picked) = rx.await.ok().flatten() else {
        return Ok(None);
    };
    Ok(Some(picked.into_path().map_err(|e| e.to_string())?.to_string_lossy().into_owned()))
}

/// Imports a backup. Errors "PASSWORD_NEEDED" / "WRONG_PASSWORD" let the UI ask.
#[tauri::command]
pub fn import_identity_file(app: AppState, path: String, password: Option<String>) -> Result<String, String> {
    let meta = std::fs::metadata(&path).map_err(|e| format!("Datei nicht lesbar: {e}"))?;
    if meta.len() > 64 * 1024 {
        return Err("Das ist keine Identitätsdatei".into());
    }
    let text = std::fs::read_to_string(&path).map_err(|e| format!("Datei nicht lesbar: {e}"))?;
    let (identity, name) = import_identity(&text, password.as_deref()).map_err(|e| match e {
        BackupError::PasswordNeeded => "PASSWORD_NEEDED".to_string(),
        BackupError::WrongPassword => "WRONG_PASSWORD".to_string(),
        other => other.to_string(),
    })?;
    let mut ids = app.identities.lock().unwrap();
    // Already here? Then nothing to do.
    let uid = identity.uid();
    let existing = ids
        .entries
        .clone()
        .into_iter()
        .find(|e| ids.get(&e.id).is_ok_and(|i| i.uid() == uid));
    if let Some(e) = existing {
        return Err(format!("Diese Identität ist schon vorhanden („{}“)", e.name));
    }
    ids.add(&name, identity).map_err(|e| format!("{e:#}"))
}
