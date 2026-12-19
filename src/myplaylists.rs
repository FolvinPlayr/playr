//! Playlists made by hand, not tied to a folder: songs dragged onto them from any list, your
//! files and online songs alike, kept in the order they came. Online songs stream unless you
//! have them, and each song is in a playlist once.

use crate::app_state::Core;
use crate::library::{self, Snapshot};
use crate::player::{Item, OnlineItem};
use crate::util;
use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MyPlaylistOut {
    pub id: i64,
    pub name: String,
    pub items: Vec<Item>,
    /// (title, artist) of its files as they were added, for while one can't be found.
    pub names: HashMap<i64, (String, String)>,
}

pub fn load_all(conn: &Connection) -> Result<Vec<MyPlaylistOut>> {
    let mut stmt = conn.prepare("SELECT id, name FROM my_playlists ORDER BY name COLLATE NOCASE")?;
    let mut lists = stmt
        .query_map([], |r| Ok(MyPlaylistOut { id: r.get(0)?, name: r.get(1)?, items: Vec::new(), names: HashMap::new() }))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let at: HashMap<i64, usize> = lists.iter().enumerate().map(|(i, p)| (p.id, i)).collect();
    let mut stmt = conn.prepare("SELECT playlist_id, track_id, online, title, artist FROM my_playlist_items ORDER BY playlist_id, position")?;
    let rows = stmt.query_map([], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, Option<i64>>(1)?, r.get::<_, Option<String>>(2)?, r.get::<_, Option<String>>(3)?, r.get::<_, Option<String>>(4)?))
    })?;
    for row in rows {
        let (pl, track, online, title, artist) = row?;
        let Some(&i) = at.get(&pl) else { continue };
        let item = match (track, online) {
            (Some(id), _) => {
                lists[i].names.insert(id, (title.unwrap_or_default(), artist.unwrap_or_default()));
                Item::Local { id }
            }
            (None, Some(json)) => match serde_json::from_str::<OnlineItem>(&json) {
                Ok(o) => Item::Online(o),
                Err(_) => continue,
            },
            (None, None) => continue,
        };
        lists[i].items.push(item);
    }
    Ok(lists)
}

fn exists(conn: &Connection, id: i64) -> Result<()> {
    conn.query_row("SELECT 1 FROM my_playlists WHERE id = ?1", [id], |_| Ok(())).optional()?.context("that playlist is gone")
}

/// Makes a playlist, empty or with these songs. Returns its id.
pub fn create(core: &Core, name: &str, items: &[Item]) -> Result<i64> {
    let name = name.trim();
    if name.is_empty() {
        bail!("the name can't be empty");
    }
    let id = {
        let conn = core.db.lock();
        conn.execute("INSERT INTO my_playlists (name, created_at) VALUES (?1, ?2)", params![name, util::now()])?;
        conn.last_insert_rowid()
    };
    if items.is_empty() {
        library::refresh(core)?;
    } else {
        add(core, id, items)?;
    }
    Ok(id)
}

pub fn rename(core: &Core, id: i64, name: &str) -> Result<()> {
    let name = name.trim();
    if name.is_empty() {
        bail!("the name can't be empty");
    }
    core.db.lock().execute("UPDATE my_playlists SET name = ?2 WHERE id = ?1", params![id, name])?;
    library::refresh(core)
}

/// Removes the playlist (the songs stay where they are).
pub fn remove(core: &Core, id: i64) -> Result<()> {
    core.db.lock().execute("DELETE FROM my_playlists WHERE id = ?1", [id])?;
    library::refresh(core)
}

/// What adding songs did.
#[derive(Debug, Clone, Copy, Default)]
pub struct Added {
    pub added: usize,
    /// In the playlist already.
    pub already: usize,
}

