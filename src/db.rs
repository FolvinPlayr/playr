//! SQLite storage: known files, play history, folder playlists, band merges and settings.

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;

const SCHEMA_V1: &str = r#"
CREATE TABLE IF NOT EXISTS tracks (
    id               INTEGER PRIMARY KEY,
    kind             TEXT    NOT NULL DEFAULT 'local',   -- 'local' file or 'online' (YouTube Music)
    path             TEXT    NOT NULL UNIQUE,            -- file path, or 'yt:<videoId>'
    folder           TEXT    NOT NULL DEFAULT '',
    file_name        TEXT    NOT NULL DEFAULT '',
    ext              TEXT    NOT NULL DEFAULT '',
    size             INTEGER NOT NULL DEFAULT 0,
    mtime            INTEGER NOT NULL DEFAULT 0,
    duration         REAL    NOT NULL DEFAULT 0,
    bitrate          INTEGER,
    tag_title        TEXT,
    tag_artist       TEXT,
    tag_album        TEXT,
    tag_album_artist TEXT,
    tag_genre        TEXT,
    tag_year         INTEGER,
    tag_track        INTEGER,
    has_cover        INTEGER NOT NULL DEFAULT 0,
    added_at         INTEGER NOT NULL,
    missing_since    INTEGER,                            -- set while the file can't be found
    manual_rating    REAL,
    online_meta      TEXT                                -- JSON for online tracks
);
CREATE INDEX IF NOT EXISTS idx_tracks_missing ON tracks(missing_since);

CREATE TABLE IF NOT EXISTS plays (
    id          INTEGER PRIMARY KEY,
    track_id    INTEGER NOT NULL REFERENCES tracks(id) ON DELETE CASCADE,
    started_at  INTEGER NOT NULL,
    listened    REAL    NOT NULL,   -- seconds actually heard
    duration    REAL    NOT NULL,
    fraction    REAL    NOT NULL,   -- share of the song heard (0..1)
    outcome     TEXT    NOT NULL,   -- complete | skip | stop
    manual      INTEGER NOT NULL DEFAULT 0,
    context     TEXT
);
CREATE INDEX IF NOT EXISTS idx_plays_track ON plays(track_id);
CREATE INDEX IF NOT EXISTS idx_plays_started ON plays(started_at);

