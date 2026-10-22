//! Files in channels: the transfer queue. One upload and one download run at
//! a time; every file is checked against its SHA-256, and an interrupted
//! download continues where it stopped (the `.part` file is kept).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use sha2::{Digest, Sha256};
use tauri_plugin_dialog::DialogExt;
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use voicechat_client_core::protocol::*;
use voicechat_client_core::RecvStream;

use crate::files::{self, safe_name};
use crate::{App, AppState, TabId};

/// A requested download must start arriving by then.
const START_TIMEOUT: Duration = Duration::from_secs(30);
/// Finished and failed transfers kept in the list.
const MAX_KEPT: usize = 200;

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TransferState {
    Queued,
    /// Computing the checksum before an upload.
    Hashing,
    /// Asked the server, waiting for its answer.
    Waiting,
    Running,
    /// Checking a downloaded file.
    Verifying,
    Done,
    Failed,
}

#[derive(Clone, Serialize)]
pub struct TransferView {
    id: u64,
    upload: bool,
    name: String,
    /// Where it is on this computer.
    path: String,
    size: u64,
    done: u64,
    state: TransferState,
    error: Option<String>,
    /// The server's name, to tell transfers of several tabs apart.
    server: String,
}

enum Kind {
    Upload {
        channel: ChannelId,
        folder: Option<FileEntryId>,
        sha256: Option<String>,
    },
    Download {
        channel: ChannelId,
        entry: FileEntryId,
        sha256: String,
    },
}

struct Job {
    view: TransferView,
    tab: TabId,
    kind: Kind,
    local: PathBuf,
    /// The task moving the data, to stop it on cancel.
    task: Option<tauri::async_runtime::JoinHandle<()>>,
    started: Instant,
}

impl Job {
    fn busy(&self) -> bool {
        matches!(
            self.view.state,
            TransferState::Hashing | TransferState::Waiting | TransferState::Running | TransferState::Verifying
        )
    }
}

#[derive(Default)]
pub struct Queue {
    jobs: Mutex<Vec<Job>>,
    next: AtomicU64,
}

fn part_path(path: &std::path::Path) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(".part");
    PathBuf::from(p)
}

fn emit(app: &App) {
    let list: Vec<TransferView> = app.file_queue.jobs.lock().unwrap().iter().map(|j| j.view.clone()).collect();
    app.emit("transfers", list);
}

/// Changes a job and tells the UI.
fn update(app: &App, id: u64, f: impl FnOnce(&mut Job)) {
    {
        let mut jobs = app.file_queue.jobs.lock().unwrap();
        if let Some(j) = jobs.iter_mut().find(|j| j.view.id == id) {
            f(j);
        }
    }
    emit(app);
}

fn fail(app: &App, id: u64, error: impl Into<String>) {
    let error = error.into();
    update(app, id, |j| {
        j.view.state = TransferState::Failed;
        j.view.error = Some(error);
        j.task = None;
    });
    pump(&files::app_arc(app));
}

fn add(app: &Arc<App>, tab: TabId, name: String, local: PathBuf, size: u64, kind: Kind) {
    let server = app.with_active(tab, |a| a.server.name.clone()).unwrap_or_default();
    let upload = matches!(kind, Kind::Upload { .. });
    {
        let mut jobs = app.file_queue.jobs.lock().unwrap();
        // Old finished entries make room.
        while jobs.len() >= MAX_KEPT {
            match jobs.iter().position(|j| !j.busy() && j.view.state != TransferState::Queued) {
                Some(pos) => {
                    jobs.remove(pos);
                }
                None => break,
            }
        }
        jobs.push(Job {
            view: TransferView {
                id: app.file_queue.next.fetch_add(1, Ordering::Relaxed) + 1,
                upload,
                name,
                path: local.display().to_string(),
                size,
                done: 0,
                state: TransferState::Queued,
                error: None,
                server,
            },
            tab,
            kind,
            local,
            task: None,
            started: Instant::now(),
        });
    }
    emit(app);
    pump(app);
}

