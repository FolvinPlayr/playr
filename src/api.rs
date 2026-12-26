//! Everything the interface can ask the library to do. These block (disk, network, converting), so
//! the interface runs them on worker threads.

use crate::app_state::Core;
use crate::fileops::{self, BatchResult, TagWriteRequest};
use crate::history::{self, RecordedPlay, StatsOut};
use crate::library::{self, ScanReport, TrackOut};
use crate::settings::Settings;
use crate::tools::{self, ToolStatus};
use crate::youtube::{self, DownloadRequest, SearchResult};
use crate::player::{Item, OnlineItem};
use crate::{installer, myplaylists, naming, spotify, tags, util, watcher, ytapi, ytplaylists, ytweb};
use anyhow::{bail, Context};
use rusqlite::params;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

type Res<T> = Result<T, String>;

/// Runs the work and turns errors into readable strings.
fn run<T>(work: impl FnOnce() -> anyhow::Result<T>) -> Res<T> {
    work().map_err(|e| format!("{e:#}"))
}

pub fn rescan(core: &Arc<Core>) -> Res<ScanReport> {
    run(|| library::rescan_and_publish(core))
}

/// Native "choose a folder" dialog (blocks until the user answers).
pub fn pick_folder(title: Option<String>, start: Option<String>) -> Option<String> {
    let mut dialog = rfd::FileDialog::new();
    if let Some(t) = title {
        dialog = dialog.set_title(t);
    }
    if let Some(s) = start.filter(|s| Path::new(s).is_dir()) {
        dialog = dialog.set_directory(s);
    }
    dialog.pick_folder().map(|p| util::path_str(&p))
}

pub fn pick_file(title: Option<String>, images: bool) -> Option<String> {
    let mut dialog = rfd::FileDialog::new();
    if let Some(t) = title {
        dialog = dialog.set_title(t);
    }
    if images {
        dialog = dialog.add_filter("Images", &["jpg", "jpeg", "png", "webp", "bmp", "gif"]);
    }
    dialog.pick_file().map(|p| util::path_str(&p))
}

fn after_folders_changed(core: &Arc<Core>) {
    watcher::restart(core);
    core.request_rescan();
    let _ = library::refresh(core);
}

pub fn add_library_folder(core: &Arc<Core>, path: String) -> Res<Settings> {
    run(|| {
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
        after_folders_changed(core);
        Ok(core.settings.read().clone())
    })
}

pub fn remove_library_folder(core: &Arc<Core>, path: String) -> Res<Settings> {
    run(|| {
        core.settings.write().library_folders.retain(|f| util::path_key(f) != util::path_key(&path));
        core.save_settings()?;
        after_folders_changed(core);
        Ok(core.settings.read().clone())
    })
}

pub fn pick_folders(title: Option<String>) -> Vec<String> {
    let mut dialog = rfd::FileDialog::new();
    if let Some(t) = title {
        dialog = dialog.set_title(t);
    }
    dialog.pick_folders().unwrap_or_default().iter().map(|p| util::path_str(p)).collect()
}

/// Creates a playlist from one or more folders.
pub fn add_playlist(core: &Arc<Core>, paths: Vec<String>, recursive: bool, name: Option<String>) -> Res<i64> {
    run(|| {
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
        after_folders_changed(core);
        Ok(id)
    })
}

pub fn add_playlist_folders(core: &Arc<Core>, id: i64, paths: Vec<String>) -> Res<()> {
    run(|| {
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
        after_folders_changed(core);
        Ok(())
    })
}

pub fn remove_playlist_folder(core: &Arc<Core>, id: i64, path: String) -> Res<()> {
    run(|| {
        {
            let conn = core.db.lock();
            let count: i64 = conn.query_row("SELECT COUNT(*) FROM playlist_folders WHERE playlist_id = ?1", params![id], |r| r.get(0))?;
            if count <= 1 {
                bail!("A playlist needs at least one folder. Remove the playlist instead.");
            }
            conn.execute("DELETE FROM playlist_folders WHERE playlist_id = ?1 AND path = ?2", params![id, path])?;
        }
        after_folders_changed(core);
        Ok(())
    })
}

