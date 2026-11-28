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
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const YTM_SEARCH: &str = "https://music.youtube.com/youtubei/v1/search?prettyPrint=false";
const YTM_CLIENT_VERSION: &str = "1.20241127.01.00";
const BROWSER_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const PARAMS_SONGS: &str = "EgWKAQIIAWoMEA4QChADEAQQCRAF";
const PARAMS_VIDEOS: &str = "EgWKAQIQAWoMEA4QChADEAQQCRAF";
/// Bytes per proxied request. YouTube serves ranged requests at full speed.
const STREAM_CHUNK: u64 = 1024 * 1024;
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

fn runs_text(v: &Value) -> String {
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

fn search_ytm(query: &str, kind: &str) -> Result<Vec<SearchResult>> {
    let body = json!({
        "context": { "client": { "clientName": "WEB_REMIX", "clientVersion": YTM_CLIENT_VERSION, "hl": "en", "gl": "US" } },
        "query": query,
        "params": if kind == "video" { PARAMS_VIDEOS } else { PARAMS_SONGS },
    });
    let mut resp = agent()
        .post(YTM_SEARCH)
        .header("Origin", "https://music.youtube.com")
        .header("Referer", "https://music.youtube.com/")
        .send_json(&body)
        .context("couldn't reach YouTube Music")?;
    if !resp.status().is_success() {
        bail!("YouTube Music search failed (HTTP {})", resp.status().as_u16());
    }
    let v: Value = resp.body_mut().with_config().limit(20 * 1024 * 1024).read_json()?;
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
    /// Real file sizes learned from the first proxied response.
    sizes: Mutex<HashMap<String, u64>>,
}

impl YtState {
    pub fn invalidate(&self, id: &str) {
        self.cache.lock().remove(id);
    }

    /// Returns a usable stream for `id`, resolving it (once, even if asked concurrently).
    pub fn get(&self, ytdlp: &Path, id: &str) -> Result<Arc<Resolved>> {
        if let Some((r, at)) = self.cache.lock().get(id) {
            let expired = r.expires_at.map_or(at.elapsed() > Duration::from_secs(4 * 3600), |e| util::now() > e - 600);
            if !expired {
                return Ok(r.clone());
            }
        }
        let (slot, owner) = {
            let mut inflight = self.inflight.lock();
            match inflight.get(id) {
                Some(s) => (s.clone(), false),
                None => {
                    let s = Arc::new(Slot::default());
                    inflight.insert(id.to_string(), s.clone());
                    (s, true)
                }
            }
        };
        if owner {
            let result = resolve(ytdlp, id).map(Arc::new).map_err(|e| format!("{e:#}"));
            if let Ok(r) = &result {
                self.cache.lock().insert(id.to_string(), (r.clone(), Instant::now()));
            }
            *slot.result.lock() = Some(result.clone());
            slot.cv.notify_all();
            self.inflight.lock().remove(id);
            return result.map_err(|e| anyhow!(e));
        }
        let mut guard = slot.result.lock();
        while guard.is_none() {
            slot.cv.wait(&mut guard);
        }
        guard.clone().unwrap().map_err(|e| anyhow!(e))
    }
}

fn resolve(ytdlp: &Path, id: &str) -> Result<Resolved> {
    if !valid_video_id(id) {
        bail!("invalid video id");
    }
    let out = tools::command(ytdlp)
        .args([
            "-j",
            "--no-playlist",
            "--no-warnings",
            "-f",
            "bestaudio[protocol=https]/bestaudio[protocol=http]/bestaudio/best",
        ])
        .arg(format!("https://music.youtube.com/watch?v={id}"))
        .output()
        .context("couldn't run yt-dlp")?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let line = err.lines().filter(|l| l.contains("ERROR")).last().unwrap_or(err.trim());
        bail!("yt-dlp: {}", line.trim().trim_start_matches("ERROR:").trim());
    }
    let v: Value = serde_json::from_slice(&out.stdout).context("yt-dlp returned unexpected output")?;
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
// Streaming through the media:// protocol

pub struct StreamChunk {
    pub data: Vec<u8>,
    pub start: u64,
    pub total: u64,
    pub mime: &'static str,
}

/// Serves part of an online song for the audio element.
pub fn stream_chunk(core: &Core, id: &str, start: u64, end: Option<u64>) -> Result<StreamChunk> {
    let ytdlp = core.tools.read().require_ytdlp()?.to_path_buf();
    for attempt in 0..2 {
        let r = core.yt.get(&ytdlp, id)?;
        if !r.direct {
            // Rare: no plain HTTPS format. Download the whole thing to the cache and serve that.
            let path = ensure_cached(core, &ytdlp, id)?;
            let data = std::fs::read(&path)?;
            let total = data.len() as u64;
            if total == 0 || start >= total {
                bail!("requested range is outside the file");
            }
            let last = end.unwrap_or(total - 1).min(total - 1).min(start + STREAM_CHUNK - 1).max(start);
            return Ok(StreamChunk {
                data: data[start as usize..=last as usize].to_vec(),
                start,
                total,
                mime: util::mime_for_ext(&util::ext_of(&path)),
            });
        }
        wait_until_available(&r);
        let known_total = core.yt.sizes.lock().get(id).copied().or(r.filesize);
        let mut last = start + STREAM_CHUNK - 1;
        if let Some(e) = end {
            last = last.min(e);
        }
        if let Some(t) = known_total {
            last = last.min(t.saturating_sub(1));
        }
        match fetch_range(&r, start, last) {
            Ok((data, total)) => {
                let total = total.or(known_total).unwrap_or(start + data.len() as u64);
                core.yt.sizes.lock().insert(id.to_string(), total);
                let mime = if r.ext == "m4a" || r.ext == "mp4" { "audio/mp4" } else { "audio/webm" };
                return Ok(StreamChunk { data, start, total, mime });
            }
            Err(403) | Err(410) if attempt == 0 => {
                // URL expired or was refused: resolve again once.
                core.yt.invalidate(id);
                continue;
            }
            Err(code) => bail!("YouTube refused the stream (HTTP {code})"),
        }
    }
    bail!("couldn't stream this song")
}

fn ensure_cached(core: &Core, ytdlp: &Path, id: &str) -> Result<PathBuf> {
    let dir = core.cache_dir.join("yt");
    std::fs::create_dir_all(&dir)?;
    if let Some(existing) = std::fs::read_dir(&dir)?.flatten().map(|e| e.path()).find(|p| {
        p.file_stem().and_then(|s| s.to_str()) == Some(id) && !util::is_temp_name(&p.to_string_lossy())
    }) {
        return Ok(existing);
    }
    let out = tools::command(ytdlp)
        .args(["--no-playlist", "--no-warnings", "--no-progress", "-f", "bestaudio/best", "-o"])
        .arg(dir.join("%(id)s.%(ext)s"))
        .arg(format!("https://music.youtube.com/watch?v={id}"))
        .output()?;
    if !out.status.success() {
        bail!("yt-dlp download failed: {}", String::from_utf8_lossy(&out.stderr).trim());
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
    let ytdlp = core.tools.read().require_ytdlp()?.to_path_buf();
    let r = core.yt.get(&ytdlp, id)?;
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
    let ytdlp = core.tools.read().require_ytdlp()?.to_path_buf();
    let ffmpeg = core.tools.read().ffmpeg.clone();
    let quality = settings::mp3_quality_args(&core.settings.read().mp3_quality);
    let tmp_dir = core.cache_dir.join("downloads");
    std::fs::create_dir_all(&tmp_dir)?;

    core.jobs.progress(job, 0.02, "Finding the audio stream…");
    let r = core.yt.get(&ytdlp, &req.video_id)?;
    let source = tmp_dir.join(format!("{}.{}", req.video_id, r.ext));
    if r.direct {
        if let Some(at) = r.available_at {
            let wait = at - util::now();
            if wait > 0 {
                core.jobs.progress(job, 0.04, format!("Waiting for YouTube ({wait}s)…"));
            }
        }
        wait_until_available(&r);
        if let Err(e) = download_direct(core, &r, &req.video_id, &source, job) {
            if job.cancelled() {
                bail!("cancelled");
            }
            eprintln!("direct download failed ({e:#}), falling back to yt-dlp");
            download_with_ytdlp(core, &ytdlp, &req.video_id, &source, job)?;
        }
    } else {
        download_with_ytdlp(core, &ytdlp, &req.video_id, &source, job)?;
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

fn download_direct(core: &Core, r: &Resolved, id: &str, dest: &Path, job: &JobHandle) -> Result<()> {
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
    core.yt.sizes.lock().insert(id.to_string(), pos);
    Ok(())
}

fn download_with_ytdlp(core: &Core, ytdlp: &Path, id: &str, dest: &Path, job: &JobHandle) -> Result<()> {
    let template = dest.with_extension("%(ext)s");
    let mut child = tools::command(ytdlp)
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
        bail!("yt-dlp failed: {}", err.trim());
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