/// Starts the next upload and the next download if none is running.
pub fn pump(app: &Arc<App>) {
    let mut start = Vec::new();
    {
        let mut jobs = app.file_queue.jobs.lock().unwrap();
        for upload in [true, false] {
            if jobs.iter().any(|j| j.view.upload == upload && j.busy()) {
                continue;
            }
            if let Some(j) = jobs.iter_mut().find(|j| j.view.upload == upload && j.view.state == TransferState::Queued) {
                j.view.state = if upload { TransferState::Hashing } else { TransferState::Waiting };
                j.view.error = None;
                j.started = Instant::now();
                start.push(j.view.id);
            }
        }
    }
    if start.is_empty() {
        return;
    }
    emit(app);
    for id in start {
        let is_upload = app
            .file_queue
            .jobs
            .lock()
            .unwrap()
            .iter()
            .any(|j| j.view.id == id && j.view.upload);
        if is_upload {
            start_upload(app.clone(), id);
        } else {
            start_download(app.clone(), id);
        }
    }
}

fn start_upload(app: Arc<App>, id: u64) {
    let Some(path) = app
        .file_queue
        .jobs
        .lock()
        .unwrap()
        .iter()
        .find(|j| j.view.id == id)
        .map(|j| j.local.clone())
    else {
        return;
    };
    let worker = app.clone();
    let task = tauri::async_runtime::spawn(async move {
        let app = worker;
        let hashed = async {
            let mut file = tokio::fs::File::open(&path).await?;
            let mut hash = Sha256::new();
            let mut buf = vec![0u8; 256 * 1024];
            let mut read = 0u64;
            let mut last = Instant::now();
            loop {
                let n = file.read(&mut buf).await?;
                if n == 0 {
                    break;
                }
                hash.update(&buf[..n]);
                read += n as u64;
                if last.elapsed() >= Duration::from_millis(200) {
                    last = Instant::now();
                    update(&app, id, |j| j.view.done = read);
                }
            }
            anyhow::Ok(hex::encode(hash.finalize()))
        }
        .await;
        let sha256 = match hashed {
            Ok(h) => h,
            Err(e) => return fail(&app, id, format!("Datei nicht lesbar: {e}")),
        };
        let mut request = None;
        update(&app, id, |j| {
            j.view.state = TransferState::Waiting;
            j.view.done = 0;
            if let Kind::Upload { channel, folder, sha256: s } = &mut j.kind {
                *s = Some(sha256.clone());
                request = Some((
                    j.tab,
                    ClientMsg::StartChannelUpload {
                        channel: *channel,
                        folder: *folder,
                        name: j.view.name.clone(),
                        size: j.view.size,
                        sha256,
                    },
                ));
            }
        });
        if let Some((tab, msg)) = request {
            if let Err(e) = app.send_to(tab, msg) {
                fail(&app, id, e);
            }
        }
    });
    update(&app, id, |j| j.task = Some(task));
}

/// The server accepted our announced upload: send it.
pub fn upload_ready(app: &Arc<App>, tab: TabId, token: u64) {
    let found = {
        let jobs = app.file_queue.jobs.lock().unwrap();
        jobs.iter()
            .find(|j| j.tab == tab && j.view.upload && j.view.state == TransferState::Waiting)
            .map(|j| (j.view.id, j.local.clone(), j.view.size))
    };
    let Some((id, path, size)) = found else { return };
    let Some(session) = app.with_active(tab, |a| a.session.clone()) else {
        return fail(app, id, "Nicht verbunden");
    };
    update(app, id, |j| j.view.state = TransferState::Running);
    let worker = app.clone();
    let task = tauri::async_runtime::spawn(async move {
        let app = worker;
        let result = async {
            let file = tokio::fs::File::open(&path).await?;
            let mut last = Instant::now();
            session
                .upload(token, file, size, |sent| {
                    if last.elapsed() >= Duration::from_millis(150) {
                        last = Instant::now();
                        update(&app, id, |j| j.view.done = sent);
                    }
                })
                .await
        }
        .await;
        match result {
            Ok(()) => {
                update(&app, id, |j| {
                    j.view.state = TransferState::Done;
                    j.view.done = size;
                    j.task = None;
                });
                pump(&app);
            }
            Err(e) => fail(&app, id, format!("Senden fehlgeschlagen: {e}")),
        }
    });
    update(app, id, |j| j.task = Some(task));
}

