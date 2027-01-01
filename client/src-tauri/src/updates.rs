//! Looks for new versions and installs them when the user asks for it.
//!
//! The manifest (`latest.json`) and the packages are files of the newest
//! GitHub release. A package is only installed if it was signed with our key
//! for exactly the version the manifest announces (`requireSignedVersion`),
//! so neither GitHub nor anyone in between can slip in another program.

use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use semver::Version;
use serde::Serialize;
use tauri::utils::config::BundleType;
use tauri::{AppHandle, Manager};
use tauri_plugin_updater::{Error, Update, UpdaterExt};

use crate::{App, AppState};

#[cfg(windows)]
const TARGET: &str = "windows-x86_64-nsis";
#[cfg(not(windows))]
const TARGET: &str = "linux-x86_64-deb";

const CHECK_EVERY: Duration = Duration::from_secs(24 * 3600);
/// Release notes come from the net: show no more than this.
const MAX_NOTES: usize = 8000;

#[derive(Clone, Copy, Default, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    #[default]
    Idle,
    Checking,
    Downloading,
    Installing,
}

#[derive(Clone, Default, Serialize)]
pub struct Status {
    current: String,
    /// Newest published version, once a check succeeded.
    latest: Option<String>,
    /// `latest` is newer than the running version.
    available: bool,
    notes: String,
    /// Installed from our package, so the app can replace itself.
    installable: bool,
    phase: Phase,
    /// Download progress in percent.
    progress: Option<u8>,
    error: Option<String>,
}

#[derive(Default)]
pub struct Updates {
    status: Mutex<Status>,
    found: Mutex<Option<Update>>,
}

fn installable() -> bool {
    matches!(
        tauri::utils::platform::bundle_type(),
        Some(BundleType::Deb | BundleType::Nsis)
    )
}

fn set(app: &App, f: impl FnOnce(&mut Status)) {
    let status = {
        let mut st = app.updates.status.lock().unwrap();
        f(&mut st);
        st.clone()
    };
    app.emit("update-status", status);
}

/// Claims the work for one caller; false if something is already going on.
fn begin(app: &App, phase: Phase) -> bool {
    let mut claimed = false;
    set(app, |s| {
        if s.phase == Phase::Idle {
            s.phase = phase;
            s.error = None;
            claimed = true;
        }
    });
    claimed
}

fn is_newer(latest: &str, current: &str) -> bool {
    match (Version::parse(latest), Version::parse(current)) {
        (Ok(l), Ok(c)) => l > c,
        _ => false,
    }
}

fn message(e: &Error) -> String {
    match e {
        Error::ReleaseNotFound => "Es wurde keine veröffentlichte Version gefunden.".into(),
        Error::Reqwest(_) => "Keine Verbindung zum Update-Server. Bitte später noch einmal versuchen.".into(),
        Error::TargetNotFound(_) | Error::TargetsNotFound(_) => {
            "Für dieses System gibt es noch kein Paket der neuen Version.".into()
        }
        Error::Minisign(_)
        | Error::Base64(_)
        | Error::SignatureUtf8(_)
        | Error::MissingSignedVersion
        | Error::SignedVersionMismatch { .. } => {
            "Die Signatur des Updates ist ungültig. Es wurde nichts installiert.".into()
        }
        e => format!("Update fehlgeschlagen: {e}"),
    }
}

async fn look(handle: &AppHandle) -> Result<Update, Error> {
    let for_exit = handle.clone();
    handle
        .updater_builder()
        .target(TARGET)
        .timeout(Duration::from_secs(20))
        // Always hand over the newest release; whether it is newer than this
        // program is decided in `check`, but the version is of interest anyway.
        .version_comparator(|_, _| true)
        // Windows: the installer takes over and the process ends.
        .on_before_exit(move || for_exit.state::<Arc<App>>().disconnect_all())
        .build()?
        .check()
        .await?
        .ok_or(Error::ReleaseNotFound)
}

async fn check(app: &Arc<App>) -> bool {
    if !begin(app, Phase::Checking) {
        return true;
    }
    let result = look(&app.handle).await;
    let ok = result.is_ok();
    if let Err(e) = &result {
        tracing::info!("looking for updates failed: {e}");
    }
    let found = result.map_err(|e| message(&e));
    let (latest, notes) = match &found {
        Ok(u) => (Some(u.version.clone()), u.body.clone().unwrap_or_default()),
        Err(_) => (None, String::new()),
    };
    let available = latest.as_deref().is_some_and(|l| is_newer(l, env!("CARGO_PKG_VERSION")));
    if ok {
        *app.updates.found.lock().unwrap() = found.as_ref().ok().filter(|_| available).cloned();
    }
    set(app, |s| {
        s.phase = Phase::Idle;
        match found {
            Ok(_) => {
                s.latest = latest;
                s.available = available;
                s.notes = notes.chars().take(MAX_NOTES).collect();
            }
            Err(e) => s.error = Some(e),
        }
    });
    ok
}

