//! Play history: recording listening sessions and the numbers behind the Stats page.

use crate::app_state::Core;
use crate::library::{self, file_stem};
use crate::stats::{self, TrackStats, LISTEN_THRESHOLD};
use crate::{db, naming, util};
use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Metadata for a song streamed from YouTube Music (not a local file).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OnlineMeta {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub thumbnail: Option<String>,
    pub duration: Option<f64>,
}

/// One listening session as reported by the player.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaySession {
    pub track_id: Option<i64>,
    pub online: Option<OnlineMeta>,
    pub started_at: i64,
    /// Seconds of the song actually heard (seeking doesn't count).
    pub listened: f64,
    pub duration: f64,
    /// Share of the song heard, 0..1.
    pub fraction: f64,
    /// "complete" | "skip" | "stop"
    pub outcome: String,
    /// The user picked this song explicitly (vs. shuffle/auto-advance).
    pub manual: bool,
    pub context: Option<String>,
}

impl PlaySession {
    pub fn as_stopped(&self) -> PlaySession {
        PlaySession { outcome: "stop".into(), ..self.clone() }
    }
}

pub fn ensure_online_track(conn: &Connection, meta: &OnlineMeta) -> Result<i64> {
    // Already downloaded? Then the listen belongs to the file.
    if let Some(path) = db::kv_get(conn, &format!("ytlink:{}", meta.video_id))? {
        let local: Option<i64> = conn
            .query_row(
                "SELECT id FROM tracks WHERE path = ?1 AND kind = 'local' AND missing_since IS NULL",
                params![path],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(id) = local {
            return Ok(id);
        }
    }
    let key = format!("yt:{}", meta.video_id);
    let json = serde_json::to_string(meta)?;
    if let Some(id) = db::track_id_by_path(conn, &key)? {
        conn.execute("UPDATE tracks SET online_meta = ?2, duration = ?3 WHERE id = ?1", params![id, json, meta.duration.unwrap_or(0.0)])?;
        return Ok(id);
    }
    conn.execute(
        "INSERT INTO tracks (kind, path, file_name, duration, added_at, online_meta) VALUES ('online', ?1, ?2, ?3, ?4, ?5)",
        params![key, meta.title, meta.duration.unwrap_or(0.0), util::now(), json],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Stores a session. Returns the song's id. Sessions too short to mean anything are ignored.
pub fn insert_session(conn: &Connection, s: &PlaySession) -> Result<Option<i64>> {
    let track_id = match (&s.track_id, &s.online) {
        (Some(id), _) => *id,
        (None, Some(meta)) => ensure_online_track(conn, meta)?,
        _ => return Ok(None),
    };
    let fraction = s.fraction.clamp(0.0, 1.0);
    let outcome = stats::Outcome::parse(&s.outcome);
    // A song you picked yourself and abandoned within 3s is a mis-click, not an opinion.
    if s.manual && outcome == stats::Outcome::Skip && s.listened < 3.0 {
        return Ok(None);
    }
    if outcome == stats::Outcome::Stop && s.listened < 5.0 {
        return Ok(None);
    }
    conn.execute(
        "INSERT INTO plays (track_id, started_at, listened, duration, fraction, outcome, manual, context) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![track_id, s.started_at, s.listened.max(0.0), s.duration.max(0.0), fraction, outcome.as_str(), s.manual as i64, s.context],
    )?;
    Ok(Some(track_id))
}

pub fn track_stats(conn: &Connection, track_id: i64) -> Result<TrackStats> {
    let manual: Option<f64> = conn
        .query_row("SELECT manual_rating FROM tracks WHERE id = ?1", params![track_id], |r| r.get(0))
        .optional()?
        .flatten();
    let plays = library::load_plays(conn, Some(track_id))?;
    Ok(stats::compute(plays.get(&track_id).map(|v| v.as_slice()).unwrap_or(&[]), manual, util::now()))
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordedPlay {
    pub track_id: i64,
    pub stats: TrackStats,
}

pub fn record(core: &Core, s: &PlaySession) -> Result<Option<RecordedPlay>> {
    let result = {
        let conn = core.db.lock();
        let _ = db::kv_delete(&conn, "pending_play");
        match insert_session(&conn, s)? {
            Some(id) => Some((id, track_stats(&conn, id)?)),
            None => s.track_id.map(|id| track_stats(&conn, id).map(|st| (id, st))).transpose()?,
        }
    };
    *core.pending_play.lock() = None;
    Ok(result.map(|(track_id, stats)| {
        library::patch_stats(core, track_id, stats.clone());
        RecordedPlay { track_id, stats }
    }))
}

/// The player reports the current session every few seconds so nothing is lost on a crash.
pub fn heartbeat(core: &Core, s: Option<PlaySession>) {
    let conn = core.db.lock();
    match &s {
        Some(session) => {
            if let Ok(json) = serde_json::to_string(session) {
                let _ = db::kv_set(&conn, "pending_play", &json);
            }
        }
        None => {
            let _ = db::kv_delete(&conn, "pending_play");
        }
    }
    *core.pending_play.lock() = s;
}

pub fn finalize_pending(conn: &Connection) {
    if let Ok(Some(json)) = db::kv_get(conn, "pending_play") {
        if let Ok(session) = serde_json::from_str::<PlaySession>(&json) {
            let _ = insert_session(conn, &session.as_stopped());
        }
        let _ = db::kv_delete(conn, "pending_play");
    }
}

pub fn set_manual_rating(core: &Core, ids: &[i64], rating: Option<f64>) -> Result<Vec<RecordedPlay>> {
    let rating = rating.map(|r| r.clamp(1.0, 5.0));
    let mut out = Vec::new();
    {
        let conn = core.db.lock();
        for id in ids {
            conn.execute("UPDATE tracks SET manual_rating = ?2 WHERE id = ?1", params![id, rating])?;
            out.push(RecordedPlay { track_id: *id, stats: track_stats(&conn, *id)? });
        }
    }
    for r in &out {
        library::patch_stats(core, r.track_id, r.stats.clone());
    }
    Ok(out)
}

pub fn reset_stats(core: &Core, ids: &[i64]) -> Result<Vec<RecordedPlay>> {
    let mut out = Vec::new();
    {
        let conn = core.db.lock();
        for id in ids {
            conn.execute("DELETE FROM plays WHERE track_id = ?1", params![id])?;
            conn.execute("UPDATE tracks SET manual_rating = NULL WHERE id = ?1", params![id])?;
            out.push(RecordedPlay { track_id: *id, stats: track_stats(&conn, *id)? });
        }
    }
    for r in &out {
        library::patch_stats(core, r.track_id, r.stats.clone());
    }
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Stats page

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Totals {
    pub listens: u32,
    pub plays: u32,
    pub skips: u32,
    pub listen_time: f64,
    pub songs_played: u32,
    pub bands_played: u32,
    pub first_play: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DayStat {
    pub day: String,
    pub listens: u32,
    pub minutes: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackRank {
    pub id: i64,
    pub title: String,
    pub band: String,
    pub band_key: String,
    pub online: bool,
    pub present: bool,
    pub video_id: Option<String>,
    pub thumbnail: Option<String>,
    pub has_cover: bool,
    pub listens: u32,
    pub plays: u32,
    pub skips: u32,
    pub listen_time: f64,
    pub rating: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BandRank {
    pub band: String,
    pub band_key: String,
    pub listens: u32,
    pub plays: u32,
    pub skips: u32,
    pub listen_time: f64,
    pub songs: u32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentPlay {
    pub track_id: i64,
    pub title: String,
    pub band: String,
    pub online: bool,
    pub present: bool,
    pub has_cover: bool,
    pub thumbnail: Option<String>,
    pub started_at: i64,
    pub fraction: f64,
    pub listened: f64,
    pub outcome: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StatsOut {
    pub days: Option<u32>,
    pub totals: Totals,
    pub daily: Vec<DayStat>,
    pub hours: Vec<u32>,
    pub top_tracks: Vec<TrackRank>,
    pub top_bands: Vec<BandRank>,
    pub most_skipped: Vec<TrackRank>,
    pub recent: Vec<RecentPlay>,
}

struct Ident {
    title: String,
    band: String,
    band_key: String,
    online: bool,
    present: bool,
    video_id: Option<String>,
    thumbnail: Option<String>,
    has_cover: bool,
    rating: f64,
}

/// Names for every song that has history – including deleted files and online songs.
fn identities(core: &Core, conn: &Connection) -> Result<HashMap<i64, Ident>> {
    let snap = core.snapshot();
    let mut map: HashMap<i64, Ident> = HashMap::new();
    for t in &snap.tracks {
        map.insert(
            t.id,
            Ident {
                title: t.title.clone(),
                band: t.band.clone(),
                band_key: t.band_key.clone(),
                online: false,
                present: true,
                video_id: None,
                thumbnail: None,
                has_cover: t.has_cover,
                rating: t.stats.rating,
            },
        );
    }
    let mut stmt = conn.prepare(
        "SELECT id, kind, file_name, tag_artist, online_meta FROM tracks WHERE id IN (SELECT DISTINCT track_id FROM plays)",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, Option<String>>(3)?, r.get::<_, Option<String>>(4)?))
    })?;
    for row in rows {
        let (id, kind, file_name, tag_artist, meta) = row?;
        if map.contains_key(&id) {
            continue;
        }
        if kind == "online" {
            let meta: Option<OnlineMeta> = meta.and_then(|m| serde_json::from_str(&m).ok());
            let (title, artist, vid, thumb) = match meta {
                Some(m) => (m.title, m.artist, Some(m.video_id), m.thumbnail),
                None => (file_name.clone(), String::new(), None, None),
            };
            map.insert(
                id,
                Ident {
                    band_key: naming::band_key(&artist),
                    title,
                    band: artist,
                    online: true,
                    present: true,
                    video_id: vid,
                    thumbnail: thumb,
                    has_cover: false,
                    rating: 0.0,
                },
            );
        } else {
            let parsed = naming::parse_single(file_stem(&file_name));
            let band = parsed.band.or(tag_artist).unwrap_or_default();
            map.insert(
                id,
                Ident {
                    band_key: naming::band_key(&band),
                    title: parsed.title,
                    band,
                    online: false,
                    present: false,
                    video_id: None,
                    thumbnail: None,
                    has_cover: false,
                    rating: 0.0,
                },
            );
        }
    }
    Ok(map)
}

pub fn overview(core: &Core, days: Option<u32>) -> Result<StatsOut> {
    let conn = core.db.lock();
    let ids = identities(core, &conn)?;
    let since = days.map(|d| util::now() - d as i64 * 86_400).unwrap_or(0);
    let threshold = LISTEN_THRESHOLD;

    // Per-song totals in the period.
    let mut per_track: Vec<(i64, u32, u32, u32, f64)> = Vec::new();
    {
        let mut stmt = conn.prepare(
            "SELECT track_id, COUNT(*), SUM(fraction >= ?2), SUM(outcome = 'skip' AND fraction < ?2), SUM(listened) \
             FROM plays WHERE started_at >= ?1 GROUP BY track_id",
        )?;
        let rows = stmt.query_map(params![since, threshold], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, u32>(1)?, r.get::<_, u32>(2)?, r.get::<_, u32>(3)?, r.get::<_, f64>(4)?))
        })?;
        for row in rows {
            per_track.push(row?);
        }
    }

    let mut totals = Totals::default();
    let mut bands: HashMap<String, BandRank> = HashMap::new();
    let mut band_songs: HashMap<String, std::collections::HashSet<i64>> = HashMap::new();
    let mut ranks: Vec<TrackRank> = Vec::new();
    for (id, plays, listens, skips, time) in &per_track {
        totals.plays += plays;
        totals.listens += listens;
        totals.skips += skips;
        totals.listen_time += time;
        totals.songs_played += 1;
        let Some(ident) = ids.get(id) else { continue };
        if !ident.band_key.is_empty() {
            let b = bands.entry(ident.band_key.clone()).or_insert_with(|| BandRank {
                band: ident.band.clone(),
                band_key: ident.band_key.clone(),
                listens: 0,
                plays: 0,
                skips: 0,
                listen_time: 0.0,
                songs: 0,
            });
            b.listens += listens;
            b.plays += plays;
            b.skips += skips;
            b.listen_time += time;
            band_songs.entry(ident.band_key.clone()).or_default().insert(*id);
        }
        ranks.push(TrackRank {
            id: *id,
            title: ident.title.clone(),
            band: ident.band.clone(),
            band_key: ident.band_key.clone(),
            online: ident.online,
            present: ident.present,
            video_id: ident.video_id.clone(),
            thumbnail: ident.thumbnail.clone(),
            has_cover: ident.has_cover,
            listens: *listens,
            plays: *plays,
            skips: *skips,
            listen_time: *time,
            rating: ident.rating,
        });
    }
    for (key, songs) in band_songs {
        if let Some(b) = bands.get_mut(&key) {
            b.songs = songs.len() as u32;
        }
    }
    totals.bands_played = bands.len() as u32;
    totals.first_play = conn
        .query_row("SELECT MIN(started_at) FROM plays WHERE started_at >= ?1", params![since], |r| r.get(0))
        .optional()?
        .flatten();

    let mut top_tracks: Vec<TrackRank> = ranks.iter().filter(|r| r.listens > 0).cloned().collect();
    top_tracks.sort_by(|a, b| b.listens.cmp(&a.listens).then(b.listen_time.total_cmp(&a.listen_time)));
    top_tracks.truncate(15);

    let mut most_skipped: Vec<TrackRank> = ranks.iter().filter(|r| r.skips >= 2).cloned().collect();
    most_skipped.sort_by(|a, b| {
        let ra = a.skips as f64 / a.plays.max(1) as f64;
        let rb = b.skips as f64 / b.plays.max(1) as f64;
        rb.total_cmp(&ra).then(b.skips.cmp(&a.skips))
    });
    most_skipped.truncate(10);

    let mut top_bands: Vec<BandRank> = bands.into_values().filter(|b| b.plays > 0).collect();
    top_bands.sort_by(|a, b| b.listens.cmp(&a.listens).then(b.listen_time.total_cmp(&a.listen_time)));
    top_bands.truncate(12);

    // Day-by-day chart (local time), always contiguous.
    let chart_days = days.unwrap_or(90).clamp(7, 365) as i64;
    let daily = {
        let mut stmt = conn.prepare(
            "WITH RECURSIVE days(d, n) AS (SELECT date('now', 'localtime'), 0 \
               UNION ALL SELECT date(d, '-1 day'), n + 1 FROM days WHERE n < ?1 - 1), \
             agg AS (SELECT date(started_at, 'unixepoch', 'localtime') AS d, SUM(fraction >= ?3) AS l, SUM(listened) AS t \
               FROM plays WHERE started_at >= ?2 GROUP BY d) \
             SELECT days.d, COALESCE(agg.l, 0), COALESCE(agg.t, 0) FROM days LEFT JOIN agg ON agg.d = days.d ORDER BY days.d",
        )?;
        let rows = stmt.query_map(params![chart_days, util::now() - (chart_days + 1) * 86_400, threshold], |r| {
            Ok(DayStat { day: r.get(0)?, listens: r.get(1)?, minutes: r.get::<_, f64>(2)? / 60.0 })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };

    let mut hours = vec![0u32; 24];
    {
        let mut stmt = conn.prepare(
            "SELECT CAST(strftime('%H', started_at, 'unixepoch', 'localtime') AS INTEGER), SUM(fraction >= ?2) \
             FROM plays WHERE started_at >= ?1 GROUP BY 1",
        )?;
        let rows = stmt.query_map(params![since, threshold], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, u32>(1)?)))?;
        for row in rows {
            let (h, n) = row?;
            if (0..24).contains(&h) {
                hours[h as usize] = n;
            }
        }
    }

    let recent = {
        let mut stmt = conn.prepare(
            "SELECT track_id, started_at, fraction, listened, outcome FROM plays ORDER BY started_at DESC LIMIT 40",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, f64>(2)?, r.get::<_, f64>(3)?, r.get::<_, String>(4)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (id, started_at, fraction, listened, outcome) = row?;
            let Some(ident) = ids.get(&id) else { continue };
            out.push(RecentPlay {
                track_id: id,
                title: ident.title.clone(),
                band: ident.band.clone(),
                online: ident.online,
                present: ident.present,
                has_cover: ident.has_cover,
                thumbnail: ident.thumbnail.clone(),
                started_at,
                fraction,
                listened,
                outcome,
            });
        }
        out
    };

    Ok(StatsOut { days, totals, daily, hours, top_tracks, top_bands, most_skipped, recent })
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayRow {
    pub started_at: i64,
    pub fraction: f64,
    pub listened: f64,
    pub outcome: String,
    pub manual: bool,
}

pub fn recent_plays_for(conn: &Connection, track_id: i64, limit: u32) -> Result<Vec<PlayRow>> {
    let mut stmt = conn.prepare(
        "SELECT started_at, fraction, listened, outcome, manual FROM plays WHERE track_id = ?1 ORDER BY started_at DESC LIMIT ?2",
    )?;
    let rows = stmt
        .query_map(params![track_id, limit], |r| {
            Ok(PlayRow {
                started_at: r.get(0)?,
                fraction: r.get(1)?,
                listened: r.get(2)?,
                outcome: r.get(3)?,
                manual: r.get::<_, i64>(4)? != 0,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}