fn start_download(app: Arc<App>, id: u64) {
    let found = {
        let jobs = app.file_queue.jobs.lock().unwrap();
        jobs.iter().find(|j| j.view.id == id).and_then(|j| match j.kind {
            Kind::Download { channel, entry, .. } => Some((j.tab, channel, entry, j.local.clone(), j.view.size)),
            Kind::Upload { .. } => None,
        })
    };
    let Some((tab, channel, entry, path, size)) = found else { return };
    // Continue a download that was interrupted before.
    let offset = std::fs::metadata(part_path(&path)).map(|m| m.len()).unwrap_or(0).min(size);
    update(&app, id, |j| j.view.done = offset);
    files::expect_channel_file(&app, channel_file_stream_id(entry), id);
    if let Err(e) = app.send_to(tab, ClientMsg::DownloadChannelFile { channel, id: entry, offset }) {
        return fail(&app, id, e);
    }
    // Nothing arrives (server busy or refused without saying so): give up.
    let watcher = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(START_TIMEOUT).await;
        let waiting = watcher
            .file_queue
            .jobs
            .lock()
            .unwrap()
            .iter()
            .any(|j| j.view.id == id && j.view.state == TransferState::Waiting);
        if waiting {
            fail(&watcher, id, "Der Server hat nicht geantwortet");
        }
    });
}

/// A channel file we asked for arrives: `size` bytes from where we were.
pub fn receive(app: Arc<App>, id: u64, size: u64, mut stream: RecvStream) {
    let found = {
        let jobs = app.file_queue.jobs.lock().unwrap();
        jobs.iter()
            .find(|j| j.view.id == id && j.view.state == TransferState::Waiting)
            .and_then(|j| match &j.kind {
                Kind::Download { sha256, .. } => Some((j.local.clone(), j.view.size, sha256.clone())),
                Kind::Upload { .. } => None,
            })
    };
    let Some((path, total, sha256)) = found else {
        let _ = stream.stop(0u32.into());
        return;
    };
    update(&app, id, |j| j.view.state = TransferState::Running);
    let worker = app.clone();
    let task = tauri::async_runtime::spawn(async move {
        let app = worker;
        let part = part_path(&path);
        let received = async {
            let mut file = tokio::fs::OpenOptions::new().create(true).append(true).open(&part).await?;
            let offset = file.metadata().await?.len();
            anyhow::ensure!(offset + size == total, "Der Server schickt einen anderen Teil als erwartet");
            let mut buf = vec![0u8; 256 * 1024];
            let mut got = 0u64;
            let mut last = Instant::now();
            while got < size {
                let want = buf.len().min((size - got) as usize);
                let Some(n) = stream.read(&mut buf[..want]).await? else {
                    anyhow::bail!("Verbindung unterbrochen");
                };
                file.write_all(&buf[..n]).await?;
                got += n as u64;
                if last.elapsed() >= Duration::from_millis(150) {
                    last = Instant::now();
                    update(&app, id, |j| j.view.done = offset + got);
                }
            }
            file.flush().await?;
            anyhow::Ok(())
        }
        .await;
        if let Err(e) = received {
            // The part stays: "Erneut versuchen" continues from there.
            return fail(&app, id, format!("{e}"));
        }
        update(&app, id, |j| {
            j.view.state = TransferState::Verifying;
            j.view.done = total;
        });
        let verified = async {
            let mut file = tokio::fs::File::open(&part).await?;
            file.seek(std::io::SeekFrom::Start(0)).await?;
            let mut hash = Sha256::new();
            let mut buf = vec![0u8; 256 * 1024];
            loop {
                let n = file.read(&mut buf).await?;
                if n == 0 {
                    break;
                }
                hash.update(&buf[..n]);
            }
            anyhow::Ok(hex::encode(hash.finalize()) == sha256)
        }
        .await;
        match verified {
            Ok(true) => match tokio::fs::rename(&part, &path).await {
                Ok(()) => {
                    update(&app, id, |j| {
                        j.view.state = TransferState::Done;
                        j.task = None;
                    });
                    pump(&app);
                }
                Err(e) => fail(&app, id, format!("Speichern fehlgeschlagen: {e}")),
            },
            Ok(false) => {
                let _ = tokio::fs::remove_file(&part).await;
                fail(&app, id, "Die Datei kam beschädigt an (Prüfsumme stimmt nicht)");
            }
            Err(e) => fail(&app, id, format!("Prüfen fehlgeschlagen: {e}")),
        }
    });
    update(&app, id, |j| j.task = Some(task));
}