pub fn set_playlist_folder_recursive(core: &Arc<Core>, id: i64, path: String, recursive: bool) -> Res<()> {
    run(|| {
        core.db.lock().execute(
            "UPDATE playlist_folders SET recursive = ?3 WHERE playlist_id = ?1 AND path = ?2",
            params![id, path, recursive as i64],
        )?;
        after_folders_changed(core);
        Ok(())
    })
}

/// Turns every sub-folder (that contains songs) of `parent` into its own playlist.
pub fn add_subfolder_playlists(core: &Arc<Core>, parent: String) -> Res<u32> {
    run(|| {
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
            library::create_playlist(&conn, &library::folder_name(&path), std::slice::from_ref(&path), true)?;
            added += 1;
        }
        after_folders_changed(core);
        Ok(added)
    })
}

pub fn remove_playlist(core: &Arc<Core>, id: i64) -> Res<()> {
    run(|| {
        core.db.lock().execute("DELETE FROM playlists WHERE id = ?1", params![id])?;
        let _ = std::fs::remove_file(playlist_image_path(core, id));
        after_folders_changed(core);
        Ok(())
    })
}

pub fn rename_playlist(core: &Arc<Core>, id: i64, name: String) -> Res<()> {
    run(|| {
        core.db.lock().execute("UPDATE playlists SET name = ?2 WHERE id = ?1", params![id, name.trim()])?;
        library::refresh(core)
    })
}

pub fn playlist_image_path(core: &Core, id: i64) -> PathBuf {
    core.data_dir.join("playlist-images").join(format!("{id}.jpg"))
}

/// Sets (image file path) or clears (None) a playlist's own picture.
pub fn set_playlist_image(core: &Arc<Core>, id: i64, path: Option<String>) -> Res<()> {
    run(|| {
        let target = playlist_image_path(core, id);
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
        library::refresh(core)
    })
}

/// Changes the settings and saves them. The change is made under the lock, so two quick ones
/// (from two threads) can't undo each other.
pub fn update_settings(core: &Arc<Core>, change: impl FnOnce(&mut Settings)) -> Res<Settings> {
    run(|| {
        let (old, new) = {
            let mut s = core.settings.write();
            let old = s.clone();
            change(&mut s);
            (old, s.clone())
        };
        core.save_settings()?;
        if old.ytdlp_path != new.ytdlp_path || old.deno_path != new.deno_path {
            core.redetect_tools();
        }
        if old.prefer_tag_artist != new.prefer_tag_artist {
            library::refresh(core)?;
        }
        Ok(new)
    })
}

pub fn set_rating(core: &Arc<Core>, ids: Vec<i64>, rating: Option<f64>) -> Res<Vec<RecordedPlay>> {
    run(|| history::set_manual_rating(core, &ids, rating))
}

pub fn reset_stats(core: &Arc<Core>, ids: Vec<i64>) -> Res<Vec<RecordedPlay>> {
    run(|| history::reset_stats(core, &ids))
}

pub fn get_stats(core: &Arc<Core>, days: Option<u32>) -> Res<StatsOut> {
    run(|| history::overview(core, days))
}

pub struct TrackDetails {
    pub track: TrackOut,
    pub info: tags::FileInfo,
    pub plays: Vec<history::PlayRow>,
}

pub fn track_details(core: &Arc<Core>, id: i64) -> Res<TrackDetails> {
    run(|| {
        let snap = core.snapshot();
        let track = snap.index.get(&id).map(|&i| snap.tracks[i].clone()).context("song not found")?;
        let info = tags::read_info(Path::new(&track.path));
        let plays = history::recent_plays_for(&core.db.lock(), id, 60)?;
        Ok(TrackDetails { track, info, plays })
    })
}

pub struct TagsOut {
    pub id: i64,
    pub file_name: String,
    pub ext: String,
    pub info: tags::FileInfo,
    /// What the file name says (band/title), for the "fill from file name" helper.
    pub name_band: Option<String>,
    pub name_title: String,
}

pub fn read_tags(core: &Arc<Core>, ids: Vec<i64>) -> Res<Vec<TagsOut>> {
    run(|| {
        let snap = core.snapshot();
        let mut out = Vec::new();
        for id in ids {
            let Some(t) = snap.index.get(&id).map(|&i| &snap.tracks[i]) else { continue };
            let parsed = naming::parse_single(library::file_stem(&t.file_name));
            out.push(TagsOut {
                id,
                file_name: t.file_name.clone(),
                ext: t.ext.clone(),
                info: tags::read_info(Path::new(&t.path)),
                name_band: parsed.band,
                name_title: parsed.title,
            });
        }
        Ok(out)
    })
}

