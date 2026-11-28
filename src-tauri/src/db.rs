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
