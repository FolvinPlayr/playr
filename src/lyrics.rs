//! Song lyrics: from a .lrc file next to the song, the lyrics kept in the song's tags, LRCLIB
//! (lrclib.net: free, no account or key, often with times), NetEase Cloud Music (anime, games,
//! J-pop, C-pop; mostly timed), or else YouTube Music's Lyrics tab (plain text). A song file no
//! name finds is recognised by its sound (Shazam) and looked up under that name. The online
//! answers, "none" included, are remembered in the database, so each song is asked about once.

use crate::app_state::Core;
use crate::{db, lookup, tags, util, youtube};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

const LRCLIB: &str = "https://lrclib.net/api/search";
/// LRCLIB asks apps to say who they are.
const USER_AGENT: &str = "Playr/2.0 (https://github.com/FolvinPlayr/playr)";
/// A song LRCLIB had nothing for is asked about again after this many days.
const MISS_DAYS: i64 = 3;
/// Raised when the search gets better: songs it found nothing for are asked about again.
const SEARCH_VERSION: u32 = 3;
/// Timed lyrics are used only for a recording this close in length (seconds); another
/// recording's times would be off.
const TIMED_SLACK: f64 = 3.0;

#[derive(Clone, Debug, Default)]
pub struct Lyrics {
    /// Timed lines (seconds from the start, words; "" for a break), when the lyrics have times.
    pub lines: Vec<(f64, String)>,
    /// The words as plain text.
    pub plain: String,
    pub instrumental: bool,
    /// Where they came from, to say under them.
    pub source: String,
}

/// The song to find lyrics for.
pub struct Query {
    /// Its file: a .lrc next to it, or its tags, come before looking online.
    pub path: Option<PathBuf>,
    pub artist: String,
    pub title: String,
    /// Its length; without one, lyrics are shown without times.
    pub duration: Option<f64>,
    /// Band and title as the file's tags have them, when it has both (tried second).
    pub tags: Option<(String, String)>,
    /// The song on YouTube, when it's known (else YouTube Music is searched for it).
    pub video_id: Option<String>,
    /// The online answer is remembered under this key (None: not remembered).
    pub key: Option<String>,
}

/// An online answer as it came: read when shown, so a better reader also helps saved ones.
#[derive(Clone, Serialize, Deserialize)]
struct Answer {
    synced: String,
    plain: String,
    instrumental: bool,
    /// The same recording (its length matches), so the times can be used.
    timed: bool,
    /// The times multiplied by this fit the song (a sped-up version: under 1).
    #[serde(default = "one")]
    scale: f64,
    /// Where from, when not LRCLIB: "YouTube Music · Musixmatch".
    #[serde(default)]
    from: String,
    /// What Shazam heard the song as, when it was found that way ("Title — Band").
    #[serde(default)]
    heard: Option<String>,
}

impl Default for Answer {
    fn default() -> Self {
        Answer { synced: String::new(), plain: String::new(), instrumental: false, timed: false, scale: 1.0, from: String::new(), heard: None }
    }
}

impl Answer {
    fn lyrics(&self) -> Lyrics {
        let use_synced = (self.timed && !self.synced.is_empty()) || self.plain.is_empty();
        let mut l = parse(if use_synced { &self.synced } else { &self.plain });
        if !self.timed {
            l.lines.clear();
        }
        for line in &mut l.lines {
            line.0 *= self.scale;
        }
        l.instrumental = self.instrumental;
        l.source = format!("Lyrics from {}", if self.from.is_empty() { "LRCLIB" } else { &self.from });
        if let Some(h) = &self.heard {
            l.source.push_str(&format!(" · recognised by its sound as {h}"));
        }
        l
    }
}

fn one() -> f64 {
    1.0
}

#[derive(Serialize, Deserialize)]
struct Saved {
    found: Option<Answer>,
    at: i64,
    #[serde(default)]
    version: u32,
}

