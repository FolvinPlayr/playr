//! Playlists that live on YouTube, kept in sync while Playr runs (`start_sync`).
//!
//! * Importing makes a "YouTube playlist" in Playr: its songs stream, except the ones you
//!   already have, which play from your own file. It follows YouTube: songs added or removed
//!   there, their order and the name (unless renamed in Playr). When the playlist is yours,
//!   removing songs or renaming it in Playr does the same on YouTube (browser sign-in, see
//!   `ytweb`). Downloaded files are never touched by syncing.
//! * Exporting sends a folder playlist to your YouTube account (with the browser's sign-in,
//!   or the official API when the account is linked, see `ytapi`): each song is found on
//!   YouTube Music first and you check the matches. After that, songs added to the folder go
//!   up by themselves when they're found for sure, and songs gone from it come off.
//! * A public Spotify playlist can be imported too: its songs are found on YouTube Music (you
//!   check the matches), and it then follows Spotify the same way, finding new songs there.

use crate::app_state::Core;
use crate::jobs::JobHandle;
use crate::player::{Item, OnlineItem};
use crate::settings::YoutubeAccount;
use crate::youtube::{self, SearchResult};
use crate::{db, library, lookup, spotify, util, ytapi, ytweb};
use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::{HashMap, HashSet};
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct YtPlaylistOut {
    pub id: i64,
    pub name: String,
    /// The YouTube playlist it came from.
    pub source_id: String,
    /// When it was last brought in line with YouTube.
    pub refreshed_at: i64,
    /// Yours on YouTube: removing songs from it or renaming it in Playr does that there too.
    pub editable: bool,
    /// Why the last sync didn't work (the songs from before stay).
    pub sync_error: Option<String>,
    /// From Spotify: songs there that weren't found for sure on YouTube Music, waiting for you
    /// to check them.
    pub waiting: usize,
    pub items: Vec<OnlineItem>,
}

/// What an imported playlist is called until YouTube gives a name.
const DEFAULT_NAME: &str = "YouTube playlist";

pub fn is_liked(list_id: &str) -> bool {
    list_id == "LM" || list_id == "LL"
}

/// Whose Liked music the imported one is (a `YoutubeAccount`). Liked music is whichever
/// account Playr uses, so while another one is chosen it's neither read nor changed: it would
/// turn into that account's.
const LIKED_ACCOUNT: &str = "yt_liked_account";

fn remember_liked_account(core: &Core) -> Result<()> {
    if !ytweb::signed_in(core) {
        return Ok(());
    }
    let a = ytweb::active_account(core)?;
    let json = serde_json::to_string(&YoutubeAccount { key: a.key.clone(), name: a.label() })?;
    db::kv_set(&core.db.lock(), LIKED_ACCOUNT, &json)
}

fn check_liked_account(core: &Core) -> Result<()> {
    if !ytweb::signed_in(core) {
        return Ok(());
    }
    let saved = db::kv_get(&core.db.lock(), LIKED_ACCOUNT)?.and_then(|j| serde_json::from_str::<YoutubeAccount>(&j).ok());
    let Some(saved) = saved else {
        return Ok(());
    };
    let now = ytweb::active_account(core)?;
    if now.key != saved.key {
        bail!(
            "this is {}'s Liked music, and Playr now uses {}. Switch back under Settings → YouTube → Account to sync it.",
            saved.name,
            now.label()
        );
    }
    Ok(())
}

impl YtPlaylistOut {
    pub fn url(&self) -> String {
        match self.spotify() {
            Some(id) => spotify::playlist_url(id),
            None => playlist_url(&self.source_id),
        }
    }

    /// The Spotify playlist it was made from, when it was.
    pub fn spotify(&self) -> Option<&str> {
        spotify::from_source(&self.source_id)
    }
}

pub fn playlist_url(list_id: &str) -> String {
    if list_id == "LL" || list_id == "LM" {
        "https://music.youtube.com/playlist?list=LM".into()
    } else {
        format!("https://music.youtube.com/playlist?list={list_id}")
    }
}

/// The playlist ID in a link ("…playlist?list=PL…", "…watch?v=…&list=…", ".../browse/VLPL…"),
/// or a bare ID.
pub fn playlist_id(link: &str) -> Option<String> {
    let link = link.trim();
    let id = if let Some(i) = link.find("list=") {
        link[i + 5..].split(['&', '#', ' ', '/']).next().unwrap_or("")
    } else if let Some(i) = link.find("/browse/VL") {
        link[i + 10..].split(['?', '&', '#', ' ', '/']).next().unwrap_or("")
    } else if !link.contains(['/', '?', '=', ' ']) {
        link
    } else {
        ""
    };
    (id.len() >= 2 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')).then(|| id.to_string())
}

// ---------------------------------------------------------------------------------------------
// Reading a playlist from YouTube

pub struct Fetched {
    pub name: String,
    /// The songs, each with its entry in the playlist when that's known.
    pub items: Vec<(OnlineItem, Option<String>)>,
    /// Whether it's yours to edit; None when the way it was read doesn't tell.
    pub editable: Option<bool>,
}

/// Reads a playlist: through YouTube Music as anyone sees it (best song details, public and
/// unlisted playlists), or signed in with the browser's sign-in first when `signed_first`
/// (private and your own playlists: that also tells whether it's yours), then the other way,
/// then through the linked account, then yt-dlp.
pub fn fetch(core: &Core, list_id: &str, signed_first: bool) -> Result<Fetched> {
    let mut errors = Vec::new();
    let liked = is_liked(list_id);
    let signed_in = ytweb::signed_in(core);
    let signed = |errors: &mut Vec<String>| -> Option<Fetched> {
        match ytweb::playlist_full(core, if liked { "LM" } else { list_id }) {
            Ok(Some(p)) if !p.songs.is_empty() => Some(Fetched {
                name: if liked { "Liked music".into() } else { p.name },
                // Liked music is yours too: taking a song out of it unlikes it.
                editable: Some(p.editable || liked),
                items: p.songs.into_iter().map(|(r, entry)| (online_item(r), entry)).collect(),
            }),
            Ok(_) => None,
            Err(e) => {
                errors.push(format!("{e:#}"));
                None
            }
        }
    };
    let first = signed_in && (signed_first || liked);
    if first {
        if let Some(f) = signed(&mut errors) {
            return Ok(f);
        }
    }
    if !liked {
        match youtube::browse_playlist(list_id) {
            Ok(p) if !p.songs.is_empty() => {
                let items = p.songs.into_iter().map(|(r, entry)| (online_item(r), entry)).collect();
                return Ok(Fetched { name: p.name, items, editable: None });
            }
            Ok(_) => {}
            Err(e) => errors.push(format!("{e:#}")),
        }
    }
    if signed_in && !first {
        if let Some(f) = signed(&mut errors) {
            return Ok(f);
        }
    }
    if ytapi::linked(core) {
        // Liked Music is the account's Liked videos to the API.
        let api_id = if liked { "LL" } else { list_id };
        match ytapi::playlist(core, api_id) {
            Ok((name, videos)) => {
                let items = videos.iter().map(|v| (video_item(&v.id, &v.title, &v.channel, v.duration), None)).collect();
                return Ok(Fetched { name, items, editable: None });
            }
            Err(e) => errors.push(format!("{e:#}")),
        }
    } else if liked && !signed_in {
        bail!("your Liked music needs your YouTube sign-in: {}", ytweb::NO_SIGN_IN);
    }
    match fetch_ytdlp(core, list_id, liked) {
        Ok(f) if !f.items.is_empty() => return Ok(f),
        Ok(_) => {}
        Err(e) => errors.push(format!("{e:#}")),
    }
    if !ytapi::linked(core) && !signed_in {
        bail!("couldn't open that playlist. If it's private, choose your browser under Settings → YouTube → Sign-in.");
    }
    errors.dedup();
    bail!("couldn't open that playlist ({})", errors.join("; "))
}

fn fetch_ytdlp(core: &Core, list_id: &str, liked: bool) -> Result<Fetched> {
    let dl = youtube::YtDlp::from_core(core)?;
    // Liked Music is the Liked videos to yt-dlp too.
    let list_id = if liked { "LL" } else { list_id };
    let v = youtube::flat_playlist(&dl, &format!("https://www.youtube.com/playlist?list={list_id}"), liked)?;
    let items = v["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let id = e["id"].as_str().filter(|id| youtube::valid_video_id(id))?;
            let channel = e["channel"].as_str().or(e["uploader"].as_str()).unwrap_or("");
            Some((video_item(id, e["title"].as_str()?, channel, e["duration"].as_f64()), None))
        })
        .collect();
    Ok(Fetched { name: v["title"].as_str().unwrap_or_default().to_string(), items, editable: None })
}

pub fn online_item(r: SearchResult) -> OnlineItem {
    OnlineItem {
        video_id: r.video_id,
        title: r.title,
        artist: r.artist,
        album: r.album,
        duration: r.duration,
        thumbnail: r.thumbnail,
        thumbnail_large: r.thumbnail_large,
    }
}

