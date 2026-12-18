//! YouTube Music: search, streaming (through a local byte-range proxy) and downloading.
//!
//! * Search talks to YouTube Music's own web API, which is fast (~0.5 s).
//! * Playback asks yt-dlp for the audio stream URL once, then the `media://` protocol proxies
//!   the audio in small byte ranges (YouTube throttles anything else).
//! * Downloads reuse the resolved stream, so saving a song you're listening to is quick.

use crate::app_state::Core;
use crate::jobs::JobHandle;
use crate::{library, naming, settings, tags, tools, util};
use anyhow::{anyhow, bail, Context, Result};
use parking_lot::{Condvar, Mutex};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

const YTM_SEARCH: &str = "https://music.youtube.com/youtubei/v1/search?prettyPrint=false";
const YTM_BROWSE: &str = "https://music.youtube.com/youtubei/v1/browse?prettyPrint=false";
const YTM_CLIENT_VERSION: &str = "1.20241127.01.00";
const BROWSER_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const PARAMS_SONGS: &str = "EgWKAQIIAWoMEA4QChADEAQQCRAF";
const PARAMS_VIDEOS: &str = "EgWKAQIQAWoMEA4QChADEAQQCRAF";
/// The "Community playlists" chip on YouTube Music's search page.
const PARAMS_PLAYLISTS: &str = "EgeKAQQoAEABahAQBRAJEAoQAxAEEBAQFRAR";
/// Bytes per proxied request. YouTube serves ranged requests at full speed.
const DOWNLOAD_CHUNK: u64 = 4 * 1024 * 1024;

pub fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(30)))
        .http_status_as_error(false)
        .user_agent(BROWSER_UA)
        .build()
        .into()
}

pub fn valid_video_id(id: &str) -> bool {
    id.len() == 11 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

// ---------------------------------------------------------------------------------------------
// Search

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchResult {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub artists: Vec<String>,
    pub album: Option<String>,
    pub duration: Option<f64>,
    pub duration_text: Option<String>,
    /// Small thumbnail for lists.
    pub thumbnail: Option<String>,
    /// Large image suitable as cover art.
    pub thumbnail_large: Option<String>,
    /// "song" or "video"
    pub kind: String,
    /// Extra line for videos, e.g. "1.2M views".
    pub extra: Option<String>,
}

/// A playlist found by a search.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaylistResult {
    pub list_id: String,
    pub title: String,
    /// Who made it.
    pub author: String,
    /// "1.2K views", "17 songs"…
    pub extra: Option<String>,
    pub thumbnail: Option<String>,
}

pub(crate) fn runs_text(v: &Value) -> String {
    v["runs"]
        .as_array()
        .map(|runs| runs.iter().filter_map(|r| r["text"].as_str()).collect::<String>())
        .or_else(|| v["simpleText"].as_str().map(str::to_string))
        .unwrap_or_default()
}

fn parse_duration(s: &str) -> Option<f64> {
    let parts: Vec<&str> = s.trim().split(':').collect();
    if parts.len() < 2 || parts.len() > 3 || parts.iter().any(|p| p.is_empty() || !p.chars().all(|c| c.is_ascii_digit())) {
        return None;
    }
    Some(parts.iter().fold(0.0, |acc, p| acc * 60.0 + p.parse::<f64>().unwrap_or(0.0)))
}

/// Rewrites a googleusercontent image URL to the requested size.
fn sized_thumb(url: &str, size: u32) -> String {
    if url.contains("googleusercontent.com") || url.contains("ggpht.com") {
        if let Some(i) = url.rfind('=') {
            return format!("{}=w{size}-h{size}-l90-rj", &url[..i]);
        }
    }
    url.to_string()
}

fn collect_items<'a>(v: &'a Value, out: &mut Vec<&'a Value>) {
    match v {
        Value::Object(map) => {
            for (k, child) in map {
                if k == "musicResponsiveListItemRenderer" {
                    out.push(child);
                } else {
                    collect_items(child, out);
                }
            }
        }
        Value::Array(arr) => arr.iter().for_each(|c| collect_items(c, out)),
        _ => {}
    }
}

fn parse_item(item: &Value, kind: &str) -> Option<SearchResult> {
    let cols = item["flexColumns"].as_array()?;
    let col = |i: usize| -> &Value { &cols.get(i).unwrap_or(&Value::Null)["musicResponsiveListItemFlexColumnRenderer"]["text"] };
    let video_id = item["playlistItemData"]["videoId"]
        .as_str()
        .or_else(|| col(0)["runs"][0]["navigationEndpoint"]["watchEndpoint"]["videoId"].as_str())
        .or_else(|| {
            item["overlay"]["musicItemThumbnailOverlayRenderer"]["content"]["musicPlayButtonRenderer"]["playNavigationEndpoint"]
                ["watchEndpoint"]["videoId"]
                .as_str()
        })?
        .to_string();
    if !valid_video_id(&video_id) {
        return None;
    }
    let title = runs_text(col(0));
    let mut artists = Vec::new();
    let mut album = None;
    let mut duration_text = None;
    let mut extra = None;
    let mut plain: Vec<String> = Vec::new();
    for run in col(1)["runs"].as_array().into_iter().flatten() {
        let text = run["text"].as_str().unwrap_or("").trim().to_string();
        if text.is_empty() || text == "•" || text == "&" || text == "," {
            continue;
        }
        let page = run["navigationEndpoint"]["browseEndpoint"]["browseEndpointContextSupportedConfigs"]
            ["browseEndpointContextMusicConfig"]["pageType"]
            .as_str()
            .unwrap_or("");
        match page {
            "MUSIC_PAGE_TYPE_ARTIST" | "MUSIC_PAGE_TYPE_USER_CHANNEL" => artists.push(text),
            "MUSIC_PAGE_TYPE_ALBUM" => album = Some(text),
            _ if parse_duration(&text).is_some() => duration_text = Some(text),
            _ => plain.push(text),
        }
    }
    // Playlist rows give the album a column of its own, and the length a fixed column.
    for run in col(2)["runs"].as_array().into_iter().flatten() {
        let page = run["navigationEndpoint"]["browseEndpoint"]["browseEndpointContextSupportedConfigs"]
            ["browseEndpointContextMusicConfig"]["pageType"]
            .as_str();
        if album.is_none() && page == Some("MUSIC_PAGE_TYPE_ALBUM") {
            album = run["text"].as_str().map(|t| t.trim().to_string());
        }
    }
    if duration_text.is_none() {
        let fixed = runs_text(&item["fixedColumns"][0]["musicResponsiveListItemFixedColumnRenderer"]["text"]);
        if parse_duration(&fixed).is_some() {
            duration_text = Some(fixed);
        }
    }
    // Some results carry artists as plain text.
    if artists.is_empty() {
        if let Some(first) = plain.first() {
            if !matches!(first.as_str(), "Song" | "Video") {
                artists.push(first.clone());
            } else if let Some(second) = plain.get(1) {
                artists.push(second.clone());
            }
        }
    }
    if kind == "video" {
        extra = plain.iter().find(|p| p.contains("view")).cloned();
    }
    let thumbs = item["thumbnail"]["musicThumbnailRenderer"]["thumbnail"]["thumbnails"].as_array();
    let best = thumbs.and_then(|t| t.last()).and_then(|t| t["url"].as_str()).map(str::to_string);
    let (thumbnail, thumbnail_large) = match &best {
        Some(u) if u.contains("googleusercontent.com") || u.contains("ggpht.com") => {
            (Some(sized_thumb(u, 120)), Some(sized_thumb(u, 544)))
        }
        Some(u) => (Some(u.clone()), Some(format!("https://i.ytimg.com/vi/{video_id}/hqdefault.jpg"))),
        None => (None, Some(format!("https://i.ytimg.com/vi/{video_id}/hqdefault.jpg"))),
    };
    Some(SearchResult {
        duration: duration_text.as_deref().and_then(parse_duration),
        artist: artists.first().cloned().unwrap_or_default(),
        artists,
        video_id,
        title,
        album,
        duration_text,
        thumbnail,
        thumbnail_large,
        kind: kind.into(),
        extra,
    })
}

