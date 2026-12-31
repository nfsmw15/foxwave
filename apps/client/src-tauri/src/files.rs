//! Images and files in the chat: uploads with progress, inline images and
//! saving downloads. Files are never opened by the app, only saved.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::Manager;
use tauri_plugin_dialog::DialogExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use voicechat_client_core::protocol::*;
use voicechat_client_core::{RecvStream, Session};

use crate::{App, AppState, TabId};

/// Larger images are offered for saving instead of being shown.
pub const MAX_INLINE_IMAGE: u64 = 8 * 1024 * 1024;
/// Decoded images kept as data URLs.
const IMAGE_CACHE_BYTES: usize = 96 * 1024 * 1024;
/// A download that hasn't arrived by then may be requested again.
const DOWNLOAD_RETRY: Duration = Duration::from_secs(15);
/// Slowest transfer we wait for.
const MIN_TRANSFER_RATE: u64 = 16 * 1024;

enum Destination {
    Inline,
    Save { path: PathBuf, name: String },
    /// A channel file for the transfer queue (job id).
    ChannelFile(u64),
}

/// The transfer queue asked for a channel file arriving as `stream_id`.
pub fn expect_channel_file(app: &App, tab: TabId, stream_id: String, job: u64) {
    app.transfers
        .downloads
        .lock()
        .unwrap()
        .insert((tab, stream_id), (Destination::ChannelFile(job), Instant::now()));
}

struct PendingUpload {
    /// The tab (server) the file was announced to.
    tab: TabId,
    path: PathBuf,
    name: String,
    size: u64,
    /// The file is our own copy: deleted when the upload is over.
    _temp: Option<TempFile>,
}

/// A file deleted again when this is dropped.
struct TempFile(PathBuf);

impl TempFile {
    /// Puts `data` in a new file with a name nobody can guess.
    fn create(data: &[u8]) -> std::io::Result<Self> {
        use std::io::Write;
        let path = std::env::temp_dir().join(format!("voicechat-{}", hex::encode(rand::random::<[u8; 16]>())));
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&path)?;
        let temp = Self(path);
        file.write_all(data)?;
        Ok(temp)
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[derive(Default)]
struct ImageCache {
    urls: HashMap<String, String>,
    order: VecDeque<String>,
    bytes: usize,
}

impl ImageCache {
    fn insert(&mut self, id: String, url: String) {
        self.bytes += url.len();
        self.order.push_back(id.clone());
        self.urls.insert(id, url);
        while self.bytes > IMAGE_CACHE_BYTES {
            let Some(old) = self.order.pop_front() else { break };
            if let Some(url) = self.urls.remove(&old) {
                self.bytes -= url.len();
            }
        }
    }
}

#[derive(Default)]
pub struct Transfers {
    upload: Mutex<Option<PendingUpload>>,
    /// By the tab (server) we asked, so no other server can answer.
    downloads: Mutex<HashMap<(TabId, String), (Destination, Instant)>>,
    images: Mutex<ImageCache>,
}

impl Transfers {
    /// Forgets an upload announced in this tab (its connection ended, or
    /// the server refused).
    pub fn reset(&self, tab: TabId) {
        let mut upload = self.upload.lock().unwrap();
        if upload.as_ref().is_some_and(|u| u.tab == tab) {
            *upload = None;
        }
    }

    /// The tab's connection ended: nothing it announced or asked for counts
    /// for the next one.
    pub fn connection_lost(&self, tab: TabId) {
        self.reset(tab);
        self.downloads.lock().unwrap().retain(|(t, _), _| *t != tab);
    }
}

/// Where a download for `path` is written until it is complete: a name that
/// isn't in use, so files of other programs (browsers use `.part` too) stay
/// untouched.
pub(crate) fn free_part_path(path: &std::path::Path, taken: impl Fn(&std::path::Path) -> bool) -> PathBuf {
    (1u32..)
        .map(|i| {
            let mut p = path.as_os_str().to_owned();
            p.push(if i == 1 { ".part".to_string() } else { format!(".{i}.part") });
            PathBuf::from(p)
        })
        .find(|p| !taken(p) && std::fs::symlink_metadata(p).is_err())
        .expect("infinite iterator")
}

/// A file name from the server, made safe to suggest when saving.
pub(crate) fn safe_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = base
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        .take(MAX_FILE_NAME_LEN)
        .collect();
    let cleaned = cleaned.trim().trim_start_matches('.').trim();
    if cleaned.is_empty() {
        "Datei".into()
    } else {
        cleaned.to_string()
    }
}

