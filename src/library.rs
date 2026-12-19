//! The music library: scanning folders, keeping the database in sync with the disk, and the
//! snapshot (songs + bands + folder playlists) that the UI reads.

use crate::app_state::Core;
use crate::stats::{self, PlayRec, TrackStats};
use crate::{naming, tags, util};
use anyhow::Result;
use parking_lot::Mutex;
use rusqlite::{params, Connection};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use walkdir::WalkDir;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackOut {
    pub id: i64,
    pub path: String,
    pub folder: String,
    pub file_name: String,
    pub ext: String,
    pub size: i64,
    pub mtime: i64,
    pub duration: f64,
    pub bitrate: Option<i64>,
    pub has_cover: bool,
    /// Fingerprint of the cover image (the same picture on many songs has the same value).
    pub cover_hash: Option<String>,
    pub added_at: i64,
    /// Band as displayed ("" = unknown).
    pub band: String,
    pub band_key: String,
    pub title: String,
    pub album: Option<String>,
    pub genre: Option<String>,
    pub year: Option<i64>,
    pub tag_artist: Option<String>,
    pub tag_title: Option<String>,
    pub stats: TrackStats,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistFolderOut {
    pub path: String,
    pub recursive: bool,
    pub exists: bool,
    pub songs: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistOut {
    pub id: i64,
    pub name: String,
    /// First folder (for places that need just one).
    pub path: String,
    pub recursive: bool,
    /// All folders exist on disk.
    pub exists: bool,
    pub folders: Vec<PlaylistFolderOut>,
    /// Version stamp of a custom picture (None = use song covers).
    pub image: Option<i64>,
    pub track_ids: Vec<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AliasOut {
    pub alias_key: String,
    pub target_name: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct YtExportOut {
    pub yt_playlist_id: String,
    /// Songs in the folder not on YouTube yet (being found, or waiting for you to check).
    pub pending: usize,
    /// Why the last sync held something back, or failed.
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub version: u64,
    pub tracks: Vec<TrackOut>,
    pub playlists: Vec<PlaylistOut>,
    pub folders: Vec<String>,
    pub aliases: Vec<AliasOut>,
    pub scanning: bool,
    #[serde(skip)]
    pub index: HashMap<i64, usize>,
    /// Playlists made by hand.
    pub my_playlists: Vec<crate::myplaylists::MyPlaylistOut>,
    /// Playlists imported from YouTube.
    pub yt_playlists: Vec<crate::ytplaylists::YtPlaylistOut>,
    /// Folder playlists kept in sync with a copy on YouTube, by playlist id.
    pub yt_exports: HashMap<i64, YtExportOut>,
    /// Songs known to be a YouTube video: video id → track id.
    #[serde(skip)]
    pub yt_links: HashMap<String, i64>,
    /// `ytplaylists::song_key` → track id, to spot online songs you already have.
    #[serde(skip)]
    pub by_song: HashMap<String, i64>,
}

impl Snapshot {
    /// Your own file of an online song, if you have it.
    pub fn local_copy(&self, item: &crate::player::OnlineItem) -> Option<i64> {
        self.yt_links
            .get(&item.video_id)
            .or_else(|| self.by_song.get(&crate::ytplaylists::song_key(&item.artist, &item.title)))
            .copied()
            .filter(|id| self.index.contains_key(id))
    }

    pub fn yt_playlist(&self, id: i64) -> Option<&crate::ytplaylists::YtPlaylistOut> {
        self.yt_playlists.iter().find(|p| p.id == id)
    }

    pub fn my_playlist(&self, id: i64) -> Option<&crate::myplaylists::MyPlaylistOut> {
        self.my_playlists.iter().find(|p| p.id == id)
    }
}

#[derive(Debug, Clone)]
pub struct PlaylistRow {
    pub id: i64,
    pub name: String,
    pub image: Option<i64>,
    /// (path, include sub-folders)
    pub folders: Vec<(String, bool)>,
}

pub fn load_playlists(conn: &Connection) -> Result<Vec<PlaylistRow>> {
    let mut stmt = conn.prepare("SELECT id, name, image FROM playlists ORDER BY name COLLATE NOCASE")?;
    let mut rows = stmt
        .query_map([], |r| Ok(PlaylistRow { id: r.get(0)?, name: r.get(1)?, image: r.get(2)?, folders: Vec::new() }))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut stmt = conn.prepare("SELECT playlist_id, path, recursive FROM playlist_folders ORDER BY rowid")?;
    let folders = stmt
        .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)? != 0)))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (id, path, recursive) in folders {
        if let Some(p) = rows.iter_mut().find(|p| p.id == id) {
            p.folders.push((path, recursive));
        }
    }
    Ok(rows)
}

