//! Commands the UI can call.

use crate::app_state::Core;
use crate::fileops::{self, BatchResult, TagWriteRequest};
use crate::history::{self, PlaySession, RecordedPlay, StatsOut};
use crate::jobs::Job;
use crate::library::{self, ScanReport, Snapshot, TrackOut};
use crate::settings::Settings;
use crate::tools::{self, ToolStatus};
use crate::youtube::{self, DownloadRequest, Prepared, SearchResult};
use crate::{naming, tags, util, watcher};
use anyhow::{bail, Context};
use rusqlite::params;
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

type Res<T> = Result<T, String>;
type CoreState<'a> = State<'a, Arc<Core>>;

/// Runs blocking work off the UI thread and turns errors into readable strings.
async fn blocking<T, F>(f: F) -> Res<T>
where
    F: FnOnce() -> anyhow::Result<T> + Send + 'static,
    T: Send + 'static,
{
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{e:#}"))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Bootstrap {
    settings: Settings,
    has_ytdlp: bool,
    has_ffmpeg: bool,
    platform: &'static str,
    version: &'static str,
    data_dir: String,
}

#[tauri::command]
pub async fn bootstrap(core: CoreState<'_>) -> Res<Bootstrap> {
    let tools = core.tools.read().clone();
    Ok(Bootstrap {
        settings: core.settings.read().clone(),
        has_ytdlp: tools.ytdlp.is_some(),
        has_ffmpeg: tools.ffmpeg.is_some(),
        platform: std::env::consts::OS,
        version: env!("CARGO_PKG_VERSION"),
        data_dir: util::path_str(&core.data_dir),
    })
}

#[tauri::command]
pub async fn get_library(core: CoreState<'_>) -> Res<Arc<Snapshot>> {
    Ok(core.snapshot())
}

#[tauri::command]
pub async fn rescan(core: CoreState<'_>) -> Res<ScanReport> {
    let core = core.inner().clone();
    blocking(move || library::rescan_and_publish(&core)).await
}

#[tauri::command]
pub async fn pick_folder(app: AppHandle, title: Option<String>, start: Option<String>) -> Res<Option<String>> {
    blocking(move || {
        let mut dialog = app.dialog().file();
        if let Some(t) = title {
            dialog = dialog.set_title(t);
        }
        if let Some(s) = start.filter(|s| Path::new(s).is_dir()) {
            dialog = dialog.set_directory(s);
        }
        Ok(dialog.blocking_pick_folder().and_then(|p| p.into_path().ok()).map(|p| util::path_str(&p)))
    })
    .await
}

#[tauri::command]
pub async fn pick_file(app: AppHandle, title: Option<String>, images: bool) -> Res<Option<String>> {
    blocking(move || {
        let mut dialog = app.dialog().file();
        if let Some(t) = title {
            dialog = dialog.set_title(t);
        }
        if images {
            dialog = dialog.add_filter("Images", &["jpg", "jpeg", "png", "webp", "bmp", "gif"]);
        }
        Ok(dialog.blocking_pick_file().and_then(|p| p.into_path().ok()).map(|p| util::path_str(&p)))
    })
    .await
}

fn after_folders_changed(core: &Arc<Core>) {
    watcher::restart(core);
    core.request_rescan();
    let _ = library::refresh(core);
}

#[tauri::command]
pub async fn add_library_folder(core: CoreState<'_>, path: String) -> Res<Settings> {
    let core = core.inner().clone();
    blocking(move || {
        if !Path::new(&path).is_dir() {
            bail!("That folder doesn't exist.");
        }
        {
            let mut s = core.settings.write();
            if !s.library_folders.iter().any(|f| util::path_key(f) == util::path_key(&path)) {
                s.library_folders.push(path);
            }
        }
        core.save_settings()?;
        after_folders_changed(&core);
        Ok(core.settings.read().clone())
    })
    .await
}

#[tauri::command]
pub async fn remove_library_folder(core: CoreState<'_>, path: String) -> Res<Settings> {
    let core = core.inner().clone();
    blocking(move || {
        core.settings.write().library_folders.retain(|f| util::path_key(f) != util::path_key(&path));
        core.save_settings()?;
        after_folders_changed(&core);
        Ok(core.settings.read().clone())
    })
    .await
}

#[tauri::command]
pub async fn pick_folders(app: AppHandle, title: Option<String>) -> Res<Vec<String>> {
    blocking(move || {
        let mut dialog = app.dialog().file();
        if let Some(t) = title {
            dialog = dialog.set_title(t);
        }
        Ok(dialog
            .blocking_pick_folders()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|p| p.into_path().ok())
            .map(|p| util::path_str(&p))
            .collect())
    })
    .await
}