/// Looks shortly after the start and then once a day, if the user allows it.
pub async fn run(app: Arc<App>) {
    set(&app, |s| {
        s.current = env!("CARGO_PKG_VERSION").into();
        s.installable = installable();
    });
    let mut last: Option<SystemTime> = None;
    tokio::time::sleep(Duration::from_secs(8)).await;
    loop {
        // Wall clock: a suspended computer doesn't advance the other one.
        let due = last.is_none_or(|t| t.elapsed().is_ok_and(|e| e >= CHECK_EVERY));
        let wanted = app.settings.lock().unwrap().check_updates;
        if due && wanted {
            if check(&app).await {
                last = Some(SystemTime::now());
            } else {
                // Nobody asked, so nobody needs to hear about it.
                set(&app, |s| s.error = None);
            }
        }
        tokio::time::sleep(Duration::from_secs(1800)).await;
    }
}

#[tauri::command]
pub fn update_status(app: AppState) -> Status {
    app.updates.status.lock().unwrap().clone()
}

#[tauri::command]
pub async fn update_check(app: AppState<'_>) -> Result<(), String> {
    check(app.inner()).await;
    Ok(())
}

/// Downloads, verifies and installs the version found last, then restarts.
#[tauri::command]
pub async fn update_install(app: AppState<'_>) -> Result<(), String> {
    let app = app.inner().clone();
    if !installable() {
        return Err("Diese Installation kann sich nicht selbst aktualisieren.".into());
    }
    let update = app.updates.found.lock().unwrap().clone().ok_or("Es gibt kein Update")?;
    if !begin(&app, Phase::Downloading) {
        return Ok(());
    }
    let result = download_and_install(&app, update).await;
    set(&app, |s| {
        s.phase = Phase::Idle;
        s.progress = None;
        s.error = result.as_ref().err().cloned();
    });
    if result.is_ok() {
        app.disconnect_all();
        app.handle.request_restart();
    }
    Ok(())
}

async fn download_and_install(app: &Arc<App>, update: Update) -> Result<(), String> {
    let mut done = 0u64;
    let mut shown = None;
    // Checks the signature, too.
    let package = update
        .download(
            |chunk, total| {
                done += chunk as u64;
                let percent = total.filter(|t| *t > 0).map(|t| (done * 100 / t).min(100) as u8);
                if percent != shown {
                    shown = percent;
                    set(app, |s| s.progress = percent);
                }
            },
            || {},
        )
        .await
        .map_err(|e| {
            tracing::warn!("downloading the update failed: {e}");
            message(&e)
        })?;
    set(app, |s| {
        s.phase = Phase::Installing;
        s.progress = None;
    });
    tokio::task::spawn_blocking(move || install(&update, &package))
        .await
        .map_err(|e| e.to_string())?
}

#[cfg(windows)]
fn install(update: &Update, package: &[u8]) -> Result<(), String> {
    update.install(package).map_err(|e| message(&e))
}

/// Installs the package with the system's own password prompt. The plugin
/// would ask for the password in a second window after a cancelled prompt.
#[cfg(not(windows))]
fn install(_update: &Update, package: &[u8]) -> Result<(), String> {
    use std::io::Write;
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};

    struct Folder(std::path::PathBuf);
    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    // Only we can look into the folder or change the package before root reads it.
    let folder = Folder(std::env::temp_dir().join(format!("foxwave-update-{}", hex::encode(rand::random::<[u8; 8]>()))));
    let write = || -> std::io::Result<std::path::PathBuf> {
        std::fs::DirBuilder::new().mode(0o700).create(&folder.0)?;
        let path = folder.0.join("foxwave.deb");
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)?;
        f.write_all(package)?;
        f.sync_all()?;
        Ok(path)
    };
    let path = write().map_err(|e| format!("Das Update konnte nicht gespeichert werden: {e}"))?;
    let output = std::process::Command::new("pkexec")
        .args(["/usr/bin/apt-get", "install", "-y", "-q"])
        .arg(&path)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| {
            tracing::warn!("pkexec: {e}");
            "Die Passwortabfrage des Systems fehlt (pkexec). Bitte das Paket von Hand installieren.".to_string()
        })?;
    match output.status.code() {
        Some(0) => Ok(()),
        // 126: prompt dismissed, 127: not authorized.
        Some(126 | 127) => Err("Ohne Administratorrechte kann das Update nicht installiert werden.".into()),
        code => {
            let text = String::from_utf8_lossy(&output.stderr);
            tracing::warn!("apt-get ended with {code:?}: {text}");
            let last = text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("unbekannter Fehler");
            Err(format!("Die Installation ist fehlgeschlagen: {last}"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_newer;

    #[test]
    fn versions_are_compared_like_semver() {
        assert!(is_newer("1.0.0-beta.3", "1.0.0-beta.2"));
        assert!(is_newer("1.0.0-beta.10", "1.0.0-beta.9"));
        assert!(is_newer("1.0.0", "1.0.0-beta.9"));
        assert!(!is_newer("1.0.0-beta.2", "1.0.0-beta.2"));
        assert!(!is_newer("1.0.0-beta.2", "1.0.0"));
        assert!(!is_newer("unsinn", "1.0.0"));
    }
}