pub fn load_aliases(conn: &Connection) -> Result<HashMap<String, String>> {
    let mut stmt = conn.prepare("SELECT alias_key, target_name FROM band_aliases")?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
        .collect::<rusqlite::Result<HashMap<_, _>>>()?;
    Ok(rows)
}

pub fn load_plays(conn: &Connection, track_id: Option<i64>) -> Result<HashMap<i64, Vec<PlayRec>>> {
    let sql = "SELECT track_id, started_at, listened, fraction, outcome, manual FROM plays WHERE (?1 IS NULL OR track_id = ?1) ORDER BY started_at";
    let mut stmt = conn.prepare(sql)?;
    let mut map: HashMap<i64, Vec<PlayRec>> = HashMap::new();
    let rows = stmt.query_map(params![track_id], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            PlayRec {
                started_at: r.get(1)?,
                listened: r.get(2)?,
                fraction: r.get(3)?,
                outcome: stats::Outcome::parse(&r.get::<_, String>(4)?),
                manual: r.get::<_, i64>(5)? != 0,
            },
        ))
    })?;
    for row in rows {
        let (id, rec) = row?;
        map.entry(id).or_default().push(rec);
    }
    Ok(map)
}

struct Row {
    id: i64,
    path: String,
    folder: String,
    file_name: String,
    ext: String,
    size: i64,
    mtime: i64,
    duration: f64,
    bitrate: Option<i64>,
    tag_title: Option<String>,
    tag_artist: Option<String>,
    tag_album: Option<String>,
    tag_genre: Option<String>,
    tag_year: Option<i64>,
    has_cover: bool,
    added_at: i64,
    manual_rating: Option<f64>,
    cover_hash: Option<String>,
}

pub fn file_stem(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if i > 0 => &name[..i],
        _ => name,
    }
}

/// Picks the variant of a band name that appears most often ("ANGUS McSIX" vs "ANGUS MCSIX").
fn pick_display(variants: &HashMap<String, usize>) -> String {
    variants
        .iter()
        .max_by(|a, b| {
            a.1.cmp(b.1)
                .then_with(|| a.0.chars().any(char::is_lowercase).cmp(&b.0.chars().any(char::is_lowercase)))
                .then_with(|| b.0.cmp(a.0))
        })
        .map(|(k, _)| k.clone())
        .unwrap_or_default()
}