#[derive(Clone, Serialize)]
struct UploadProgress {
    name: String,
    sent: u64,
    size: u64,
    done: bool,
}

#[derive(Clone, Serialize)]
struct ImageEvent {
    id: String,
    /// `None` if the file couldn't be shown.
    url: Option<String>,
}

fn file_name_of(path: &std::path::Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "Datei".into())
}

/// Shares a file in the chat; without `path` the user picks one.
#[tauri::command]
pub async fn share_file(app: AppState<'_>, target: TextTarget, path: Option<String>) -> Result<(), String> {
    // The server it is meant for; another tab may be in front once the
    // dialog closes, and the same person has another number there.
    let tab = app.focused();
    let server = app.with_active(tab, |a| (a.server_id(), a.generation)).ok_or("Nicht verbunden")?;
    let path = match path {
        Some(p) => PathBuf::from(p),
        None => {
            let (tx, rx) = tokio::sync::oneshot::channel();
            app.handle.dialog().file().set_title("Datei teilen").pick_file(move |p| {
                let _ = tx.send(p);
            });
            let Some(picked) = rx.await.ok().flatten() else {
                return Ok(());
            };
            picked.into_path().map_err(|e| e.to_string())?
        }
    };
    let meta = tokio::fs::metadata(&path).await.map_err(|e| format!("Datei nicht lesbar: {e}"))?;
    if !meta.is_file() {
        return Err("Nur einzelne Dateien können geteilt werden".into());
    }
    if meta.len() == 0 {
        return Err("Die Datei ist leer".into());
    }
    let name = file_name_of(&path);
    if app.with_active(tab, |a| (a.server_id(), a.generation)) != Some(server) {
        return Err("Die Verbindung hat sich geändert, bitte noch einmal teilen".into());
    }
    *app.transfers.upload.lock().unwrap() = Some(PendingUpload {
        tab,
        path,
        name: name.clone(),
        size: meta.len(),
        _temp: None,
    });
    app.send_to(tab, ClientMsg::StartUpload { target, name, size: meta.len() })
}

/// Shares a file dropped onto the page. Used on Windows, where the page gets
/// the content but not the path: the body is the file, the headers say where
/// it goes and its name (URL-encoded).
#[tauri::command]
pub async fn share_dropped(app: AppState<'_>, request: tauri::ipc::Request<'_>) -> Result<(), String> {
    const INVALID: &str = "Ungültige Anfrage";
    let tab = app.focused();
    let header = |name: &str| request.headers().get(name).and_then(|v| v.to_str().ok()).ok_or(INVALID);
    let target: TextTarget = serde_json::from_str(header("x-target")?).map_err(|_| INVALID)?;
    let name = file_name_of(std::path::Path::new(&percent_decode(header("x-name")?).ok_or(INVALID)?));
    let tauri::ipc::InvokeBody::Raw(data) = request.body() else {
        return Err(INVALID.into());
    };
    if data.is_empty() {
        return Err("Die Datei ist leer".into());
    }
    let temp = TempFile::create(data).map_err(|e| format!("Datei nicht lesbar: {e}"))?;
    let size = data.len() as u64;
    *app.transfers.upload.lock().unwrap() = Some(PendingUpload {
        tab,
        path: temp.0.clone(),
        name: name.clone(),
        size,
        _temp: Some(temp),
    });
    app.send_to(tab, ClientMsg::StartUpload { target, name, size })
}

/// Reverses JavaScript's `encodeURIComponent`.
fn percent_decode(text: &str) -> Option<String> {
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(b) = bytes.next() {
        if b == b'%' {
            let hex = [bytes.next()?, bytes.next()?];
            out.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            out.push(b);
        }
    }
    String::from_utf8(out).ok()
}

