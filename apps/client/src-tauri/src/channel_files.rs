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
use voicechat_client_core::{RecvStream, Session};

use crate::files::{self, safe_name};
use crate::{App, AppState, TabId};

/// A requested download must start arriving by then.
const START_TIMEOUT: Duration = Duration::from_secs(30);
/// A download that delivers nothing for this long has failed.
const STALL_TIMEOUT: Duration = Duration::from_secs(60);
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
    /// The server this belongs to (`Active::server_id`): the only one it may
    /// ever go to or come from, whatever the tab is connected to by then.
    server_id: String,
    /// The connection used for the current attempt (at first only the tab
    /// it was queued in).
    tab: TabId,
    generation: u64,
    kind: Kind,
    local: PathBuf,
    /// Where a download is written until it is complete.
    part: PathBuf,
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

/// The server a transfer is for, noted before any dialog opens.
struct Target {
    tab: TabId,
    server_id: String,
    name: String,
}

fn target(app: &App) -> Result<Target, String> {
    let tab = app.focused();
    app.with_active(tab, |a| Target { tab, server_id: a.server_id(), name: a.server.name.clone() })
        .ok_or_else(|| "Nicht verbunden".to_string())
}

fn add(app: &Arc<App>, target: &Target, name: String, local: PathBuf, size: u64, kind: Kind) {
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
        let part = files::free_part_path(&local, |p| jobs.iter().any(|j| j.part == p));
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
                server: target.name.clone(),
            },
            server_id: target.server_id.clone(),
            tab: target.tab,
            generation: 0,
            kind,
            local,
            part,
            task: None,
            started: Instant::now(),
        });
    }
    emit(app);
    pump(app);
}

/// Starts the next upload and the next download if none is running. Those
/// for servers we aren't connected to keep waiting.
/// Must not be called while `App::tabs` is locked.
pub fn pump(app: &Arc<App>) {
    let connected = app.connected_servers();
    let mut start = Vec::new();
    {
        let mut jobs = app.file_queue.jobs.lock().unwrap();
        for upload in [true, false] {
            if jobs.iter().any(|j| j.view.upload == upload && j.busy()) {
                continue;
            }
            let next = |j: &&mut Job| {
                j.view.upload == upload && j.view.state == TransferState::Queued && connected.contains(&j.server_id)
            };
            if let Some(j) = jobs.iter_mut().find(next) {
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

/// Picks the connection for a job's current attempt: one to its own server,
/// or none.
fn connect_job(app: &App, id: u64) -> Option<Session> {
    let (server_id, tab) = {
        let jobs = app.file_queue.jobs.lock().unwrap();
        let j = jobs.iter().find(|j| j.view.id == id)?;
        (j.server_id.clone(), j.tab)
    };
    let c = app.connection_to(&server_id, tab)?;
    let mut jobs = app.file_queue.jobs.lock().unwrap();
    let j = jobs.iter_mut().find(|j| j.view.id == id)?;
    (j.tab, j.generation) = (c.tab, c.generation);
    Some(c.session)
}

const NOT_CONNECTED: &str = "Nicht mit diesem Server verbunden";

/// Gives up on a transfer the server doesn't answer.
fn watch_waiting(app: &Arc<App>, id: u64) {
    let attempt = Instant::now();
    if let Some(j) = app.file_queue.jobs.lock().unwrap().iter_mut().find(|j| j.view.id == id) {
        j.started = attempt;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(START_TIMEOUT).await;
        let waiting = app
            .file_queue
            .jobs
            .lock()
            .unwrap()
            .iter()
            .any(|j| j.view.id == id && j.view.state == TransferState::Waiting && j.started == attempt);
        if waiting {
            fail(&app, id, "Der Server hat nicht geantwortet");
        }
    });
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
        // Hashing may have taken minutes: look for the connection only now.
        let Some(session) = connect_job(&app, id) else {
            return fail(&app, id, NOT_CONNECTED);
        };
        let mut request = None;
        update(&app, id, |j| {
            j.view.state = TransferState::Waiting;
            j.view.done = 0;
            if let Kind::Upload { channel, folder, sha256: s } = &mut j.kind {
                *s = Some(sha256.clone());
                request = Some(ClientMsg::StartChannelUpload {
                    channel: *channel,
                    folder: *folder,
                    name: j.view.name.clone(),
                    size: j.view.size,
                    sha256,
                });
            }
        });
        if let Some(msg) = request {
            watch_waiting(&app, id);
            if let Err(e) = session.send(msg) {
                fail(&app, id, e.to_string());
            }
        }
    });
    update(&app, id, |j| j.task = Some(task));
}

/// The server accepted our announced upload: send it over the connection it
/// answered on. Called with `App::tabs` locked.
pub fn upload_ready(app: &Arc<App>, tab: TabId, generation: u64, session: Session, token: u64) {
    let found = {
        let jobs = app.file_queue.jobs.lock().unwrap();
        jobs.iter()
            .find(|j| {
                (j.tab, j.generation) == (tab, generation) && j.view.upload && j.view.state == TransferState::Waiting
            })
            .map(|j| (j.view.id, j.local.clone(), j.view.size))
    };
    let Some((id, path, size)) = found else { return };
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
            Kind::Download { channel, entry, .. } => Some((channel, entry, j.part.clone(), j.view.size)),
            Kind::Upload { .. } => None,
        })
    };
    let Some((channel, entry, part, size)) = found else { return };
    let Some(session) = connect_job(&app, id) else {
        return fail(&app, id, NOT_CONNECTED);
    };
    let Some(tab) = app.file_queue.jobs.lock().unwrap().iter().find(|j| j.view.id == id).map(|j| j.tab) else {
        return;
    };
    // Continue a download that was interrupted before.
    let offset = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0).min(size);
    update(&app, id, |j| j.view.done = offset);
    files::expect_channel_file(&app, tab, channel_file_stream_id(entry), id);
    watch_waiting(&app, id);
    if let Err(e) = session.send(ClientMsg::DownloadChannelFile { channel, id: entry, offset }) {
        fail(&app, id, e.to_string());
    }
}