/// The song's lyrics, or None when there are none to be found. `fresh` asks LRCLIB again even
/// if its answer is remembered.
pub fn find(core: &Core, q: &Query, fresh: bool) -> Result<Option<Lyrics>> {
    if let Some(found) = q.path.as_deref().and_then(from_files) {
        return Ok(Some(found));
    }
    let kv = q.key.as_ref().map(|k| format!("lyrics:{k}"));
    if let (Some(kv), false) = (&kv, fresh) {
        let saved = db::kv_get(&core.db.lock(), kv).ok().flatten().and_then(|j| serde_json::from_str::<Saved>(&j).ok());
        if let Some(s) = saved.filter(|s| s.found.is_some() || (s.version >= SEARCH_VERSION && util::now() - s.at < MISS_DAYS * 86_400)) {
            return Ok(s.found.map(|a| a.lyrics()));
        }
    }
    let video = q.video_id.clone().or_else(|| q.path.as_deref().and_then(|p| linked_video(core, p)));
    let found = online(q, video.as_deref())?;
    if let Some(kv) = &kv {
        let json = serde_json::to_string(&Saved { found: found.clone(), at: util::now(), version: SEARCH_VERSION })?;
        db::kv_set(&core.db.lock(), kv, &json).ok();
    }
    Ok(found.map(|a| a.lyrics()))
}

/// "Song.lrc" beside "Song.mp3", else the lyrics in the song's tags.
fn from_files(path: &Path) -> Option<Lyrics> {
    let lrc = path.with_extension("lrc");
    if let Ok(bytes) = std::fs::read(&lrc) {
        let mut l = parse(&String::from_utf8_lossy(&bytes));
        if !l.plain.trim().is_empty() {
            l.source = format!("From {}", lrc.file_name().map(|n| n.to_string_lossy()).unwrap_or_default());
            return Some(l);
        }
    }
    let mut l = parse(&tags::read_lyrics(path)?);
    l.source = "From the song's tags".into();
    (!l.plain.trim().is_empty()).then_some(l)
}

/// Reads LRC ("[01:02.34]words", several times on a line, "[offset:+250]") or plain text.
pub fn parse(text: &str) -> Lyrics {
    let mut lines: Vec<(f64, String)> = Vec::new();
    let mut plain: Vec<String> = Vec::new();
    let mut offset = 0.0;
    for raw in text.trim_start_matches('\u{feff}').lines() {
        let mut rest = raw.trim();
        let mut times = Vec::new();
        let mut meta = false;
        while let Some(inner) = rest.strip_prefix('[') {
            let Some(end) = inner.find(']') else { break };
            let tag = &inner[..end];
            if let Some(t) = lrc_time(tag) {
                times.push(t);
            } else if let Some((name, value)) = tag.split_once(':').filter(|(n, _)| is_meta_name(n)) {
                if name.eq_ignore_ascii_case("offset") {
                    offset = value.trim().parse::<f64>().unwrap_or(0.0) / 1000.0;
                }
                meta = true;
            } else {
                // "[Chorus]" and the like are part of the words.
                break;
            }
            rest = &inner[end + 1..];
        }
        if meta && times.is_empty() {
            continue;
        }
        // Some lyrics carry "\n" as two characters inside a line.
        let words = strip_word_times(rest).replace("\\n", "\n");
        if times.is_empty() {
            plain.push(words);
        } else {
            for t in times {
                lines.push((t, words.clone()));
            }
        }
    }
    if !lines.is_empty() {
        // A positive offset brings the words in sooner.
        for l in &mut lines {
            l.0 = (l.0 - offset).max(0.0);
        }
        lines.sort_by(|a, b| a.0.total_cmp(&b.0));
        // One break, not several in a row.
        lines.dedup_by(|b, a| a.1.is_empty() && b.1.is_empty());
        plain = lines.iter().map(|l| l.1.clone()).collect();
    }
    // At most one empty line in a row, none at the ends.
    let mut text = String::new();
    let mut blank = false;
    for l in plain {
        if l.is_empty() {
            blank = !text.is_empty();
            continue;
        }
        if blank {
            text.push('\n');
            blank = false;
        }
        text.push_str(&l);
        text.push('\n');
    }
    Lyrics { lines, plain: text.trim_end().to_string(), ..Default::default() }
}