pub fn search(query: &str, kind: &str, ytdlp: Option<&Path>) -> Result<Vec<SearchResult>> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(Vec::new());
    }
    match search_ytm(query, kind) {
        Ok(r) if !r.is_empty() => Ok(r),
        first => match ytdlp {
            // Fall back to a plain YouTube search through yt-dlp.
            Some(y) => search_ytdlp(y, query).or_else(|e| first.and_then(|_| Err(e))),
            None => first,
        },
    }
}

pub(crate) fn ytm_context() -> Value {
    json!({ "client": { "clientName": "WEB_REMIX", "clientVersion": YTM_CLIENT_VERSION, "hl": "en", "gl": "US" } })
}

/// Calls YouTube Music's own web API, the way its website does.
fn ytm_post(url: &str, body: &Value, what: &str) -> Result<Value> {
    let mut resp = agent()
        .post(url)
        .header("Origin", "https://music.youtube.com")
        .header("Referer", "https://music.youtube.com/")
        .send_json(body)
        .context("couldn't reach YouTube Music")?;
    if !resp.status().is_success() {
        bail!("YouTube Music {what} failed (HTTP {})", resp.status().as_u16());
    }
    Ok(resp.body_mut().with_config().limit(20 * 1024 * 1024).read_json()?)
}

pub(crate) fn find_key<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(map) => map.get(key).or_else(|| map.values().find_map(|c| find_key(c, key))),
        Value::Array(arr) => arr.iter().find_map(|c| find_key(c, key)),
        _ => None,
    }
}

/// A YouTube Music "browse" call, not signed in.
pub fn ytm_browse(body: &Value) -> Result<Value> {
    ytm_post(YTM_BROWSE, body, "playlist")
}

/// A public or unlisted playlist as YouTube Music lists it: its name and its songs, with
/// artist and album split out (plain video titles mix them up). Empty when YouTube Music
/// won't show it (private, or no such playlist).
pub fn browse_playlist(list_id: &str) -> Result<BrowsedPlaylist> {
    browse_playlist_full(list_id, ytm_browse)
}

/// A playlist as YouTube Music shows it.
pub struct BrowsedPlaylist {
    pub name: String,
    /// The songs, each with its entry in the playlist ("setVideoId", needed to take it out).
    pub songs: Vec<(SearchResult, Option<String>)>,
    /// Shown as yours (only when asked signed in): it can be edited.
    pub editable: bool,
}

pub fn browse_playlist_full(list_id: &str, post: impl Fn(&Value) -> Result<Value>) -> Result<BrowsedPlaylist> {
    let mut body = json!({ "context": ytm_context(), "browseId": format!("VL{list_id}") });
    let mut name = String::new();
    let mut editable = false;
    let mut songs = Vec::new();
    let mut seen = std::collections::HashSet::new();
    // 100 songs a page.
    for page in 0..200 {
        let v = post(&body)?;
        if page == 0 {
            name = ["musicResponsiveHeaderRenderer", "musicDetailHeaderRenderer", "musicEditablePlaylistDetailHeaderRenderer"]
                .iter()
                .find_map(|h| find_key(&v, h))
                .map(|h| runs_text(&h["title"]))
                .unwrap_or_default();
            editable = find_key(&v, "musicEditablePlaylistDetailHeaderRenderer").is_some();
        }
        let mut items = Vec::new();
        collect_items(&v, &mut items);
        for item in items {
            if let Some(r) = parse_item(item, "song") {
                if seen.insert(r.video_id.clone()) {
                    let entry = item["playlistItemData"]["playlistSetVideoId"].as_str().map(str::to_string);
                    songs.push((r, entry));
                }
            }
        }
        match find_key(&v, "continuationCommand").and_then(|c| c["token"].as_str()) {
            Some(token) => body = json!({ "context": ytm_context(), "continuation": token }),
            None => break,
        }
    }
    let mut name = name.trim().to_string();
    if name.is_empty() {
        name = album_name(songs.iter().map(|(r, _)| r));
    }
    Ok(BrowsedPlaylist { name, songs, editable })
}

/// An album's playlist ("OLAK5uy_…") comes without a header: name it after the album its
/// songs share ("Album — Artist" when one artist has them all).
fn album_name<'a>(songs: impl Iterator<Item = &'a SearchResult> + Clone) -> String {
    let n = songs.clone().count();
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for s in songs.clone() {
        if let Some(a) = s.album.as_deref().filter(|a| !a.trim().is_empty()) {
            *counts.entry(a).or_default() += 1;
        }
    }
    let Some((album, c)) = counts.into_iter().max_by_key(|(_, c)| *c) else { return String::new() };
    if c * 2 < n {
        return String::new();
    }
    let mut artists = songs.map(|s| s.artist.as_str()).filter(|a| !a.is_empty());
    match artists.next() {
        Some(first) if artists.all(|a| a == first) => format!("{album} — {first}"),
        _ => album.to_string(),
    }
}

fn search_ytm(query: &str, kind: &str) -> Result<Vec<SearchResult>> {
    let body = json!({
        "context": ytm_context(),
        "query": query,
        "params": if kind == "video" { PARAMS_VIDEOS } else { PARAMS_SONGS },
    });
    let v = ytm_post(YTM_SEARCH, &body, "search")?;
    let mut items = Vec::new();
    collect_items(&v, &mut items);
    let mut out = Vec::new();
    for item in items {
        if let Some(r) = parse_item(item, kind) {
            if !out.iter().any(|o: &SearchResult| o.video_id == r.video_id) {
                out.push(r);
            }
        }
        if out.len() >= 15 {
            break;
        }
    }
    Ok(out)
}

fn parse_playlist(item: &Value) -> Option<PlaylistResult> {
    let cols = item["flexColumns"].as_array()?;
    let col = |i: usize| -> &Value { &cols.get(i).unwrap_or(&Value::Null)["musicResponsiveListItemFlexColumnRenderer"]["text"] };
    let list_id = item["navigationEndpoint"]["browseEndpoint"]["browseId"]
        .as_str()
        .and_then(|b| b.strip_prefix("VL"))
        .or_else(|| {
            item["overlay"]["musicItemThumbnailOverlayRenderer"]["content"]["musicPlayButtonRenderer"]["playNavigationEndpoint"]
                ["watchPlaylistEndpoint"]["playlistId"]
                .as_str()
        })?
        .to_string();
    if list_id.len() < 2 || !list_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return None;
    }
    // "Loup Rouge • 164 views", "YouTube Music • 50 songs"
    let mut author = String::new();
    let mut plain: Vec<String> = Vec::new();
    for run in col(1)["runs"].as_array().into_iter().flatten() {
        let text = run["text"].as_str().unwrap_or("").trim().to_string();
        if text.is_empty() || text == "•" || text == "Playlist" {
            continue;
        }
        let page = run["navigationEndpoint"]["browseEndpoint"]["browseEndpointContextSupportedConfigs"]
            ["browseEndpointContextMusicConfig"]["pageType"]
            .as_str()
            .unwrap_or("");
        match page {
            "MUSIC_PAGE_TYPE_ARTIST" | "MUSIC_PAGE_TYPE_USER_CHANNEL" if author.is_empty() => author = text,
            _ => plain.push(text),
        }
    }
    if author.is_empty() && plain.len() > 1 {
        author = plain.remove(0);
    }
    let thumbs = item["thumbnail"]["musicThumbnailRenderer"]["thumbnail"]["thumbnails"].as_array();
    let thumbnail = thumbs.and_then(|t| t.last()).and_then(|t| t["url"].as_str()).map(|u| sized_thumb(u, 120));
    Some(PlaylistResult {
        list_id,
        title: runs_text(col(0)).trim().to_string(),
        author,
        extra: (!plain.is_empty()).then(|| plain.join(" · ")),
        thumbnail,
    })
}