/// A song from a plain video title: "Artist - Song (Official Video)" by the artist's channel,
/// or a "Artist - Topic" channel's upload (whose titles are just the song).
fn video_item(id: &str, title: &str, channel: &str, duration: Option<f64>) -> OnlineItem {
    let channel = channel.trim();
    let (artist, song) = match channel.strip_suffix(" - Topic") {
        Some(artist) => (artist.to_string(), lookup::clean_display(title)),
        None => {
            let cleaned = lookup::clean_display(title);
            let split = [" - ", " – ", " — ", " | "].iter().find_map(|sep| cleaned.split_once(sep));
            match split {
                Some((left, right)) => {
                    // "Song - Artist" uploads: the channel's name tells which side the artist is.
                    let ch = key(channel.trim_end_matches("VEVO"));
                    let (left, right) = (left.trim().to_string(), right.trim().to_string());
                    if !ch.is_empty() && key(&right).contains(&ch) && !key(&left).contains(&ch) {
                        (right, left)
                    } else {
                        (left, right)
                    }
                }
                None => (channel.trim_end_matches("VEVO").trim().to_string(), cleaned),
            }
        }
    };
    OnlineItem {
        video_id: id.to_string(),
        title: song,
        artist,
        album: None,
        duration,
        thumbnail: Some(format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg")),
        thumbnail_large: Some(format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")),
    }
}

/// Letters and digits only, lower-cased.
fn key(s: &str) -> String {
    crate::model::norm(s).chars().filter(|c| c.is_alphanumeric()).collect()
}

/// What decides that two songs are the same: primary artist, title, and whether it's a
/// live/remix/… version.
pub fn song_key(artist: &str, title: &str) -> String {
    let (t, variant) = lookup::title_key(title);
    let first = artist.split([',', '&', ';', '/']).next().unwrap_or(artist);
    format!("{}|{t}|{}", lookup::artist_keys(first).1, u8::from(variant))
}

// ---------------------------------------------------------------------------------------------
// Stored playlists

pub fn load_all(conn: &Connection) -> Result<Vec<YtPlaylistOut>> {
    let mut stmt = conn.prepare(
        "SELECT id, name, source_id, refreshed_at, COALESCE(editable, 0), sync_error, \
         (SELECT COUNT(*) FROM spotify_tracks s WHERE s.playlist_id = yt_playlists.id AND s.waiting = 1 AND s.position IS NOT NULL) \
         FROM yt_playlists ORDER BY name COLLATE NOCASE",
    )?;
    let mut lists = stmt
        .query_map([], |r| {
            Ok(YtPlaylistOut {
                id: r.get(0)?,
                name: r.get(1)?,
                source_id: r.get(2)?,
                refreshed_at: r.get(3)?,
                editable: r.get::<_, i64>(4)? != 0,
                sync_error: r.get(5)?,
                waiting: r.get::<_, i64>(6)? as usize,
                items: Vec::new(),
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let at: HashMap<i64, usize> = lists.iter().enumerate().map(|(i, p)| (p.id, i)).collect();
    let mut stmt = conn.prepare(
        "SELECT playlist_id, video_id, title, artist, album, duration, thumbnail, thumbnail_large \
         FROM yt_playlist_items ORDER BY playlist_id, position",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, i64>(0)?,
            OnlineItem {
                video_id: r.get(1)?,
                title: r.get(2)?,
                artist: r.get(3)?,
                album: r.get(4)?,
                duration: r.get(5)?,
                thumbnail: r.get(6)?,
                thumbnail_large: r.get(7)?,
            },
        ))
    })?;
    for row in rows {
        let (pl, item) = row?;
        if let Some(&i) = at.get(&pl) {
            lists[i].items.push(item);
        }
    }
    Ok(lists)
}

/// Makes the playlist's songs exactly these, in this order.
fn replace_items(conn: &Connection, playlist: i64, items: &[(OnlineItem, Option<String>)]) -> Result<()> {
    conn.execute("DELETE FROM yt_playlist_items WHERE playlist_id = ?1", [playlist])?;
    let mut stmt = conn.prepare(
        "INSERT OR IGNORE INTO yt_playlist_items \
         (playlist_id, position, video_id, title, artist, album, duration, thumbnail, thumbnail_large, set_video_id) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
    )?;
    for (i, (it, entry)) in items.iter().enumerate() {
        stmt.execute(params![
            playlist,
            i as i64,
            it.video_id,
            it.title,
            it.artist,
            it.album,
            it.duration,
            it.thumbnail,
            it.thumbnail_large,
            entry
        ])?;
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct Imported {
    pub id: i64,
    pub name: String,
    pub songs: usize,
    /// It had been imported before; this synced it instead.
    pub refreshed: bool,
}

pub fn import(core: &Core, list_id: &str) -> Result<Imported> {
    let existing: Option<i64> = core.db.lock().query_row("SELECT id FROM yt_playlists WHERE source_id = ?1", [list_id], |r| r.get(0)).optional()?;
    if let Some(id) = existing {
        let s = sync(core, id)?;
        let name = core.snapshot.read().yt_playlist(id).map(|p| p.name.clone()).unwrap_or_default();
        return Ok(Imported { id, name, songs: s.added, refreshed: true });
    }
    // Signed in first: that also tells whether the playlist is yours.
    let f = fetch(core, list_id, true)?;
    if f.items.is_empty() {
        bail!("that playlist has no songs");
    }
    if is_liked(list_id) {
        remember_liked_account(core)?;
    }
    let name = if f.name.trim().is_empty() { DEFAULT_NAME.to_string() } else { f.name.trim().to_string() };
    let id = {
        let conn = core.db.lock();
        let tx = conn.unchecked_transaction()?;
        let now = util::now();
        tx.execute(
            "INSERT INTO yt_playlists (name, source_id, created_at, refreshed_at, source_name, editable) VALUES (?1, ?2, ?3, ?3, ?1, ?4)",
            params![name, list_id, now, f.editable],
        )?;
        let id = tx.last_insert_rowid();
        replace_items(&tx, id, &f.items)?;
        tx.commit()?;
        id
    };
    LAST_TRY.lock().get_or_insert_with(HashMap::new).insert(id, Instant::now());
    library::refresh(core)?;
    Ok(Imported { id, name, songs: f.items.len(), refreshed: false })
}

/// What a sync changed.
#[derive(Debug, Clone, Default)]
pub struct Synced {
    pub added: usize,
    pub removed: usize,
    /// The new name, when YouTube's changed.
    pub renamed: Option<String>,
}

/// One sync at a time (the background one, "Sync now", exporting).
static SYNC_LOCK: Mutex<()> = Mutex::new(());
/// When each imported playlist was last synced (or tried), this run.
static LAST_TRY: Mutex<Option<HashMap<i64, Instant>>> = Mutex::new(None);

fn set_sync_error(core: &Core, id: i64, error: &str) -> Result<()> {
    let changed = core.db.lock().execute(
        "UPDATE yt_playlists SET sync_error = ?2 WHERE id = ?1 AND sync_error IS NOT ?2",
        params![id, error],
    )?;
    if changed > 0 {
        library::refresh(core)?;
    }
    Ok(())
}

/// Brings an imported playlist in line with YouTube: its songs, their order, and its name
/// (unless it was renamed in Playr).
pub fn sync(core: &Core, id: i64) -> Result<Synced> {
    let _one_at_a_time = SYNC_LOCK.lock();
    LAST_TRY.lock().get_or_insert_with(HashMap::new).insert(id, Instant::now());
    let row: Option<(String, String, Option<String>, Option<bool>)> = core
        .db
        .lock()
        .query_row("SELECT source_id, name, source_name, editable FROM yt_playlists WHERE id = ?1", [id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get::<_, Option<i64>>(3)?.map(|e| e != 0)))
        })
        .optional()?;
    let (source, name, source_name, editable) = row.context("that playlist is gone")?;
    if let Some(list) = spotify::from_source(&source) {
        return sync_spotify(core, id, list, &name, source_name.as_deref());
    }
    if is_liked(&source) {
        if let Err(e) = check_liked_account(core) {
            set_sync_error(core, id, &format!("{e:#}"))?;
            return Err(e);
        }
    }
    // Signed in for your own playlists (and while it isn't known yet whether it's yours).
    let f = match fetch(core, &source, editable != Some(false)) {
        Ok(f) => f,
        Err(e) => {
            set_sync_error(core, id, &format!("{e:#}"))?;
            return Err(e);
        }
    };
    let old: Vec<String> = {
        let conn = core.db.lock();
        let mut stmt = conn.prepare("SELECT video_id FROM yt_playlist_items WHERE playlist_id = ?1 ORDER BY position")?;
        let rows = stmt.query_map([id], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
        rows
    };
    if f.items.is_empty() && !old.is_empty() {
        // More likely a hiccup than the playlist really emptied: keep its songs.
        set_sync_error(core, id, "YouTube showed this playlist empty, so its songs were kept")?;
        return Ok(Synced::default());
    }
    let old_set: HashSet<&str> = old.iter().map(String::as_str).collect();
    let new_set: HashSet<&str> = f.items.iter().map(|(i, _)| i.video_id.as_str()).collect();
    let added = new_set.difference(&old_set).count();
    let removed = old_set.difference(&new_set).count();
    // The name follows YouTube's unless it was renamed in Playr.
    let yt_name = f.name.trim().to_string();
    let follows = match &source_name {
        Some(s) => *s == name,
        None => name == DEFAULT_NAME || name == yt_name,
    };
    let renamed = (follows && !yt_name.is_empty() && yt_name != name).then(|| yt_name.clone());
    {
        let conn = core.db.lock();
        let tx = conn.unchecked_transaction()?;
        replace_items(&tx, id, &f.items)?;
        tx.execute(
            "UPDATE yt_playlists SET refreshed_at = ?2, sync_error = NULL, source_name = COALESCE(NULLIF(?3, ''), source_name), \
             editable = COALESCE(?4, editable), name = COALESCE(?5, name) WHERE id = ?1",
            params![id, util::now(), yt_name, f.editable, renamed],
        )?;
        tx.commit()?;
    }
    library::refresh(core)?;
    Ok(Synced { added, removed, renamed })
}

fn playlist_row(core: &Core, id: i64) -> Result<(String, bool)> {
    let row: Option<(String, bool)> = core
        .db
        .lock()
        .query_row("SELECT source_id, COALESCE(editable, 0) FROM yt_playlists WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get::<_, i64>(1)? != 0)))
        .optional()?;
    row.context("that playlist is gone")
}

/// Renames the playlist; on YouTube too when it's yours (else only in Playr, which then keeps
/// that name instead of following YouTube's).
pub fn rename(core: &Core, id: i64, name: &str) -> Result<()> {
    let name = name.trim();
    if name.is_empty() {
        bail!("the name can't be empty");
    }
    let (source, editable) = playlist_row(core, id)?;
    if editable && !is_liked(&source) && ytweb::signed_in(core) {
        let _one_at_a_time = SYNC_LOCK.lock();
        ytweb::rename_playlist(core, &source, name)?;
        core.db.lock().execute("UPDATE yt_playlists SET name = ?2, source_name = ?2 WHERE id = ?1", params![id, name])?;
    } else {
        core.db.lock().execute("UPDATE yt_playlists SET name = ?2 WHERE id = ?1", params![id, name])?;
    }
    library::refresh(core)
}

/// Removes the playlist from Playr (not from YouTube; downloaded songs stay).
pub fn remove(core: &Core, id: i64) -> Result<()> {
    if playlist_row(core, id).is_ok_and(|(source, _)| is_liked(&source)) {
        db::kv_delete(&core.db.lock(), LIKED_ACCOUNT)?;
    }
    core.db.lock().execute("DELETE FROM yt_playlists WHERE id = ?1", [id])?;
    library::refresh(core)
}

/// Takes songs out of one of your playlists, on YouTube first (in Liked music: unlikes them),
/// so the next sync doesn't bring them back.
pub fn remove_items(core: &Core, id: i64, video_ids: &[String]) -> Result<()> {
    let (source, editable) = playlist_row(core, id)?;
    if spotify::from_source(&source).is_some() {
        return spotify_leave_out(core, id, video_ids, false);
    }
    if !editable {
        bail!("this playlist isn't yours on YouTube, so Playr shows it as it is there");
    }
    if !ytweb::signed_in(core) {
        bail!("taking songs out needs your YouTube sign-in: {}", ytweb::NO_SIGN_IN);
    }
    {
        let _one_at_a_time = SYNC_LOCK.lock();
        if is_liked(&source) {
            check_liked_account(core)?;
            for v in video_ids {
                ytweb::unlike(core, v)?;
            }
        } else {
            // Each song's entry in the playlist says which one to take out; read them afresh
            // if some aren't known.
            let known: HashMap<String, String> = {
                let conn = core.db.lock();
                let mut stmt = conn.prepare("SELECT video_id, set_video_id FROM yt_playlist_items WHERE playlist_id = ?1 AND set_video_id IS NOT NULL")?;
                let rows = stmt.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
                rows
            };
            let mut entries: Vec<(String, String)> = video_ids.iter().filter_map(|v| Some((v.clone(), known.get(v)?.clone()))).collect();
            if entries.len() < video_ids.len() {
                let p = ytweb::playlist_full(core, &source)?.context("YouTube doesn't show this playlist any more")?;
                entries = p.songs.into_iter().filter_map(|(r, e)| video_ids.contains(&r.video_id).then_some((r.video_id, e?))).collect();
            }
            if !entries.is_empty() {
                ytweb::remove_from_playlist(core, &source, &entries)?;
            }
        }
        let conn = core.db.lock();
        let mut stmt = conn.prepare("DELETE FROM yt_playlist_items WHERE playlist_id = ?1 AND video_id = ?2")?;
        for v in video_ids {
            stmt.execute(params![id, v])?;
        }
    }
    library::refresh(core)
}

/// The songs found on YouTube Music for one of yours, and how sure the best one is.
pub type Found = (Vec<SearchResult>, Confidence);

/// What adding songs to one of your playlists did.
#[derive(Debug, Clone, Default)]
pub struct AddedSongs {
    pub added: usize,
    /// On it already.
    pub already: usize,
    /// Your songs that weren't found for sure on YouTube Music: what was found (or why the
    /// search failed), for you to check, by track id.
    pub unsure: Vec<(i64, Result<Found, String>)>,
    /// Why YouTube didn't take the rest, when it stopped partway.
    pub error: Option<String>,
}

/// The YouTube Music song a file of yours is known to be: the video it was downloaded from,
/// or an online song in one of your playlists that plays from it.
fn known_song(snap: &library::Snapshot, track_id: i64) -> Option<OnlineItem> {
    let t = snap.index.get(&track_id).map(|&i| &snap.tracks[i])?;
    if let Some(video) = snap.yt_links.iter().find(|(_, &id)| id == track_id).map(|(v, _)| v) {
        return Some(OnlineItem {
            video_id: video.clone(),
            title: t.title.clone(),
            artist: t.band.clone(),
            album: t.album.clone(),
            duration: Some(t.duration).filter(|d| *d > 0.0),
            thumbnail: Some(format!("https://i.ytimg.com/vi/{video}/mqdefault.jpg")),
            thumbnail_large: Some(format!("https://i.ytimg.com/vi/{video}/hqdefault.jpg")),
        });
    }
    let imported = snap.yt_playlists.iter().flat_map(|p| p.items.iter());
    let mine = snap.my_playlists.iter().flat_map(|p| p.items.iter()).filter_map(|i| match i {
        Item::Online(o) => Some(o),
        Item::Local { .. } | Item::Station(_) => None,
    });
    imported.chain(mine).find(|o| snap.local_copy(o) == Some(track_id)).cloned()
}

/// Adds songs to the end of one of your playlists, on YouTube (to Liked music: likes them).
/// Your files go as the YouTube Music song they're known to be, or are looked for there: the
/// ones found for sure go along, the others come back for you to check.
pub fn add_songs(core: &Core, id: i64, items: &[Item]) -> Result<AddedSongs> {
    let (source, editable) = playlist_row(core, id)?;
    if spotify::from_source(&source).is_some() || !editable {
        bail!("this playlist isn't yours on YouTube, so Playr can't add songs to it");
    }
    let liked = is_liked(&source);
    // Liking goes through the website only.
    let api = ytapi::linked(core) && !liked;
    if !api && !ytweb::signed_in(core) {
        bail!("adding songs needs your YouTube sign-in: {}", ytweb::NO_SIGN_IN);
    }
    if liked {
        check_liked_account(core)?;
    }
    let snap = core.snapshot.read().clone();
    let pl = snap.yt_playlist(id).context("that playlist is gone")?;
    let mut present: HashSet<String> = pl.items.iter().map(|i| i.video_id.clone()).collect();
    let had: HashSet<i64> = pl.items.iter().filter_map(|i| snap.local_copy(i)).collect();
    let mut out = AddedSongs::default();
    let mut sure: Vec<OnlineItem> = Vec::new();
    let mut look_up: Vec<i64> = Vec::new();
    for item in items {
        match item {
            Item::Online(o) => sure.push(o.clone()),
            Item::Local { id: t } if had.contains(t) => out.already += 1,
            Item::Local { id: t } => match known_song(&snap, *t) {
                Some(o) => sure.push(o),
                None => look_up.push(*t),
            },
            Item::Station(_) => {}
        }
    }
    // One at a time (searches are spaced out); once YouTube turns Playr away, searching on
    // would only make that worse.
    let mut turned_away: Option<String> = None;
    for t in look_up {
        if let Some(e) = &turned_away {
            out.unsure.push((t, Err(e.clone())));
            continue;
        }
        match match_track(core, t) {
            Ok(m) if matches!(m.confidence, Confidence::Known | Confidence::Good) && !m.candidates.is_empty() => {
                sure.push(online_item(m.candidates[0].clone()));
            }
            Ok(m) => out.unsure.push((t, Ok((m.candidates, m.confidence)))),
            Err(e) => {
                let e = format!("{e:#}");
                if youtube::is_bot_check(&e) {
                    turned_away = Some(e.clone());
                }
                out.unsure.push((t, Err(e)));
            }
        }
    }
    let mut fresh: Vec<OnlineItem> = Vec::new();
    for o in sure {
        if present.insert(o.video_id.clone()) {
            fresh.push(o);
        } else {
            out.already += 1;
        }
    }
    if fresh.is_empty() {
        return Ok(out);
    }
    let _one_at_a_time = SYNC_LOCK.lock();
    let videos: Vec<String> = fresh.iter().map(|o| o.video_id.clone()).collect();
    let mut done = 0;
    let mut failure = None;
    // The API adds one song per call; the website adds a batch at once.
    let batch = if liked || api { 1 } else { 25 };
    for chunk in videos.chunks(batch) {
        let r = if liked {
            ytweb::like(core, &chunk[0])
        } else if api {
            ytapi::add_to_playlist(core, &source, &chunk[0])
        } else {
            ytweb::add_to_playlist(core, &source, chunk)
        };
        if let Err(e) = r {
            failure = Some(e);
            break;
        }
        done += chunk.len();
    }
    // Shown right away; the next sync brings each one's entry in the playlist.
    if done > 0 {
        let conn = core.db.lock();
        let tx = conn.unchecked_transaction()?;
        let start: i64 = if liked {
            // Liked music has the newest first.
            tx.execute("UPDATE yt_playlist_items SET position = position + ?2 WHERE playlist_id = ?1", params![id, done as i64])?;
            0
        } else {
            tx.query_row("SELECT COALESCE(MAX(position) + 1, 0) FROM yt_playlist_items WHERE playlist_id = ?1", [id], |r| r.get(0))?
        };
        let mut stmt = tx.prepare(
            "INSERT OR IGNORE INTO yt_playlist_items \
             (playlist_id, position, video_id, title, artist, album, duration, thumbnail, thumbnail_large) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )?;
        for (i, o) in fresh[..done].iter().enumerate() {
            stmt.execute(params![id, start + i as i64, o.video_id, o.title, o.artist, o.album, o.duration, o.thumbnail, o.thumbnail_large])?;
        }
        drop(stmt);
        tx.commit()?;
        drop(conn);
        library::refresh(core)?;
    }
    out.added = done;
    out.error = failure.map(|e| format!("{e:#}"));
    Ok(out)
}

/// Songs found in the library to be YouTube videos: downloaded with Playr (remembered), or
/// with yt-dlp's " [videoid]" at the end of the file name. video id → track id.
pub fn load_links(conn: &Connection, tracks: &[library::TrackOut]) -> Result<HashMap<String, i64>> {
    let by_path: HashMap<String, i64> = tracks.iter().map(|t| (util::path_key(&t.path), t.id)).collect();
    let mut links = HashMap::new();
    for t in tracks {
        let stem = library::file_stem(&t.file_name);
        if let Some(id) = stem.strip_suffix(']').and_then(|s| s.rsplit_once('[')).map(|(_, id)| id) {
            if youtube::valid_video_id(id) {
                links.insert(id.to_string(), t.id);
            }
        }
    }
    let mut stmt = conn.prepare("SELECT substr(key, 8), value FROM kv WHERE key LIKE 'ytlink:%'")?;
    for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
        let (video, path) = row?;
        if let Some(&id) = by_path.get(&util::path_key(&path)) {
            links.insert(video, id);
        }
    }
    Ok(links)
}

// ---------------------------------------------------------------------------------------------
// Downloading

/// Downloads the songs you don't have yet, one after another, into `folder`.
pub fn download_many(core: &Arc<Core>, items: &[OnlineItem], folder: &str, format: &str, embed: bool, job: &JobHandle) -> Result<String> {
    let todo: Vec<&OnlineItem> = {
        let snap = core.snapshot.read().clone();
        items.iter().filter(|i| snap.local_copy(i).is_none() && !core.yt.is_downloading(&i.video_id)).collect()
    };
    if todo.is_empty() {
        if items.iter().any(|i| core.yt.is_downloading(&i.video_id)) {
            return Ok("Already downloading".into());
        }
        return Ok("You already have all of these songs".into());
    }
    std::fs::create_dir_all(folder).with_context(|| format!("can't create folder {folder}"))?;
    let n = todo.len();
    let mut saved = 0;
    let mut failed: Vec<String> = Vec::new();
    let mut stopped = None;
    for (i, item) in todo.into_iter().enumerate() {
        if job.cancelled() {
            break;
        }
        // Saved meanwhile (from its own row, say), or being saved right now?
        if core.snapshot.read().local_copy(item).is_some() || core.yt.is_downloading(&item.video_id) {
            continue;
        }
        if i > 0 {
            // A pause between songs, so YouTube doesn't see a burst.
            std::thread::sleep(Duration::from_secs(2));
        }
        let part = job.part(i as f64 / n as f64, (i + 1) as f64 / n as f64, &format!("{}/{n} {}", i + 1, item.title));
        let req = youtube::DownloadRequest {
            video_id: item.video_id.clone(),
            file_name: youtube::default_file_name(core, &item.artist, &item.title),
            folder: folder.to_string(),
            format: format.to_string(),
            title: item.title.clone(),
            artist: item.artist.clone(),
            album: item.album.clone(),
            cover_url: item.thumbnail_large.clone().or(item.thumbnail.clone()),
            embed_cover: embed,
        };
        match youtube::download(core, req, &part) {
            Ok(_) => saved += 1,
            Err(_) if job.cancelled() => break,
            Err(e) => {
                let msg = format!("{e:#}");
                // YouTube turned Playr away: carrying on would only make that worse.
                if youtube::is_bot_check(&msg) {
                    stopped = Some(msg);
                    break;
                }
                failed.push(format!("{}: {msg}", item.title));
            }
        }
    }
    if job.cancelled() {
        bail!("cancelled");
    }
    let mut summary = format!("Saved {} of {n}", saved);
    if !failed.is_empty() {
        summary += &format!(" — failed: {}", failed.join("; "));
    }
    let nothing = saved == 0 && (!failed.is_empty() || stopped.is_some());
    if let Some(why) = stopped {
        summary += &format!(" — stopped: {why}");
    }
    // Shown as failed, not done, when not one song was saved.
    if nothing {
        bail!(summary);
    }
    Ok(summary)
}

// ---------------------------------------------------------------------------------------------
// Exporting a folder playlist to the account

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Confidence {
    /// Downloaded from YouTube: it's that very video.
    Known,
    /// Same artist and title (and length, when both are known).
    Good,
    /// Something close came up; worth a look.
    Unsure,
    NotFound,
}

#[derive(Debug, Clone)]
pub struct ExportMatch {
    /// Best first.
    pub candidates: Vec<SearchResult>,
    pub confidence: Confidence,
}

/// Finds a song on YouTube Music (searches are spaced out, see `lookup::youtube_music_search`).
pub fn match_track(core: &Core, track_id: i64) -> Result<ExportMatch> {
    let snap = core.snapshot.read().clone();
    let t = snap.index.get(&track_id).map(|&i| snap.tracks[i].clone()).context("that song isn't in the library any more")?;
    if let Some(video) = snap.yt_links.iter().find(|(_, &id)| id == track_id).map(|(v, _)| v.clone()) {
        let known = SearchResult {
            title: t.title.clone(),
            artist: t.band.clone(),
            artists: vec![t.band.clone()],
            album: t.album.clone(),
            duration: Some(t.duration).filter(|d| *d > 0.0),
            duration_text: None,
            thumbnail: Some(format!("https://i.ytimg.com/vi/{video}/mqdefault.jpg")),
            thumbnail_large: None,
            extra: None,
            video_id: video,
        };
        return Ok(ExportMatch { candidates: vec![known], confidence: Confidence::Known });
    }
    let (candidates, confidence) = find_song(&t.band, &t.title, Some(t.duration).filter(|d| *d > 0.0))?;
    Ok(ExportMatch { candidates, confidence })
}

/// Finds a song on YouTube Music: the results, best first, and how sure the first one is
/// (searches are spaced out, see `lookup::youtube_music_search`).
pub fn find_song(artist: &str, title: &str, duration: Option<f64>) -> Result<(Vec<SearchResult>, Confidence)> {
    let query = if artist.is_empty() { title.to_string() } else { format!("{artist} {title}") };
    let results = lookup::youtube_music_search(&query)?;
    let (want_title, want_variant) = lookup::title_key(title);
    let mut scored: Vec<(u8, SearchResult)> = results
        .into_iter()
        .take(8)
        .map(|r| {
            let (found, variant) = lookup::title_key(&r.title);
            let title_ok = !want_title.is_empty() && found == want_title && variant == want_variant;
            let artist_ok = !artist.is_empty() && r.artists.iter().chain([&r.artist]).any(|a| lookup::same_artist(a, artist));
            let length_ok = match (duration, r.duration) {
                (Some(a), Some(b)) => lookup::duration_close(a, b),
                _ => true,
            };
            let score = u8::from(title_ok) * 4 + u8::from(artist_ok) * 2 + u8::from(length_ok);
            (score, r)
        })
        .collect();
    // Stable: equally good results keep YouTube Music's order.
    scored.sort_by_key(|s| std::cmp::Reverse(s.0));
    let confidence = match scored.first().map(|s| s.0) {
        None => Confidence::NotFound,
        Some(7) => Confidence::Good,
        Some(_) => Confidence::Unsure,
    };
    Ok((scored.into_iter().map(|(_, r)| r).take(6).collect(), confidence))
}

#[derive(Debug, Clone, Default)]
pub struct ExportState {
    /// The YouTube playlist an earlier export made.
    pub yt_playlist_id: Option<String>,
    pub title: Option<String>,
    /// Songs already sent, or left out on purpose.
    pub decided: HashSet<i64>,
}

pub fn export_state(core: &Core, playlist: i64) -> Result<ExportState> {
    let conn = core.db.lock();
    let head: Option<(String, String)> = conn
        .query_row("SELECT yt_playlist_id, title FROM yt_exports WHERE playlist_id = ?1", [playlist], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?;
    let Some((yt, title)) = head else { return Ok(ExportState::default()) };
    let mut stmt = conn.prepare("SELECT track_id FROM yt_export_items WHERE playlist_id = ?1")?;
    let decided = stmt.query_map([playlist], |r| r.get(0))?.collect::<rusqlite::Result<HashSet<i64>>>()?;
    Ok(ExportState { yt_playlist_id: Some(yt), title: Some(title), decided })
}

#[derive(Debug, Clone)]
pub struct ExportPick {
    pub track_id: i64,
    /// None: leave the song out (and don't ask again next time).
    pub video_id: Option<String>,
}

/// Creates the YouTube playlist (or reuses the one made last time) and adds the picked songs.
/// Goes through the official API when the account is linked (stopping when its daily quota
/// runs out; exporting again later carries on), otherwise with the browser's sign-in.
pub fn export(core: &Arc<Core>, playlist: i64, title: &str, privacy: &str, picks: Vec<ExportPick>, job: &JobHandle) -> Result<String> {
    core.jobs.progress(job, 0.01, "Waiting for the YouTube sync to finish…");
    let _one_at_a_time = SYNC_LOCK.lock();
    let api = ytapi::linked(core);
    if !api && !ytweb::signed_in(core) {
        bail!("exporting needs your YouTube sign-in: {}", ytweb::NO_SIGN_IN);
    }
    let state = export_state(core, playlist)?;
    core.jobs.progress(job, 0.02, "Opening your YouTube playlist…");
    let mut present: HashSet<String> = HashSet::new();
    let mut yt_id = None;
    if let Some(id) = state.yt_playlist_id.clone() {
        let ids = if api {
            match ytapi::playlist_video_ids(core, &id) {
                Ok(ids) => Some(ids),
                Err(e) if e.downcast_ref::<ytapi::ApiError>().is_some_and(|a| a.reason == "playlistNotFound") => None,
                Err(e) => return Err(e),
            }
        } else {
            ytweb::playlist(core, &id)?.map(|(_, songs)| songs.into_iter().map(|s| s.video_id).collect())
        };
        match ids {
            Some(ids) => {
                present.extend(ids);
                yt_id = Some(id);
            }
            // Deleted on YouTube since: make a new one.
            None => {
                core.db.lock().execute("DELETE FROM yt_exports WHERE playlist_id = ?1", [playlist])?;
            }
        }
    }
    let title = state.title.clone().filter(|_| yt_id.is_some()).unwrap_or_else(|| title.trim().to_string());
    let yt_id = match yt_id {
        Some(id) => id,
        None => {
            core.jobs.progress(job, 0.04, "Creating the playlist on YouTube…");
            let id = if api { ytapi::create_playlist(core, &title, privacy)? } else { ytweb::create_playlist(core, &title, privacy)? };
            core.db.lock().execute(
                "INSERT INTO yt_exports (playlist_id, yt_playlist_id, title, exported_at) VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT(playlist_id) DO UPDATE SET yt_playlist_id = excluded.yt_playlist_id, title = excluded.title",
                params![playlist, id, title, util::now()],
            )?;
            id
        }
    };
    let record = |track: i64, video: Option<&str>| -> Result<()> {
        core.db.lock().execute(
            "INSERT INTO yt_export_items (playlist_id, track_id, video_id) VALUES (?1, ?2, ?3) \
             ON CONFLICT(playlist_id, track_id) DO UPDATE SET video_id = excluded.video_id",
            params![playlist, track, video],
        )?;
        Ok(())
    };
    let mut to_add = Vec::new();
    for p in &picks {
        match &p.video_id {
            None => record(p.track_id, None)?,
            Some(v) if present.contains(v) => record(p.track_id, Some(v))?,
            Some(v) => to_add.push((p.track_id, v.clone())),
        }
    }
    let add = |videos: &[String]| -> Result<()> {
        if api {
            videos.iter().try_for_each(|v| ytapi::add_to_playlist(core, &yt_id, v))
        } else {
            ytweb::add_to_playlist(core, &yt_id, videos)
        }
    };
    let n = to_add.len();
    let mut added = 0;
    let mut failed = Vec::new();
    let mut quota = false;
    // The API adds one song per call; the website adds a batch at once.
    let batch = if api { 1 } else { 25 };
    for (i, chunk) in to_add.chunks(batch).enumerate() {
        if job.cancelled() {
            break;
        }
        let first = i * batch;
        let label = if chunk.len() == 1 { format!("Adding song {} of {n}…", first + 1) } else { format!("Adding songs {}–{} of {n}…", first + 1, first + chunk.len()) };
        core.jobs.progress(job, 0.05 + 0.95 * first as f64 / n.max(1) as f64, label);
        let mut videos: Vec<String> = Vec::new();
        for (_, v) in chunk {
            if !present.contains(v) && !videos.contains(v) {
                videos.push(v.clone());
            }
        }
        let result = if videos.is_empty() { Ok(()) } else { add(&videos) };
        match result {
            Ok(()) => {
                added += chunk.iter().filter(|(_, v)| videos.contains(v)).count();
                for (track, video) in chunk {
                    present.insert(video.clone());
                    record(*track, Some(video))?;
                }
            }
            Err(e) if api && ytapi::is_quota(&e) => {
                quota = true;
                break;
            }
            // One song YouTube won't take fails the whole batch: add them one by one.
            Err(_) if videos.len() > 1 => {
                for (track, video) in chunk {
                    if !present.contains(video) {
                        match add(std::slice::from_ref(video)) {
                            Ok(()) => added += 1,
                            Err(e) => {
                                failed.push(format!("{e:#}"));
                                continue;
                            }
                        }
                        present.insert(video.clone());
                    }
                    record(*track, Some(video))?;
                }
            }
            Err(e) => failed.push(format!("{e:#}")),
        }
        if !api {
            std::thread::sleep(Duration::from_millis(500));
        }
    }
    {
        let conn = core.db.lock();
        conn.execute("UPDATE yt_exports SET exported_at = ?2 WHERE playlist_id = ?1", params![playlist, util::now()])?;
    }
    library::refresh(core)?;
    if job.cancelled() {
        bail!("cancelled");
    }
    let mut summary = format!("Added {added} of {n} to “{title}”");
    if quota {
        summary += " — YouTube's daily limit ran out; export again tomorrow to add the rest";
    }
    if !failed.is_empty() {
        failed.dedup();
        summary += &format!(" — {} failed: {}", failed.len(), failed.join("; "));
    }
    Ok(summary)
}

// ---------------------------------------------------------------------------------------------
// Keeping exported playlists in sync

/// Songs already looked up this run and not found for sure: they wait for you in the export
/// dialog instead of being searched for again every pass.
static UNSURE: Mutex<Option<HashSet<(i64, i64)>>> = Mutex::new(None);

fn set_export_note(core: &Core, playlist: i64, note: Option<&str>) -> Result<bool> {
    let changed = core.db.lock().execute(
        "UPDATE yt_exports SET note = ?2 WHERE playlist_id = ?1 AND note IS NOT ?2",
        params![playlist, note],
    )?;
    Ok(changed > 0)
}

/// Brings a folder playlist's YouTube copy up to date: songs added to the folder go up when
/// they're found for sure (the others wait in the export dialog), and songs gone from the
/// folder come off. Returns what it did, when it did something.
pub fn sync_export(core: &Core, playlist: i64) -> Result<Option<String>> {
    let _one_at_a_time = SYNC_LOCK.lock();
    let api = ytapi::linked(core);
    if !api && !ytweb::signed_in(core) {
        return Ok(None);
    }
    let Some(yt_id) = export_state(core, playlist)?.yt_playlist_id else { return Ok(None) };
    let snap = core.snapshot.read().clone();
    let Some(pl) = snap.playlists.iter().find(|p| p.id == playlist) else { return Ok(None) };
    // During a scan, or with a folder missing (a drive unplugged), songs only look gone.
    if snap.scanning || !pl.exists {
        return Ok(None);
    }
    let current: HashSet<i64> = pl.track_ids.iter().copied().collect();
    let sent: Vec<(i64, Option<String>)> = {
        let conn = core.db.lock();
        let mut stmt = conn.prepare("SELECT track_id, video_id FROM yt_export_items WHERE playlist_id = ?1")?;
        let rows = stmt.query_map([playlist], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
        rows
    };
    let mut note: Option<String> = None;
    let mut done = Vec::new();

    // Songs gone from the folder come off the YouTube copy (unless another song in the folder
    // is the same video).
    let gone: Vec<i64> = sent.iter().filter(|(t, _)| !current.contains(t)).map(|(t, _)| *t).collect();
    if !gone.is_empty() {
        let staying: HashSet<&String> = sent.iter().filter(|(t, _)| current.contains(t)).filter_map(|(_, v)| v.as_ref()).collect();
        let mut videos: Vec<String> = sent.iter().filter(|(t, _)| !current.contains(t)).filter_map(|(_, v)| v.clone()).filter(|v| !staying.contains(v)).collect();
        videos.sort();
        videos.dedup();
        let on_youtube = sent.iter().filter(|(_, v)| v.is_some()).count();
        if videos.len() > 10 && videos.len() * 2 > on_youtube {
            // That many at once looks like a mistake (a folder moved, say): ask instead.
            note = Some(format!(
                "{} songs left the folder at once, so they were left on YouTube. Take them off there yourself if that was meant.",
                videos.len()
            ));
        } else {
            if !videos.is_empty() {
                if api {
                    for (video, entry) in ytapi::playlist_entries(core, &yt_id)? {
                        if videos.contains(&video) {
                            ytapi::remove_from_playlist(core, &entry)?;
                        }
                    }
                } else {
                    let Some(p) = ytweb::playlist_full(core, &yt_id)? else {
                        core.db.lock().execute("DELETE FROM yt_exports WHERE playlist_id = ?1", [playlist])?;
                        library::refresh(core)?;
                        return Ok(Some("Its YouTube copy was deleted, so it isn't kept in sync any more".into()));
                    };
                    let entries: Vec<(String, String)> = p.songs.into_iter().filter_map(|(r, e)| videos.contains(&r.video_id).then_some((r.video_id, e?))).collect();
                    if !entries.is_empty() {
                        ytweb::remove_from_playlist(core, &yt_id, &entries)?;
                    }
                }
                done.push(format!("took {} off", videos.len()));
            }
            let conn = core.db.lock();
            let mut stmt = conn.prepare("DELETE FROM yt_export_items WHERE playlist_id = ?1 AND track_id = ?2")?;
            for t in &gone {
                stmt.execute(params![playlist, t])?;
            }
        }
    }

    // Songs new in the folder: found on YouTube Music one at a time (searches are spaced out),
    // at most 40 a pass; the sure ones go up.
    let decided: HashSet<i64> = sent.iter().map(|(t, _)| *t).collect();
    let fresh: Vec<i64> = {
        let unsure = UNSURE.lock();
        pl.track_ids.iter().filter(|t| !decided.contains(t) && !unsure.as_ref().is_some_and(|u| u.contains(&(playlist, **t)))).take(40).copied().collect()
    };
    let mut to_add: Vec<(i64, String)> = Vec::new();
    for t in fresh {
        match match_track(core, t) {
            Ok(m) if matches!(m.confidence, Confidence::Known | Confidence::Good) && !m.candidates.is_empty() => {
                to_add.push((t, m.candidates[0].video_id.clone()));
            }
            Ok(_) => {
                UNSURE.lock().get_or_insert_with(HashSet::new).insert((playlist, t));
            }
            Err(_) => {}
        }
    }
    if !to_add.is_empty() {
        let present: HashSet<String> = sent.iter().filter_map(|(_, v)| v.clone()).collect();
        let mut videos: Vec<String> = to_add.iter().map(|(_, v)| v.clone()).filter(|v| !present.contains(v)).collect();
        videos.dedup();
        let mut added = 0;
        if api {
            for v in &videos {
                match ytapi::add_to_playlist(core, &yt_id, v) {
                    Ok(()) => added += 1,
                    Err(e) if ytapi::is_quota(&e) => {
                        note = Some("YouTube's daily limit ran out; the rest go up tomorrow".into());
                        break;
                    }
                    Err(e) => return Err(e),
                }
            }
        } else {
            for chunk in videos.chunks(25) {
                ytweb::add_to_playlist(core, &yt_id, chunk)?;
                added += chunk.len();
            }
        }
        let added_set: HashSet<&String> = videos.iter().take(added).collect();
        let conn = core.db.lock();
        let mut stmt = conn.prepare(
            "INSERT INTO yt_export_items (playlist_id, track_id, video_id) VALUES (?1, ?2, ?3) \
             ON CONFLICT(playlist_id, track_id) DO UPDATE SET video_id = excluded.video_id",
        )?;
        for (t, v) in &to_add {
            if added_set.contains(v) || present.contains(v) {
                stmt.execute(params![playlist, t, v])?;
            }
        }
        if added > 0 {
            done.push(format!("added {added}"));
        }
    }
    let note_changed = set_export_note(core, playlist, note.as_deref())?;
    if !done.is_empty() {
        core.db.lock().execute("UPDATE yt_exports SET exported_at = ?2 WHERE playlist_id = ?1", params![playlist, util::now()])?;
    }
    if note_changed || !done.is_empty() {
        library::refresh(core)?;
    }
    Ok((!done.is_empty()).then(|| format!("“{}” on YouTube: {}", pl.name, done.join(", "))))
}

/// Forgets which YouTube playlist a folder playlist went to (that one stays on YouTube).
pub fn stop_export(core: &Core, playlist: i64) -> Result<()> {
    {
        let _one_at_a_time = SYNC_LOCK.lock();
        core.db.lock().execute("DELETE FROM yt_exports WHERE playlist_id = ?1", [playlist])?;
    }
    library::refresh(core)
}

// ---------------------------------------------------------------------------------------------
// Playlists from Spotify

/// A Spotify song and the YouTube Music song picked for it (None: left out).
#[derive(Debug, Clone)]
pub struct SpotifyPick {
    pub uri: String,
    pub item: Option<OnlineItem>,
}

/// At most this many new Spotify songs are looked for per sync (the searches are spaced out);
/// the rest come next time.
const SPOTIFY_NEW_PER_SYNC: usize = 40;

/// Finds a Spotify song on YouTube Music.
pub fn find_spotify_song(t: &spotify::Track) -> Result<(Vec<SearchResult>, Confidence)> {
    find_song(t.artists.first().map(String::as_str).unwrap_or(""), &t.title, t.duration)
}

fn video_ids(conn: &Connection, playlist: i64) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare("SELECT video_id FROM yt_playlist_items WHERE playlist_id = ?1")?;
    let ids = stmt.query_map([playlist], |r| r.get(0))?.collect::<rusqlite::Result<HashSet<String>>>()?;
    Ok(ids)
}

/// Brings the remembered songs in line with Spotify's list (their places and names) and
/// returns the ones new to Playr, as indices into `tracks`. Songs gone from Spotify lose their
/// place but keep what was picked for them, in case they come back; ones still waiting to be
/// checked are forgotten.
fn place_spotify_tracks(conn: &Connection, playlist: i64, tracks: &[spotify::Track]) -> Result<Vec<usize>> {
    conn.execute("UPDATE spotify_tracks SET position = NULL WHERE playlist_id = ?1", [playlist])?;
    let mut update = conn.prepare(
        "UPDATE spotify_tracks SET position = ?3, title = ?4, artists = ?5, duration = ?6 WHERE playlist_id = ?1 AND uri = ?2",
    )?;
    let mut fresh = Vec::new();
    for (i, t) in tracks.iter().enumerate() {
        if update.execute(params![playlist, t.uri, i as i64, t.title, t.artists.join("\n"), t.duration])? == 0 {
            fresh.push(i);
        }
    }
    conn.execute("DELETE FROM spotify_tracks WHERE playlist_id = ?1 AND position IS NULL AND waiting = 1", [playlist])?;
    Ok(fresh)
}

fn add_spotify_track(conn: &Connection, playlist: i64, position: usize, t: &spotify::Track, item: Option<&OnlineItem>, waiting: bool) -> Result<()> {
    let item = item.map(serde_json::to_string).transpose()?;
    conn.execute(
        "INSERT OR IGNORE INTO spotify_tracks (playlist_id, uri, position, title, artists, duration, item, waiting) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![playlist, t.uri, position as i64, t.title, t.artists.join("\n"), t.duration, item, waiting],
    )?;
    Ok(())
}

/// Records what was picked for these songs; they stop waiting.
fn apply_spotify_picks(conn: &Connection, playlist: i64, picks: &[SpotifyPick]) -> Result<()> {
    let mut stmt = conn.prepare("UPDATE spotify_tracks SET item = ?3, waiting = 0 WHERE playlist_id = ?1 AND uri = ?2")?;
    for p in picks {
        stmt.execute(params![playlist, p.uri, p.item.as_ref().map(serde_json::to_string).transpose()?])?;
    }
    Ok(())
}

/// The playlist's songs: what was picked for each song on Spotify, in Spotify's order.
fn rebuild_spotify_items(conn: &Connection, playlist: i64) -> Result<()> {
    let json: Vec<String> = {
        let mut stmt = conn.prepare(
            "SELECT item FROM spotify_tracks WHERE playlist_id = ?1 AND position IS NOT NULL AND item IS NOT NULL ORDER BY position",
        )?;
        let rows = stmt.query_map([playlist], |r| r.get(0))?.collect::<rusqlite::Result<Vec<String>>>()?;
        rows
    };
    let items: Vec<(OnlineItem, Option<String>)> = json.iter().filter_map(|j| serde_json::from_str(j).ok()).map(|i| (i, None)).collect();
    replace_items(conn, playlist, &items)
}

/// Makes a playlist out of a Spotify one, with the songs picked for it. Songs nothing was
/// decided for (their search failed) wait to be checked.
pub fn import_spotify(core: &Core, list: &spotify::Playlist, picks: &[SpotifyPick]) -> Result<Imported> {
    let source = spotify::source_id(&list.id);
    let name = if list.name.is_empty() { "Spotify playlist".to_string() } else { list.name.clone() };
    let id = {
        let conn = core.db.lock();
        let tx = conn.unchecked_transaction()?;
        let existing: Option<i64> = tx.query_row("SELECT id FROM yt_playlists WHERE source_id = ?1", [&source], |r| r.get(0)).optional()?;
        if existing.is_some() {
            bail!("“{name}” is imported already");
        }
        tx.execute(
            "INSERT INTO yt_playlists (name, source_id, created_at, refreshed_at, source_name, editable) VALUES (?1, ?2, ?3, ?3, ?1, 0)",
            params![name, source, util::now()],
        )?;
        let id = tx.last_insert_rowid();
        for (i, t) in list.tracks.iter().enumerate() {
            add_spotify_track(&tx, id, i, t, None, true)?;
        }
        apply_spotify_picks(&tx, id, picks)?;
        rebuild_spotify_items(&tx, id)?;
        tx.commit()?;
        id
    };
    LAST_TRY.lock().get_or_insert_with(HashMap::new).insert(id, Instant::now());
    library::refresh(core)?;
    let songs = core.snapshot.read().yt_playlist(id).map_or(0, |p| p.items.len());
    Ok(Imported { id, name, songs, refreshed: false })
}

/// Brings a playlist made from a Spotify one in line with Spotify: songs gone from there go,
/// the order follows, and new songs are looked for on YouTube Music. The ones found for sure
/// come in; the others wait for you to check them.
fn sync_spotify(core: &Core, id: i64, list_id: &str, name: &str, source_name: Option<&str>) -> Result<Synced> {
    let list = match spotify::playlist(list_id) {
        Ok(l) => l,
        Err(e) => {
            set_sync_error(core, id, &format!("{e:#}"))?;
            return Err(e);
        }
    };
    let before = video_ids(&core.db.lock(), id)?;
    if list.tracks.is_empty() && !before.is_empty() {
        // More likely a hiccup than the playlist really emptied: keep its songs.
        set_sync_error(core, id, "Spotify showed this playlist empty, so its songs were kept")?;
        return Ok(Synced::default());
    }
    let fresh = {
        let conn = core.db.lock();
        let tx = conn.unchecked_transaction()?;
        let fresh = place_spotify_tracks(&tx, id, &list.tracks)?;
        tx.commit()?;
        fresh
    };
    for &i in fresh.iter().take(SPOTIFY_NEW_PER_SYNC) {
        let t = &list.tracks[i];
        let item = match find_spotify_song(t) {
            Ok((found, Confidence::Known | Confidence::Good)) => found.into_iter().next().map(online_item),
            Ok(_) => None,
            // YouTube may be turning Playr away: the rest are looked for next time.
            Err(_) => break,
        };
        // Not found for sure: it waits for you to check it.
        add_spotify_track(&core.db.lock(), id, i, t, item.as_ref(), item.is_none())?;
    }
    // The name follows Spotify's unless it was renamed in Playr.
    let sp_name = list.name.trim().to_string();
    let follows = source_name.is_none_or(|s| s == name);
    let renamed = (follows && !sp_name.is_empty() && sp_name != name).then(|| sp_name.clone());
    let after = {
        let conn = core.db.lock();
        let tx = conn.unchecked_transaction()?;
        rebuild_spotify_items(&tx, id)?;
        tx.execute(
            "UPDATE yt_playlists SET refreshed_at = ?2, sync_error = NULL, source_name = COALESCE(NULLIF(?3, ''), source_name), \
             name = COALESCE(?4, name) WHERE id = ?1",
            params![id, util::now(), sp_name, renamed],
        )?;
        let after = video_ids(&tx, id)?;
        tx.commit()?;
        after
    };
    library::refresh(core)?;
    Ok(Synced { added: after.difference(&before).count(), removed: before.difference(&after).count(), renamed })
}

/// Songs of a playlist made from Spotify that wait to be checked.
pub fn spotify_waiting(core: &Core, id: i64) -> Result<Vec<spotify::Track>> {
    let conn = core.db.lock();
    let mut stmt = conn.prepare(
        "SELECT uri, title, artists, duration FROM spotify_tracks WHERE playlist_id = ?1 AND waiting = 1 AND position IS NOT NULL ORDER BY position",
    )?;
    let rows = stmt
        .query_map([id], |r| {
            Ok(spotify::Track {
                uri: r.get(0)?,
                title: r.get(1)?,
                artists: r.get::<_, String>(2)?.split('\n').filter(|a| !a.is_empty()).map(str::to_string).collect(),
                duration: r.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Records what you picked for songs that were waiting to be checked.
pub fn spotify_decide(core: &Core, id: i64, picks: &[SpotifyPick]) -> Result<()> {
    let _one_at_a_time = SYNC_LOCK.lock();
    {
        let conn = core.db.lock();
        let tx = conn.unchecked_transaction()?;
        apply_spotify_picks(&tx, id, picks)?;
        rebuild_spotify_items(&tx, id)?;
        tx.commit()?;
    }
    library::refresh(core)
}

/// Takes songs out of a playlist made from Spotify, in Playr only: they stay left out, so
/// syncing doesn't bring them back. With `again` they wait to be checked instead, so another
/// song can be picked for them.
pub fn spotify_leave_out(core: &Core, id: i64, video_ids: &[String], again: bool) -> Result<()> {
    let _one_at_a_time = SYNC_LOCK.lock();
    {
        let conn = core.db.lock();
        let tx = conn.unchecked_transaction()?;
        {
            let mut stmt = tx.prepare(
                "UPDATE spotify_tracks SET item = NULL, waiting = ?3 WHERE playlist_id = ?1 AND json_extract(item, '$.videoId') = ?2",
            )?;
            for v in video_ids {
                stmt.execute(params![id, v, again])?;
            }
        }
        rebuild_spotify_items(&tx, id)?;
        tx.commit()?;
    }
    library::refresh(core)
}

/// How often each imported playlist is synced in the background.
const SYNC_EVERY: Duration = Duration::from_secs(15 * 60);

/// True (and noted) when an imported playlist hasn't been synced or tried for `every`.
pub fn sync_due(id: i64, every: Duration) -> bool {
    let mut last = LAST_TRY.lock();
    let last = last.get_or_insert_with(HashMap::new);
    let due = last.get(&id).is_none_or(|t| t.elapsed() >= every);
    if due {
        last.insert(id, Instant::now());
    }
    due
}

/// Keeps YouTube playlists in sync while Playr runs: imported ones soon after it starts and
/// every 15 minutes; exported ones half a minute after the library changes (and every half
/// hour, to retry what failed).
pub fn start_sync(core: Arc<Core>) {
    let spawned = std::thread::Builder::new().name("yt-sync".into()).spawn(move || {
        std::thread::sleep(Duration::from_secs(20));
        let mut seen_version = 0;
        let mut changed_at: Option<Instant> = None;
        let mut exports_at: Option<Instant> = None;
        loop {
            let snap = core.snapshot.read().clone();
            for p in &snap.yt_playlists {
                if sync_due(p.id, SYNC_EVERY) {
                    if let Err(e) = sync(&core, p.id) {
                        eprintln!("syncing “{}” failed: {e:#}", p.name);
                    }
                    std::thread::sleep(Duration::from_secs(2));
                }
            }
            let snap = core.snapshot.read().clone();
            if snap.version != seen_version {
                seen_version = snap.version;
                changed_at = Some(Instant::now());
            }
            let settled = changed_at.is_some_and(|t| t.elapsed() >= Duration::from_secs(30));
            let stale = exports_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(30 * 60));
            if !snap.yt_exports.is_empty() && (settled || stale) {
                changed_at = None;
                exports_at = Some(Instant::now());
                for &id in snap.yt_exports.keys() {
                    match sync_export(&core, id) {
                        Ok(Some(what)) => core.emit(crate::events::Event::Toast { error: false, message: what }),
                        Ok(None) => {}
                        Err(e) => {
                            if set_export_note(&core, id, Some(&format!("Couldn't sync: {e:#}"))).unwrap_or(false) {
                                let _ = library::refresh(&core);
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_secs(2));
                }
                // What the passes changed isn't news.
                seen_version = core.snapshot.read().version;
            }
            std::thread::sleep(Duration::from_secs(60));
        }
    });
    if let Err(e) = spawned {
        eprintln!("couldn't start the YouTube sync: {e}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playlist_ids_from_links() {
        let id = Some("PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI".to_string());
        assert_eq!(playlist_id("https://music.youtube.com/playlist?list=PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI&si=abc"), id);
        assert_eq!(playlist_id("https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI&index=2"), id);
        assert_eq!(playlist_id("https://music.youtube.com/browse/VLPLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI"), id);
        assert_eq!(playlist_id("  PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI "), id);
        assert_eq!(playlist_id("https://www.youtube.com/watch?v=dQw4w9WgXcQ"), None);
        assert_eq!(playlist_id("not a link"), None);
    }

    #[test]
    fn songs_from_video_titles() {
        let v = video_item("fOT0BUpITw8", "BELLAKEO (Video Oficial) - Peso Pluma, Anitta", "Peso Pluma", Some(235.0));
        assert_eq!((v.artist.as_str(), v.title.as_str()), ("Peso Pluma, Anitta", "BELLAKEO"));
        let v = video_item("dQw4w9WgXcQ", "Rick Astley - Never Gonna Give You Up (Official Video) (4K Remaster)", "Rick Astley", None);
        assert_eq!((v.artist.as_str(), v.title.as_str()), ("Rick Astley", "Never Gonna Give You Up"));
        let v = video_item("abcdefghijk", "Drink (Live)", "Alestorm - Topic", None);
        assert_eq!((v.artist.as_str(), v.title.as_str()), ("Alestorm", "Drink (Live)"));
        let v = video_item("abcdefghijk", "Some Song", "SomeBandVEVO", None);
        assert_eq!((v.artist.as_str(), v.title.as_str()), ("SomeBand", "Some Song"));
    }

    #[test]
    fn same_song_keys() {
        assert_eq!(song_key("BEAST IN BLACK", "blind and frozen"), song_key("Beast In Black", "Blind and Frozen (Official Video)"));
        assert_ne!(song_key("Alestorm", "Drink"), song_key("Alestorm", "Drink (Live)"));
        assert_eq!(song_key("Peso Pluma & Anitta", "BELLAKEO"), song_key("Peso Pluma", "Bellakeo"));
    }

    #[test]
    #[ignore]
    fn live_fetch_public_playlist() {
        let p = youtube::browse_playlist("PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI").unwrap();
        let items: Vec<SearchResult> = p.songs.into_iter().map(|(r, _)| r).collect();
        println!("{}: {} songs", p.name, items.len());
        for r in items.iter().take(5) {
            println!("  {} — {} [{:?}] {:?}", r.artist, r.title, r.album, r.duration);
        }
        assert!(items.len() > 100, "paging");
        // Album playlists come without a header: named after the album.
        let album = youtube::browse_playlist("OLAK5uy_kdv6wnWiPI3UtsfFiMhZbaRslc1rl5RqA").unwrap();
        println!("album: {} ({} songs, {} entries known)", album.name, album.songs.len(), album.songs.iter().filter(|(_, e)| e.is_some()).count());
        assert!(album.name.contains("Warframe"), "{}", album.name);
        assert!(items.iter().filter(|r| r.duration.is_some()).count() > items.len() * 9 / 10);
    }
}

#[cfg(test)]
mod live {
    use super::*;

    /// Imports a public playlist into a scratch profile and checks what Playr stores.
    /// `PLAYR_DATA_DIR=<empty scratch dir> cargo test live_import -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_import() {
        assert!(std::env::var_os("PLAYR_DATA_DIR").is_some(), "use a scratch profile");
        let core = crate::app_state::Core::init().unwrap();
        let imp = import(&core, "PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI").unwrap();
        println!("imported {imp:?}");
        let snap = core.snapshot.read().clone();
        let pl = snap.yt_playlist(imp.id).unwrap();
        assert_eq!(pl.items.len(), imp.songs);
        for i in pl.items.iter().take(3) {
            println!("  {} — {} {:?}", i.artist, i.title, i.duration);
        }
        // Importing again syncs instead; nothing new.
        let again = import(&core, "PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI").unwrap();
        assert!(again.refreshed && again.songs == 0 && again.id == imp.id, "{again:?}");
        // Someone else's playlist: songs can't be taken out in Playr.
        assert!(!pl.editable);
        let first = pl.items[0].video_id.clone();
        assert!(remove_items(&core, imp.id, std::slice::from_ref(&first)).is_err());
        // A song missing in Playr comes back with the next sync, one that's not on YouTube goes,
        // and the order follows YouTube's.
        {
            let conn = core.db.lock();
            conn.execute("DELETE FROM yt_playlist_items WHERE playlist_id = ?1 AND video_id = ?2", params![imp.id, first]).unwrap();
            conn.execute(
                "INSERT INTO yt_playlist_items (playlist_id, position, video_id, title, artist) VALUES (?1, -1, 'zzzzzzzzzzz', 'Gone', 'Nobody')",
                [imp.id],
            )
            .unwrap();
        }
        let s = sync(&core, imp.id).unwrap();
        assert_eq!((s.added, s.removed), (1, 1), "{s:?}");
        let now = core.snapshot.read().yt_playlist(imp.id).unwrap().items.iter().map(|i| i.video_id.clone()).collect::<Vec<_>>();
        assert_eq!(now, pl.items.iter().map(|i| i.video_id.clone()).collect::<Vec<_>>());
        // Renamed in Playr: the name stays, though YouTube's is different.
        rename(&core, imp.id, "Renamed").unwrap();
        sync(&core, imp.id).unwrap();
        assert_eq!(core.snapshot.read().yt_playlist(imp.id).unwrap().name, "Renamed");
    }

    /// Finds a spread of library songs on YouTube Music, as exporting would.
    /// Run against a COPY of a real profile: `PLAYR_DATA_DIR=<copy> cargo test live_export_match -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_export_match() {
        assert!(std::env::var_os("PLAYR_DATA_DIR").is_some(), "use a scratch profile");
        let core = crate::app_state::Core::init().unwrap();
        library::refresh(&core).unwrap();
        let snap = core.snapshot.read().clone();
        let step = (snap.tracks.len() / 12).max(1);
        for t in snap.tracks.iter().step_by(step).take(12) {
            let m = match_track(&core, t.id).unwrap();
            let best = m.candidates.first().map(|c| format!("{} — {} {:?}", c.artist, c.title, c.duration)).unwrap_or_default();
            println!("{:?}	{} — {} ({:.0}s)
	→ {best}", m.confidence, t.band, t.title, t.duration);
        }
    }

    /// Imports a Spotify playlist into a scratch profile and syncs it. Looks up only a few songs
    /// (the rest stay waiting), so YouTube Music sees about ten searches.
    /// `PLAYR_DATA_DIR=<empty scratch dir> cargo test live_spotify_import -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_spotify_import() {
        assert!(std::env::var_os("PLAYR_DATA_DIR").is_some(), "use a scratch profile");
        let core = crate::app_state::Core::init().unwrap();
        let list = spotify::playlist("37i9dQZF1DXcBWIGoYBM5M").unwrap();
        println!("{}: {} songs", list.name, list.tracks.len());
        let mut picks = Vec::new();
        for t in list.tracks.iter().take(8) {
            let (found, confidence) = find_spotify_song(t).unwrap();
            let best = found.first().map(|c| format!("{} — {} {:?}", c.artist, c.title, c.duration)).unwrap_or_default();
            println!("{confidence:?}\t{} ({:?})\n\t→ {best}", t.label(), t.duration);
            let sure = matches!(confidence, Confidence::Good | Confidence::Known);
            picks.push(SpotifyPick { uri: t.uri.clone(), item: found.into_iter().next().filter(|_| sure).map(online_item) });
        }
        let sure = picks.iter().filter(|p| p.item.is_some()).count();
        assert!(sure >= 4, "only {sure} of 8 found for sure");
        let imp = import_spotify(&core, &list, &picks).unwrap();
        let pl = core.snapshot.read().yt_playlist(imp.id).cloned().unwrap();
        assert_eq!(pl.items.len(), sure);
        assert_eq!(pl.waiting, list.tracks.len() - 8);
        assert!(pl.spotify().is_some() && pl.url().starts_with("https://open.spotify.com/playlist/"));
        assert!(import_spotify(&core, &list, &picks).is_err(), "imported twice");

        // A song new on Spotify is looked for; one gone from there goes.
        let first = list.tracks[0].uri.clone();
        let first_found = picks[0].item.is_some();
        {
            let conn = core.db.lock();
            conn.execute("DELETE FROM spotify_tracks WHERE playlist_id = ?1 AND uri = ?2", params![imp.id, first]).unwrap();
            let gone = serde_json::to_string(&video_item("zzzzzzzzzzz", "Gone", "Nobody", None)).unwrap();
            conn.execute(
                "INSERT INTO spotify_tracks (playlist_id, uri, position, title, artists, item) VALUES (?1, 'spotify:track:gone', 999, 'Gone', 'Nobody', ?2)",
                params![imp.id, gone],
            )
            .unwrap();
            rebuild_spotify_items(&conn, imp.id).unwrap();
        }
        let s = sync(&core, imp.id).unwrap();
        println!("sync: {s:?}");
        assert!(s.removed >= 1, "{s:?}");
        let pl = core.snapshot.read().yt_playlist(imp.id).cloned().unwrap();
        assert!(!pl.items.iter().any(|i| i.video_id == "zzzzzzzzzzz"));
        assert!(pl.sync_error.is_none(), "{:?}", pl.sync_error);
        // The order follows Spotify's.
        let order: Vec<String> = {
            let conn = core.db.lock();
            let mut stmt = conn
                .prepare("SELECT json_extract(item, '$.videoId') FROM spotify_tracks WHERE playlist_id = ?1 AND item IS NOT NULL AND position IS NOT NULL ORDER BY position")
                .unwrap();
            let rows = stmt.query_map([imp.id], |r| r.get(0)).unwrap().collect::<rusqlite::Result<Vec<String>>>().unwrap();
            rows
        };
        let mut shown: Vec<String> = pl.items.iter().map(|i| i.video_id.clone()).collect();
        shown.dedup();
        assert_eq!(shown, order);
        println!("first song found again: {} (was {first_found})", pl.items.len());

        // Taken out in Playr: syncing doesn't bring it back. Picked again: it waits.
        let out = pl.items[0].video_id.clone();
        remove_items(&core, imp.id, std::slice::from_ref(&out)).unwrap();
        sync(&core, imp.id).unwrap();
        let pl = core.snapshot.read().yt_playlist(imp.id).cloned().unwrap();
        assert!(!pl.items.iter().any(|i| i.video_id == out));
        let again = pl.items[0].video_id.clone();
        let waiting = pl.waiting;
        spotify_leave_out(&core, imp.id, std::slice::from_ref(&again), true).unwrap();
        let pl = core.snapshot.read().yt_playlist(imp.id).cloned().unwrap();
        assert_eq!(pl.waiting, waiting + 1);
        // Checked: it comes back.
        let wait = spotify_waiting(&core, imp.id).unwrap();
        assert_eq!(wait.len(), pl.waiting);
        let back = wait.iter().find(|t| !list.tracks.iter().skip(8).any(|x| x.uri == t.uri)).unwrap();
        let item = video_item(&again, &back.title, &back.artist(), back.duration);
        spotify_decide(&core, imp.id, &[SpotifyPick { uri: back.uri.clone(), item: Some(item) }]).unwrap();
        let pl = core.snapshot.read().yt_playlist(imp.id).cloned().unwrap();
        assert!(pl.items.iter().any(|i| i.video_id == again));
        assert_eq!(pl.waiting, waiting);

        // Renamed in Playr: the name stays.
        rename(&core, imp.id, "Renamed").unwrap();
        sync(&core, imp.id).unwrap();
        assert_eq!(core.snapshot.read().yt_playlist(imp.id).unwrap().name, "Renamed");
    }

    /// Shows what's found on YouTube Music for the first songs of a Spotify playlist.
    /// `PLAYR_SPOTIFY=<playlist id> PLAYR_SPOTIFY_N=12 cargo test live_spotify_match -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_spotify_match() {
        let id = std::env::var("PLAYR_SPOTIFY").unwrap_or_else(|_| "37i9dQZF1DWXRqgorJj26U".into());
        let n = std::env::var("PLAYR_SPOTIFY_N").ok().and_then(|n| n.parse().ok()).unwrap_or(12);
        let list = spotify::playlist(&id).unwrap();
        let mut sure = 0;
        for t in list.tracks.iter().take(n) {
            let (found, confidence) = find_spotify_song(t).unwrap();
            sure += usize::from(matches!(confidence, Confidence::Good | Confidence::Known));
            let best = found.first().map(|c| format!("{} — {} {:?}", c.artist, c.title, c.duration)).unwrap_or_default();
            println!("{confidence:?}\t{} ({:?})\n\t→ {best}", t.label(), t.duration);
        }
        println!("{}: {sure} of {} found for sure", list.name, n.min(list.tracks.len()));
    }

    /// Syncs every imported playlist of a profile, as the background sync would.
    /// Run against a COPY of a real profile: `PLAYR_DATA_DIR=<copy> cargo test live_sync_all -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_sync_all() {
        assert!(std::env::var_os("PLAYR_DATA_DIR").is_some(), "use a scratch profile");
        let core = crate::app_state::Core::init().unwrap();
        library::refresh(&core).unwrap();
        let lists = core.snapshot.read().yt_playlists.clone();
        for p in lists {
            let s = sync(&core, p.id);
            let now = core.snapshot.read().yt_playlist(p.id).cloned().unwrap();
            println!("“{}” → “{}”: {s:?}, {} songs, editable {}, error {:?}", p.name, now.name, now.items.len(), now.editable, now.sync_error);
        }
    }
}