/// "01:02.34", "1:02", "01:02:34" → seconds.
fn lrc_time(tag: &str) -> Option<f64> {
    let (m, s) = tag.split_once(':')?;
    let m: u32 = m.trim().parse().ok()?;
    let s = s.trim().replacen(':', ".", 1);
    if !s.chars().next()?.is_ascii_digit() {
        return None;
    }
    let s: f64 = s.parse().ok()?;
    Some(m as f64 * 60.0 + s)
}

/// LRC header tags: [ar:…], [ti:…], [al:…], [by:…], [length:…], [offset:…], [#:…].
fn is_meta_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 8 && name.chars().all(|c| c.is_ascii_alphabetic() || c == '#')
}

/// Enhanced LRC times each word ("<01:02.34>word"); only the words are kept.
fn strip_word_times(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find('<') {
        match rest[start..].find('>') {
            Some(end) if lrc_time(&rest[start + 1..start + end]).is_some() => {
                out.push_str(&rest[..start]);
                rest = &rest[start + end + 1..];
            }
            _ => break,
        }
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// One way of naming the song to search by.
struct Name {
    artist: String,
    title: String,
    /// A Nightcore (sped-up) version: found as the original, whose times are squeezed to fit.
    sped_up: bool,
}

impl Name {
    fn new(artist: &str, title: &str) -> Name {
        let nightcore = |s: &str| s.to_lowercase().contains("nightcore");
        let sped_up = nightcore(artist) || nightcore(title) || title.to_lowercase().contains("sped up");
        let artist = if nightcore(artist) { String::new() } else { artist.trim().to_string() };
        Name { artist, title: lookup::clean_display(&strip_nightcore(title)), sped_up }
    }
}

/// "Nightcore - I Want My Tears Back" → "I Want My Tears Back".
fn strip_nightcore(s: &str) -> String {
    let kept: Vec<&str> = s.split_whitespace().filter(|w| !w.trim_matches(|c: char| !c.is_alphanumeric()).eq_ignore_ascii_case("nightcore")).collect();
    kept.join(" ").trim_start_matches(['-', '–', '—', '_', '|', ':', ' ']).to_string()
}

/// The names to try: as Playr shows the song, then as its tags have it (when different).
fn names(q: &Query) -> Vec<Name> {
    let mut out = vec![Name::new(&q.artist, &q.title)];
    if let Some((artist, title)) = &q.tags {
        let tagged = Name::new(artist, title);
        let key = |n: &Name| (lookup::artist_keys(&n.artist).0, lookup::title_key(&n.title).0);
        if key(&tagged) != key(&out[0]) {
            out.push(tagged);
        }
    }
    out.retain(|n| !n.title.is_empty());
    out
}

/// Looks the song up by each of its names: LRCLIB, then NetEase Cloud Music, then YouTube Music
/// (the song's own video when it's known, else a search). When no name finds anything, a song
/// file is listened to (Shazam) and looked up again under the name that's heard. An error only
/// when a service couldn't be asked and nothing was found (so "none" isn't remembered by
/// mistake).
fn online(q: &Query, video_id: Option<&str>) -> Result<Option<Answer>> {
    let mut failed = None;
    let names = names(q);
    // An online song's own video is asked directly; a search would only find it again.
    let search_youtube = q.path.is_some() || video_id.is_none();
    if let Some(found) = by_names(q, &names, video_id, search_youtube, &mut failed) {
        return Ok(Some(found));
    }
    if let Some(path) = &q.path {
        // Shazam not knowing it (or not managing to listen) isn't a failure: the song just has
        // no name to go by.
        if let crate::shazam::Outcome::Heard(h) = crate::shazam::listen(path, q.duration) {
            let heard = [Name::new(&h.artist, &h.title)];
            if let Some(mut found) = by_names(q, &heard, None, true, &mut failed) {
                found.heard = Some(format!("{} — {}", h.title, h.artist));
                return Ok(Some(found));
            }
        }
    }
    match failed {
        Some(e) => Err(e),
        None => Ok(None),
    }
}

fn by_names(q: &Query, names: &[Name], video_id: Option<&str>, search_youtube: bool, failed: &mut Option<anyhow::Error>) -> Option<Answer> {
    let mut ask = |r: Result<Option<Answer>>, who: &str| match r {
        Ok(found) => found,
        Err(e) => {
            if failed.is_none() {
                *failed = Some(e.context(format!("{who} couldn't be reached")));
            }
            None
        }
    };
    for n in names {
        if let Some(found) = ask(lrclib(q, n), "LRCLIB") {
            return Some(found);
        }
    }
    for n in names {
        if let Some(found) = ask(netease(q, n), "NetEase Cloud Music") {
            return Some(found);
        }
    }
    if let Some(id) = video_id {
        if let Some(found) = ask(youtube_lyrics(id), "YouTube Music") {
            return Some(found);
        }
    }
    if search_youtube {
        for n in names {
            if let Some(found) = ask(youtube_music(q, n), "YouTube Music") {
                return Some(found);
            }
        }
    }
    None
}

/// By band and title, by both as one search, then by the title alone (the band isn't always the
/// singer: "GGS", "One Piece", "Nightcore").
fn lrclib(q: &Query, n: &Name) -> Result<Option<Answer>> {
    let both = format!("{} {}", n.artist, n.title);
    let mut tries: Vec<Vec<(&str, &str)>> = Vec::new();
    if !n.artist.is_empty() {
        tries.push(vec![("track_name", &n.title), ("artist_name", &n.artist)]);
        tries.push(vec![("q", both.trim())]);
    }
    tries.push(vec![("track_name", &n.title)]);
    for query in tries {
        if let Some(found) = pick(&search(&query)?, q, n) {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

/// The song's lyrics on YouTube Music, found by a search.
fn youtube_music(q: &Query, n: &Name) -> Result<Option<Answer>> {
    // The original, not someone's Nightcore upload (those have no lyrics).
    let query = if n.sped_up || n.artist.is_empty() { n.title.clone() } else { format!("{} {}", n.artist, n.title) };
    let results = lookup::youtube_music_search(&query)?;
    let best = results
        .iter()
        .enumerate()
        .filter_map(|(i, r)| judge(n, q.duration, &r.artist, &[r.title.as_str()], r.duration).map(|fit| (fit.rank(), i, r)))
        .min_by_key(|(rank, i, _)| (*rank, *i));
    match best {
        Some((_, _, r)) => youtube_lyrics(&r.video_id),
        None => Ok(None),
    }
}

fn youtube_lyrics(video_id: &str) -> Result<Option<Answer>> {
    Ok(youtube::lyrics(video_id)?.map(|(text, by)| Answer {
        plain: text,
        from: if by.is_empty() { "YouTube Music".into() } else { format!("YouTube Music · {by}") },
        ..Answer::default()
    }))
}

fn search(query: &[(&str, &str)]) -> Result<Vec<Value>> {
    let v = crate::net::get_json(LRCLIB, query, Some(USER_AGENT))?;
    Ok(v.as_array().cloned().unwrap_or_default())
}

/// How a found song fits this one.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Fit {
    /// Its times fit once multiplied by this; None: only its words do (another recording).
    scale: Option<f64>,
    /// Found by its title. Else by its band and the very same length: the title written
    /// another way ("被丟失的他" / "被丢失的他").
    by_title: bool,
}

impl Fit {
    /// Lower is better: by title first, then with times.
    fn rank(self) -> (bool, bool) {
        (!self.by_title, self.scale.is_none())
    }
}

/// Is a found song (by `artist`, under any of `titles`) this one? None: no.
fn judge(n: &Name, ours: Option<f64>, artist: &str, titles: &[&str], theirs: Option<f64>) -> Option<Fit> {
    let band = !n.artist.is_empty() && artist_like(&n.artist, artist);
    let lengths = ours.zip(theirs);
    if !titles.iter().any(|t| same_title(&n.title, t)) {
        let exact = lengths.is_some_and(|(a, b)| (a - b).abs() <= 1.5);
        return (band && exact && !n.sped_up).then_some(Fit { scale: Some(1.0), by_title: false });
    }
    let fit = |scale| Some(Fit { scale, by_title: true });
    let Some((a, b)) = lengths else {
        // No lengths to compare: the band has to match (unless there's none to go by).
        return if n.artist.is_empty() || band { fit(None) } else { None };
    };
    if (a - b).abs() <= TIMED_SLACK {
        return fit(Some(1.0));
    }
    if n.sped_up {
        // Nightcore plays the original about a fifth faster, so the original is that much longer.
        return if (1.05..=1.45).contains(&(b / a)) { fit(Some(a / b)) } else { None };
    }
    if band {
        fit(None)
    } else {
        None
    }
}

/// The best LRCLIB answer: found by title, with times, closest in length.
fn pick(results: &[Value], q: &Query, n: &Name) -> Option<Answer> {
    let text = |r: &Value, k: &str| r[k].as_str().unwrap_or("").trim().to_string();
    let diff = |r: &Value| match (q.duration, r["duration"].as_f64()) {
        (Some(a), Some(b)) => (a - b).abs(),
        _ => f64::MAX,
    };
    let (best, fit) = results
        .iter()
        .filter(|r| r["instrumental"].as_bool() == Some(true) || !text(r, "plainLyrics").is_empty() || !text(r, "syncedLyrics").is_empty())
        .filter_map(|r| judge(n, q.duration, &text(r, "artistName"), &[text(r, "trackName").as_str()], r["duration"].as_f64()).map(|f| (r, f)))
        .min_by(|(a, fa), (b, fb)| {
            let rank = |r: &Value, f: &Fit| (f.rank(), text(r, "syncedLyrics").is_empty());
            rank(a, fa).cmp(&rank(b, fb)).then(diff(a).total_cmp(&diff(b)))
        })?;
    Some(Answer {
        synced: text(best, "syncedLyrics"),
        plain: text(best, "plainLyrics"),
        instrumental: best["instrumental"].as_bool() == Some(true),
        timed: fit.scale.is_some(),
        scale: fit.scale.unwrap_or(1.0),
        ..Answer::default()
    })
}

// ---------------------------------------------------------------------------------------------
// NetEase Cloud Music: a big catalogue of anime, game, J-pop and C-pop songs, most with timed
// lyrics. Its web API needs no account or key, but it isn't an official public one, so it may
// change; a failure just moves on to YouTube Music.

const NETEASE: &str = "https://music.163.com/api";
static NETEASE_LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);

fn netease_get(path: &str, query: &[(&str, &str)]) -> Result<Value> {
    lookup::throttle(&NETEASE_LAST, std::time::Duration::from_millis(300));
    let mut req = crate::net::agent().get(format!("{NETEASE}{path}")).header("Referer", "https://music.163.com/");
    for (k, v) in query {
        req = req.query(*k, *v);
    }
    let mut resp = req.call()?;
    if !resp.status().is_success() {
        anyhow::bail!("HTTP {}", resp.status().as_u16());
    }
    let v: Value = resp.body_mut().read_json()?;
    if v["code"].as_i64() != Some(200) {
        anyhow::bail!("it answered code {}", v["code"]);
    }
    Ok(v)
}

/// By band and title, then by the title alone.
fn netease(q: &Query, n: &Name) -> Result<Option<Answer>> {
    let mut tries = Vec::new();
    if !n.artist.is_empty() && !n.sped_up {
        tries.push(format!("{} {}", n.artist, n.title));
    }
    tries.push(n.title.clone());
    for query in tries {
        let found = netease_get("/search/get", &[("s", &query), ("type", "1"), ("limit", "10")])?;
        let songs = found["result"]["songs"].as_array().cloned().unwrap_or_default();
        let mut fits: Vec<(Fit, usize, &Value)> = songs
            .iter()
            .enumerate()
            .filter_map(|(i, s)| {
                let artist = s["artists"].as_array().map(|a| a.iter().filter_map(|x| x["name"].as_str()).collect::<Vec<_>>().join(" & ")).unwrap_or_default();
                // Its names: the song's own, then other names it goes by (often English).
                let mut titles: Vec<&str> = s["name"].as_str().into_iter().collect();
                for list in ["alias", "transNames"] {
                    titles.extend(s[list].as_array().into_iter().flatten().filter_map(Value::as_str));
                }
                let length = s["duration"].as_f64().map(|ms| ms / 1000.0);
                judge(n, q.duration, &artist, &titles, length).map(|fit| (fit, i, s))
            })
            .collect();
        fits.sort_by_key(|(fit, i, _)| (fit.rank(), *i));
        // The best few, until one has words (or says it has none to have).
        for (fit, _, s) in fits.into_iter().take(3) {
            let Some(id) = s["id"].as_i64() else { continue };
            let id = id.to_string();
            let words = netease_get("/song/lyric", &[("id", &id), ("lv", "1"), ("kv", "1"), ("tv", "-1")])?;
            if words["pureMusic"].as_bool() == Some(true) {
                return Ok(Some(Answer { instrumental: true, from: "NetEase Cloud Music".into(), ..Answer::default() }));
            }
            let lrc = without_credits(words["lrc"]["lyric"].as_str().unwrap_or(""));
            if lrc.trim().is_empty() {
                continue;
            }
            let has_times = !parse(&lrc).lines.is_empty();
            return Ok(Some(Answer {
                synced: if has_times { lrc.clone() } else { String::new() },
                plain: if has_times { String::new() } else { lrc },
                timed: has_times && fit.scale.is_some(),
                scale: fit.scale.unwrap_or(1.0),
                from: "NetEase Cloud Music".into(),
                ..Answer::default()
            }));
        }
    }
    Ok(None)
}

/// NetEase starts its lyrics with credits ("作词 : …", "作曲 : …", "Composer : …"): left out.
fn without_credits(lrc: &str) -> String {
    let mut out = Vec::new();
    let mut head = true;
    for line in lrc.lines() {
        // The words after the time tags.
        let mut words = line.trim();
        while let Some(rest) = words.strip_prefix('[').and_then(|r| r.split_once(']')).map(|(_, r)| r) {
            words = rest.trim();
        }
        if head && is_credit(words) {
            continue;
        }
        if !words.is_empty() {
            head = false;
        }
        out.push(line);
    }
    out.join("\n")
}

fn is_credit(words: &str) -> bool {
    let Some((role, who)) = words.split_once([':', '：']) else { return false };
    let role = role.trim();
    let named = ["lyrics", "lyricist", "composer", "arranger", "producer", "music", "vocal", "vocals", "written by"].contains(&role.to_lowercase().as_str());
    let cjk = role.chars().any(|c| ('\u{3040}'..='\u{9fff}').contains(&c));
    !who.trim().is_empty() && !role.is_empty() && role.chars().count() <= 10 && (named || cjk)
}

/// "chomp chomp" / "Chomp Chomp (Live)", "We Can!" / "ウィーキャン! - WE CAN!".
fn same_title(a: &str, b: &str) -> bool {
    let (a, b) = (lookup::title_key(a).0, lookup::title_key(b).0);
    if a.is_empty() || b.is_empty() {
        return false;
    }
    // Very short titles ("1", "Go") have to be the same, not just inside the other.
    if a.chars().count() < 3 || b.chars().count() < 3 {
        return a == b;
    }
    a.contains(&b) || b.contains(&a)
}

/// The same band written differently: "KISHIDAN&HIROSHIKITADANI" / "Kishidan & Kitadani
/// Hiroshi", "退格Backspace" / "Backspace", "The Unguided" / "Unguided".
fn artist_like(a: &str, b: &str) -> bool {
    lookup::same_artist(a, b) || words_within(a, b) || words_within(b, a)
}

/// Every word of `a` is a word of `b`, or (when long enough) part of `b` written without spaces.
fn words_within(a: &str, b: &str) -> bool {
    let (wa, wb) = (lookup::words(a), lookup::words(b));
    let glued = wb.concat();
    !wa.is_empty() && wa.iter().all(|w| wb.contains(w) || (w.chars().count() >= 5 && glued.contains(w.as_str())))
}

/// A song downloaded with Playr: the video it came from.
fn linked_video(core: &Core, path: &Path) -> Option<String> {
    let want = util::path_key(&path.to_string_lossy());
    let conn = core.db.lock();
    let mut stmt = conn.prepare("SELECT substr(key, 8), value FROM kv WHERE key LIKE 'ytlink:%'").ok()?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))).ok()?;
    for (id, p) in rows.flatten() {
        if util::path_key(&p) == want {
            return Some(id);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_lrc() {
        let l = parse("[ar:Alestorm]\n[offset:+500]\n[00:17.03] Chomp chomp!\n[00:25.07][01:10.00]Again\n[00:30.00]\n[00:31.00]\n[00:40.5]<00:40.50>Word <00:41.00>by word");
        assert_eq!(l.lines.len(), 5);
        assert!((l.lines[0].0 - 16.53).abs() < 1e-6);
        assert_eq!(l.lines[0].1, "Chomp chomp!");
        assert_eq!(l.lines[2].1, "");
        assert_eq!(l.lines[3].1, "Word by word");
        assert_eq!(l.lines[4].1, "Again");
        assert_eq!(l.plain, "Chomp chomp!\nAgain\n\nWord by word\nAgain");
    }

    #[test]
    fn splits_written_line_breaks() {
        let l = parse(r"[00:01.00](Herald)\nAnd lo");
        assert_eq!(l.lines[0].1, "(Herald)\nAnd lo");
    }

    #[test]
    fn same_band_written_differently() {
        assert!(artist_like("Kishidan & Kitadani Hiroshi", "KISHIDAN&HIROSHIKITADANI"));
        assert!(artist_like("Backspace", "退格Backspace"));
        assert!(artist_like("The Unguided", "Unguided"));
        assert!(!artist_like("Ace", "Grace"));
        assert!(!artist_like("GGS", "Naoki"));
    }

    #[test]
    fn same_song_by_title_and_length() {
        let n = Name::new("GGS", "let me carve your way");
        // Another band, but the same title and length: the same song, times and all.
        let timed = Some(Fit { scale: Some(1.0), by_title: true });
        assert_eq!(judge(&n, Some(360.4), "Naoki", &["Let Me Carve Your Way"], Some(362.0)), timed);
        // Another band and another length: not this one.
        assert_eq!(judge(&n, Some(360.4), "Someone", &["Let Me Carve Your Way"], Some(200.0)), None);
        // The same band in another recording: the words only.
        let n = Name::new("Kishidan & Kitadani Hiroshi", "We Can!");
        assert_eq!(judge(&n, Some(299.6), "KISHIDAN&HIROSHIKITADANI", &["ウィーキャン! - WE CAN!"], Some(263.0)), Some(Fit { scale: None, by_title: true }));
        // Any of its names will do ("ウィーキャン!" also goes by "WE CAN!").
        assert!(judge(&n, Some(299.6), "KISHIDAN&HIROSHIKITADANI", &["ウィーキャン!", "WE CAN!"], Some(300.0)).is_some());
        // The title written another way (Traditional / Simplified Chinese): the same band and
        // the very same length.
        let n = Name::new("Backspace", "被丟失的他");
        assert_eq!(judge(&n, Some(270.05), "退格Backspace", &["被丢失的他"], Some(270.0)), Some(Fit { scale: Some(1.0), by_title: false }));
        assert_eq!(judge(&n, Some(270.05), "退格Backspace", &["另一首歌"], Some(250.0)), None);
        assert!(!same_title("1", "10 Years"));
    }

    #[test]
    fn nightcore_finds_the_original() {
        let n = Name::new("Nightcore", "I Want My Tears Back");
        assert!(n.sped_up && n.artist.is_empty());
        assert_eq!(n.title, "I Want My Tears Back");
        assert_eq!(Name::new("", "Nightcore - Angel With A Shotgun").title, "Angel With A Shotgun");
        let fit = judge(&n, Some(256.5), "Nightwish", &["I Want My Tears Back"], Some(308.0)).unwrap().scale.unwrap();
        assert!((fit - 256.5 / 308.0).abs() < 1e-9);
    }

    #[test]
    fn leaves_out_credits() {
        let lrc = "[00:00.00] 作词 : 郑冬冬\n[00:01.00] 作曲 : Backspace\n[00:05.11]\n[00:59.24]关于一切离开的想法\n[01:10.00]Love: it's all";
        let l = parse(&without_credits(lrc));
        assert_eq!(l.lines.iter().find(|x| !x.1.is_empty()).map(|x| x.1.as_str()), Some("关于一切离开的想法"));
        assert_eq!(l.lines.last().map(|x| x.1.as_str()), Some("Love: it's all"));
    }

    #[test]
    fn reads_plain_text() {
        let l = parse("[Chorus]\nFirst line\n\n\n\nSecond line\n");
        assert!(l.lines.is_empty());
        assert_eq!(l.plain, "[Chorus]\nFirst line\n\nSecond line");
    }

    /// `cargo test live_youtube_lyrics -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_youtube_lyrics() {
        let by_id = youtube_lyrics("dQw4w9WgXcQ").unwrap().map(|a| a.lyrics());
        println!("dQw4w9WgXcQ: {:?}", by_id.map(|l| (l.source, l.plain.lines().next().map(str::to_string))));
        let songs = [
            ("ALESTORM", "chomp chomp", Some(213.0)),
            ("Kishidan & Kitadani Hiroshi", "We Can!", Some(299.6)),
            ("Backspace", "被丟失的他", Some(270.1)),
            ("Nobodyxyz", "qwertyuiop", None),
        ];
        for (artist, title, dur) in songs {
            let q = Query { path: None, artist: artist.into(), title: title.into(), duration: dur, tags: None, video_id: None, key: None };
            let l = youtube_music(&q, &names(&q)[0]).unwrap().map(|a| a.lyrics());
            println!("{artist} — {title}: {:?}", l.map(|l| (l.source, l.plain.lines().next().map(str::to_string))));
        }
    }

    /// `cargo test live_netease -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_netease() {
        let songs = [
            ("Backspace", "被丟失的他", Some(270.05)),
            ("GGS", "let me carve your way", Some(360.4)),
            ("", "Satori Maiden ~ 3rd eye", Some(276.1)),
            ("Nobodyxyz", "qwertyuiop", None),
        ];
        for (artist, title, dur) in songs {
            let q = Query { path: None, artist: artist.into(), title: title.into(), duration: dur, tags: None, video_id: None, key: None };
            let l = netease(&q, &names(&q)[0]).unwrap().map(|a| a.lyrics());
            println!("{artist} — {title}: {:?}", l.map(|l| (l.source, l.instrumental, l.lines.len(), l.plain.lines().next().map(str::to_string))));
        }
    }

    /// `PLAYR_LYRICS_FILE=<song file> cargo test live_by_sound -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_by_sound() {
        let path = PathBuf::from(std::env::var("PLAYR_LYRICS_FILE").expect("PLAYR_LYRICS_FILE"));
        let duration = Some(crate::tags::read_info(&path).duration).filter(|d| *d > 0.0);
        // A name that finds nothing, so only the sound can.
        let q = Query { path: Some(path), artist: "Zzqx".into(), title: "Qqzzxx".into(), duration, tags: None, video_id: None, key: None };
        let l = online(&q, None).unwrap().map(|a| a.lyrics());
        println!("{:?}", l.map(|l| (l.source, l.lines.len(), l.plain.lines().next().map(str::to_string))));
    }

    /// `cargo test live_lrclib -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_lrclib() {
        let songs = [
            ("ALESTORM", "chomp chomp", Some(213.0)),
            ("Gloryhammer", "The Unicorn Invasion of Dundee", Some(266.0)),
            ("GGS", "let me carve your way", Some(360.4)),
            ("Nightcore", "I Want My Tears Back", Some(256.5)),
            ("Nobodyxyz", "qwertyuiop", None),
        ];
        for (artist, title, dur) in songs {
            let q = Query { path: None, artist: artist.into(), title: title.into(), duration: dur, tags: None, video_id: None, key: None };
            let l = lrclib(&q, &names(&q)[0]).unwrap().map(|a| a.lyrics());
            println!("{artist} — {title}: {:?}", l.map(|l| (l.lines.len(), l.lines.last().map(|x| x.0), l.plain.lines().next().map(str::to_string))));
        }
    }
}
