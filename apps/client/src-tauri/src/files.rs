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
pub fn expect_channel_file(app: &App, stream_id: String, job: u64) {
    app.transfers
        .downloads
        .lock()
        .unwrap()
        .insert(stream_id, (Destination::ChannelFile(job), Instant::now()));
}

struct PendingUpload {
    /// The tab (server) the file was announced to.
    tab: TabId,
    path: PathBuf,
    name: String,
    size: u64,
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
    downloads: Mutex<HashMap<String, (Destination, Instant)>>,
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
    *app.transfers.upload.lock().unwrap() = Some(PendingUpload {
        tab: app.focused(),
        path,
        name: name.clone(),
        size: meta.len(),
    });
    app.send(ClientMsg::StartUpload {
        target,
        name,
        size: meta.len(),
    })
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
    if let Some(url) = app.transfers.images.lock().unwrap().urls.get(&id) {
        return Some(url.clone());
    }
    if is_file_id(&id) && request(&app, id.clone(), Destination::Inline) {
        let _ = app.send(ClientMsg::Download { id });
    }
    None
}

/// Records a download; false if the same file is already on its way.
fn request(app: &App, id: String, dest: Destination) -> bool {
    let mut downloads = app.transfers.downloads.lock().unwrap();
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
    // An explicit save always goes ahead, even if the image is still loading.
    app.transfers
        .downloads
        .lock()
        .unwrap()
        .insert(id.clone(), (Destination::Save { path, name }, Instant::now()));
    app.send(ClientMsg::Download { id })
}

/// A requested file arrives; anything we didn't ask for is refused.
pub fn receive(app: Arc<App>, id: String, size: u64, mut stream: RecvStream) {
    let dest = app.transfers.downloads.lock().unwrap().remove(&id).map(|(d, _)| d);
    let limit = Duration::from_secs(30 + size / MIN_TRANSFER_RATE);
    match dest {
        None => {
            let _ = stream.stop(0u32.into());
        }
        Some(Destination::ChannelFile(job)) => crate::channel_files::receive(app, job, size, stream),
        Some(Destination::Inline) => {
            if size > MAX_INLINE_IMAGE {
                let _ = stream.stop(0u32.into());
                app.emit("file-image", ImageEvent { id, url: None });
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
                        app.transfers.images.lock().unwrap().insert(id.clone(), url.clone());
                        Some(url)
                    }
                    _ => None,
                };
                app.emit("file-image", ImageEvent { id, url });
            });
        }
        Some(Destination::Save { path, name }) => {
            tauri::async_runtime::spawn(async move {
                // Written next to the target and renamed when complete, so a
                // failed download never destroys a file the user replaced.
                let mut part = path.clone().into_os_string();
                part.push(".part");
                let part = PathBuf::from(part);
                let result = async {
                    let mut file = tokio::fs::File::create(&part).await?;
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

/// For callers that only have `&App`.
pub fn app_arc(app: &App) -> Arc<App> {
    app.handle.state::<Arc<App>>().inner().clone()
}
