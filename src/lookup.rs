//! Looks a song's details up online (MusicBrainz, Apple Music, Deezer, YouTube Music). What at
//! least two of those services agree on is confirmed; what only one of them has (and no other
//! contradicts) is kept too, marked unconfirmed, for the user to accept or not. A song
//! recognised by its sound (Shazam) is searched for under the name Shazam gives it, and Shazam
//! counts towards its title and artist.

use crate::model::norm;
use crate::shazam::Heard;
use crate::youtube;
use anyhow::{bail, Result};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Source {
    MusicBrainz,
    Apple,
    Deezer,
    YouTube,
    Shazam,
}

impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Source::MusicBrainz => "MusicBrainz",
            Source::Apple => "Apple Music",
            Source::Deezer => "Deezer",
            Source::YouTube => "YouTube Music",
            Source::Shazam => "Shazam",
        }
    }
}

/// A value and the services that gave it.
#[derive(Debug, Clone)]
pub struct Found {
    pub value: String,
    pub sources: Vec<Source>,
}

impl Found {
    /// At least two services agree on it.
    pub fn confirmed(&self) -> bool {
        self.sources.len() >= 2
    }

    pub fn sources_text(&self) -> String {
        let names: Vec<&str> = self.sources.iter().map(|s| s.name()).collect();
        if self.confirmed() {
            format!("Confirmed by {}", names.join(", "))
        } else {
            format!("Only {} has this, so it isn't confirmed", names.join(", "))
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct OnlineTags {
    pub title: Option<Found>,
    pub artist: Option<Found>,
    pub album: Option<Found>,
    pub album_artist: Option<Found>,
    pub genre: Option<Found>,
    pub year: Option<Found>,
    pub track: Option<Found>,
    /// Full-size cover of the matched album (confirmed when the album is).
    pub cover: Option<Found>,
    /// Services that answered.
    pub asked: Vec<Source>,
    /// Services that have this song.
    pub matched: Vec<Source>,
    /// What the song was recognised as by its sound, if it was.
    pub heard: Option<Heard>,
    /// Why it couldn't be listened to (unreadable file, Shazam unreachable).
    pub listen_error: Option<String>,
}

impl OnlineTags {
    /// By tag editor field key ("title", "albumArtist", …).
    pub fn field(&self, key: &str) -> Option<&Found> {
        match key {
            "title" => self.title.as_ref(),
            "artist" => self.artist.as_ref(),
            "album" => self.album.as_ref(),
            "albumArtist" => self.album_artist.as_ref(),
            "genre" => self.genre.as_ref(),
            "year" => self.year.as_ref(),
            "track" => self.track.as_ref(),
            _ => None,
        }
    }

    /// Services that have the details nobody else confirmed.
    pub fn unconfirmed_sources(&self) -> Vec<Source> {
        let fields = [&self.title, &self.artist, &self.album, &self.album_artist, &self.genre, &self.year, &self.track, &self.cover];
        let all: BTreeSet<Source> = fields.iter().filter_map(|f| f.as_ref()).filter(|f| !f.confirmed()).flat_map(|f| f.sources.iter().copied()).collect();
        all.into_iter().collect()
    }

    /// What to tell the user when nothing could be filled.
    pub fn why_empty(&self) -> &'static str {
        if self.asked.is_empty() {
            "Couldn't reach any music service — check your internet connection."
        } else if self.matched.len() < 2 {
            "Not found on enough services to be sure."
        } else {
            "The services didn't agree on any details."
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Text matching

/// Words in brackets or after " - " that mean a different recording.
const VARIANT_WORDS: &[&str] = &[
    "live", "acoustic", "remix", "rmx", "instrumental", "demo", "unplugged", "karaoke", "orchestral", "acapella", "cappella",
    "rerecorded", "recorded", "edit", "extended", "slowed", "sped", "nightcore", "reverb", "cover",
];

/// Words in brackets that are just edition/upload noise, dropped from displayed names.
const NOISE_WORDS: &[&str] = &[
    "remaster", "remastered", "remasterizado", "deluxe", "edition", "expanded", "anniversary", "bonus", "reissue", "explicit",
    "mono", "stereo", "version", "special", "collector", "collectors", "limited", "official", "video", "audio", "lyric",
    "lyrics", "visualizer", "visualiser", "hd", "hq", "4k", "single", "ep", "clean", "mv",
];

/// Lower-case words: letters and digits only ("Don't Stop" → ["dont", "stop"]).
pub(crate) fn words(s: &str) -> Vec<String> {
    let mut out = String::new();
    for c in norm(s).chars() {
        if c.is_alphanumeric() {
            out.push(c);
        } else if c == '&' {
            out.push_str(" and ");
        } else if !matches!(c, '\'' | '’' | '`' | '´') {
            out.push(' ');
        }
    }
    out.split_whitespace().map(str::to_string).collect()
}

fn has_any(ws: &[String], list: &[&str]) -> bool {
    ws.iter().any(|w| list.contains(&w.as_str()))
}

/// Splits "Name (extra) [more] - suffix" into the bare name and the extra parts.
fn split_extras(s: &str) -> (String, Vec<String>) {
    let mut base = String::new();
    let mut extras = Vec::new();
    let mut depth = 0;
    let mut cur = String::new();
    for c in s.chars() {
        match c {
            '(' | '[' | '{' => {
                if depth == 0 {
                    cur.clear();
                } else {
                    cur.push(c);
                }
                depth += 1;
            }
            ')' | ']' | '}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    extras.push(std::mem::take(&mut cur));
                } else {
                    cur.push(c);
                }
            }
            _ if depth > 0 => cur.push(c),
            _ => base.push(c),
        }
    }
    // "Song - 2015 Remaster", "Song – Live at Wembley", and Spotify's "Song - 2015 - Remaster"
    // (a bare year goes only when an edition note came after it: "1999" can be the title).
    let mut stripped = false;
    loop {
        let cut = [" - ", " – ", " — "].iter().filter_map(|sep| base.rfind(sep).map(|pos| (pos, sep.len()))).max_by_key(|(pos, _)| *pos);
        let Some((pos, len)) = cut else { break };
        let tail = words(&base[pos + len..]);
        let year = tail.len() == 1 && tail[0].len() == 4 && tail[0].chars().all(|c| c.is_ascii_digit());
        if !(has_any(&tail, VARIANT_WORDS) || has_any(&tail, NOISE_WORDS) || (year && stripped)) {
            break;
        }
        extras.push(base[pos + len..].to_string());
        base.truncate(pos);
        stripped = true;
    }
    (base.split_whitespace().collect::<Vec<_>>().join(" "), extras)
}

/// Matching key of a song title, and whether it's a live/remix/… version.
pub(crate) fn title_key(s: &str) -> (String, bool) {
    let (base, extras) = split_extras(s);
    let variant = extras.iter().any(|e| has_any(&words(e), VARIANT_WORDS));
    (words(&base).concat(), variant)
}

/// Removes upload/edition noise ("(Official Video)", "- 2015 Remaster") but keeps the rest.
pub(crate) fn clean_display(s: &str) -> String {
    let (base, extras) = split_extras(s);
    let mut out = base;
    for e in extras {
        let ws = words(&e);
        if !ws.is_empty() && !has_any(&ws, NOISE_WORDS) {
            out.push_str(&format!(" ({})", e.trim()));
        }
    }
    out.trim().to_string()
}

/// Matching key of an album, and whether it's a live album.
fn album_key(s: &str) -> (String, bool) {
    let (base, extras) = split_extras(s);
    let mut live = extras.iter().any(|e| words(e).iter().any(|w| w == "live"));
    let ws = words(&base);
    if ws.first().is_some_and(|w| w == "live") || ws.windows(2).any(|p| p[0] == "live" && matches!(p[1].as_str(), "at" | "in" | "from")) {
        live = true;
    }
    (ws.concat(), live)
}

fn album_display(s: &str) -> String {
    let s = s.trim();
    let s = s.strip_suffix(" - Single").or_else(|| s.strip_suffix(" - EP")).unwrap_or(s);
    clean_display(s)
}

fn is_compilation_name(album: &str) -> bool {
    let w = words(album).join(" ");
    ["greatest hits", "best of", "very best", "anthology", "the essential", "soundtrack", "the collection", "hits collection", "now thats what i call"]
        .iter()
        .any(|p| w.contains(p))
        || w.split(' ').any(|x| x == "ost")
}

/// Full and primary ("A feat. B" → "A") keys of an artist name.
pub(crate) fn artist_keys(s: &str) -> (String, String) {
    let ws = words(s);
    let strip_the = |ws: &[String]| -> String {
        let ws = if ws.first().is_some_and(|w| w == "the") && ws.len() > 1 { &ws[1..] } else { ws };
        ws.concat()
    };
    let primary = s.split([',', ';', '/']).next().unwrap_or(s);
    let pw = words(primary);
    let cut = pw.iter().position(|w| matches!(w.as_str(), "feat" | "ft" | "featuring" | "with" | "x" | "vs")).unwrap_or(pw.len());
    (strip_the(&ws), strip_the(&pw[..cut]))
}

pub(crate) fn same_artist(a: &str, b: &str) -> bool {
    let (af, ap) = artist_keys(a);
    let (bf, bp) = artist_keys(b);
    !af.is_empty() && (af == bf || ap == bp || af == bp || ap == bf)
}

fn title_case(s: &str) -> String {
    s.split(' ')
        .map(|w| {
            let mut c = w.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn year_of(s: &str) -> Option<i64> {
    let y: String = s.chars().take(4).collect();
    y.parse().ok().filter(|y| (1000..=9999).contains(y))
}

// ---------------------------------------------------------------------------------------------
// Sources

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default)]
enum Kind {
    Album,
    #[default]
    Unknown,
    Ep,
    Single,
    Compilation,
}

#[derive(Debug, Clone, Default)]
struct Cand {
    title: String,
    artist: String,
    album: String,
    album_artist: Option<String>,
    year: Option<i64>,
    /// A second date the service gives (Deezer: the album's, next to the track's).
    alt_year: Option<i64>,
    track: Option<u32>,
    genres: Vec<String>,
    duration: Option<f64>,
    kind: Kind,
    /// Live / remix album (or release type).
    variant: bool,
    cover: Option<String>,
}

const MB_UA: &str = "Playr/1.0 (desktop music player)";

pub(crate) fn get_json(url: &str, query: &[(&str, &str)], user_agent: Option<&str>) -> Result<Value> {
    let mut req = youtube::agent().get(url);
    if let Some(ua) = user_agent {
        req = req.header("User-Agent", ua);
    }
    for (k, v) in query {
        req = req.query(*k, *v);
    }
    let mut resp = req.call()?;
    if !resp.status().is_success() {
        bail!("HTTP {}", resp.status().as_u16());
    }
    Ok(resp.body_mut().with_config().limit(8 * 1024 * 1024).read_json()?)
}

/// Keeps requests to one service at least `gap` apart (they ban clients that go faster).
pub(crate) fn throttle(slot: &Mutex<Option<Instant>>, gap: Duration) {
    let mut last = slot.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(t) = *last {
        let wait = gap.saturating_sub(t.elapsed());
        if !wait.is_zero() {
            std::thread::sleep(wait);
        }
    }
    *last = Some(Instant::now());
}

static MB_LAST: Mutex<Option<Instant>> = Mutex::new(None);
static APPLE_LAST: Mutex<Option<Instant>> = Mutex::new(None);
static YTM_LAST: Mutex<Option<Instant>> = Mutex::new(None);

/// MusicBrainz search sheds load ("503, retry later") in bursts, so back off a little longer
/// each time.
fn mb_search(q: &str) -> Option<Value> {
    for attempt in 0..4u64 {
        throttle(&MB_LAST, Duration::from_millis(1500 + attempt * 2000));
        match get_json("https://musicbrainz.org/ws/2/recording", &[("query", q), ("fmt", "json"), ("limit", "25")], Some(MB_UA)) {
            Ok(v) => return Some(v),
            Err(e) if e.to_string().contains("503") => continue,
            Err(_) => return None,
        }
    }
    None
}

fn musicbrainz(artist: &str, title: &str, variant: bool, duration: Option<f64>) -> Option<Vec<Cand>> {
    let esc = |s: &str| s.replace(['"', '\\'], " ");
    let mut q = format!("recording:\"{}\"", esc(title));
    if !artist.trim().is_empty() {
        q.push_str(&format!(" AND artist:\"{}\"", esc(artist)));
    }
    // Popular songs sit on dozens of live albums and bootlegs; narrow it down to the studio
    // recording of the right length, unless that finds nothing.
    q.push_str(" AND status:official");
    if !variant {
        q.push_str(" AND NOT secondarytype:live");
    }
    let mut v = None;
    if let Some(d) = duration {
        let ms = (d * 1000.0) as i64;
        v = mb_search(&format!("{q} AND dur:[{} TO {}]", ms - 10_000, ms + 10_000)).filter(|v| v["recordings"].as_array().is_some_and(|r| !r.is_empty()));
    }
    let v = match v {
        Some(v) => v,
        None => mb_search(&q)?,
    };
    let credit = |ac: &Value| -> Option<String> {
        let parts = ac.as_array()?;
        let s: String = parts.iter().map(|p| format!("{}{}", p["name"].as_str().unwrap_or(""), p["joinphrase"].as_str().unwrap_or(""))).collect();
        Some(s.trim().to_string()).filter(|s| !s.is_empty())
    };
    let mut out = Vec::new();
    for rec in v["recordings"].as_array().into_iter().flatten() {
        let rec_title = rec["title"].as_str().unwrap_or("").to_string();
        let rec_artist = credit(&rec["artist-credit"]).unwrap_or_default();
        let duration = rec["length"].as_f64().map(|ms| ms / 1000.0);
        let mut tags: Vec<(i64, String)> =
            rec["tags"].as_array().into_iter().flatten().filter_map(|t| Some((t["count"].as_i64().unwrap_or(0), t["name"].as_str()?.to_string()))).collect();
        tags.sort_by(|a, b| b.0.cmp(&a.0));
        let genres: Vec<String> = tags.into_iter().take(6).map(|(_, n)| title_case(&n)).collect();
        for rel in rec["releases"].as_array().into_iter().flatten() {
            if rel["status"].as_str().is_some_and(|s| s != "Official") {
                continue;
            }
            let rg = &rel["release-group"];
            let secondary: Vec<&str> = rg["secondary-types"].as_array().into_iter().flatten().filter_map(|x| x.as_str()).collect();
            let variant = secondary.iter().any(|s| matches!(*s, "Live" | "Remix" | "Demo" | "DJ-mix"));
            let kind = if secondary.iter().any(|s| matches!(*s, "Compilation" | "Soundtrack" | "Mixtape/Street")) {
                Kind::Compilation
            } else {
                match rg["primary-type"].as_str() {
                    Some("Album") => Kind::Album,
                    Some("EP") => Kind::Ep,
                    Some("Single") => Kind::Single,
                    _ => Kind::Unknown,
                }
            };
            let track = rel["media"][0]["track"][0]["number"].as_str().and_then(|n| n.trim().parse::<u32>().ok());
            out.push(Cand {
                title: rec_title.clone(),
                artist: rec_artist.clone(),
                album: rel["title"].as_str().unwrap_or("").to_string(),
                album_artist: credit(&rel["artist-credit"]).or_else(|| Some(rec_artist.clone())),
                year: rel["date"].as_str().and_then(year_of),
                alt_year: None,
                track,
                genres: genres.clone(),
                duration,
                kind,
                variant,
                cover: None,
            });
        }
    }
    Some(out)
}

fn apple(query: &str) -> Option<Vec<Cand>> {
    throttle(&APPLE_LAST, Duration::from_millis(3000));
    let v = get_json("https://itunes.apple.com/search", &[("term", query), ("entity", "song"), ("media", "music"), ("limit", "25")], None).ok()?;
    let out = v["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["wrapperType"].as_str() == Some("track"))
        .map(|t| {
            let album = t["collectionName"].as_str().unwrap_or("").to_string();
            let artist = t["artistName"].as_str().unwrap_or("").to_string();
            let album_artist = t["collectionArtistName"].as_str().map(str::to_string);
            let kind = if album_artist.as_deref() == Some("Various Artists") {
                Kind::Compilation
            } else if album.ends_with(" - Single") {
                Kind::Single
            } else if album.ends_with(" - EP") {
                Kind::Ep
            } else {
                Kind::Album
            };
            Cand {
                title: t["trackName"].as_str().unwrap_or("").to_string(),
                album_artist: album_artist.or_else(|| Some(artist.clone())),
                artist,
                album,
                year: t["releaseDate"].as_str().and_then(year_of),
                alt_year: None,
                track: t["trackNumber"].as_u64().map(|n| n as u32),
                genres: t["primaryGenreName"].as_str().map(|g| vec![g.to_string()]).unwrap_or_default(),
                duration: t["trackTimeMillis"].as_f64().map(|ms| ms / 1000.0),
                kind,
                variant: false,
                cover: t["artworkUrl100"].as_str().map(|u| u.replace("100x100bb", "1000x1000bb")),
            }
        })
        .collect();
    Some(out)
}

/// Deezer's search has no dates, track numbers or genres, so the best few matches are looked
/// up one by one.
fn deezer(query: &str, keep: &dyn Fn(&Cand) -> bool) -> Option<Vec<Cand>> {
    let v = get_json("https://api.deezer.com/search", &[("q", query), ("limit", "25")], None).ok()?;
    let mut out: Vec<(Cand, u64, u64)> = v["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| {
            let c = Cand {
                title: t["title"].as_str()?.to_string(),
                artist: t["artist"]["name"].as_str().unwrap_or("").to_string(),
                album: t["album"]["title"].as_str().unwrap_or("").to_string(),
                duration: t["duration"].as_f64(),
                cover: t["album"]["cover_xl"].as_str().map(str::to_string),
                ..Default::default()
            };
            Some((c, t["id"].as_u64()?, t["album"]["id"].as_u64()?))
        })
        .filter(|(c, _, _)| keep(c))
        .collect();
    let mut seen = BTreeSet::new();
    for (c, track_id, album_id) in out.iter_mut() {
        if seen.len() >= 3 || !seen.insert(*album_id) {
            continue;
        }
        if let Ok(t) = get_json(&format!("https://api.deezer.com/track/{track_id}"), &[], None) {
            c.track = t["track_position"].as_u64().map(|n| n as u32);
            c.year = t["release_date"].as_str().and_then(year_of);
            c.alt_year = t["album"]["release_date"].as_str().and_then(year_of);
        }
        if let Ok(a) = get_json(&format!("https://api.deezer.com/album/{album_id}"), &[], None) {
            c.genres = a["genres"]["data"].as_array().into_iter().flatten().filter_map(|g| g["name"].as_str().map(str::to_string)).collect();
            c.album_artist = a["artist"]["name"].as_str().map(str::to_string);
            c.alt_year = c.alt_year.or(a["release_date"].as_str().and_then(year_of));
            c.kind = match a["record_type"].as_str() {
                Some("album") => Kind::Album,
                Some("ep") => Kind::Ep,
                Some("single") => Kind::Single,
                Some("compile") => Kind::Compilation,
                _ => Kind::Unknown,
            };
        }
    }
    Some(out.into_iter().map(|(c, _, _)| c).collect())
}

/// A YouTube Music song search that keeps a second between searches: bursts of them (batch
/// lookups, matching a playlist for export) make YouTube distrust the network, and then it
/// wants a sign-in before playing anything.
pub(crate) fn youtube_music_search(query: &str) -> Result<Vec<youtube::SearchResult>> {
    throttle(&YTM_LAST, Duration::from_millis(1000));
    youtube::search(query, "song", None)
}

fn youtube_music(query: &str) -> Option<Vec<Cand>> {
    let results = youtube_music_search(query).ok()?;
    Some(
        results
            .into_iter()
            .take(10)
            .map(|r| Cand {
                title: r.title,
                artist: r.artist,
                album: r.album.unwrap_or_default(),
                duration: r.duration,
                cover: r.thumbnail_large,
                ..Default::default()
            })
            .collect(),
    )
}

// ---------------------------------------------------------------------------------------------
// Cross-checking

/// Picks the value most services agree on (no tie). Backed by one service only, it's returned
/// unconfirmed, but only if no other service gives a different value.
fn vote(values: &[(Source, String)], key: impl Fn(&str) -> String) -> Option<Found> {
    let mut groups: HashMap<String, Vec<(Source, &str)>> = HashMap::new();
    for (s, v) in values {
        let k = key(v);
        if !k.is_empty() {
            groups.entry(k).or_default().push((*s, v.as_str()));
        }
    }
    let count = |g: &Vec<(Source, &str)>| g.iter().map(|(s, _)| *s).collect::<BTreeSet<_>>().len();
    let mut ranked: Vec<&Vec<(Source, &str)>> = groups.values().collect();
    ranked.sort_by_key(|g| std::cmp::Reverse(count(g)));
    let best = ranked.first()?;
    let n = count(best);
    if ranked.get(1).is_some_and(|g| count(g) == n) {
        return None;
    }
    // The spelling most of them use; on a tie, the most careful service's.
    let mut spellings: Vec<(&str, usize, Source)> = Vec::new();
    for (s, v) in best.iter() {
        match spellings.iter_mut().find(|x| x.0 == *v) {
            Some(x) => {
                x.1 += 1;
                x.2 = x.2.min(*s);
            }
            None => spellings.push((v, 1, *s)),
        }
    }
    spellings.sort_by_key(|x| (std::cmp::Reverse(x.1), x.2));
    Some(Found { value: spellings[0].0.to_string(), sources: best.iter().map(|(s, _)| *s).collect::<BTreeSet<_>>().into_iter().collect() })
}

/// Genres are named loosely ("Metal" / "Heavy Metal" / "power metal"), so a genre counts as
/// confirmed by every service that lists it or a more specific form of it. If only one service
/// lists genres at all, its first one is returned unconfirmed.
fn vote_genre(lists: &[(Source, Vec<String>)]) -> Option<Found> {
    let mut best: Option<(usize, usize, Source, String, Vec<Source>)> = None;
    for (src, list) in lists {
        for g in list {
            let gw = words(g);
            if gw.is_empty() {
                continue;
            }
            let backers: Vec<Source> = lists
                .iter()
                .filter(|(_, other)| other.iter().any(|o| {
                    let ow = words(o);
                    gw.iter().all(|w| ow.contains(w))
                }))
                .map(|(s, _)| *s)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            let cand = (backers.len(), gw.len(), *src, g.clone(), backers);
            let better = match &best {
                None => true,
                Some(b) => (cand.0, cand.1, std::cmp::Reverse(cand.2)) > (b.0, b.1, std::cmp::Reverse(b.2)),
            };
            if better {
                best = Some(cand);
            }
        }
    }
    let (n, _, _, value, sources) = best?;
    if n >= 2 {
        return Some(Found { value: title_case_if_lower(&value), sources });
    }
    match lists {
        [(src, list)] => Some(Found { value: title_case_if_lower(list.first()?), sources: vec![*src] }),
        _ => None,
    }
}

/// For numbers a service may list several of (one per edition of an album): the one most
/// services list wins; on a tie MusicBrainz's (hand-checked data), then the smallest (the
/// original release). At least two services must list it, or else it's returned unconfirmed if
/// it's the only service that lists any.
fn vote_sets(sets: &[(Source, BTreeSet<i64>)]) -> Option<Found> {
    let all: BTreeSet<i64> = sets.iter().flat_map(|(_, s)| s.iter().copied()).collect();
    let (sources, value) = all
        .into_iter()
        .map(|v| (sets.iter().filter(|(_, s)| s.contains(&v)).map(|(src, _)| *src).collect::<BTreeSet<_>>(), v))
        .max_by_key(|(b, v)| (b.len(), b.contains(&Source::MusicBrainz), std::cmp::Reverse(*v)))?;
    let givers = sets.iter().filter(|(_, s)| !s.is_empty()).count();
    (sources.len() >= 2 || givers == 1).then(|| Found { value: value.to_string(), sources: sources.into_iter().collect() })
}

fn title_case_if_lower(s: &str) -> String {
    if s.chars().any(|c| c.is_uppercase()) {
        s.to_string()
    } else {
        title_case(s)
    }
}

pub(crate) fn duration_close(a: f64, b: f64) -> bool {
    (a - b).abs() <= (a * 0.025).max(5.0)
}

/// Looks the song up everywhere and returns what's confirmed by at least two services, plus
/// what only one has and none contradicts (unconfirmed). `duration` (seconds) helps pick the
/// right recording. With `heard`, the song is searched for
/// under the name Shazam recognised it as, and `artist` and `title` are ignored.
pub fn lookup(artist: &str, title: &str, duration: Option<f64>, heard: Option<Heard>) -> OnlineTags {
    let mut result = OnlineTags::default();
    let (artist, title) = match &heard {
        Some(h) => (h.artist.trim(), h.title.as_str()),
        None => (artist.trim(), title),
    };
    let (want_title, want_variant) = title_key(title);
    if want_title.is_empty() {
        result.heard = heard;
        return result;
    }
    // Search with the bare title, plus the version word if it's e.g. a live recording.
    let (bare, extras) = split_extras(title);
    let mut search_title = bare;
    if want_variant {
        for e in &extras {
            if has_any(&words(e), VARIANT_WORDS) {
                search_title.push(' ');
                search_title.push_str(e);
            }
        }
    }
    let query = format!("{artist} {search_title}").trim().to_string();

    let keep = |c: &Cand| -> bool {
        let (t, v) = title_key(&c.title);
        let album_live = album_key(&c.album).1 || c.variant;
        t == want_title && v == want_variant && (want_variant || !album_live) && (artist.is_empty() || same_artist(artist, &c.artist))
    };
    let (mb, ap, dz, yt) = std::thread::scope(|s| {
        let mb = s.spawn(|| musicbrainz(artist, &search_title, want_variant, duration));
        let ap = s.spawn(|| apple(&query));
        let dz = s.spawn(|| deezer(&query, &keep));
        let yt = s.spawn(|| youtube_music(&query));
        (mb.join().ok().flatten(), ap.join().ok().flatten(), dz.join().ok().flatten(), yt.join().ok().flatten())
    });

    let mut per_source: Vec<(Source, Vec<Cand>)> = Vec::new();
    for (src, list) in [(Source::MusicBrainz, mb), (Source::Apple, ap), (Source::Deezer, dz), (Source::YouTube, yt)] {
        let Some(list) = list else { continue };
        result.asked.push(src);
        let mut list: Vec<Cand> = list.into_iter().filter(|c| keep(c)).collect();
        for c in &mut list {
            if c.kind != Kind::Single && is_compilation_name(&c.album) {
                c.kind = Kind::Compilation;
            }
        }
        // Prefer recordings as long as the file (a different edit or a music video with an intro
        // is a different length), but keep them all if none fit.
        if let Some(d) = duration.filter(|d| *d > 1.0) {
            if list.iter().any(|c| c.duration.is_some_and(|x| duration_close(d, x))) {
                list.retain(|c| c.duration.map_or(true, |x| duration_close(d, x)));
            }
        }
        if !list.is_empty() {
            per_source.push((src, list));
        }
    }

    // No artist to go by: the services have to agree on who it is first (or only one of them
    // knows a song of that name, and everything it says stays unconfirmed).
    if artist.is_empty() {
        // Each service's top hit: they all rank the best-known song of that name first.
        let names: Vec<(Source, String)> = per_source.iter().map(|(s, l)| (*s, l[0].artist.clone())).collect();
        let Some(who) = vote(&names, |a| artist_keys(a).0) else {
            result.matched = per_source.iter().map(|(s, _)| *s).collect();
            return result;
        };
        for (_, l) in per_source.iter_mut() {
            l.retain(|c| same_artist(&who.value, &c.artist));
        }
        per_source.retain(|(_, l)| !l.is_empty());
    }
    result.matched = per_source.iter().map(|(s, _)| *s).collect();
    if heard.is_some() {
        result.asked.push(Source::Shazam);
        result.matched.push(Source::Shazam);
    }
    if per_source.is_empty() {
        // Only Shazam knows the song: nothing to confirm its details with.
        if let Some(h) = &heard {
            let only = |v: &str| Some(v.trim().to_string()).filter(|v| !v.is_empty()).map(|value| Found { value, sources: vec![Source::Shazam] });
            result.title = only(&clean_display(&h.title));
            result.artist = only(&h.artist);
            result.album = h.album.as_deref().and_then(|a| only(&album_display(a)));
            result.year = h.year.and_then(|y| only(&y.to_string()));
            result.genre = h.genre.as_deref().and_then(|g| only(&title_case_if_lower(g)));
            result.cover = h.cover.as_deref().and_then(only);
        }
        result.heard = heard;
        return result;
    }

    let closeness = |c: &Cand| match (duration, c.duration) {
        (Some(d), Some(x)) => ((d - x).abs() * 10.0) as i64,
        _ => 1000,
    };
    let rank = |c: &Cand| (closeness(c), c.kind, c.year.unwrap_or(9999));

    // Group by album and pick the original album the most services agree on.
    struct Group {
        best: Vec<(Source, Cand)>,
        /// Every year / track number each service has for the song on this album (editions differ).
        years: Vec<(Source, BTreeSet<i64>)>,
        tracks: Vec<(Source, BTreeSet<i64>)>,
    }
    fn add(list: &mut Vec<(Source, BTreeSet<i64>)>, src: Source, values: impl IntoIterator<Item = i64>) {
        let i = list.iter().position(|(s, _)| *s == src).unwrap_or_else(|| {
            list.push((src, BTreeSet::new()));
            list.len() - 1
        });
        list[i].1.extend(values);
    }
    let mut groups: HashMap<String, Group> = HashMap::new();
    for (src, list) in &per_source {
        for c in list {
            let (key, _) = album_key(&c.album);
            if key.is_empty() {
                continue;
            }
            let g = groups.entry(key).or_insert_with(|| Group { best: Vec::new(), years: Vec::new(), tracks: Vec::new() });
            match g.best.iter_mut().find(|(s, _)| s == src) {
                Some((_, b)) if rank(c) < rank(b) => *b = c.clone(),
                Some(_) => {}
                None => g.best.push((*src, c.clone())),
            }
            add(&mut g.years, *src, c.year.into_iter().chain(c.alt_year));
            add(&mut g.tracks, *src, c.track.map(i64::from));
        }
    }
    let group_rank = |g: &Group| {
        let kind = g.best.iter().map(|(_, c)| c.kind).filter(|k| *k != Kind::Unknown).min().unwrap_or(Kind::Unknown);
        let year = g.years.iter().flat_map(|(_, y)| y.iter().copied()).min().unwrap_or(9999);
        (kind, std::cmp::Reverse(g.best.len()), year)
    };
    let chosen = groups.values().filter(|g| g.best.len() >= 2).min_by_key(|g| group_rank(g)).or_else(|| {
        // No album two services share. If only one service names any album, its best one is
        // offered (unconfirmed); services naming different albums disagree.
        let namers: BTreeSet<Source> = groups.values().flat_map(|g| g.best.iter().map(|(s, _)| *s)).collect();
        if namers.len() == 1 {
            groups.values().min_by_key(|g| group_rank(g))
        } else {
            None
        }
    });

    // Each service's best version of the song: on the chosen album if it has it there.
    let best: Vec<(Source, Cand)> = per_source
        .iter()
        .map(|(src, list)| {
            let on_album = chosen.and_then(|g| g.best.iter().find(|(s, _)| s == src)).map(|(_, c)| c.clone());
            (*src, on_album.unwrap_or_else(|| list.iter().min_by_key(|c| rank(c)).cloned().unwrap_or_default()))
        })
        .collect();

    // Shazam's album details come from Apple's catalogue, so it only vouches for who and what
    // the song is.
    let mut titles: Vec<(Source, String)> = best.iter().map(|(s, c)| (*s, clean_display(&c.title))).collect();
    let mut artists: Vec<(Source, String)> = best.iter().map(|(s, c)| (*s, c.artist.clone())).collect();
    if let Some(h) = &heard {
        titles.push((Source::Shazam, clean_display(&h.title)));
        artists.push((Source::Shazam, h.artist.clone()));
    }
    result.title = vote(&titles, |t| title_key(t).0);
    result.artist = vote(&artists, |a| artist_keys(a).0);

    if let Some(g) = chosen {
        let albums: Vec<(Source, String)> = g.best.iter().map(|(s, c)| (*s, album_display(&c.album))).collect();
        result.album = vote(&albums, |a| album_key(a).0);
        let aa: Vec<(Source, String)> = g.best.iter().filter_map(|(s, c)| Some((*s, c.album_artist.clone()?))).collect();
        result.album_artist = vote(&aa, |a| artist_keys(a).0);
        result.year = vote_sets(&g.years);
        result.track = vote_sets(&g.tracks);
        for pref in [Source::Apple, Source::Deezer, Source::YouTube] {
            if let Some(url) = g.best.iter().find(|(s, _)| *s == pref).and_then(|(_, c)| c.cover.clone()) {
                if url.starts_with("https://") {
                    let sources = result.album.as_ref().map(|a| a.sources.clone()).unwrap_or_else(|| vec![pref]);
                    result.cover = Some(Found { value: url, sources });
                    break;
                }
            }
        }
    }
    let genres: Vec<(Source, Vec<String>)> = best.iter().filter(|(_, c)| !c.genres.is_empty()).map(|(s, c)| (*s, c.genres.clone())).collect();
    result.genre = vote_genre(&genres);
    result.heard = heard;
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles() {
        assert_eq!(title_key("Apocalypse 1992"), ("apocalypse1992".into(), false));
        assert_eq!(title_key("The Trooper (2015 Remaster)"), ("thetrooper".into(), false));
        assert_eq!(title_key("The Trooper - 2015 Remaster"), ("thetrooper".into(), false));
        // Spotify's way of writing editions.
        assert_eq!(title_key("Rock You Like a Hurricane - 2015 - Remaster"), title_key("Rock You Like a Hurricane (2015 - Remaster)"));
        assert_eq!(title_key("Song - Live - 2011 Remaster"), ("song".into(), true));
        assert_eq!(title_key("Party Like - 1999"), ("partylike1999".into(), false));
        assert_eq!(title_key("The Trooper (Live Long Beach Arena)"), ("thetrooper".into(), true));
        assert_eq!(title_key("Don't Stop Me Now"), title_key("dont stop me now"));
        assert_eq!(clean_display("The Trooper (2015 Remaster)"), "The Trooper");
        assert_eq!(clean_display("Song (feat. Someone) [Official Video]"), "Song (feat. Someone)");
        assert_eq!(album_display("Space 1992: Rise of the Chaos Wizards (Deluxe Version)"), "Space 1992: Rise of the Chaos Wizards");
        assert_eq!(album_display("Apocalypse 1992 - Single"), "Apocalypse 1992");
        assert!(album_key("Live After Death").1);
        assert!(!album_key("Piece of Mind (2015 Remaster)").1);
    }

    #[test]
    fn artists() {
        assert!(same_artist("GLORYHAMMER", "Gloryhammer"));
        assert!(same_artist("The Beatles", "Beatles"));
        assert!(same_artist("Alestorm", "Alestorm feat. Someone"));
        assert!(!same_artist("Alestorm", "Gloryhammer"));
    }

    #[test]
    fn voting() {
        let v = vec![(Source::Apple, "2014".to_string()), (Source::Deezer, "2015".into()), (Source::MusicBrainz, "2015".into())];
        let f = vote(&v, |y| y.to_string()).unwrap();
        assert_eq!(f.value, "2015");
        assert_eq!(f.sources, vec![Source::MusicBrainz, Source::Deezer]);
        let tie = vec![(Source::Apple, "1".to_string()), (Source::Deezer, "2".into())];
        assert!(vote(&tie, |y| y.to_string()).is_none());
        // One service alone: offered, but not confirmed.
        let lone = vote(&[(Source::Deezer, "2015".to_string())], |y| y.to_string()).unwrap();
        assert!(!lone.confirmed());
        let g = vec![
            (Source::Apple, vec!["Metal".to_string()]),
            (Source::Deezer, vec!["Metal".to_string()]),
            (Source::MusicBrainz, vec!["Power Metal".to_string(), "Heavy Metal".to_string()]),
        ];
        assert_eq!(vote_genre(&g).unwrap().value, "Metal");
        // Two catalogues share a label's wrong date; MusicBrainz has the right one.
        let years = vec![
            (Source::MusicBrainz, BTreeSet::from([2015])),
            (Source::Apple, BTreeSet::from([2014])),
            (Source::Deezer, BTreeSet::from([2014, 2015])),
        ];
        assert_eq!(vote_sets(&years).unwrap().value, "2015");
        // Two services, different years: they disagree, so neither is offered.
        let split = vec![(Source::Apple, BTreeSet::from([2014])), (Source::Deezer, BTreeSet::from([2015]))];
        assert!(vote_sets(&split).is_none());
        // Only one service has a year: its earliest, unconfirmed.
        let one = vec![(Source::Apple, BTreeSet::new()), (Source::Deezer, BTreeSet::from([2015, 2014]))];
        let y = vote_sets(&one).unwrap();
        assert_eq!((y.value.as_str(), y.confirmed()), ("2014", false));
        let g = vote_genre(&[(Source::MusicBrainz, vec!["Power Metal".to_string(), "Metal".to_string()])]).unwrap();
        assert_eq!((g.value.as_str(), g.confirmed()), ("Power Metal", false));
    }

    /// Asks the real services: `cargo test live_lookup -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_lookup() {
        for (a, t, d) in [
            ("GLORYHAMMER", "apocalypse 1992", Some(579.0)),
            ("IRON MAIDEN", "the trooper", Some(252.0)),
            ("ALESTORM", "drink", None),
            ("", "Painkiller", None),
            ("SABATON", "primo victoria (official video)", None),
        ] {
            let r = lookup(a, t, d, None);
            println!("== {a} / {t}: asked {:?}, matched {:?}", r.asked, r.matched);
            for k in ["title", "artist", "album", "albumArtist", "genre", "year", "track"] {
                if let Some(f) = r.field(k) {
                    println!("   {k:12} {:40} {:?}{}", f.value, f.sources, if f.confirmed() { "" } else { "  (unconfirmed)" });
                }
            }
            println!("   cover {:?}", r.cover);
        }
    }
}