/// Builds the in-memory view of the library from the database.
pub fn build_snapshot(core: &Core) -> Result<Snapshot> {
    let settings = core.settings.read().clone();
    let (rows, plays, aliases, playlists) = {
        let conn = core.db.lock();
        let mut stmt = conn.prepare(
            "SELECT id, path, folder, file_name, ext, size, mtime, duration, bitrate, tag_title, tag_artist, \
             tag_album, tag_genre, tag_year, has_cover, added_at, manual_rating, cover_hash \
             FROM tracks WHERE kind = 'local' AND missing_since IS NULL",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(Row {
                    id: r.get(0)?,
                    path: r.get(1)?,
                    folder: r.get(2)?,
                    file_name: r.get(3)?,
                    ext: r.get(4)?,
                    size: r.get(5)?,
                    mtime: r.get(6)?,
                    duration: r.get(7)?,
                    bitrate: r.get(8)?,
                    tag_title: r.get(9)?,
                    tag_artist: r.get(10)?,
                    tag_album: r.get(11)?,
                    tag_genre: r.get(12)?,
                    tag_year: r.get(13)?,
                    has_cover: r.get::<_, i64>(14)? != 0,
                    added_at: r.get(15)?,
                    manual_rating: r.get(16)?,
                    cover_hash: r.get(17)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        (rows, load_plays(&conn, None)?, load_aliases(&conn)?, load_playlists(&conn)?)
    };
    let (my_playlists, yt_playlists, yt_exports, yt_sent) = {
        let conn = core.db.lock();
        let mut stmt = conn.prepare("SELECT playlist_id, yt_playlist_id, note FROM yt_exports")?;
        let exports = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, YtExportOut { yt_playlist_id: r.get(1)?, pending: 0, note: r.get(2)? })))?
            .collect::<rusqlite::Result<HashMap<i64, YtExportOut>>>()?;
        let mut stmt = conn.prepare("SELECT playlist_id, track_id FROM yt_export_items")?;
        let sent = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))?.collect::<rusqlite::Result<HashSet<(i64, i64)>>>()?;
        drop(stmt);
        (crate::myplaylists::load_all(&conn)?, crate::ytplaylists::load_all(&conn)?, exports, sent)
    };

    let analyses: Vec<naming::Analysis> = rows.iter().map(|r| naming::analyze(file_stem(&r.file_name))).collect();
    let parsed = naming::resolve(&analyses);

    // Decide band + title for each file, then the display spelling per band.
    let mut choices: Vec<(String, String)> = Vec::with_capacity(rows.len());
    let mut variants: HashMap<String, HashMap<String, usize>> = HashMap::new();
    for (row, p) in rows.iter().zip(parsed.iter()) {
        let (band, title) = if settings.prefer_tag_artist && row.tag_artist.is_some() {
            (row.tag_artist.clone(), row.tag_title.clone().unwrap_or_else(|| p.title.clone()))
        } else if p.band.is_some() {
            (p.band.clone(), p.title.clone())
        } else {
            (row.tag_artist.clone(), row.tag_title.clone().unwrap_or_else(|| p.title.clone()))
        };
        let mut band = band.unwrap_or_default();
        let mut key = naming::band_key(&band);
        if let Some(target) = aliases.get(&key) {
            band = target.clone();
            key = naming::band_key(target);
        }
        if !key.is_empty() {
            *variants.entry(key).or_default().entry(band.clone()).or_default() += 1;
        }
        choices.push((band, title));
    }
    let display: HashMap<String, String> = variants.iter().map(|(k, v)| (k.clone(), pick_display(v))).collect();

    let now = util::now();
    let mut tracks: Vec<TrackOut> = rows
        .into_iter()
        .zip(choices)
        .map(|(r, (band, title))| {
            let key = naming::band_key(&band);
            let band = display.get(&key).cloned().unwrap_or(band);
            let stats = stats::compute(plays.get(&r.id).map(|v| v.as_slice()).unwrap_or(&[]), r.manual_rating, now);
            TrackOut {
                id: r.id,
                path: r.path,
                folder: r.folder,
                file_name: r.file_name,
                ext: r.ext,
                size: r.size,
                mtime: r.mtime,
                duration: r.duration,
                bitrate: r.bitrate,
                has_cover: r.has_cover,
                cover_hash: r.cover_hash,
                added_at: r.added_at,
                band,
                band_key: key,
                title: if title.is_empty() { "Untitled".into() } else { title },
                album: r.tag_album,
                genre: r.tag_genre,
                year: r.tag_year,
                tag_artist: r.tag_artist,
                tag_title: r.tag_title,
                stats,
            }
        })
        .collect();
    tracks.sort_by(|a, b| {
        a.band_key
            .is_empty()
            .cmp(&b.band_key.is_empty())
            .then_with(|| a.band_key.cmp(&b.band_key))
            .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
    });
    let index = tracks.iter().enumerate().map(|(i, t)| (t.id, i)).collect();
    let yt_links = crate::ytplaylists::load_links(&core.db.lock(), &tracks)?;
    let by_song = tracks.iter().map(|t| (crate::ytplaylists::song_key(&t.band, &t.title), t.id)).collect();

    let playlists: Vec<PlaylistOut> = playlists
        .into_iter()
        .map(|p| {
            let folders: Vec<PlaylistFolderOut> = p
                .folders
                .iter()
                .map(|(path, recursive)| PlaylistFolderOut {
                    songs: tracks.iter().filter(|t| util::folder_in(&t.folder, path, *recursive)).count(),
                    exists: Path::new(path).is_dir(),
                    path: path.clone(),
                    recursive: *recursive,
                })
                .collect();
            PlaylistOut {
                track_ids: tracks
                    .iter()
                    .filter(|t| p.folders.iter().any(|(path, rec)| util::folder_in(&t.folder, path, *rec)))
                    .map(|t| t.id)
                    .collect(),
                exists: folders.iter().all(|f| f.exists),
                path: folders.first().map(|f| f.path.clone()).unwrap_or_default(),
                recursive: folders.first().is_none_or(|f| f.recursive),
                folders,
                id: p.id,
                name: p.name,
                image: p.image,
            }
        })
        .collect();

    let mut alias_list: Vec<AliasOut> =
        aliases.into_iter().map(|(alias_key, target_name)| AliasOut { alias_key, target_name }).collect();
    alias_list.sort_by(|a, b| a.alias_key.cmp(&b.alias_key));

    let yt_exports: HashMap<i64, YtExportOut> = yt_exports
        .into_iter()
        .map(|(id, mut e)| {
            let ids = playlists.iter().find(|p: &&PlaylistOut| p.id == id).map(|p| p.track_ids.as_slice()).unwrap_or(&[]);
            e.pending = ids.iter().filter(|t| !yt_sent.contains(&(id, **t))).count();
            (id, e)
        })
        .collect();

    Ok(Snapshot {
        version: core.next_version(),
        tracks,
        playlists,
        folders: settings.library_folders.clone(),
        aliases: alias_list,
        scanning: core.scanning.load(Ordering::SeqCst),
        index,
        my_playlists,
        yt_playlists,
        yt_exports,
        yt_links,
        by_song,
    })
}

