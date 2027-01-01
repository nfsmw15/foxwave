//! Takes over the data of versions named "VoiceChat": settings, identities,
//! trusted servers and the local private chat history. Copied, not moved, so
//! the old version keeps working.

use std::path::Path;

const OLD_ID: &str = "de.nfsmw15.voicechat";
const NEW_ID: &str = "de.nfsmw15.foxwave";
/// The web view builds these again by itself; they can be large.
const CACHES: &[&str] = &["WebKitCache", "CacheStorage", "Cache", "Code Cache", "GPUCache", "GrShaderCache", "ShaderCache"];

/// Runs before the app (and its web view) opens any of these files.
pub fn adopt_old_data() -> std::io::Result<()> {
    if let Some(dir) = dirs::config_dir() {
        // Holds the identities: must succeed, or the user would silently
        // start over as somebody else.
        adopt(&dir.join(OLD_ID), &dir.join(NEW_ID), true)?;
    }
    if let Some(dir) = dirs::data_local_dir() {
        // Chat history only; files in use (old version still open) are skipped.
        if let Err(e) = adopt(&dir.join(OLD_ID), &dir.join(NEW_ID), false) {
            tracing::warn!("taking over the chat history failed: {e}");
        }
    }
    Ok(())
}

/// Copies `old` to `new` unless `new` exists. `new` only appears once the copy
/// is complete, so an interrupted attempt is repeated.
fn adopt(old: &Path, new: &Path, strict: bool) -> std::io::Result<()> {
    if new.exists() || !old.is_dir() {
        return Ok(());
    }
    let mut name = new.file_name().unwrap_or_default().to_os_string();
    name.push(".neu");
    let temp = new.with_file_name(name);
    if temp.exists() {
        std::fs::remove_dir_all(&temp)?;
    }
    copy_dir(old, &temp, strict)?;
    std::fs::rename(&temp, new)
}

fn copy_dir(from: &Path, to: &Path, strict: bool) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        let result = if kind.is_dir() {
            if CACHES.iter().any(|c| entry.file_name() == *c) {
                continue;
            }
            copy_dir(&entry.path(), &target, strict)
        } else if kind.is_file() {
            std::fs::copy(entry.path(), &target).and_then(|_| restrict(&target))
        } else {
            continue; // links and sockets
        };
        if let Err(e) = result {
            if strict {
                return Err(e);
            }
        }
    }
    Ok(())
}

/// Early versions left secrets readable for other users.
#[cfg(unix)]
fn restrict(file: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600))
}

#[cfg(not(unix))]
fn restrict(_file: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_data_is_copied_once_and_stays() {
        let base = std::env::temp_dir().join(format!("foxwave-migrate-{}", hex::encode(rand::random::<[u8; 6]>())));
        let (old, new) = (base.join(OLD_ID), base.join(NEW_ID));
        std::fs::create_dir_all(old.join("identities")).unwrap();
        std::fs::create_dir_all(old.join("WebKitCache")).unwrap();
        std::fs::write(old.join("settings.json"), "alt").unwrap();
        std::fs::write(old.join("identities/a.key"), "geheim").unwrap();
        std::fs::write(old.join("WebKitCache/x"), "x").unwrap();
        // Left over from an interrupted attempt.
        std::fs::create_dir_all(base.join(format!("{NEW_ID}.neu"))).unwrap();

        adopt(&old, &new, true).unwrap();
        assert_eq!(std::fs::read_to_string(new.join("identities/a.key")).unwrap(), "geheim");
        assert!(!new.join("WebKitCache").exists());
        assert!(old.join("settings.json").exists());
        assert!(!base.join(format!("{NEW_ID}.neu")).exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(new.join("identities/a.key")).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        // Later changes aren't overwritten.
        std::fs::write(new.join("settings.json"), "neu").unwrap();
        adopt(&old, &new, true).unwrap();
        assert_eq!(std::fs::read_to_string(new.join("settings.json")).unwrap(), "neu");
        std::fs::remove_dir_all(base).unwrap();
    }
}