/// A channel file we asked for arrives: `size` bytes from where we were.
pub fn receive(app: Arc<App>, id: u64, size: u64, mut stream: RecvStream) {
    let found = {
        let jobs = app.file_queue.jobs.lock().unwrap();
        jobs.iter()
            .find(|j| j.view.id == id && j.view.state == TransferState::Waiting)
            .and_then(|j| match &j.kind {
                Kind::Download { sha256, .. } => Some((j.local.clone(), j.part.clone(), j.view.size, sha256.clone())),
                Kind::Upload { .. } => None,
            })
    };
    let Some((path, part, total, sha256)) = found else {
        let _ = stream.stop(0u32.into());
        return;
    };
    update(&app, id, |j| j.view.state = TransferState::Running);
    let worker = app.clone();
    let task = tauri::async_runtime::spawn(async move {
        let app = worker;
        let received = async {
            let mut file = tokio::fs::OpenOptions::new().create(true).append(true).open(&part).await?;
            let offset = file.metadata().await?.len();
            anyhow::ensure!(total.checked_sub(offset) == Some(size), "Der Server schickt einen anderen Teil als erwartet");
            let mut buf = vec![0u8; 256 * 1024];
            let mut got = 0u64;
            let mut last = Instant::now();
            while got < size {
                let want = buf.len().min((size - got) as usize);
                let read = tokio::time::timeout(STALL_TIMEOUT, stream.read(&mut buf[..want])).await;
                let read = read.map_err(|_| anyhow::anyhow!("Der Server schickt nichts mehr"))?;
                let Some(n) = read? else {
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
/// answer failed with that message. Must not be called while `App::tabs` is
/// locked.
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
    let target = target(&app)?;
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
        add(&app, &target, name, path, meta.len(), Kind::Upload { channel, folder, sha256: None });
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
    let target = target(&app)?;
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
    add(&app, &target, safe_name(&name), path, size, Kind::Download { channel, entry, sha256 });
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
            let _ = std::fs::remove_file(&job.part);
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