/// Rebuilds the snapshot and tells the UI.
pub fn refresh(core: &Core) -> Result<()> {
    let snap = build_snapshot(core)?;
    let version = snap.version;
    *core.snapshot.write() = Arc::new(snap);
    core.emit("library-updated", version);
    Ok(())
}

/// Replaces the stats of one song in the current snapshot (after a play / rating change).
pub fn patch_stats(core: &Core, track_id: i64, stats: TrackStats) {
    let mut guard = core.snapshot.write();
    let snap = Arc::make_mut(&mut guard);
    if let Some(&i) = snap.index.get(&track_id) {
        snap.tracks[i].stats = stats;
    }
    drop(guard);
    core.emit("stats-updated", track_id);
}

#[derive(Debug, Clone)]
struct Found {
    path: String,
    folder: String,
    file_name: String,
    ext: String,
    size: i64,
    mtime: i64,
}

fn skip_dir(e: &walkdir::DirEntry) -> bool {
    if e.depth() == 0 || !e.file_type().is_dir() {
        return false;
    }
    let name = e.file_name().to_string_lossy();
    name.starts_with('.')
        || name.eq_ignore_ascii_case("$RECYCLE.BIN")
        || name.eq_ignore_ascii_case("System Volume Information")
        || name == "node_modules"
}

/// Playr's own half-written files (`name.playr-tmp.mp3`) from an interrupted download or
/// conversion are removed once they're clearly abandoned.
fn remove_stale_temp(entry: &walkdir::DirEntry) {
    let name = entry.file_name().to_string_lossy();
    if !name.contains(".playr-tmp.") {
        return;
    }
    let old = entry
        .metadata()
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age > std::time::Duration::from_secs(3600));
    if old {
        let _ = std::fs::remove_file(entry.path());
    }
}

fn walk(root: &Path, recursive: bool, out: &mut HashMap<String, Found>) {
    let mut wd = WalkDir::new(root).follow_links(true);
    if !recursive {
        wd = wd.max_depth(1);
    }
    for entry in wd.into_iter().filter_entry(|e| !skip_dir(e)).flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        if !util::is_song_path(entry.path()) {
            remove_stale_temp(&entry);
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let path = util::path_str(entry.path());
        let folder = entry.path().parent().map(util::path_str).unwrap_or_default();
        let file_name = entry.file_name().to_string_lossy().to_string();
        out.insert(
            path.clone(),
            Found { path, folder, file_name, ext: util::ext_of(entry.path()), size: meta.len() as i64, mtime: util::mtime_ms(&meta) },
        );
    }
}