pub fn write_tags(core: &Arc<Core>, req: TagWriteRequest) -> Res<BatchResult> {
    run(|| {
        if req.ids.len() > 8 {
            let job = core.jobs.start(&format!("Editing {} songs", req.ids.len()));
            let result = fileops::write_tags_batch(core, &req, Some(&job));
            match &result {
                Ok(r) => core.jobs.done(&job, format!("Updated {} songs", r.done), None),
                Err(e) => core.jobs.fail(&job, format!("{e:#}")),
            }
            result
        } else {
            fileops::write_tags_batch(core, &req, None)
        }
    })
}

pub fn rename_track(core: &Arc<Core>, id: i64, name: String) -> Res<String> {
    run(|| fileops::rename_track(core, id, &name))
}

pub fn convert_tracks(core: &Arc<Core>, ids: Vec<i64>, quality: Option<String>, delete_original: bool) -> Res<u64> {
    let core = core.clone();
    let quality = quality.unwrap_or_else(|| core.settings.read().mp3_quality.clone());
    let title = if ids.len() == 1 { "Converting 1 song to MP3".to_string() } else { format!("Converting {} songs to MP3", ids.len()) };
    let job = core.jobs.start(&title);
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

pub fn delete_tracks(core: &Arc<Core>, ids: Vec<i64>) -> Res<BatchResult> {
    run(|| fileops::delete_tracks(core, &ids))
}

pub fn move_tracks(core: &Arc<Core>, ids: Vec<i64>, dest: String, copy: bool) -> Res<BatchResult> {
    run(|| fileops::move_tracks(core, &ids, Path::new(&dest), copy))
}

pub fn reveal_path(path: String) -> Res<()> {
    opener::reveal(&path).map_err(|e| e.to_string())
}

pub fn open_folder(path: String) -> Res<()> {
    opener::open(&path).map_err(|e| e.to_string())
}

/// Treats band `from_key` as `into_name` from now on (e.g. a typo variant).
pub fn merge_band(core: &Arc<Core>, from_key: String, into_name: String) -> Res<()> {
    run(|| {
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
        library::refresh(core)
    })
}

pub fn unmerge_band(core: &Arc<Core>, alias_key: String) -> Res<()> {
    run(|| {
        core.db.lock().execute("DELETE FROM band_aliases WHERE alias_key = ?1", params![alias_key])?;
        library::refresh(core)
    })
}

pub fn yt_search(core: &Arc<Core>, query: String, kind: Option<String>) -> Res<Vec<SearchResult>> {
    let ytdlp = core.tools.read().ytdlp.clone();
    run(move || youtube::search(&query, kind.as_deref().unwrap_or("song"), ytdlp.as_deref()))
}

pub fn yt_search_playlists(query: String) -> Res<Vec<youtube::PlaylistResult>> {
    run(move || youtube::search_playlists(&query))
}

pub fn yt_prepare(core: &Arc<Core>, video_id: String) -> Res<()> {
    run(|| youtube::prepare(core, &video_id))
}

pub fn yt_download(core: &Arc<Core>, req: DownloadRequest) -> Res<u64> {
    let core = core.clone();
    if core.yt.is_downloading(&req.video_id) {
        return Err(format!("“{}” is already downloading", req.title));
    }
    core.tools.read().require_ytdlp().map_err(|e| e.to_string())?;
    {
        let mut s = core.settings.write();
        s.download_folder = Some(req.folder.clone());
        s.download_format = req.format.clone();
        s.embed_cover = req.embed_cover;
    }
    let _ = core.save_settings();
    let job = core.jobs.start(&req.file_name);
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

pub fn default_download_name(core: &Arc<Core>, artist: String, title: String) -> Res<String> {
    Ok(youtube::default_file_name(core, &artist, &title))
}

pub fn check_tools(core: &Arc<Core>) -> Res<Vec<ToolStatus>> {
    run(|| {
        core.redetect_tools();
        Ok(core.tools.read().status())
    })
}

/// Installs tools into Playr's own folder; progress and failures show up in Downloads & tasks.
pub fn install_tools(core: &Arc<Core>, tools: Vec<installer::Tool>) -> Res<()> {
    run(|| installer::install(core, &tools))
}

/// Installs tools with the system's package manager instead.
pub fn install_tools_system(core: &Arc<Core>, plan: installer::SystemPlan) -> Res<()> {
    run(|| installer::install_with_system(core, &plan))
}

/// Deletes Playr's own copy of a tool.
pub fn remove_tool(core: &Arc<Core>, tool: installer::Tool) -> Res<()> {
    run(|| installer::remove(core, tool))
}

pub fn update_ytdlp(core: &Arc<Core>) -> Res<String> {
    run(|| {
        let ytdlp = core.tools.read().require_ytdlp()?.to_path_buf();
        let out = tools::command(&ytdlp).arg("-U").output()?;
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        Ok(text.trim().to_string())
    })
}

// ---------------------------------------------------------------------------------------------
// YouTube playlists and the linked account

pub fn yt_import(core: &Arc<Core>, link: String) -> Res<ytplaylists::Imported> {
    run(|| {
        let id = ytplaylists::playlist_id(&link).context("that doesn't look like a YouTube playlist link")?;
        ytplaylists::import(core, &id)
    })
}

/// Reads a public Spotify playlist's songs (to find them on YouTube Music next).
pub fn spotify_open(link: String) -> Res<spotify::Playlist> {
    run(move || {
        let id = spotify::playlist_id(&link).context("that Spotify link isn't a playlist: on Spotify, use Share → Copy link to playlist")?;
        let list = spotify::playlist(&id)?;
        if list.tracks.is_empty() {
            bail!("that playlist has no songs");
        }
        Ok(list)
    })
}

pub fn spotify_match(track: spotify::Track) -> Res<(Vec<SearchResult>, ytplaylists::Confidence)> {
    run(move || ytplaylists::find_spotify_song(&track))
}

pub fn spotify_import(core: &Arc<Core>, list: spotify::Playlist, picks: Vec<ytplaylists::SpotifyPick>) -> Res<ytplaylists::Imported> {
    run(|| ytplaylists::import_spotify(core, &list, &picks))
}

pub fn spotify_waiting(core: &Arc<Core>, id: i64) -> Res<Vec<spotify::Track>> {
    run(|| ytplaylists::spotify_waiting(core, id))
}

pub fn spotify_decide(core: &Arc<Core>, id: i64, picks: Vec<ytplaylists::SpotifyPick>) -> Res<()> {
    run(|| ytplaylists::spotify_decide(core, id, &picks))
}

/// Takes songs out of a playlist made from Spotify so that other songs can be picked for them.
pub fn spotify_recheck(core: &Arc<Core>, id: i64, video_ids: Vec<String>) -> Res<()> {
    run(|| ytplaylists::spotify_leave_out(core, id, &video_ids, true))
}

pub fn yt_stop_export(core: &Arc<Core>, playlist: i64) -> Res<()> {
    run(|| ytplaylists::stop_export(core, playlist))
}

pub fn yt_sync(core: &Arc<Core>, id: i64) -> Res<ytplaylists::Synced> {
    run(|| ytplaylists::sync(core, id))
}

pub fn yt_rename(core: &Arc<Core>, id: i64, name: String) -> Res<()> {
    run(|| ytplaylists::rename(core, id, &name))
}

pub fn yt_remove(core: &Arc<Core>, id: i64) -> Res<()> {
    run(|| ytplaylists::remove(core, id))
}

pub fn yt_remove_items(core: &Arc<Core>, id: i64, video_ids: Vec<String>) -> Res<()> {
    run(|| ytplaylists::remove_items(core, id, &video_ids))
}

/// Adds songs to one of your YouTube playlists, finding your files on YouTube Music first.
pub fn yt_add_songs(core: &Arc<Core>, id: i64, items: Vec<Item>) -> Res<ytplaylists::AddedSongs> {
    run(|| ytplaylists::add_songs(core, id, &items))
}

pub fn mine_create(core: &Arc<Core>, name: String, items: Vec<Item>) -> Res<i64> {
    run(|| myplaylists::create(core, &name, &items))
}

pub fn mine_rename(core: &Arc<Core>, id: i64, name: String) -> Res<()> {
    run(|| myplaylists::rename(core, id, &name))
}

pub fn mine_remove(core: &Arc<Core>, id: i64) -> Res<()> {
    run(|| myplaylists::remove(core, id))
}

pub fn mine_add(core: &Arc<Core>, id: i64, items: Vec<Item>) -> Res<myplaylists::Added> {
    run(|| myplaylists::add(core, id, &items))
}

pub fn mine_remove_items(core: &Arc<Core>, id: i64, items: Vec<Item>) -> Res<()> {
    run(|| myplaylists::remove_items(core, id, &items))
}

/// Downloads songs one after another as one background job.
pub fn yt_download_many(core: &Arc<Core>, label: String, items: Vec<OnlineItem>, folder: String, format: String, embed: bool) -> Res<()> {
    let core = core.clone();
    if let [one] = items.as_slice() {
        if core.yt.is_downloading(&one.video_id) {
            return Err(format!("“{}” is already downloading", one.title));
        }
    }
    core.tools.read().require_ytdlp().map_err(|e| e.to_string())?;
    {
        let mut s = core.settings.write();
        s.download_format = format.clone();
        s.embed_cover = embed;
    }
    let _ = core.save_settings();
    let job = core.jobs.start(&label);
    std::thread::spawn(move || match ytplaylists::download_many(&core, &items, &folder, &format, embed, &job) {
        Ok(summary) => core.jobs.done(&job, summary, Some(folder)),
        Err(e) => core.jobs.fail(&job, format!("{e:#}")),
    });
    Ok(())
}

pub fn yt_account(core: &Arc<Core>) -> Res<ytapi::AccountStatus> {
    Ok(ytapi::status(core))
}

pub fn yt_set_client_file(core: &Arc<Core>, path: String) -> Res<ytapi::AccountStatus> {
    run(|| {
        ytapi::set_client_file(core, &path)?;
        Ok(ytapi::status(core))
    })
}

pub fn yt_set_client(core: &Arc<Core>, id: String, secret: String) -> Res<ytapi::AccountStatus> {
    run(|| {
        ytapi::set_client(core, &id, &secret)?;
        Ok(ytapi::status(core))
    })
}

pub fn yt_link(core: &Arc<Core>) -> Res<ytapi::AccountStatus> {
    run(|| {
        ytapi::link(core)?;
        Ok(ytapi::status(core))
    })
}

pub fn yt_unlink(core: &Arc<Core>, forget_client: bool) -> Res<ytapi::AccountStatus> {
    run(|| {
        if forget_client {
            ytapi::forget_client(core)?;
        } else {
            ytapi::unlink(core)?;
        }
        Ok(ytapi::status(core))
    })
}

/// Through the linked account when there is one, otherwise the browser's sign-in.
pub fn yt_my_playlists(core: &Arc<Core>) -> Res<Vec<ytapi::AccountPlaylist>> {
    run(|| if ytapi::linked(core) { ytapi::my_playlists(core) } else { ytweb::my_playlists(core) })
}

/// The accounts of the browser's sign-in, and the one Playr uses.
pub fn yt_web_accounts(core: &Arc<Core>) -> Res<ytweb::Accounts> {
    run(|| ytweb::accounts(core))
}

pub fn yt_export_state(core: &Arc<Core>, playlist: i64) -> Res<ytplaylists::ExportState> {
    run(|| ytplaylists::export_state(core, playlist))
}

pub fn yt_export_match(core: &Arc<Core>, track_id: i64) -> Res<ytplaylists::ExportMatch> {
    run(|| ytplaylists::match_track(core, track_id))
}

pub fn yt_export(core: &Arc<Core>, playlist: i64, title: String, privacy: String, picks: Vec<ytplaylists::ExportPick>) -> Res<()> {
    let core = core.clone();
    if !ytapi::linked(&core) && !ytweb::signed_in(&core) {
        return Err(format!("exporting needs your YouTube sign-in: {}", ytweb::NO_SIGN_IN));
    }
    let job = core.jobs.start(&format!("Export “{title}” to YouTube"));
    std::thread::spawn(move || match ytplaylists::export(&core, playlist, &title, &privacy, picks, &job) {
        Ok(summary) => core.jobs.done(&job, summary, None),
        Err(e) => core.jobs.fail(&job, format!("{e:#}")),
    });
    Ok(())
}

pub fn open_url(url: String) -> Res<()> {
    opener::open_browser(&url).map_err(|e| e.to_string())
}

pub fn test_youtube_sign_in(core: &Arc<Core>, choice: String) -> Res<String> {
    run(|| {
        let ytdlp = core.tools.read().require_ytdlp()?.to_path_buf();
        // The account first (the cookies Playr signs its own requests with), then playback
        // the way yt-dlp borrows the sign-in.
        let account = ytweb::test(core)?;
        Ok(match youtube::test_sign_in(&ytdlp, &choice)? {
            Some(warning) => format!("Signed in as {account}, but YouTube warned when playing: {warning}"),
            None => format!("Works: signed in as {account}."),
        })
    })
}

#[derive(Clone)]
pub struct FolderOption {
    pub path: String,
    pub label: String,
    pub songs: usize,
    /// "library", "playlist" or "folder"
    pub kind: String,
}

/// Folders offered when downloading or moving songs.
pub fn folder_options(core: &Arc<Core>) -> Res<Vec<FolderOption>> {
    run(|| {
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
}

pub fn waveform(core: &Arc<Core>, id: i64) -> Res<Vec<u8>> {
    run(|| crate::extras::waveform(core, id))
}

pub fn cover_suggestions(artist: String, title: String) -> Res<Vec<crate::extras::CoverSuggestion>> {
    run(move || Ok(crate::extras::suggest(&artist, &title)))
}

pub fn fetch_cover(core: &Arc<Core>, url: String) -> Res<String> {
    run(|| crate::extras::fetch_cover(core, &url).map(|p| util::path_str(&p)))
}

/// Recognises a song by its sound and looks it up online; if it isn't recognised, it's looked
/// up by `artist` and `title` (what its tags or file name say).
fn find_online(path: &str, artist: &str, title: &str, duration: Option<f64>) -> crate::lookup::OnlineTags {
    use crate::shazam::Outcome;
    let (heard, error) = match crate::shazam::listen(Path::new(path), duration) {
        Outcome::Heard(h) => (Some(h), None),
        Outcome::Unknown => (None, None),
        Outcome::Failed(e) => (None, Some(e)),
    };
    let mut found = crate::lookup::lookup(artist, title, duration, heard);
    found.listen_error = error;
    found
}

/// Song details confirmed by at least two online services.
pub fn lookup_tags(core: &Arc<Core>, id: i64, artist: String, title: String) -> Res<crate::lookup::OnlineTags> {
    run(|| {
        let track = {
            let snap = core.snapshot();
            snap.index.get(&id).map(|&i| snap.tracks[i].clone()).context("song not found")?
        };
        let duration = Some(track.duration).filter(|d| *d > 1.0);
        Ok(find_online(&track.path, &artist, &title, duration))
    })
}

pub struct TrackLookup {
    /// Current tags.
    pub info: tags::FileInfo,
    pub found: crate::lookup::OnlineTags,
}

/// Reads a song's tags, recognises it by its sound and looks it up online (by its band and
/// title if it wasn't recognised).
pub fn lookup_track(core: &Arc<Core>, id: i64) -> Res<TrackLookup> {
    run(|| {
        let track = {
            let snap = core.snapshot();
            snap.index.get(&id).map(|&i| snap.tracks[i].clone()).context("song not found")?
        };
        let info = tags::read_info(Path::new(&track.path));
        let artist = if track.band.is_empty() { track.tag_artist.clone().unwrap_or_default() } else { track.band.clone() };
        let duration = Some(track.duration).filter(|d| *d > 1.0);
        let found = find_online(&track.path, &artist, &track.title, duration);
        Ok(TrackLookup { info, found })
    })
}

pub fn write_tags_each(core: &Arc<Core>, items: Vec<fileops::TagItem>) -> Res<BatchResult> {
    run(|| {
        if items.len() > 8 {
            let job = core.jobs.start(&format!("Saving tags of {} songs", items.len()));
            let result = fileops::write_tags_each(core, &items, Some(&job));
            match &result {
                Ok(r) => core.jobs.done(&job, format!("Updated {} songs", r.done), None),
                Err(e) => core.jobs.fail(&job, format!("{e:#}")),
            }
            result
        } else {
            fileops::write_tags_each(core, &items, None)
        }
    })
}