/// The songs of `items` the playlist doesn't have yet: an online song you have a file of counts
/// as that file.
fn new_items(snap: &Snapshot, have: &[Item], items: &[Item]) -> Vec<Item> {
    let mut tracks: HashSet<i64> = HashSet::new();
    let mut videos: HashSet<String> = HashSet::new();
    let note = |item: &Item, tracks: &mut HashSet<i64>, videos: &mut HashSet<String>| -> bool {
        match item {
            Item::Local { id } => tracks.insert(*id),
            Item::Online(o) => {
                let local = snap.local_copy(o);
                let fresh = !videos.contains(&o.video_id) && local.is_none_or(|id| !tracks.contains(&id));
                videos.insert(o.video_id.clone());
                if let Some(id) = local {
                    tracks.insert(id);
                }
                fresh
            }
            Item::Station(_) => false,
        }
    };
    for item in have {
        note(item, &mut tracks, &mut videos);
    }
    items.iter().filter(|item| note(item, &mut tracks, &mut videos)).cloned().collect()
}

/// Adds songs at the end, leaving out the ones it has already.
pub fn add(core: &Core, id: i64, items: &[Item]) -> Result<Added> {
    let snap = core.snapshot.read().clone();
    let have = snap.my_playlist(id).map(|p| p.items.clone()).unwrap_or_default();
    let fresh = new_items(&snap, &have, items);
    {
        let conn = core.db.lock();
        exists(&conn, id)?;
        let tx = conn.unchecked_transaction()?;
        let mut position: i64 = tx.query_row("SELECT COALESCE(MAX(position) + 1, 0) FROM my_playlist_items WHERE playlist_id = ?1", [id], |r| r.get(0))?;
        let mut stmt = tx.prepare(
            "INSERT OR IGNORE INTO my_playlist_items (playlist_id, position, track_id, title, artist, video_id, online) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        )?;
        for item in &fresh {
            match item {
                Item::Local { id: track } => {
                    let t = snap.index.get(track).map(|&i| &snap.tracks[i]);
                    stmt.execute(params![id, position, track, t.map(|t| &t.title), t.map(|t| &t.band), None::<String>, None::<String>])?
                }
                Item::Online(o) => stmt.execute(params![id, position, None::<i64>, None::<String>, None::<String>, o.video_id, serde_json::to_string(o)?])?,
                Item::Station(_) => continue,
            };
            position += 1;
        }
        drop(stmt);
        tx.commit()?;
    }
    if !fresh.is_empty() {
        library::refresh(core)?;
    }
    Ok(Added { added: fresh.len(), already: items.len() - fresh.len() })
}

/// Takes songs out of the playlist (the songs themselves stay).
pub fn remove_items(core: &Core, id: i64, items: &[Item]) -> Result<()> {
    {
        let conn = core.db.lock();
        let tx = conn.unchecked_transaction()?;
        for item in items {
            match item {
                Item::Local { id: track } => tx.execute("DELETE FROM my_playlist_items WHERE playlist_id = ?1 AND track_id = ?2", params![id, track])?,
                Item::Online(o) => tx.execute("DELETE FROM my_playlist_items WHERE playlist_id = ?1 AND video_id = ?2", params![id, o.video_id])?,
                Item::Station(_) => continue,
            };
        }
        tx.commit()?;
    }
    library::refresh(core)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn online(video: &str, artist: &str, title: &str) -> Item {
        Item::Online(OnlineItem {
            video_id: video.into(),
            title: title.into(),
            artist: artist.into(),
            album: None,
            duration: None,
            thumbnail: None,
            thumbnail_large: None,
        })
    }

    #[test]
    fn leaves_out_songs_it_has() {
        let mut snap = Snapshot::default();
        snap.index.insert(7, 0);
        snap.yt_links.insert("vidOfSeven1".into(), 7);
        let have = vec![Item::Local { id: 1 }, online("aaaaaaaaaaa", "A", "One")];
        let items = vec![
            Item::Local { id: 1 },
            online("aaaaaaaaaaa", "A", "One"),
            Item::Local { id: 2 },
            Item::Local { id: 2 },
            online("bbbbbbbbbbb", "B", "Two"),
            Item::Local { id: 7 },
            // The same song as track 7.
            online("vidOfSeven1", "C", "Three"),
        ];
        let fresh = new_items(&snap, &have, &items);
        assert_eq!(fresh, vec![Item::Local { id: 2 }, online("bbbbbbbbbbb", "B", "Two"), Item::Local { id: 7 }]);
    }
}