/// Playlists people made on YouTube, as YouTube Music's search finds them.
pub fn search_playlists(query: &str) -> Result<Vec<PlaylistResult>> {
    let query = query.trim();
    if query.is_empty() {
        return Ok(Vec::new());
    }
    let body = json!({ "context": ytm_context(), "query": query, "params": PARAMS_PLAYLISTS });
    let v = ytm_post(YTM_SEARCH, &body, "search")?;
    let mut items = Vec::new();
    collect_items(&v, &mut items);
    let mut out: Vec<PlaylistResult> = Vec::new();
    for r in items.into_iter().filter_map(parse_playlist) {
        if !out.iter().any(|o| o.list_id == r.list_id) {
            out.push(r);
        }
    }
    Ok(out)
}

fn search_ytdlp(ytdlp: &Path, query: &str) -> Result<Vec<SearchResult>> {
    let out = tools::command(ytdlp)
        .args(["--flat-playlist", "--no-warnings", "-J"])
        .arg(format!("ytsearch15:{query}"))
        .output()?;
    if !out.status.success() {
        bail!("yt-dlp search failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    let v: Value = serde_json::from_slice(&out.stdout)?;
    Ok(v["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let id = e["id"].as_str()?.to_string();
            valid_video_id(&id).then(|| {
                let artist = e["channel"].as_str().or(e["uploader"].as_str()).unwrap_or("").to_string();
                SearchResult {
                    title: e["title"].as_str().unwrap_or("").to_string(),
                    artists: vec![artist.clone()],
                    artist,
                    album: None,
                    duration: e["duration"].as_f64(),
                    duration_text: e["duration_string"].as_str().map(str::to_string),
                    thumbnail: Some(format!("https://i.ytimg.com/vi/{id}/mqdefault.jpg")),
                    thumbnail_large: Some(format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")),
                    kind: "video".into(),
                    extra: None,
                    video_id: id,
                }
            })
        })
        .take(15)
        .collect())
}

// ---------------------------------------------------------------------------------------------
// Running yt-dlp, signed in when YouTube insists

/// yt-dlp, plus the browser whose YouTube sign-in it may borrow when YouTube asks for one.
#[derive(Debug, Clone)]
pub struct YtDlp {
    pub path: PathBuf,
    /// `settings.youtube_sign_in`: a browser key from `sign_in_browsers()`, or a cookies.txt file.
    pub sign_in: Option<String>,
}

impl YtDlp {
    pub fn from_core(core: &Core) -> Result<YtDlp> {
        let path = core.tools.read().require_ytdlp()?.to_path_buf();
        let sign_in = core.settings.read().youtube_sign_in.clone().filter(|s| !s.trim().is_empty());
        Ok(YtDlp { path, sign_in })
    }

    /// A yt-dlp command, using the browser's cookies when `signed_in`. Messages come back as
    /// UTF-8; on Windows yt-dlp would otherwise write them in the ANSI code page ("you�re").
    pub(crate) fn command(&self, signed_in: bool) -> Command {
        let mut cmd = tools::command(&self.path);
        cmd.args(["--encoding", "utf-8"]);
        if let (true, Some(choice)) = (signed_in, &self.sign_in) {
            cmd.args(sign_in_args(choice));
        }
        cmd
    }

    fn sign_in_source(&self) -> String {
        self.sign_in.as_deref().map(sign_in_source).unwrap_or_default()
    }
}

/// "Brave's YouTube sign-in" or "the cookies in cookies.txt", for messages.
pub fn sign_in_source(choice: &str) -> String {
    if BROWSERS.iter().any(|b| b.0 == choice) {
        format!("{}'s YouTube sign-in", sign_in_name(choice))
    } else {
        format!("the cookies in {}", sign_in_name(choice))
    }
}

/// Browsers yt-dlp can read cookies from, as (key, name), with where their profiles live.
const BROWSERS: &[(&str, &str, &[&str], &[&str])] = &[
    // key, name, Windows folders (under %APPDATA% / %LOCALAPPDATA%), Linux folders (under ~)
    ("firefox", "Firefox", &["R:Mozilla/Firefox/Profiles"], &[".mozilla/firefox", "snap/firefox/common/.mozilla/firefox", ".var/app/org.mozilla.firefox/.mozilla/firefox"]),
    ("librewolf", "LibreWolf", &["R:librewolf/Profiles"], &[".librewolf", ".var/app/io.gitlab.librewolf-community/.librewolf"]),
    ("brave", "Brave", &["L:BraveSoftware/Brave-Browser/User Data"], &[".config/BraveSoftware/Brave-Browser"]),
    ("chrome", "Chrome", &["L:Google/Chrome/User Data"], &[".config/google-chrome"]),
    ("chromium", "Chromium", &["L:Chromium/User Data"], &[".config/chromium"]),
    ("edge", "Edge", &["L:Microsoft/Edge/User Data"], &[".config/microsoft-edge"]),
    ("opera", "Opera", &["R:Opera Software/Opera Stable"], &[".config/opera"]),
    ("vivaldi", "Vivaldi", &["L:Vivaldi/User Data"], &[".config/vivaldi"]),
];

fn browser_dir(key: &str) -> Option<PathBuf> {
    let (_, _, win, linux) = BROWSERS.iter().find(|b| b.0 == key)?;
    let env = |v: &str| std::env::var_os(v).map(PathBuf::from);
    let join = |base: PathBuf, rel: &str| rel.split('/').fold(base, |p, c| p.join(c));
    let candidates: Vec<PathBuf> = if cfg!(windows) {
        win.iter()
            .filter_map(|w| {
                let (root, rel) = w.split_once(':')?;
                Some(join(env(if root == "R" { "APPDATA" } else { "LOCALAPPDATA" })?, rel))
            })
            .collect()
    } else {
        env("HOME").map(|h| linux.iter().map(|rel| join(h.clone(), rel)).collect()).unwrap_or_default()
    };
    candidates.into_iter().find(|d| d.is_dir())
}

/// The browsers installed here that Playr can borrow a YouTube sign-in from.
pub fn sign_in_browsers() -> Vec<(String, String)> {
    BROWSERS
        .iter()
        .filter(|b| browser_dir(b.0).is_some())
        .map(|b| (b.0.to_string(), b.1.to_string()))
        .collect()
}

/// What the user sees for a sign-in choice: the browser's name, or the cookies file's name.
pub fn sign_in_name(choice: &str) -> String {
    match BROWSERS.iter().find(|b| b.0 == choice) {
        Some(b) => b.1.to_string(),
        None => Path::new(choice).file_name().map_or(choice.to_string(), |n| n.to_string_lossy().to_string()),
    }
}

fn sign_in_args(choice: &str) -> Vec<OsString> {
    if BROWSERS.iter().all(|b| b.0 != choice) {
        // A cookies.txt exported from the browser.
        return vec!["--cookies".into(), choice.into()];
    }
    // Firefox-like browsers get their profile folder (yt-dlp only knows Firefox's own spot).
    let spec = match (choice, browser_dir(choice)) {
        ("firefox" | "librewolf", Some(dir)) => format!("firefox:{}", dir.display()),
        _ => choice.to_string(),
    };
    vec!["--cookies-from-browser".into(), spec.into()]
}

/// Why a yt-dlp run failed.
enum Failure {
    /// "Sign in to confirm you're not a bot": YouTube distrusts this network for a while.
    BotCheck,
    /// YouTube limits requests from this network (for up to an hour, yt-dlp says).
    RateLimited(String),
    /// The browser's cookies couldn't be read.
    Cookies(String),
    Other(String),
}

impl Failure {
    fn from_stderr(stderr: &[u8], signed_in: bool) -> Failure {
        let err = String::from_utf8_lossy(stderr);
        let line = err.lines().rfind(|l| l.contains("ERROR")).unwrap_or(err.trim());
        let line = line.trim().trim_start_matches("ERROR:").trim().to_string();
        let lower = line.to_lowercase();
        if lower.contains("not a bot") {
            Failure::BotCheck
        } else if lower.contains("rate-limited") {
            Failure::RateLimited(line)
        } else if signed_in && ["cookie", "dpapi", "decrypt", "keyring", "browser"].iter().any(|w| lower.contains(w)) {
            Failure::Cookies(line)
        } else {
            Failure::Other(line)
        }
    }

    fn into_error(self, dl: &YtDlp, signed_in: bool) -> anyhow::Error {
        let browser = dl.sign_in.as_deref().map(sign_in_name).unwrap_or_default();
        let source = dl.sign_in_source();
        match self {
            Failure::BotCheck if signed_in => anyhow!(
                "YouTube wants a sign-in to prove Playr isn't a bot, and {source} didn't satisfy it. Check that you're signed in to YouTube there."
            ),
            Failure::BotCheck => anyhow!(
                "YouTube wants a sign-in to prove Playr isn't a bot. Choose a browser under Settings → YouTube → Sign-in, or try again later."
            ),
            Failure::RateLimited(line) | Failure::Other(line) => anyhow!("yt-dlp: {line}"),
            Failure::Cookies(line) => {
                let lower = line.to_lowercase();
                if lower.contains("could not copy") {
                    anyhow!("{browser} keeps its cookies locked while it's open. Close it, or choose a Firefox-based browser for the YouTube sign-in.")
                } else if lower.contains("dpapi") || lower.contains("decrypt") {
                    anyhow!("{browser} encrypts its cookies so other programs can't read them. Choose another browser for the YouTube sign-in, or a cookies.txt file.")
                } else {
                    anyhow!("couldn't use {source}: {line}")
                }
            }
        }
    }
}

/// Messages that mean YouTube wants a sign-in before it plays anything more.
pub fn is_bot_check(message: &str) -> bool {
    message.contains("isn't a bot")
}

/// Checks the sign-in the way playback would use it, on one well-known video. Returns
/// YouTube's warning about the cookies, if it gave one.
pub fn test_sign_in(ytdlp: &Path, choice: &str) -> Result<Option<String>> {
    let dl = YtDlp { path: ytdlp.to_path_buf(), sign_in: Some(choice.to_string()) };
    let out = dl
        .command(true)
        .args(["-j", "--no-playlist", "-f", PLAYBACK_AUDIO, "https://music.youtube.com/watch?v=dQw4w9WgXcQ"])
        .output()
        .context("couldn't run yt-dlp")?;
    if !out.status.success() {
        return Err(Failure::from_stderr(&out.stderr, true).into_error(&dl, true));
    }
    let err = String::from_utf8_lossy(&out.stderr);
    // e.g. "WARNING: [youtube] The provided YouTube account cookies are no longer valid."
    Ok(err
        .lines()
        .find(|l| l.starts_with("WARNING") && l.to_lowercase().contains("cookies"))
        .map(|w| w.trim_start_matches("WARNING:").trim().to_string()))
}

/// A playlist's entries from yt-dlp (`--flat-playlist -J`). Private playlists and the Liked
/// videos only open signed in (they read as missing otherwise), so a failed or empty answer
/// is asked again signed in; `private` asks signed in straight away. As with playback, a rate
/// limit isn't worked around.
pub fn flat_playlist(dl: &YtDlp, url: &str, private: bool) -> Result<Value> {
    let signed = || flat_playlist_once(dl, url, true).map_err(|f| f.into_error(dl, true));
    if private && dl.sign_in.is_some() {
        return signed();
    }
    match flat_playlist_once(dl, url, false) {
        Ok(v) if dl.sign_in.is_none() || v["entries"].as_array().is_some_and(|e| !e.is_empty()) => Ok(v),
        Err(f) if dl.sign_in.is_none() || matches!(f, Failure::RateLimited(_)) => Err(f.into_error(dl, false)),
        _ => signed(),
    }
}

fn flat_playlist_once(dl: &YtDlp, url: &str, signed_in: bool) -> Result<Value, Failure> {
    let out = dl
        .command(signed_in)
        .args(["--flat-playlist", "-J", "--no-warnings", url])
        .output()
        .map_err(|e| Failure::Other(format!("couldn't run yt-dlp: {e}")))?;
    if !out.status.success() {
        return Err(Failure::from_stderr(&out.stderr, signed_in));
    }
    serde_json::from_slice(&out.stdout).map_err(|_| Failure::Other("yt-dlp returned unexpected output".into()))
}

// ---------------------------------------------------------------------------------------------
// The sign-in's cookies, for Playr's own requests (see `ytweb`)

#[derive(Debug, Clone, PartialEq)]
pub struct Cookie {
    pub host: String,
    pub name: String,
    pub value: String,
}

/// The YouTube cookies of a sign-in choice. Firefox-based browsers and cookies.txt files are
/// read directly, YouTube's cookies only. The other browsers encrypt theirs, so yt-dlp reads
/// them: it writes the whole store to a file in `scratch`, which is read and deleted at once.
pub fn sign_in_cookies(choice: &str, ytdlp: Option<&Path>, scratch: &Path) -> Result<Vec<Cookie>> {
    let name = sign_in_name(choice);
    let mut all = if BROWSERS.iter().all(|b| b.0 != choice) {
        parse_cookies_txt(&std::fs::read_to_string(choice).with_context(|| format!("couldn't read {name}"))?)
    } else if matches!(choice, "firefox" | "librewolf") {
        let db = browser_dir(choice).and_then(|d| newest_cookie_db(&d)).with_context(|| format!("couldn't find {name}'s cookies"))?;
        firefox_cookies(&db).with_context(|| format!("couldn't read {name}'s cookies"))?
    } else {
        let path = ytdlp.with_context(|| format!("reading {name}'s cookies needs yt-dlp (see Settings → Tools)"))?;
        ytdlp_cookies(&YtDlp { path: path.to_path_buf(), sign_in: Some(choice.to_string()) }, scratch)?
    };
    all.retain(|c| matches!(c.host.trim_start_matches('.'), "youtube.com" | "music.youtube.com"));
    Ok(all)
}

/// The cookies.sqlite of the profile used last.
fn newest_cookie_db(root: &Path) -> Option<PathBuf> {
    let modified = |p: &Path| p.metadata().and_then(|m| m.modified()).ok();
    let profiles = std::fs::read_dir(root).ok()?.flatten().map(|e| e.path().join("cookies.sqlite"));
    std::iter::once(root.join("cookies.sqlite")).chain(profiles).filter_map(|p| Some((modified(&p)?, p))).max_by_key(|(t, _)| *t).map(|(_, p)| p)
}

fn firefox_cookies(db: &Path) -> Result<Vec<Cookie>> {
    use rusqlite::{Connection, OpenFlags};
    let p = db.to_string_lossy().replace('\\', "/").replace('%', "%25").replace(' ', "%20").replace('#', "%23").replace('?', "%3f");
    let uri = if p.starts_with('/') { format!("file://{p}") } else { format!("file:///{p}") };
    let read = |uri: &str| -> rusqlite::Result<Vec<Cookie>> {
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(uri, flags)?;
        conn.busy_timeout(Duration::ZERO)?;
        // Cookies outside containers first.
        let mut stmt = conn.prepare(
            "SELECT host, name, value FROM moz_cookies WHERE host LIKE '%youtube.com' \
             ORDER BY INSTR(originAttributes, 'userContextId=') > 0",
        )?;
        let rows = stmt.query_map([], |r| Ok(Cookie { host: r.get(0)?, name: r.get(1)?, value: r.get(2)? }))?;
        let mut out: Vec<Cookie> = Vec::new();
        for c in rows {
            let c = c?;
            if !out.iter().any(|o| o.host == c.host && o.name == c.name) {
                out.push(c);
            }
        }
        Ok(out)
    };
    // Read normally to see the latest changes too; while the browser keeps the database
    // locked, read the file as it is.
    Ok(read(&uri).or_else(|_| read(&format!("{uri}?immutable=1")))?)
}

/// A Netscape cookies file, as browser extensions and yt-dlp write them.
fn parse_cookies_txt(text: &str) -> Vec<Cookie> {
    text.lines()
        .filter_map(|line| {
            let line = line.strip_prefix("#HttpOnly_").unwrap_or(line).trim_end_matches('\r');
            if line.starts_with('#') {
                return None;
            }
            let f: Vec<&str> = line.split('\t').collect();
            (f.len() >= 7).then(|| Cookie { host: f[0].to_string(), name: f[5].to_string(), value: f[6].to_string() })
        })
        .collect()
}

fn ytdlp_cookies(dl: &YtDlp, scratch: &Path) -> Result<Vec<Cookie>> {
    let file = scratch.join(format!("cookies-{}-{}.txt", std::process::id(), util::now()));
    // Without a URL yt-dlp only reads the browser, writes the cookies out and stops.
    let out = dl.command(true).arg("--cookies").arg(&file).output();
    let text = std::fs::read_to_string(&file);
    let _ = std::fs::remove_file(&file);
    let out = out.context("couldn't run yt-dlp")?;
    match text {
        Ok(t) if !t.trim().is_empty() => Ok(parse_cookies_txt(&t)),
        _ if String::from_utf8_lossy(&out.stderr).contains("ERROR") => Err(Failure::from_stderr(&out.stderr, true).into_error(dl, true)),
        _ => bail!("couldn't read {}'s cookies", dl.sign_in.as_deref().map(sign_in_name).unwrap_or_default()),
    }
}

// ---------------------------------------------------------------------------------------------
// Resolving streams with yt-dlp

#[derive(Debug, Clone)]
pub struct Resolved {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub ext: String,
    pub filesize: Option<u64>,
    pub duration: Option<f64>,
    /// Unix time before which YouTube refuses the URL.
    pub available_at: Option<i64>,
    pub expires_at: Option<i64>,
    pub direct: bool,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub thumbnail: Option<String>,
    /// Resolved with the browser's sign-in, so fetching it with yt-dlp needs that too.
    pub signed_in: bool,
}

#[derive(Default)]
struct Slot {
    result: Mutex<Option<std::result::Result<Arc<Resolved>, String>>>,
    cv: Condvar,
}

#[derive(Default)]
pub struct YtState {
    cache: Mutex<HashMap<String, (Arc<Resolved>, Instant)>>,
    inflight: Mutex<HashMap<String, Arc<Slot>>>,
    /// When YouTube last turned away a request from this network (bot check, rate limit).
    turned_away: Mutex<Option<Instant>>,
}

/// How long YouTube's distrust is assumed to last after it turned a request away.
const TURNED_AWAY_FOR: Duration = Duration::from_secs(30 * 60);

impl YtState {
    /// Returns a usable stream for `id`, resolving it (once, even if asked concurrently).
    pub fn get(&self, dl: &YtDlp, id: &str) -> Result<Arc<Resolved>> {
        self.get_with(dl, id, BEST_AUDIO, id)
    }

    /// Like `get`, but prefers AAC (M4A), which the built-in decoder plays without ffmpeg.
    pub fn get_for_playback(&self, dl: &YtDlp, id: &str) -> Result<Arc<Resolved>> {
        self.get_with(dl, id, PLAYBACK_AUDIO, &format!("play:{id}"))
    }

    /// True for a while after YouTube turned Playr away. Requests then go signed in straight
    /// away, and nothing is fetched ahead of time, so the network doesn't look busier still.
    pub fn turned_away(&self) -> bool {
        self.turned_away.lock().is_some_and(|t| t.elapsed() < TURNED_AWAY_FOR)
    }

    fn get_with(&self, dl: &YtDlp, id: &str, format: &str, key: &str) -> Result<Arc<Resolved>> {
        let id_key = key;
        if let Some((r, at)) = self.cache.lock().get(id_key) {
            let expired = r.expires_at.map_or(at.elapsed() > Duration::from_secs(4 * 3600), |e| util::now() > e - 600);
            if !expired {
                return Ok(r.clone());
            }
        }
        let (slot, owner) = {
            let mut inflight = self.inflight.lock();
            match inflight.get(id_key) {
                Some(s) => (s.clone(), false),
                None => {
                    let s = Arc::new(Slot::default());
                    inflight.insert(id_key.to_string(), s.clone());
                    (s, true)
                }
            }
        };
        if owner {
            let result = self.resolve(dl, id, format).map(Arc::new).map_err(|e| format!("{e:#}"));
            if let Ok(r) = &result {
                self.cache.lock().insert(id_key.to_string(), (r.clone(), Instant::now()));
            }
            *slot.result.lock() = Some(result.clone());
            slot.cv.notify_all();
            self.inflight.lock().remove(id_key);
            return result.map_err(|e| anyhow!(e));
        }
        let mut guard = slot.result.lock();
        while guard.is_none() {
            slot.cv.wait(&mut guard);
        }
        guard.clone().unwrap().map_err(|e| anyhow!(e))
    }
}

const BEST_AUDIO: &str = "bestaudio[protocol=https]/bestaudio[protocol=http]/bestaudio/best";
const PLAYBACK_AUDIO: &str =
    "bestaudio[ext=m4a][protocol=https]/bestaudio[protocol=https]/bestaudio[protocol=http]/bestaudio/best";

impl YtState {
    fn resolve(&self, dl: &YtDlp, id: &str, format: &str) -> Result<Resolved> {
        if !valid_video_id(id) {
            bail!("invalid video id");
        }
        match self.resolve_signing_in(dl, id, format) {
            // YouTube changes often break older yt-dlp versions, and a newer one may know a
            // way past the bot check, so update (now and then) and try once more.
            Err(_) if tools::update_ytdlp_now_and_then(&dl.path) => self.resolve_signing_in(dl, id, format),
            other => other,
        }
    }

    /// Asks without signing in first, and signed in when YouTube insists on a sign-in
    /// (straight away while it's still distrustful). Asks plainly when the browser can't be
    /// read. A rate limit isn't worked around: that would only put the account at risk too.
    fn resolve_signing_in(&self, dl: &YtDlp, id: &str, format: &str) -> Result<Resolved> {
        let mut unreadable = None;
        if dl.sign_in.is_some() && self.turned_away() {
            match resolve_once(dl, id, format, true) {
                Err(f @ Failure::Cookies(_)) => unreadable = Some(f),
                other => return other.map_err(|f| f.into_error(dl, true)),
            }
        }
        match resolve_once(dl, id, format, false) {
            Err(f @ (Failure::BotCheck | Failure::RateLimited(_))) => {
                *self.turned_away.lock() = Some(Instant::now());
                if let Some(u) = unreadable {
                    return Err(u.into_error(dl, true));
                }
                if dl.sign_in.is_none() || matches!(f, Failure::RateLimited(_)) {
                    return Err(f.into_error(dl, false));
                }
                resolve_once(dl, id, format, true).map_err(|f| f.into_error(dl, true))
            }
            other => other.map_err(|f| f.into_error(dl, false)),
        }
    }
}

fn resolve_once(dl: &YtDlp, id: &str, format: &str, signed_in: bool) -> Result<Resolved, Failure> {
    let out = dl
        .command(signed_in)
        .args(["-j", "--no-playlist", "--no-warnings", "-f", format])
        .arg(format!("https://music.youtube.com/watch?v={id}"))
        .output()
        .map_err(|e| Failure::Other(format!("couldn't run yt-dlp: {e}")))?;
    if !out.status.success() {
        return Err(Failure::from_stderr(&out.stderr, signed_in));
    }
    parse_resolved(&out.stdout, signed_in).map_err(|e| Failure::Other(format!("{e:#}")))
}

fn parse_resolved(stdout: &[u8], signed_in: bool) -> Result<Resolved> {
    let v: Value = serde_json::from_slice(stdout).context("yt-dlp returned unexpected output")?;
    let url = v["url"].as_str().context("yt-dlp gave no stream URL")?.to_string();
    let protocol = v["protocol"].as_str().unwrap_or("https");
    let headers = v["http_headers"]
        .as_object()
        .map(|m| m.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect())
        .unwrap_or_default();
    let expires_at = url
        .split(['?', '&'])
        .find_map(|p| p.strip_prefix("expire="))
        .and_then(|e| e.parse::<i64>().ok());
    let artist = v["artists"]
        .as_array()
        .and_then(|a| a.first())
        .and_then(|a| a.as_str())
        .or(v["artist"].as_str().map(|a| a.split(',').next().unwrap_or(a)))
        .or(v["channel"].as_str())
        .or(v["uploader"].as_str())
        .unwrap_or("")
        .trim()
        .trim_end_matches(" - Topic")
        .to_string();
    Ok(Resolved {
        direct: protocol == "https" || protocol == "http",
        url,
        headers,
        ext: v["ext"].as_str().unwrap_or("webm").to_string(),
        filesize: v["filesize"].as_u64().or(v["filesize_approx"].as_u64()),
        duration: v["duration"].as_f64(),
        available_at: v["available_at"].as_i64(),
        expires_at,
        title: v["track"].as_str().or(v["title"].as_str()).unwrap_or("").to_string(),
        artist,
        album: v["album"].as_str().map(str::to_string),
        thumbnail: v["thumbnail"].as_str().map(str::to_string),
        signed_in,
    })
}

fn wait_until_available(r: &Resolved) {
    if let Some(at) = r.available_at {
        let wait = at - util::now();
        if wait > 0 {
            std::thread::sleep(Duration::from_secs(wait.min(20) as u64));
        }
    }
}

/// Fetches bytes [start, end] of the stream. Returns (data, total size).
fn fetch_range(r: &Resolved, start: u64, end: u64) -> Result<(Vec<u8>, Option<u64>), u16> {
    let mut req = agent().get(&r.url);
    for (k, v) in &r.headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let mut resp = req.header("Range", format!("bytes={start}-{end}")).call().map_err(|_| 502u16)?;
    let status = resp.status().as_u16();
    if status != 200 && status != 206 {
        return Err(status);
    }
    let total = resp
        .headers()
        .get("content-range")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit('/').next())
        .and_then(|t| t.parse::<u64>().ok());
    let data = resp
        .body_mut()
        .with_config()
        .limit(DOWNLOAD_CHUNK + 1024)
        .read_to_vec()
        .map_err(|_| 502u16)?;
    Ok((data, total))
}

// ---------------------------------------------------------------------------------------------
// Playback

/// Where to play an online song from: a direct stream, or (rarely, when YouTube offers no
/// plain HTTPS format) a copy downloaded into the cache first.
pub enum PlaySource {
    Stream(Arc<Resolved>),
    File(PathBuf),
}

/// Resolves an online song for playback, waiting until YouTube makes the stream available.
pub fn play_source(core: &Core, id: &str) -> Result<PlaySource> {
    let dl = YtDlp::from_core(core)?;
    let r = core.yt.get_for_playback(&dl, id)?;
    if !r.direct {
        return Ok(PlaySource::File(ensure_cached(core, &dl, &r, id)?));
    }
    wait_until_available(&r);
    Ok(PlaySource::Stream(r))
}

fn ensure_cached(core: &Core, dl: &YtDlp, r: &Resolved, id: &str) -> Result<PathBuf> {
    let dir = core.cache_dir.join("yt");
    std::fs::create_dir_all(&dir)?;
    if let Some(existing) = std::fs::read_dir(&dir)?.flatten().map(|e| e.path()).find(|p| {
        p.file_stem().and_then(|s| s.to_str()) == Some(id) && !util::is_temp_name(&p.to_string_lossy())
    }) {
        return Ok(existing);
    }
    let out = dl
        .command(r.signed_in)
        .args(["--no-playlist", "--no-warnings", "--no-progress", "-f", "bestaudio/best", "-o"])
        .arg(dir.join("%(id)s.%(ext)s"))
        .arg(format!("https://music.youtube.com/watch?v={id}"))
        .output()?;
    if !out.status.success() {
        return Err(Failure::from_stderr(&out.stderr, r.signed_in).into_error(dl, r.signed_in));
    }
    std::fs::read_dir(&dir)?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.file_stem().and_then(|s| s.to_str()) == Some(id))
        .context("downloaded file not found")
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Prepared {
    pub video_id: String,
    pub duration: Option<f64>,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub ready_in: f64,
}

pub fn prepare(core: &Core, id: &str) -> Result<Prepared> {
    if !valid_video_id(id) {
        bail!("invalid video id");
    }
    let dl = YtDlp::from_core(core)?;
    if dl.sign_in.is_none() && core.yt.turned_away() {
        bail!("not fetching ahead while YouTube is wary of this network");
    }
    let r = core.yt.get_for_playback(&dl, id)?;
    Ok(Prepared {
        video_id: id.into(),
        duration: r.duration,
        title: r.title.clone(),
        artist: r.artist.clone(),
        album: r.album.clone(),
        ready_in: r.available_at.map(|a| (a - util::now()).max(0) as f64).unwrap_or(0.0),
    })
}

// ---------------------------------------------------------------------------------------------
// Downloading

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadRequest {
    pub video_id: String,
    /// File name without extension.
    pub file_name: String,
    pub folder: String,
    /// "mp3" | "original"
    pub format: String,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub cover_url: Option<String>,
    pub embed_cover: bool,
}

pub fn download(core: &Arc<Core>, req: DownloadRequest, job: &JobHandle) -> Result<PathBuf> {
    if !valid_video_id(&req.video_id) {
        bail!("invalid video id");
    }
    let folder = PathBuf::from(&req.folder);
    if !folder.is_dir() {
        std::fs::create_dir_all(&folder).with_context(|| format!("can't create folder {}", folder.display()))?;
    }
    let dl = YtDlp::from_core(core)?;
    let ffmpeg = core.tools.read().ffmpeg.clone();
    let quality = settings::mp3_quality_args(&core.settings.read().mp3_quality);
    let tmp_dir = core.cache_dir.join("downloads");
    std::fs::create_dir_all(&tmp_dir)?;

    core.jobs.progress(job, 0.02, "Finding the audio stream…");
    let r = core.yt.get(&dl, &req.video_id)?;
    let source = tmp_dir.join(format!("{}.{}", req.video_id, r.ext));
    if r.direct {
        if let Some(at) = r.available_at {
            let wait = at - util::now();
            if wait > 0 {
                core.jobs.progress(job, 0.04, format!("Waiting for YouTube ({wait}s)…"));
            }
        }
        wait_until_available(&r);
        if let Err(e) = download_direct(core, &r, &source, job) {
            if job.cancelled() {
                bail!("cancelled");
            }
            eprintln!("direct download failed ({e:#}), falling back to yt-dlp");
            download_with_ytdlp(core, &dl, &r, &req.video_id, &source, job)?;
        }
    } else {
        download_with_ytdlp(core, &dl, &r, &req.video_id, &source, job)?;
    }
    if job.cancelled() {
        let _ = std::fs::remove_file(&source);
        bail!("cancelled");
    }

    // Convert (or keep) the audio.
    let stem = util::sanitize_file_name(&req.file_name);
    let (target_ext, convert) = match req.format.as_str() {
        "original" => match r.ext.as_str() {
            "m4a" | "mp4" => ("m4a", false),
            _ => ("opus", true),
        },
        _ => ("mp3", true),
    };
    let target = util::unique_path(&folder, &stem, target_ext);
    let part = folder.join(format!("{stem}.playr-tmp.{target_ext}"));
    if convert {
        let ffmpeg = ffmpeg.as_deref().context("ffmpeg is needed to save as MP3 but wasn't found")?;
        core.jobs.progress(job, 0.75, if target_ext == "mp3" { "Converting to MP3…" } else { "Saving…" });
        let _permit = core.heavy.acquire();
        let mut cmd = tools::command(ffmpeg);
        cmd.args(["-hide_banner", "-v", "error", "-nostdin", "-y", "-i"]).arg(&source).args(["-map", "0:a:0", "-vn"]);
        if target_ext == "mp3" {
            cmd.args(["-c:a", "libmp3lame"]).args(&quality).args(["-id3v2_version", "3", "-f", "mp3"]);
        } else {
            cmd.args(["-c:a", "copy", "-f", "opus"]);
        }
        let out = cmd.arg(&part).output()?;
        if !out.status.success() {
            let _ = std::fs::remove_file(&part);
            bail!("ffmpeg failed: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
    } else {
        std::fs::copy(&source, &part)?;
    }
    let _ = std::fs::remove_file(&source);

    core.jobs.progress(job, 0.92, "Writing tags…");
    let cover = if req.embed_cover {
        req.cover_url
            .as_deref()
            .or(r.thumbnail.as_deref())
            .and_then(|u| fetch_image(u).ok())
            .and_then(|bytes| tags::to_cover_jpeg(&bytes, 800, true).ok())
    } else {
        None
    };
    let edit = tags::TagEdit {
        title: Some(req.title.clone()).filter(|t| !t.trim().is_empty()),
        artist: Some(req.artist.clone()).filter(|t| !t.trim().is_empty()),
        album: req.album.clone().filter(|a| !a.trim().is_empty()),
        comment: Some(format!("https://music.youtube.com/watch?v={}", req.video_id)),
        ..Default::default()
    };
    let cover_edit = cover.map(tags::CoverEdit::Set).unwrap_or(tags::CoverEdit::Keep);
    if let Err(e) = tags::write_tags(&part, &edit, &cover_edit, None) {
        eprintln!("tagging failed: {e:#}");
    }
    std::fs::rename(&part, &target).context("couldn't move the file into place")?;

    // Let the library pick it up now and carry over the online listening history.
    library::rescan_and_publish(core)?;
    {
        let conn = core.db.lock();
        // Remember where this video went, so later listens of it count for the file.
        let _ = crate::db::kv_set(&conn, &format!("ytlink:{}", req.video_id), &util::path_str(&target));
    }
    if let Some(new_id) = library::find_track_id(core, &target) {
        let conn = core.db.lock();
        if let Ok(Some(online_id)) = crate::db::track_id_by_path(&conn, &format!("yt:{}", req.video_id)) {
            let _ = crate::db::merge_track_into(&conn, online_id, new_id);
        }
        drop(conn);
        let _ = library::refresh(core);
    }
    Ok(target)
}

fn download_direct(core: &Core, r: &Resolved, dest: &Path, job: &JobHandle) -> Result<()> {
    let mut file = std::fs::File::create(dest)?;
    let mut pos: u64 = 0;
    let mut total = r.filesize;
    loop {
        if job.cancelled() {
            bail!("cancelled");
        }
        let end = pos + DOWNLOAD_CHUNK - 1;
        let end = total.map_or(end, |t| end.min(t.saturating_sub(1)));
        let requested = end - pos + 1;
        let (data, t) = fetch_range(r, pos, end).map_err(|code| anyhow!("HTTP {code}"))?;
        if data.is_empty() {
            break;
        }
        total = t.or(total);
        file.write_all(&data)?;
        pos += data.len() as u64;
        let frac = total.map_or(0.5, |t| pos as f64 / t.max(1) as f64);
        core.jobs.progress(job, 0.05 + frac * 0.65, format!("Downloading… {}%", (frac * 100.0).min(100.0) as u32));
        let finished = match total {
            Some(t) => pos >= t,
            None => (data.len() as u64) < requested,
        };
        if finished {
            break;
        }
    }
    if pos == 0 {
        bail!("empty download");
    }
    Ok(())
}

fn download_with_ytdlp(core: &Core, dl: &YtDlp, r: &Resolved, id: &str, dest: &Path, job: &JobHandle) -> Result<()> {
    let template = dest.with_extension("%(ext)s");
    let mut child = dl
        .command(r.signed_in)
        .args(["--no-playlist", "--no-warnings", "--newline", "-f", "bestaudio/best", "-o"])
        .arg(&template)
        .arg(format!("https://music.youtube.com/watch?v={id}"))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .context("couldn't start yt-dlp")?;
    if let Some(stdout) = child.stdout.take() {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if job.cancelled() {
                let _ = child.kill();
                bail!("cancelled");
            }
            // "[download]  42.3% of 3.21MiB at ..."
            if let Some(pct) = line
                .strip_prefix("[download]")
                .and_then(|rest| rest.trim().split('%').next())
                .and_then(|p| p.trim().parse::<f64>().ok())
            {
                core.jobs.progress(job, 0.05 + pct / 100.0 * 0.65, format!("Downloading… {}%", pct as u32));
            }
        }
    }
    let mut err = String::new();
    if let Some(mut stderr) = child.stderr.take() {
        let _ = stderr.read_to_string(&mut err);
    }
    let status = child.wait()?;
    if !status.success() {
        return Err(Failure::from_stderr(err.as_bytes(), r.signed_in).into_error(dl, r.signed_in));
    }
    // yt-dlp picks the extension; find what it wrote.
    let dir = dest.parent().context("bad temp path")?;
    let produced = std::fs::read_dir(dir)?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.file_stem().and_then(|s| s.to_str()) == Some(id) && !util::is_temp_name(&p.to_string_lossy()))
        .context("yt-dlp finished but no file was found")?;
    if produced != dest {
        std::fs::rename(&produced, dest)?;
    }
    Ok(())
}

fn fetch_image(url: &str) -> Result<Vec<u8>> {
    let mut resp = agent().get(url).call()?;
    if !resp.status().is_success() {
        bail!("HTTP {}", resp.status().as_u16());
    }
    Ok(resp.body_mut().with_config().limit(10 * 1024 * 1024).read_to_vec()?)
}

/// Default file name for a download, in the user's chosen style.
pub fn default_file_name(core: &Core, artist: &str, title: &str) -> String {
    let style = core.settings.read().name_style.clone();
    util::sanitize_file_name(&naming::format_name(artist, title, &style))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dl(sign_in: Option<&str>) -> YtDlp {
        YtDlp { path: PathBuf::from("yt-dlp"), sign_in: sign_in.map(str::to_string) }
    }

    fn message(stderr: &str, sign_in: Option<&str>, signed_in: bool) -> String {
        Failure::from_stderr(stderr.as_bytes(), signed_in).into_error(&dl(sign_in), signed_in).to_string()
    }

    #[test]
    fn bot_check_asks_for_a_sign_in() {
        let err = "ERROR: [youtube] ZF1piPHUhoI: Sign in to confirm you’re not a bot. Use --cookies-from-browser or --cookies for the authentication.";
        assert!(matches!(Failure::from_stderr(err.as_bytes(), true), Failure::BotCheck));
        let plain = message(err, None, false);
        assert!(is_bot_check(&plain) && plain.contains("Settings → YouTube"), "{plain}");
        let signed = message(err, Some("brave"), true);
        assert!(is_bot_check(&signed) && signed.contains("Brave's YouTube sign-in"), "{signed}");
    }

    #[test]
    fn unreadable_cookies_are_explained() {
        let locked = "ERROR: Could not copy Chrome cookie database. See https://github.com/yt-dlp/yt-dlp/issues/7271 for more info";
        assert!(message(locked, Some("brave"), true).starts_with("Brave keeps its cookies locked"));
        let dpapi = "ERROR: Failed to decrypt with DPAPI. See https://github.com/yt-dlp/yt-dlp/issues/10927 for more info";
        assert!(message(dpapi, Some("chrome"), true).starts_with("Chrome encrypts its cookies"));
        // Without a sign-in, the same words are just passed on.
        assert!(message(dpapi, None, false).starts_with("yt-dlp: Failed to decrypt"));
    }

    #[test]
    fn other_errors_pass_through() {
        let err = "WARNING: something\nERROR: [youtube] abcdefghijk: Video unavailable";
        assert_eq!(message(err, Some("firefox"), true), "yt-dlp: [youtube] abcdefghijk: Video unavailable");
        assert!(!is_bot_check(&message(err, None, false)));
        let limited = "ERROR: [youtube] abcdefghijk: The current session has been rate-limited by YouTube for up to an hour.";
        assert!(matches!(Failure::from_stderr(limited.as_bytes(), false), Failure::RateLimited(_)));
    }

    #[test]
    fn cookies_from_a_firefox_profile() {
        let dir = std::env::temp_dir().join(format!("playr cookies #{}", std::process::id()));
        let profile = dir.join("abc.default");
        std::fs::create_dir_all(&profile).unwrap();
        let db = profile.join("cookies.sqlite");
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE moz_cookies (originAttributes TEXT NOT NULL DEFAULT '', name TEXT, value TEXT, host TEXT);
             INSERT INTO moz_cookies VALUES ('^userContextId=2', 'SAPISID', 'container', '.youtube.com');
             INSERT INTO moz_cookies VALUES ('', 'SAPISID', 'main', '.youtube.com');
             INSERT INTO moz_cookies VALUES ('', 'PREF', 'f6=1', 'music.youtube.com');
             INSERT INTO moz_cookies VALUES ('', 'SID', 'other-site', '.google.com');",
        )
        .unwrap();
        assert_eq!(newest_cookie_db(&dir), Some(db.clone()));
        let names = |cookies: Vec<Cookie>| cookies.into_iter().map(|c| format!("{}={}", c.name, c.value)).collect::<Vec<_>>();
        assert_eq!(names(firefox_cookies(&db).unwrap()), ["SAPISID=main", "PREF=f6=1"]);
        // Still readable while the browser holds the database locked.
        conn.execute_batch("PRAGMA locking_mode = EXCLUSIVE; BEGIN EXCLUSIVE;").unwrap();
        assert_eq!(names(firefox_cookies(&db).unwrap()), ["SAPISID=main", "PREF=f6=1"]);
        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cookies_txt() {
        let text = "# Netscape HTTP Cookie File\n\n.youtube.com\tTRUE\t/\tTRUE\t1800000000\tSAPISID\tabc/def\r\n\
                    #HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t1800000000\t__Secure-3PSID\tsecret\n";
        let c = parse_cookies_txt(text);
        assert_eq!(c.len(), 2);
        assert_eq!((c[0].host.as_str(), c[0].name.as_str(), c[0].value.as_str()), (".youtube.com", "SAPISID", "abc/def"));
        assert_eq!(c[1].name, "__Secure-3PSID");
    }

    #[test]
    fn sign_in_choices() {
        assert_eq!(sign_in_name("librewolf"), "LibreWolf");
        let file = std::env::temp_dir().join("cookies.txt");
        assert_eq!(sign_in_name(&file.to_string_lossy()), "cookies.txt");
        assert_eq!(sign_in_args("brave"), vec![OsString::from("--cookies-from-browser"), OsString::from("brave")]);
        assert_eq!(sign_in_args("/tmp/cookies.txt")[0], OsString::from("--cookies"));
    }

    #[test]
    fn playlist_results() {
        // Trimmed from a real "Community playlists" search.
        let channel = json!({ "browseEndpoint": { "browseId": "UChnPuQulTuKOMoE8z51n6Ng",
            "browseEndpointContextSupportedConfigs": { "browseEndpointContextMusicConfig": { "pageType": "MUSIC_PAGE_TYPE_USER_CHANNEL" } } } });
        let v = json!({ "contents": [{ "musicResponsiveListItemRenderer": {
            "thumbnail": { "musicThumbnailRenderer": { "thumbnail": { "thumbnails": [
                { "url": "https://yt3.googleusercontent.com/abc=s1200", "width": 1200 }] } } },
            "flexColumns": [
                { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Alestorm Discography" }] } } },
                { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [
                    { "text": "AJ", "navigationEndpoint": channel }, { "text": " • " }, { "text": "226K views" }] } } }],
            "navigationEndpoint": { "browseEndpoint": { "browseId": "VLPL1JxBieKp06Kcx31OO7x4F9tC3H_ITal8" } } } },
            { "musicResponsiveListItemRenderer": {
            "flexColumns": [
                { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Pirate Metal" }] } } },
                { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [
                    { "text": "Playlist" }, { "text": " • " }, { "text": "YouTube Music" }, { "text": " • " }, { "text": "50 songs" }] } } }],
            "overlay": { "musicItemThumbnailOverlayRenderer": { "content": { "musicPlayButtonRenderer": { "playNavigationEndpoint": {
                "watchPlaylistEndpoint": { "playlistId": "RDCLAK5uy_kVBfp1Jw1aU" } } } } } } } }] });
        let mut items = Vec::new();
        collect_items(&v, &mut items);
        let found: Vec<PlaylistResult> = items.into_iter().filter_map(parse_playlist).collect();
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].list_id, "PL1JxBieKp06Kcx31OO7x4F9tC3H_ITal8");
        assert_eq!(found[0].title, "Alestorm Discography");
        assert_eq!(found[0].author, "AJ");
        assert_eq!(found[0].extra.as_deref(), Some("226K views"));
        assert_eq!(found[0].thumbnail.as_deref(), Some("https://yt3.googleusercontent.com/abc=w120-h120-l90-rj"));
        assert_eq!(found[1].list_id, "RDCLAK5uy_kVBfp1Jw1aU");
        assert_eq!(found[1].author, "YouTube Music");
        assert_eq!(found[1].extra.as_deref(), Some("50 songs"));
    }
}