/// The server refused something in this tab: a transfer waiting for its
/// answer failed with that message.
pub fn server_error(app: &Arc<App>, tab: TabId, message: &str) {
    let waiting: Vec<u64> = app
        .file_queue
        .jobs
        .lock()
        .unwrap()
        .iter()
        .filter(|j| j.tab == tab && j.view.state == TransferState::Waiting)
        .map(|j| j.view.id)
        .collect();
    for id in waiting {
        fail(app, id, message);
    }
}

/// The tab's connection ended: what was running there stops.
pub fn connection_lost(app: &Arc<App>, tab: TabId) {
    let busy: Vec<u64> = app
        .file_queue
        .jobs
        .lock()
        .unwrap()
        .iter()
        .filter(|j| j.tab == tab && j.busy())
        .map(|j| j.view.id)
        .collect();
    for id in busy {
        update(app, id, |j| {
            if let Some(t) = j.task.take() {
                t.abort();
            }
        });
        fail(app, id, "Verbindung getrennt");
    }
}

fn pick_files(app: &App, title: &str) -> tokio::sync::oneshot::Receiver<Option<Vec<tauri_plugin_dialog::FilePath>>> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.handle.dialog().file().set_title(title).pick_files(move |p| {
        let _ = tx.send(p);
    });
    rx
}

/// Asks which files to upload into a channel's folder and queues them.
#[tauri::command]
pub async fn channel_files_upload(app: AppState<'_>, channel: ChannelId, folder: Option<FileEntryId>) -> Result<(), String> {
    let tab = app.focused();
    let Some(picked) = pick_files(&app, "Dateien hochladen").await.ok().flatten() else {
        return Ok(());
    };
    let app = files::app_arc(&app);
    for p in picked {
        let path = p.into_path().map_err(|e| e.to_string())?;
        let meta = tokio::fs::metadata(&path).await.map_err(|e| format!("Datei nicht lesbar: {e}"))?;
        if !meta.is_file() || meta.len() == 0 {
            continue;
        }
        let name = safe_name(&path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
        add(&app, tab, name, path, meta.len(), Kind::Upload { channel, folder, sha256: None });
    }
    Ok(())
}

/// Asks where to save a channel file and queues the download.
#[tauri::command]
pub async fn channel_files_download(
    app: AppState<'_>,
    channel: ChannelId,
    entry: FileEntryId,
    name: String,
    size: u64,
    sha256: String,
) -> Result<(), String> {
    let tab = app.focused();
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
    let app = files::app_arc(&app);
    // A different file of the same name may have left a part behind.
    let _ = tokio::fs::remove_file(part_path(&path)).await;
    add(&app, tab, safe_name(&name), path, size, Kind::Download { channel, entry, sha256 });
    Ok(())
}

#[tauri::command]
pub fn transfers_list(app: AppState) -> Vec<TransferView> {
    app.file_queue.jobs.lock().unwrap().iter().map(|j| j.view.clone()).collect()
}

/// Stops a transfer (a download's part file is deleted) or takes a queued
/// one off the list.
#[tauri::command]
pub fn transfer_cancel(app: AppState, id: u64) {
    let removed = {
        let mut jobs = app.file_queue.jobs.lock().unwrap();
        let pos = jobs.iter().position(|j| j.view.id == id);
        pos.map(|p| jobs.remove(p))
    };
    if let Some(mut job) = removed {
        if let Some(t) = job.task.take() {
            t.abort();
        }
        if !job.view.upload && job.view.state != TransferState::Done {
            let _ = std::fs::remove_file(part_path(&job.local));
        }
    }
    let app = files::app_arc(&app);
    emit(&app);
    pump(&app);
}

/// Tries a failed transfer again; a download continues where it stopped.
#[tauri::command]
pub fn transfer_retry(app: AppState, id: u64) {
    update(&app, id, |j| {
        if j.view.state == TransferState::Failed {
            j.view.state = TransferState::Queued;
            j.view.error = None;
        }
    });
    pump(&files::app_arc(&app));
}

/// Removes finished transfers from the list.
#[tauri::command]
pub fn transfers_clear(app: AppState) {
    app.file_queue
        .jobs
        .lock()
        .unwrap()
        .retain(|j| j.busy() || matches!(j.view.state, TransferState::Queued | TransferState::Failed));
    emit(&app);
}