CREATE TABLE IF NOT EXISTS playlists (
    id         INTEGER PRIMARY KEY,
    name       TEXT    NOT NULL,
    path       TEXT    NOT NULL UNIQUE,
    recursive  INTEGER NOT NULL DEFAULT 1,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS band_aliases (
    alias_key   TEXT PRIMARY KEY,
    target_name TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS kv (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
"#;

pub fn open(path: &Path) -> Result<Connection> {
    let conn = Connection::open(path)?;
    conn.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(()))?;
    conn.execute_batch("PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;")?;
    migrate(&conn)?;
    Ok(conn)
}

fn migrate(conn: &Connection) -> Result<()> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version < 1 {
        conn.execute_batch(SCHEMA_V1)?;
        conn.execute_batch("PRAGMA user_version = 1")?;
    }
    if version < 2 {
        // cover_hash: spot covers shared by many songs. info_read = 0: tags not read yet
        // (new files show up instantly by name; details are filled in afterwards).
        conn.execute_batch(
            "ALTER TABLE tracks ADD COLUMN cover_hash TEXT;
             ALTER TABLE tracks ADD COLUMN info_read INTEGER NOT NULL DEFAULT 1;
             UPDATE tracks SET info_read = 0 WHERE kind = 'local';
             PRAGMA user_version = 2;",
        )?;
    }
    if version < 3 {
        // A playlist can now combine several folders, and can have its own picture.
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS playlist_folders (
                 playlist_id INTEGER NOT NULL REFERENCES playlists(id) ON DELETE CASCADE,
                 path        TEXT    NOT NULL,
                 recursive   INTEGER NOT NULL DEFAULT 1,
                 PRIMARY KEY (playlist_id, path)
             );
             INSERT OR IGNORE INTO playlist_folders (playlist_id, path, recursive) SELECT id, path, recursive FROM playlists;
             ALTER TABLE playlists ADD COLUMN image INTEGER;
             PRAGMA user_version = 3;",
        )?;
    }
    if version < 4 {
        // Playlists imported from YouTube (their songs stream, or play from your own file), and
        // which folder playlists went to which YouTube playlist (so exporting again only adds
        // what's new; video_id NULL = the user left that song out).
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS yt_playlists (
                 id           INTEGER PRIMARY KEY,
                 name         TEXT    NOT NULL,
                 source_id    TEXT    NOT NULL,
                 created_at   INTEGER NOT NULL,
                 refreshed_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS yt_playlist_items (
                 playlist_id     INTEGER NOT NULL REFERENCES yt_playlists(id) ON DELETE CASCADE,
                 position        INTEGER NOT NULL,
                 video_id        TEXT    NOT NULL,
                 title           TEXT    NOT NULL,
                 artist          TEXT    NOT NULL,
                 album           TEXT,
                 duration        REAL,
                 thumbnail       TEXT,
                 thumbnail_large TEXT,
                 PRIMARY KEY (playlist_id, video_id)
             );
             CREATE TABLE IF NOT EXISTS yt_exports (
                 playlist_id    INTEGER PRIMARY KEY REFERENCES playlists(id) ON DELETE CASCADE,
                 yt_playlist_id TEXT    NOT NULL,
                 title          TEXT    NOT NULL,
                 exported_at    INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS yt_export_items (
                 playlist_id INTEGER NOT NULL REFERENCES yt_exports(playlist_id) ON DELETE CASCADE,
                 track_id    INTEGER NOT NULL,
                 video_id    TEXT,
                 PRIMARY KEY (playlist_id, track_id)
             );
             PRAGMA user_version = 4;",
        )?;
    }
    if version < 5 {
        // YouTube playlists stay in sync. source_name: the name YouTube gives it (Playr's
        // follows it unless renamed in Playr); editable: yours on YouTube, so changes made in
        // Playr go there too (NULL = not known yet); set_video_id: the song's entry in the
        // playlist, needed to take it out; note: why the last export sync held something back.
        conn.execute_batch(
            "ALTER TABLE yt_playlists ADD COLUMN source_name TEXT;
             ALTER TABLE yt_playlists ADD COLUMN editable INTEGER;
             ALTER TABLE yt_playlists ADD COLUMN sync_error TEXT;
             ALTER TABLE yt_playlist_items ADD COLUMN set_video_id TEXT;
             ALTER TABLE yt_exports ADD COLUMN note TEXT;
             PRAGMA user_version = 5;",
        )?;
    }
    if version < 6 {
        // Playlists imported from Spotify (source_id 'spotify:playlist:<id>') are rebuilt from
        // YouTube Music. Every Spotify song is remembered with the YouTube Music song picked for
        // it (item: JSON; NULL = none, left out), so syncing only looks for new songs. position:
        // its place on Spotify, NULL once it's gone from there; waiting: not found for sure,
        // waits for the user to check it.
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS spotify_tracks (
                 playlist_id INTEGER NOT NULL REFERENCES yt_playlists(id) ON DELETE CASCADE,
                 uri         TEXT    NOT NULL,
                 position    INTEGER,
                 title       TEXT    NOT NULL,
                 artists     TEXT    NOT NULL,
                 duration    REAL,
                 item        TEXT,
                 waiting     INTEGER NOT NULL DEFAULT 0,
                 PRIMARY KEY (playlist_id, uri)
             );
             PRAGMA user_version = 6;",
        )?;
    }
    if version < 7 {
        // Playlists made by hand, not tied to a folder. A song is your file (track_id; title
        // and artist kept for while the file can't be found) or an online one (online: the
        // song's JSON, video_id to tell it apart); each is in a playlist once.
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS my_playlists (
                 id         INTEGER PRIMARY KEY,
                 name       TEXT    NOT NULL,
                 created_at INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS my_playlist_items (
                 playlist_id INTEGER NOT NULL REFERENCES my_playlists(id) ON DELETE CASCADE,
                 position    INTEGER NOT NULL,
                 track_id    INTEGER REFERENCES tracks(id) ON DELETE CASCADE,
                 title       TEXT,
                 artist      TEXT,
                 video_id    TEXT,
                 online      TEXT,
                 UNIQUE (playlist_id, track_id),
                 UNIQUE (playlist_id, video_id)
             );
             PRAGMA user_version = 7;",
        )?;
    }
    Ok(())
}

pub fn kv_get(conn: &Connection, key: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row("SELECT value FROM kv WHERE key = ?1", params![key], |r| r.get(0))
        .optional()?)
}

pub fn kv_set(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO kv(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

pub fn kv_delete(conn: &Connection, key: &str) -> Result<()> {
    conn.execute("DELETE FROM kv WHERE key = ?1", params![key])?;
    Ok(())
}

/// Moves play history (and a manual rating) from one track row to another, then removes the
/// old row. Used when a file is converted/replaced or an online song gets downloaded.
pub fn merge_track_into(conn: &Connection, from_id: i64, to_id: i64) -> Result<()> {
    if from_id == to_id {
        return Ok(());
    }
    conn.execute("UPDATE plays SET track_id = ?2 WHERE track_id = ?1", params![from_id, to_id])?;
    // Where the new row is in a playlist already, the old one leaves with its row below.
    conn.execute("UPDATE OR IGNORE my_playlist_items SET track_id = ?2 WHERE track_id = ?1", params![from_id, to_id])?;
    conn.execute(
        "UPDATE tracks SET manual_rating = COALESCE(manual_rating, (SELECT manual_rating FROM tracks WHERE id = ?1)) WHERE id = ?2",
        params![from_id, to_id],
    )?;
    conn.execute("DELETE FROM tracks WHERE id = ?1", params![from_id])?;
    Ok(())
}

pub fn track_id_by_path(conn: &Connection, path: &str) -> Result<Option<i64>> {
    Ok(conn
        .query_row("SELECT id FROM tracks WHERE path = ?1", params![path], |r| r.get(0))
        .optional()?)
}