/// The server accepted the announced upload: send it.
pub fn start_upload(app: Arc<App>, tab: TabId, session: Session, token: u64) {
    let upload = {
        let mut pending = app.transfers.upload.lock().unwrap();
        // Only the server the file was announced to gets it.
        if pending.as_ref().is_none_or(|u| u.tab != tab) {
            return;
        }
        pending.take().expect("checked above")
    };
    tauri::async_runtime::spawn(async move {
        let progress = |sent: u64, done: bool| UploadProgress {
            name: upload.name.clone(),
            sent,
            size: upload.size,
            done,
        };
        let result = async {
            let file = tokio::fs::File::open(&upload.path).await?;
            let mut last = Instant::now();
            let limit = Duration::from_secs(30 + upload.size / MIN_TRANSFER_RATE);
            let sending = session.upload(token, file, upload.size, |sent| {
                if last.elapsed() >= Duration::from_millis(150) {
                    last = Instant::now();
                    app.emit("upload-progress", progress(sent, false));
                }
            });
            tokio::time::timeout(limit, sending)
                .await
                .map_err(|_| anyhow::anyhow!("Zeitüberschreitung"))?
        }
        .await;
        app.emit("upload-progress", progress(upload.size, true));
        if let Err(e) = result {
            app.notice("error", format!("{} konnte nicht gesendet werden: {e}", upload.name));
        }
    });
}

/// Returns a cached image, or asks the server for it (arrives as a "file-image" event).
#[tauri::command]
pub fn fetch_image(app: AppState, id: String) -> Option<String> {
    let tab = app.focused();
    let server = app.with_active(tab, |a| a.server_id())?;
    let cached = app.transfers.images.lock().unwrap().urls.get(&format!("{server}/{id}")).cloned();
    if let Some(url) = cached {
        app.emit_tab(tab, "file-image", ImageEvent { id, url: Some(url.clone()) });
        return Some(url);
    }
    if is_file_id(&id) && request(&app, tab, id.clone(), Destination::Inline) {
        let _ = app.send_to(tab, ClientMsg::Download { id });
    }
    None
}

/// Records a download; false if the same file is already on its way.
fn request(app: &App, tab: TabId, id: String, dest: Destination) -> bool {
    let mut downloads = app.transfers.downloads.lock().unwrap();
    let id = (tab, id);
    if downloads.get(&id).is_some_and(|(_, at)| at.elapsed() < DOWNLOAD_RETRY) {
        return false;
    }
    downloads.insert(id, (dest, Instant::now()));
    true
}

/// Asks where to save a shared file, then downloads it there.
#[tauri::command]
pub async fn save_attachment(app: AppState<'_>, id: String, name: String) -> Result<(), String> {
    if !is_file_id(&id) {
        return Err("Ungültige Datei".into());
    }
    // The server it is on; another tab may be in front once the dialog closes.
    let tab = app.focused();
    let server = app.with_active(tab, |a| a.server_id()).ok_or("Nicht verbunden")?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.handle
        .dialog()
        .file()
        .set_title("Datei speichern")
        .set_file_name(safe_name(&name))
        .save_file(move |p| {
            let _ = tx.send(p);
        });
    let Some(picked) = rx.await.ok().flatten() else {
        return Ok(());
    };
    let path = picked.into_path().map_err(|e| e.to_string())?;
    let connection = app.connection_to(&server, tab).ok_or("Nicht mehr mit diesem Server verbunden")?;
    // An explicit save always goes ahead, even if the image is still loading.
    app.transfers
        .downloads
        .lock()
        .unwrap()
        .insert((connection.tab, id.clone()), (Destination::Save { path, name }, Instant::now()));
    connection.session.send(ClientMsg::Download { id }).map_err(|e| e.to_string())
}