fn read_many(core: &Core, files: &[Found]) -> Vec<tags::FileInfo> {
    let n = files.len();
    if n == 0 {
        return Vec::new();
    }
    let ffprobe = core.tools.read().ffprobe.clone();
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(2, 8).min(n);
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let results: Vec<Mutex<Option<tags::FileInfo>>> = (0..n).map(|_| Mutex::new(None)).collect();
    std::thread::scope(|s| {
        for _ in 0..threads {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                if i >= n {
                    break;
                }
                let info = tags::read_info(Path::new(&files[i].path), ffprobe.as_deref());
                *results[i].lock() = Some(info);
                done.fetch_add(1, Ordering::SeqCst);
            });
        }
    });
    results.into_iter().map(|m| m.into_inner().unwrap_or_default()).collect()
}

struct DbFile {
    id: i64,
    path: String,
    file_name: String,
    size: i64,
    mtime: i64,
    duration: f64,
    missing: bool,
}

#[derive(Debug, Default, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanReport {
    pub added: usize,
    pub updated: usize,
    pub removed: usize,
    pub moved: usize,
    pub total: usize,
}

fn write_info(conn: &Connection, id: i64, f: &Found, info: &tags::FileInfo) -> rusqlite::Result<usize> {
    conn.execute(
        "UPDATE tracks SET path=?2, folder=?3, file_name=?4, ext=?5, size=?6, mtime=?7, duration=?8, bitrate=?9, \
         tag_title=?10, tag_artist=?11, tag_album=?12, tag_album_artist=?13, tag_genre=?14, tag_year=?15, tag_track=?16, \
         has_cover=?17, cover_hash=?18, info_read=1, missing_since=NULL WHERE id=?1",
        params![
            id, f.path, f.folder, f.file_name, f.ext, f.size, f.mtime, info.duration, info.bitrate.map(|b| b as i64),
            info.title, info.artist, info.album, info.album_artist, info.genre, info.year, info.track.map(|t| t as i64),
            info.has_cover as i64, info.cover_hash
        ],
    )
}

/// Brings the database in line with what's on disk. Moved/renamed files keep their history.
pub fn reconcile(core: &Core) -> Result<ScanReport> {
    let _guard = core.scan_lock.lock();
    core.scanning.store(true, Ordering::SeqCst);
    core.emit("scan-state", true);
    let result = reconcile_inner(core);
    core.scanning.store(false, Ordering::SeqCst);
    core.emit("scan-state", false);
    result
}