/// Creates a playlist from one or more folders.
#[tauri::command]
pub async fn add_playlist(core: CoreState<'_>, paths: Vec<String>, recursive: bool, name: Option<String>) -> Res<i64> {
    let core = core.inner().clone();
    blocking(move || {
        if paths.is_empty() {
            bail!("Pick at least one folder.");
        }
        if let Some(missing) = paths.iter().find(|p| !Path::new(p).is_dir()) {
            bail!("The folder {missing} doesn't exist.");
        }
        let name = name
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| library::folder_name(&paths[0]));
        let id = library::create_playlist(&core.db.lock(), &name, &paths, recursive)?;
        after_folders_changed(&core);
        Ok(id)
    })
    .await
}

#[tauri::command]
pub async fn add_playlist_folders(core: CoreState<'_>, id: i64, paths: Vec<String>) -> Res<()> {
    let core = core.inner().clone();
    blocking(move || {
        {
            let conn = core.db.lock();
            for path in &paths {
                if !Path::new(path).is_dir() {
                    bail!("The folder {path} doesn't exist.");
                }
                conn.execute(
                    "INSERT OR IGNORE INTO playlist_folders (playlist_id, path, recursive) VALUES (?1, ?2, 1)",
                    params![id, path],
                )?;
            }
        }
        after_folders_changed(&core);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn remove_playlist_folder(core: CoreState<'_>, id: i64, path: String) -> Res<()> {
    let core = core.inner().clone();
    blocking(move || {
        {
            let conn = core.db.lock();
            let count: i64 = conn.query_row("SELECT COUNT(*) FROM playlist_folders WHERE playlist_id = ?1", params![id], |r| r.get(0))?;
            if count <= 1 {
                bail!("A playlist needs at least one folder. Remove the playlist instead.");
            }
            conn.execute("DELETE FROM playlist_folders WHERE playlist_id = ?1 AND path = ?2", params![id, path])?;
        }
        after_folders_changed(&core);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn set_playlist_folder_recursive(core: CoreState<'_>, id: i64, path: String, recursive: bool) -> Res<()> {
    let core = core.inner().clone();
    blocking(move || {
        core.db.lock().execute(
            "UPDATE playlist_folders SET recursive = ?3 WHERE playlist_id = ?1 AND path = ?2",
            params![id, path, recursive as i64],
        )?;
        after_folders_changed(&core);
        Ok(())
    })
    .await
}

/// Turns every sub-folder (that contains songs) of `parent` into its own playlist.
#[tauri::command]
pub async fn add_subfolder_playlists(core: CoreState<'_>, parent: String) -> Res<u32> {
    let core = core.inner().clone();
    blocking(move || {
        let mut added = 0;
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(&parent)
            .context("can't read that folder")?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        for dir in dirs {
            let has_songs = walkdir::WalkDir::new(&dir)
                .into_iter()
                .flatten()
                .any(|e| e.file_type().is_file() && util::is_song_path(e.path()));
            if !has_songs {
                continue;
            }
            let path = util::path_str(&dir);
            let conn = core.db.lock();
            if library::playlist_exists(&conn, &path) {
                continue;
            }
            library::create_playlist(&conn, &library::folder_name(&path), &[path.clone()], true)?;
            added += 1;
        }
        after_folders_changed(&core);
        Ok(added)
    })
    .await
}

#[tauri::command]
pub async fn remove_playlist(core: CoreState<'_>, id: i64) -> Res<()> {
    let core = core.inner().clone();
    blocking(move || {
        core.db.lock().execute("DELETE FROM playlists WHERE id = ?1", params![id])?;
        let _ = std::fs::remove_file(playlist_image_path(&core, id));
        after_folders_changed(&core);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn rename_playlist(core: CoreState<'_>, id: i64, name: String) -> Res<()> {
    let core = core.inner().clone();
    blocking(move || {
        core.db.lock().execute("UPDATE playlists SET name = ?2 WHERE id = ?1", params![id, name.trim()])?;
        library::refresh(&core)
    })
    .await
}

pub fn playlist_image_path(core: &Core, id: i64) -> PathBuf {
    core.data_dir.join("playlist-images").join(format!("{id}.jpg"))
}

/// Sets (image file path) or clears (None) a playlist's own picture.
#[tauri::command]
pub async fn set_playlist_image(core: CoreState<'_>, id: i64, path: Option<String>) -> Res<()> {
    let core = core.inner().clone();
    blocking(move || {
        let target = playlist_image_path(&core, id);
        let stamp = match path {
            Some(p) => {
                let bytes = std::fs::read(&p).context("can't read that image")?;
                let jpeg = tags::to_cover_jpeg(&bytes, 1200, true)?;
                std::fs::create_dir_all(target.parent().unwrap())?;
                std::fs::write(&target, jpeg)?;
                Some(util::now())
            }
            None => {
                let _ = std::fs::remove_file(&target);
                None
            }
        };
        core.db.lock().execute("UPDATE playlists SET image = ?2 WHERE id = ?1", params![id, stamp])?;
        library::refresh(&core)
    })
    .await
}

#[tauri::command]
pub async fn update_settings(core: CoreState<'_>, patch: serde_json::Value) -> Res<Settings> {
    let core = core.inner().clone();
    blocking(move || {
        let old = core.settings.read().clone();
        let mut value = serde_json::to_value(&old)?;
        if let (Some(target), Some(changes)) = (value.as_object_mut(), patch.as_object()) {
            for (k, v) in changes {
                target.insert(k.clone(), v.clone());
            }
        }
        let new: Settings = serde_json::from_value(value)?;
        *core.settings.write() = new.clone();
        core.save_settings()?;
        if old.ytdlp_path != new.ytdlp_path || old.ffmpeg_path != new.ffmpeg_path {
            core.redetect_tools();
        }
        if old.prefer_tag_artist != new.prefer_tag_artist {
            library::refresh(&core)?;
        }
        Ok(new)
    })
    .await
}

#[tauri::command]
pub async fn record_play(core: CoreState<'_>, session: PlaySession) -> Res<Option<RecordedPlay>> {
    let core = core.inner().clone();
    blocking(move || history::record(&core, &session)).await
}

#[tauri::command]
pub async fn play_heartbeat(core: CoreState<'_>, session: Option<PlaySession>) -> Res<()> {
    let core = core.inner().clone();
    blocking(move || {
        history::heartbeat(&core, session);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn set_rating(core: CoreState<'_>, ids: Vec<i64>, rating: Option<f64>) -> Res<Vec<RecordedPlay>> {
    let core = core.inner().clone();
    blocking(move || history::set_manual_rating(&core, &ids, rating)).await
}

#[tauri::command]
pub async fn reset_stats(core: CoreState<'_>, ids: Vec<i64>) -> Res<Vec<RecordedPlay>> {
    let core = core.inner().clone();
    blocking(move || history::reset_stats(&core, &ids)).await
}

#[tauri::command]
pub async fn get_stats(core: CoreState<'_>, days: Option<u32>) -> Res<StatsOut> {
    let core = core.inner().clone();
    blocking(move || history::overview(&core, days)).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackDetails {
    track: TrackOut,
    info: tags::FileInfo,
    plays: Vec<history::PlayRow>,
}

#[tauri::command]
pub async fn track_details(core: CoreState<'_>, id: i64) -> Res<TrackDetails> {
    let core = core.inner().clone();
    blocking(move || {
        let snap = core.snapshot();
        let track = snap.index.get(&id).map(|&i| snap.tracks[i].clone()).context("song not found")?;
        let ffprobe = core.tools.read().ffprobe.clone();
        let info = tags::read_info(Path::new(&track.path), ffprobe.as_deref());
        let plays = history::recent_plays_for(&core.db.lock(), id, 60)?;
        Ok(TrackDetails { track, info, plays })
    })
    .await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TagsOut {
    id: i64,
    file_name: String,
    ext: String,
    /// Tags can be edited (lofty, or ffmpeg for WebM/MKV).
    writable: bool,
    /// Cover art can be changed.
    cover_writable: bool,
    info: tags::FileInfo,
    /// What the file name says (band/title), for the "fill from file name" helper.
    name_band: Option<String>,
    name_title: String,
}

#[tauri::command]
pub async fn read_tags(core: CoreState<'_>, ids: Vec<i64>) -> Res<Vec<TagsOut>> {
    let core = core.inner().clone();
    blocking(move || {
        let snap = core.snapshot();
        let tools = core.tools.read().clone();
        let mut out = Vec::new();
        for id in ids {
            let Some(t) = snap.index.get(&id).map(|&i| &snap.tracks[i]) else { continue };
            let lofty = tags::lofty_writable(&t.ext);
            let parsed = naming::parse_single(library::file_stem(&t.file_name));
            out.push(TagsOut {
                id,
                file_name: t.file_name.clone(),
                ext: t.ext.clone(),
                writable: lofty || tools.ffmpeg.is_some(),
                cover_writable: lofty,
                info: tags::read_info(Path::new(&t.path), tools.ffprobe.as_deref()),
                name_band: parsed.band,
                name_title: parsed.title,
            });
        }
        Ok(out)
    })
    .await
}

#[tauri::command]
pub async fn write_tags(core: CoreState<'_>, req: TagWriteRequest) -> Res<BatchResult> {
    let core = core.inner().clone();
    blocking(move || {
        if req.ids.len() > 8 {
            let job = core.jobs.start("tags", &format!("Editing {} songs", req.ids.len()));
            let result = fileops::write_tags_batch(&core, &req, Some(&job));
            match &result {
                Ok(r) => core.jobs.done(&job, format!("Updated {} songs", r.done), None),
                Err(e) => core.jobs.fail(&job, format!("{e:#}")),
            }
            result
        } else {
            fileops::write_tags_batch(&core, &req, None)
        }
    })
    .await
}

/// A small JPEG preview (data: URL) of an image file the user picked.
#[tauri::command]
pub async fn image_preview(path: String) -> Res<String> {
    blocking(move || {
        let bytes = std::fs::read(&path).context("can't read that image")?;
        let jpeg = tags::to_cover_jpeg(&bytes, 400, false)?;
        Ok(format!("data:image/jpeg;base64,{}", util::base64(&jpeg)))
    })
    .await
}

#[tauri::command]
pub async fn rename_track(core: CoreState<'_>, id: i64, name: String) -> Res<String> {
    let core = core.inner().clone();
    blocking(move || fileops::rename_track(&core, id, &name)).await
}

#[tauri::command]
pub async fn convert_tracks(core: CoreState<'_>, ids: Vec<i64>, quality: Option<String>, delete_original: bool) -> Res<u64> {
    let core = core.inner().clone();
    core.tools.read().require_ffmpeg().map_err(|e| e.to_string())?;
    let quality = quality.unwrap_or_else(|| core.settings.read().mp3_quality.clone());
    let title = if ids.len() == 1 { "Converting 1 song to MP3".to_string() } else { format!("Converting {} songs to MP3", ids.len()) };
    let job = core.jobs.start("convert", &title);
    let id = job.id;
    std::thread::spawn(move || match fileops::convert_to_mp3(&core, &ids, &quality, delete_original, &job) {
        Ok(r) => {
            let mut msg = format!("Converted {} song{}", r.done, if r.done == 1 { "" } else { "s" });
            if !r.errors.is_empty() {
                msg.push_str(&format!(" · {} failed: {}", r.errors.len(), r.errors.join("; ")));
            }
            if job.cancelled() {
                core.jobs.fail(&job, "cancelled");
            } else {
                core.jobs.done(&job, msg, None);
            }
        }
        Err(e) => core.jobs.fail(&job, format!("{e:#}")),
    });
    Ok(id)
}

#[tauri::command]
pub async fn delete_tracks(core: CoreState<'_>, ids: Vec<i64>) -> Res<BatchResult> {
    let core = core.inner().clone();
    blocking(move || fileops::delete_tracks(&core, &ids)).await
}

#[tauri::command]
pub async fn move_tracks(core: CoreState<'_>, ids: Vec<i64>, dest: String, copy: bool) -> Res<BatchResult> {
    let core = core.inner().clone();
    blocking(move || fileops::move_tracks(&core, &ids, Path::new(&dest), copy)).await
}

#[tauri::command]
pub async fn reveal_path(app: AppHandle, path: String) -> Res<()> {
    app.opener().reveal_item_in_dir(&path).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn open_folder(app: AppHandle, path: String) -> Res<()> {
    app.opener().open_path(&path, None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn open_url(app: AppHandle, url: String) -> Res<()> {
    if !url.starts_with("https://") {
        return Err("Only https links can be opened.".into());
    }
    app.opener().open_url(&url, None::<&str>).map_err(|e| e.to_string())
}

/// Treats band `from_key` as `into_name` from now on (e.g. a typo variant).
#[tauri::command]
pub async fn merge_band(core: CoreState<'_>, from_key: String, into_name: String) -> Res<()> {
    let core = core.inner().clone();
    blocking(move || {
        let from_key = naming::band_key(&from_key);
        if from_key.is_empty() || naming::band_key(&into_name) == from_key {
            bail!("Pick a different band to merge into.");
        }
        {
            let conn = core.db.lock();
            // Anything that was merged into `from` now goes straight to the new target.
            let existing: Vec<(String, String)> = {
                let mut stmt = conn.prepare("SELECT alias_key, target_name FROM band_aliases")?;
                let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
                rows
            };
            for (alias, target) in existing {
                if naming::band_key(&target) == from_key {
                    conn.execute("UPDATE band_aliases SET target_name = ?2 WHERE alias_key = ?1", params![alias, into_name])?;
                }
            }
            conn.execute(
                "INSERT INTO band_aliases (alias_key, target_name) VALUES (?1, ?2) \
                 ON CONFLICT(alias_key) DO UPDATE SET target_name = excluded.target_name",
                params![from_key, into_name.trim()],
            )?;
            conn.execute("DELETE FROM band_aliases WHERE alias_key = ?1", params![naming::band_key(&into_name)])?;
        }
        library::refresh(&core)
    })
    .await
}

#[tauri::command]
pub async fn unmerge_band(core: CoreState<'_>, alias_key: String) -> Res<()> {
    let core = core.inner().clone();
    blocking(move || {
        core.db.lock().execute("DELETE FROM band_aliases WHERE alias_key = ?1", params![alias_key])?;
        library::refresh(&core)
    })
    .await
}

#[tauri::command]
pub async fn yt_search(core: CoreState<'_>, query: String, kind: Option<String>) -> Res<Vec<SearchResult>> {
    let ytdlp = core.tools.read().ytdlp.clone();
    blocking(move || youtube::search(&query, kind.as_deref().unwrap_or("song"), ytdlp.as_deref())).await
}

#[tauri::command]
pub async fn yt_prepare(core: CoreState<'_>, video_id: String) -> Res<Prepared> {
    let core = core.inner().clone();
    blocking(move || youtube::prepare(&core, &video_id)).await
}

#[tauri::command]
pub async fn yt_download(core: CoreState<'_>, req: DownloadRequest) -> Res<u64> {
    let core = core.inner().clone();
    core.tools.read().require_ytdlp().map_err(|e| e.to_string())?;
    if req.format != "original" {
        core.tools.read().require_ffmpeg().map_err(|e| e.to_string())?;
    }
    {
        let mut s = core.settings.write();
        s.download_folder = Some(req.folder.clone());
        s.download_format = req.format.clone();
        s.embed_cover = req.embed_cover;
    }
    let _ = core.save_settings();
    let job = core.jobs.start("download", &req.file_name);
    let id = job.id;
    std::thread::spawn(move || match youtube::download(&core, req, &job) {
        Ok(path) => {
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            core.jobs.done(&job, format!("Saved as {name}"), Some(util::path_str(&path)));
        }
        Err(e) => core.jobs.fail(&job, format!("{e:#}")),
    });
    Ok(id)
}

#[tauri::command]
pub async fn default_download_name(core: CoreState<'_>, artist: String, title: String) -> Res<String> {
    Ok(youtube::default_file_name(&core, &artist, &title))
}

#[tauri::command]
pub async fn list_jobs(core: CoreState<'_>) -> Res<Vec<Job>> {
    Ok(core.jobs.list())
}

#[tauri::command]
pub async fn cancel_job(core: CoreState<'_>, id: u64) -> Res<()> {
    core.jobs.cancel(id);
    Ok(())
}

#[tauri::command]
pub async fn clear_jobs(core: CoreState<'_>) -> Res<()> {
    core.jobs.clear_finished();
    Ok(())
}

#[tauri::command]
pub async fn check_tools(core: CoreState<'_>) -> Res<Vec<ToolStatus>> {
    let core = core.inner().clone();
    blocking(move || {
        core.redetect_tools();
        Ok(core.tools.read().status())
    })
    .await
}

#[tauri::command]
pub async fn update_ytdlp(core: CoreState<'_>) -> Res<String> {
    let core = core.inner().clone();
    blocking(move || {
        let ytdlp = core.tools.read().require_ytdlp()?.to_path_buf();
        let out = tools::command(&ytdlp).arg("-U").output()?;
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        Ok(text.trim().to_string())
    })
    .await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FolderOption {
    path: String,
    label: String,
    songs: usize,
    /// "library", "playlist" or "folder"
    kind: String,
}

/// Folders offered when downloading or moving songs.
#[tauri::command]
pub async fn folder_options(core: CoreState<'_>) -> Res<Vec<FolderOption>> {
    let core = core.inner().clone();
    blocking(move || {
        let snap = core.snapshot();
        let roots = core.settings.read().library_folders.clone();
        let mut counts: HashMap<String, (String, usize)> = HashMap::new();
        for t in &snap.tracks {
            counts.entry(util::path_key(&t.folder)).or_insert_with(|| (t.folder.clone(), 0)).1 += 1;
        }
        let mut options: Vec<FolderOption> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let label_for = |path: &str| -> String {
            for root in &roots {
                if util::folder_in(path, root, true) {
                    let root_name = library::folder_name(root);
                    let rel = Path::new(path).strip_prefix(root).map(util::path_str).unwrap_or_default();
                    return if rel.is_empty() { root_name } else { format!("{root_name} › {}", rel.replace(['\\', '/'], " › ")) };
                }
            }
            library::folder_name(path)
        };
        let mut push = |path: String, kind: &str, options: &mut Vec<FolderOption>| {
            let key = util::path_key(&path);
            if !seen.insert(key.clone()) {
                return;
            }
            let songs = counts.get(&key).map(|c| c.1).unwrap_or(0);
            options.push(FolderOption { label: label_for(&path), path, songs, kind: kind.into() });
        };
        for p in &snap.playlists {
            for f in &p.folders {
                push(f.path.clone(), "playlist", &mut options);
            }
        }
        for root in &roots {
            push(root.clone(), "library", &mut options);
            if let Ok(entries) = std::fs::read_dir(root) {
                let mut subs: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
                subs.sort();
                for s in subs {
                    let name = s.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                    if !name.starts_with('.') {
                        push(util::path_str(&s), "folder", &mut options);
                    }
                }
            }
        }
        let mut rest: Vec<(String, String)> = counts.values().map(|(p, _)| (util::path_key(p), p.clone())).collect();
        rest.sort();
        for (_, p) in rest {
            push(p, "folder", &mut options);
        }
        Ok(options)
    })
    .await
}

#[tauri::command]
pub async fn waveform(core: CoreState<'_>, id: i64) -> Res<tauri::ipc::Response> {
    let core = core.inner().clone();
    blocking(move || crate::extras::waveform(&core, id)).await.map(tauri::ipc::Response::new)
}

#[tauri::command]
pub async fn cover_suggestions(artist: String, title: String) -> Res<Vec<crate::extras::CoverSuggestion>> {
    blocking(move || Ok(crate::extras::suggest(&artist, &title))).await
}

#[tauri::command]
pub async fn fetch_cover(core: CoreState<'_>, url: String) -> Res<String> {
    let core = core.inner().clone();
    blocking(move || crate::extras::fetch_cover(&core, &url).map(|p| util::path_str(&p))).await
}
