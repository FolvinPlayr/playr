//! The shared application state ("Core") and its lifecycle.

use crate::history::PlaySession;
use crate::library::{self, Snapshot};
use crate::settings::Settings;
use crate::tools::Tools;
use crate::util::Semaphore;
use crate::{db, history, jobs, watcher, youtube};
use anyhow::{Context, Result};
use parking_lot::{Mutex, RwLock};
use rusqlite::Connection;
use serde::Serialize;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;
use crate::events::Events;

pub struct Core {
    pub events: Arc<Events>,
    pub db: Mutex<Connection>,
    pub settings: RwLock<Settings>,
    pub tools: RwLock<Tools>,
    pub snapshot: RwLock<Arc<Snapshot>>,
    /// Held while the library is being reconciled with the disk or files are moved around.
    pub scan_lock: Mutex<()>,
    pub scanning: AtomicBool,
    version: AtomicU64,
    rescan_tx: Mutex<Option<mpsc::Sender<()>>>,
    pub watcher: Mutex<Option<watcher::FsWatcher>>,
    pub yt: youtube::YtState,
    pub jobs: jobs::Jobs,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    /// The song currently playing, as last reported by the UI (saved if the app is closed).
    pub pending_play: Mutex<Option<PlaySession>>,
    /// Limits how many ffmpeg conversions run at once.
    pub heavy: Semaphore,
}

/// Same folders the first (Tauri) version of Playr used, so libraries and stats carry over.
const APP_ID: &str = "com.folvinboi.playr";

fn resolve_dirs() -> Result<(PathBuf, PathBuf)> {
    // PLAYR_DATA_DIR lets you run a separate profile (handy for testing).
    if let Some(dir) = std::env::var_os("PLAYR_DATA_DIR") {
        let dir = PathBuf::from(dir);
        return Ok((dir.clone(), dir.join("cache")));
    }
    let data = dirs::data_dir().context("no app data dir")?.join(APP_ID);
    let cache = dirs::cache_dir().map(|d| d.join(APP_ID)).unwrap_or_else(|| data.join("cache"));
    Ok((data, cache))
}

impl Core {
    pub fn init() -> Result<Arc<Core>> {
        let (data_dir, cache_dir) = resolve_dirs()?;
        std::fs::create_dir_all(&data_dir)?;
        std::fs::create_dir_all(&cache_dir)?;
        let conn = db::open(&data_dir.join("playr.db"))?;
        let settings: Settings = db::kv_get(&conn, "settings")?
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        // A song that was playing when the app last closed: store it as a "stopped" play.
        history::finalize_pending(&conn);
        let tools = Tools::detect(settings.ytdlp_path.as_deref(), settings.ffmpeg_path.as_deref());
        let events = Arc::new(Events::default());
        Ok(Arc::new(Core {
            jobs: jobs::Jobs::new(events.clone()),
            events,
            db: Mutex::new(conn),
            settings: RwLock::new(settings),
            tools: RwLock::new(tools),
            snapshot: RwLock::new(Arc::new(Snapshot::default())),
            scan_lock: Mutex::new(()),
            scanning: AtomicBool::new(false),
            version: AtomicU64::new(1),
            rescan_tx: Mutex::new(None),
            watcher: Mutex::new(None),
            yt: youtube::YtState::default(),
            data_dir,
            cache_dir,
            pending_play: Mutex::new(None),
            heavy: Semaphore::new(2),
        }))
    }

    /// Publishes what's already in the database, then scans the folders in the background.
    pub fn start(self: &Arc<Self>) {
        if let Err(e) = library::refresh(self) {
            eprintln!("initial snapshot failed: {e:#}");
        }
        let (tx, rx) = mpsc::channel::<()>();
        *self.rescan_tx.lock() = Some(tx);
        let core = self.clone();
        std::thread::Builder::new()
            .name("rescan".into())
            .spawn(move || {
                while rx.recv().is_ok() {
                    // Collapse bursts of file events into one scan.
                    while rx.recv_timeout(Duration::from_millis(400)).is_ok() {}
                    if let Err(e) = library::rescan_and_publish(&core) {
                        eprintln!("rescan failed: {e:#}");
                        core.emit("toast", serde_json::json!({ "kind": "error", "message": format!("Library scan failed: {e}") }));
                    }
                }
            })
            .expect("spawn rescan thread");
        self.request_rescan();
        watcher::restart(self);
        crate::ytplaylists::start_sync(self.clone());
    }

    pub fn request_rescan(&self) {
        if let Some(tx) = &*self.rescan_tx.lock() {
            let _ = tx.send(());
        }
    }

    pub fn next_version(&self) -> u64 {
        self.version.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.snapshot.read().clone()
    }

    pub fn track_path(&self, id: i64) -> Option<PathBuf> {
        let snap = self.snapshot();
        snap.index.get(&id).map(|&i| PathBuf::from(&snap.tracks[i].path))
    }

    pub fn save_settings(&self) -> Result<()> {
        let json = serde_json::to_string(&*self.settings.read())?;
        db::kv_set(&self.db.lock(), "settings", &json)
    }

    pub fn redetect_tools(&self) {
        let s = self.settings.read().clone();
        *self.tools.write() = Tools::detect(s.ytdlp_path.as_deref(), s.ffmpeg_path.as_deref());
    }

    /// Folders to scan: library folders (recursive) + folder playlists.
    pub fn scan_roots(&self) -> Vec<(PathBuf, bool)> {
        let mut roots: Vec<(PathBuf, bool)> = self
            .settings
            .read()
            .library_folders
            .iter()
            .map(|f| (PathBuf::from(f), true))
            .collect();
        if let Ok(pls) = library::load_playlists(&self.db.lock()) {
            for p in pls {
                for (path, recursive) in p.folders {
                    roots.push((PathBuf::from(path), recursive));
                }
            }
        }
        roots.retain(|(p, _)| p.is_dir());
        roots
    }

    pub fn emit<S: Serialize>(&self, event: &str, payload: S) {
        self.events.emit(event, payload);
    }

    /// Called when the app quits.
    pub fn on_exit(&self) {
        if let Some(session) = self.pending_play.lock().take() {
            let conn = self.db.lock();
            let _ = history::insert_session(&conn, &session.as_stopped());
            let _ = db::kv_delete(&conn, "pending_play");
        }
    }
}