fn reconcile_inner(core: &Core) -> Result<ScanReport> {
    let roots = core.scan_roots();
    let mut found: HashMap<String, Found> = HashMap::new();
    for (root, recursive) in &roots {
        walk(root, *recursive, &mut found);
    }

    let db_files: Vec<DbFile> = {
        let conn = core.db.lock();
        let mut stmt = conn.prepare(
            "SELECT id, path, file_name, size, mtime, duration, missing_since IS NOT NULL FROM tracks WHERE kind = 'local'",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(DbFile {
                    id: r.get(0)?,
                    path: r.get(1)?,
                    file_name: r.get(2)?,
                    size: r.get(3)?,
                    mtime: r.get(4)?,
                    duration: r.get(5)?,
                    missing: r.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };

    let mut report = ScanReport { total: found.len(), ..Default::default() };
    let mut changed: Vec<(i64, Found)> = Vec::new();
    let mut revived: Vec<i64> = Vec::new();
    let mut gone: Vec<i64> = Vec::new();
    let mut missing_pool: Vec<&DbFile> = Vec::new();
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for d in &db_files {
        match found.get(&d.path) {
            Some(f) => {
                seen.insert(d.path.as_str());
                if d.missing {
                    revived.push(d.id);
                }
                if f.size != d.size || f.mtime != d.mtime {
                    changed.push((d.id, f.clone()));
                }
            }
            None => {
                if !d.missing {
                    gone.push(d.id);
                }
                missing_pool.push(d);
            }
        }
    }
    let new_files: Vec<Found> = found.values().filter(|f| !seen.contains(f.path.as_str())).cloned().collect();
    // New files are added straight away by name (that's all band/title need); their tags are
    // read afterwards by `enrich`. Only files that might be a moved/renamed song (same size as
    // a missing one) are read now, so they can be matched to their history.
    let (check_now, deferred): (Vec<Found>, Vec<Found>) =
        new_files.into_iter().partition(|f| missing_pool.iter().any(|d| d.size == f.size));

    // Read tags outside the database lock (this is the slow part).
    let mut to_read: Vec<Found> = changed.iter().map(|(_, f)| f.clone()).collect();
    to_read.extend(check_now.iter().cloned());
    let infos = read_many(core, &to_read);
    let (changed_infos, new_infos) = infos.split_at(changed.len());

    let now = util::now();
    let mut conn = core.db.lock();
    let tx = conn.transaction()?;
    for ((id, f), info) in changed.iter().zip(changed_infos) {
        write_info(&tx, *id, f, info)?;
        report.updated += 1;
    }
    for id in &revived {
        tx.execute("UPDATE tracks SET missing_since = NULL WHERE id = ?1", params![id])?;
    }
    let mut used: std::collections::HashSet<i64> = std::collections::HashSet::new();
    for (f, info) in check_now.iter().zip(new_infos) {
        // Same file moved to another folder, or renamed: keep its id (and therefore its stats).
        let candidate = missing_pool
            .iter()
            .filter(|d| !used.contains(&d.id) && d.size == f.size)
            .find(|d| d.file_name.eq_ignore_ascii_case(&f.file_name))
            .or_else(|| {
                missing_pool.iter().filter(|d| !used.contains(&d.id) && d.size == f.size).find(|d| {
                    d.duration > 1.0 && (d.duration - info.duration).abs() < 0.05
                })
            });
        if let Some(d) = candidate {
            used.insert(d.id);
            write_info(&tx, d.id, f, info)?;
            report.moved += 1;
            continue;
        }
        tx.execute(
            "INSERT INTO tracks (kind, path, folder, file_name, ext, size, mtime, duration, bitrate, tag_title, tag_artist, \
             tag_album, tag_album_artist, tag_genre, tag_year, tag_track, has_cover, cover_hash, added_at) \
             VALUES ('local', ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
            params![
                f.path, f.folder, f.file_name, f.ext, f.size, f.mtime, info.duration, info.bitrate.map(|b| b as i64),
                info.title, info.artist, info.album, info.album_artist, info.genre, info.year,
                info.track.map(|t| t as i64), info.has_cover as i64, info.cover_hash, now
            ],
        )?;
        report.added += 1;
    }
    for f in &deferred {
        tx.execute(
            "INSERT INTO tracks (kind, path, folder, file_name, ext, size, mtime, added_at, info_read) \
             VALUES ('local', ?1, ?2, ?3, ?4, ?5, ?6, ?7, 0)",
            params![f.path, f.folder, f.file_name, f.ext, f.size, f.mtime, now],
        )?;
        report.added += 1;
    }
    for id in gone.iter().filter(|id| !used.contains(id)) {
        tx.execute("UPDATE tracks SET missing_since = ?2 WHERE id = ?1", params![id, now])?;
        report.removed += 1;
    }
    tx.commit()?;
    Ok(report)
}

pub fn rescan_and_publish(core: &Core) -> Result<ScanReport> {
    let report = reconcile(core)?;
    refresh(core)?;
    if report.added + report.removed + report.moved > 0 {
        core.emit("scan-report", report);
    }
    enrich(core)?;
    Ok(report)
}

/// Reads tags/durations/covers of songs that were added by name only, in batches, publishing
/// progress so the library fills in while you already browse and play.
pub fn enrich(core: &Core) -> Result<usize> {
    let pending: Vec<(i64, String)> = {
        let conn = core.db.lock();
        let mut stmt = conn.prepare(
            "SELECT id, path FROM tracks WHERE kind = 'local' AND info_read = 0 AND missing_since IS NULL ORDER BY id",
        )?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };
    if pending.is_empty() {
        return Ok(0);
    }
    let total = pending.len();
    core.scanning.store(true, Ordering::SeqCst);
    core.emit("scan-state", true);
    let mut done = 0;
    let mut last_publish = std::time::Instant::now();
    for batch in pending.chunks(48) {
        let files: Vec<Found> = batch
            .iter()
            .filter_map(|(_, path)| {
                let p = Path::new(path);
                let meta = std::fs::metadata(p).ok()?;
                Some(Found {
                    path: path.clone(),
                    folder: p.parent().map(util::path_str).unwrap_or_default(),
                    file_name: p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
                    ext: util::ext_of(p),
                    size: meta.len() as i64,
                    mtime: util::mtime_ms(&meta),
                })
            })
            .collect();
        let infos = read_many(core, &files);
        {
            let mut conn = core.db.lock();
            let tx = conn.transaction()?;
            for (f, info) in files.iter().zip(&infos) {
                let Some(&(id, _)) = batch.iter().find(|(_, p)| p == &f.path) else { continue };
                // Skip rows whose file was renamed/moved meanwhile; the next scan handles them.
                let still_there: bool = tx
                    .query_row("SELECT path = ?2 FROM tracks WHERE id = ?1", params![id, f.path], |r| r.get(0))
                    .unwrap_or(false);
                if still_there {
                    write_info(&tx, id, f, info)?;
                }
            }
            tx.commit()?;
        }
        done += batch.len();
        core.emit("scan-progress", serde_json::json!({ "done": done.min(total), "total": total }));
        if last_publish.elapsed() > std::time::Duration::from_millis(1500) || done >= total {
            refresh(core)?;
            last_publish = std::time::Instant::now();
        }
    }
    core.scanning.store(false, Ordering::SeqCst);
    core.emit("scan-state", false);
    refresh(core)?;
    Ok(total)
}

/// Re-reads one file's tags into the database right away (after we edited it).
pub fn reread_file(core: &Core, id: i64, path: &Path) -> Result<()> {
    let meta = std::fs::metadata(path)?;
    let ffprobe = core.tools.read().ffprobe.clone();
    let info = tags::read_info(path, ffprobe.as_deref());
    let f = Found {
        path: util::path_str(path),
        folder: path.parent().map(util::path_str).unwrap_or_default(),
        file_name: path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(),
        ext: util::ext_of(path),
        size: meta.len() as i64,
        mtime: util::mtime_ms(&meta),
    };
    let conn = core.db.lock();
    // A stale (missing) row may already own this path: fold its history into this song.
    if let Some(other) = crate::db::track_id_by_path(&conn, &f.path)? {
        if other != id {
            crate::db::merge_track_into(&conn, other, id)?;
        }
    }
    write_info(&conn, id, &f, &info)?;
    Ok(())
}

/// Path → id for every present local song (used after conversions/downloads).
pub fn find_track_id(core: &Core, path: &Path) -> Option<i64> {
    crate::db::track_id_by_path(&core.db.lock(), &util::path_str(path)).ok().flatten()
}

/// Is this folder already part of some playlist?
pub fn playlist_exists(conn: &Connection, path: &str) -> bool {
    load_playlists(conn)
        .map(|pls| pls.iter().any(|p| p.folders.iter().any(|(f, _)| util::path_key(f) == util::path_key(path))))
        .unwrap_or(false)
}

/// Creates a playlist from one or more folders. Returns its id.
pub fn create_playlist(conn: &Connection, name: &str, folders: &[String], recursive: bool) -> Result<i64> {
    // `playlists.path` is a legacy unique column; folders live in playlist_folders.
    let key = format!("playlist:{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    conn.execute(
        "INSERT INTO playlists (name, path, recursive, created_at) VALUES (?1, ?2, ?3, ?4)",
        params![name.trim(), key, recursive as i64, util::now()],
    )?;
    let id = conn.last_insert_rowid();
    for f in folders {
        conn.execute(
            "INSERT OR IGNORE INTO playlist_folders (playlist_id, path, recursive) VALUES (?1, ?2, ?3)",
            params![id, f, recursive as i64],
        )?;
    }
    Ok(id)
}

pub fn folder_name(path: &str) -> String {
    PathBuf::from(path)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string())
}