/// A requested file arrives; anything we didn't ask for is refused.
pub fn receive(app: Arc<App>, tab: TabId, server: String, id: String, size: u64, mut stream: RecvStream) {
    let dest = app.transfers.downloads.lock().unwrap().remove(&(tab, id.clone())).map(|(d, _)| d);
    let limit = Duration::from_secs(30 + size / MIN_TRANSFER_RATE);
    match dest {
        None => {
            let _ = stream.stop(0u32.into());
        }
        Some(Destination::ChannelFile(job)) => crate::channel_files::receive(app, job, size, stream),
        Some(Destination::Inline) => {
            if size > MAX_INLINE_IMAGE {
                let _ = stream.stop(0u32.into());
                app.emit_tab(tab, "file-image", ImageEvent { id, url: None });
                return;
            }
            tauri::async_runtime::spawn(async move {
                let mut data = Vec::with_capacity(size as usize);
                let read = tokio::time::timeout(limit, (&mut stream).take(size).read_to_end(&mut data)).await;
                // Checked again here: a malicious server could mark anything as image.
                let url = match (read, image_mime(&data)) {
                    (Ok(Ok(n)), Some(mime)) if n as u64 == size && is_safe_image(&data) => {
                        use base64::Engine;
                        let url = format!(
                            "data:{mime};base64,{}",
                            base64::engine::general_purpose::STANDARD.encode(&data)
                        );
                        app.transfers.images.lock().unwrap().insert(format!("{server}/{id}"), url.clone());
                        Some(url)
                    }
                    _ => None,
                };
                app.emit_tab(tab, "file-image", ImageEvent { id, url });
            });
        }
        Some(Destination::Save { name, .. }) if size > MAX_CONFIGURABLE_UPLOAD_BYTES => {
            let _ = stream.stop(0u32.into());
            app.notice("error", format!("{name} ist größer, als Dateien im Chat sein dürfen"));
        }
        Some(Destination::Save { path, name }) => {
            tauri::async_runtime::spawn(async move {
                // Written next to the target and renamed when complete, so a
                // failed download never destroys a file the user replaced.
                let part = free_part_path(&path, |_| false);
                let result = async {
                    let mut file = tokio::fs::OpenOptions::new().write(true).create_new(true).open(&part).await?;
                    let copied = tokio::io::copy(&mut (&mut stream).take(size), &mut file).await?;
                    file.flush().await?;
                    drop(file);
                    anyhow::ensure!(copied == size, "Übertragung unvollständig");
                    tokio::fs::rename(&part, &path).await?;
                    Ok(())
                };
                match tokio::time::timeout(limit, result).await {
                    Ok(Ok(())) => app.notice("info", format!("Gespeichert: {}", path.display())),
                    other => {
                        let _ = tokio::fs::remove_file(&part).await;
                        let reason = match other {
                            Ok(Err(e)) => e.to_string(),
                            _ => "Zeitüberschreitung".into(),
                        };
                        app.notice("error", format!("{name} konnte nicht gespeichert werden: {reason}"));
                    }
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropped_names_are_decoded_and_copies_deleted() {
        assert_eq!(percent_decode("Gr%C3%BC%C3%9Fe%20100%25.txt").as_deref(), Some("Grüße 100%.txt"));
        assert_eq!(percent_decode("%C3"), None);
        assert_eq!(percent_decode("a%2"), None);
        let temp = TempFile::create(b"abc").unwrap();
        let path = temp.0.clone();
        assert_eq!(std::fs::read(&path).unwrap(), b"abc");
        drop(temp);
        assert!(!path.exists());
    }

    #[test]
    fn part_files_never_reuse_an_existing_name() {
        let dir = std::env::temp_dir().join(format!("part-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("a.zip");
        assert_eq!(free_part_path(&target, |_| false), dir.join("a.zip.part"));
        std::fs::write(dir.join("a.zip.part"), b"from a browser").unwrap();
        assert_eq!(free_part_path(&target, |_| false), dir.join("a.zip.2.part"));
        let second = dir.join("a.zip.2.part");
        assert_eq!(free_part_path(&target, |p| p == second), dir.join("a.zip.3.part"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_lost_connection_forgets_only_its_own_requests() {
        let t = Transfers::default();
        for tab in [1, 2] {
            t.downloads.lock().unwrap().insert((tab, "x".into()), (Destination::Inline, Instant::now()));
        }
        t.connection_lost(1);
        let left: Vec<TabId> = t.downloads.lock().unwrap().keys().map(|(tab, _)| *tab).collect();
        assert_eq!(left, [2]);
    }
}

/// For callers that only have `&App`.
pub fn app_arc(app: &App) -> Arc<App> {
    app.handle.state::<Arc<App>>().inner().clone()
}
