//! Cover art suggestions from the web, and waveforms for the seek bar.

use crate::app_state::Core;
use crate::{tags, tools, youtube};
use anyhow::{bail, Context, Result};
use serde::Serialize;
use serde_json::Value;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverSuggestion {
    /// Full-size image.
    pub url: String,
    /// Small preview.
    pub thumb: String,
    pub label: String,
    pub source: String,
}

fn get_json(url: &str, query: &[(&str, &str)]) -> Result<Value> {
    let mut req = youtube::agent().get(url);
    for (k, v) in query {
        req = req.query(*k, *v);
    }
    let mut resp = req.call()?;
    if !resp.status().is_success() {
        bail!("HTTP {}", resp.status().as_u16());
    }
    Ok(resp.body_mut().with_config().limit(8 * 1024 * 1024).read_json()?)
}

fn deezer_tracks(q: &str) -> Vec<CoverSuggestion> {
    let Ok(v) = get_json("https://api.deezer.com/search", &[("q", q), ("limit", "8")]) else { return vec![] };
    v["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| {
            let album = &t["album"];
            Some(CoverSuggestion {
                url: album["cover_xl"].as_str()?.to_string(),
                thumb: album["cover_medium"].as_str()?.to_string(),
                label: format!("{} — {}", t["artist"]["name"].as_str().unwrap_or(""), album["title"].as_str().unwrap_or("")),
                source: "Deezer".into(),
            })
        })
        .collect()
}

fn deezer_artist(artist: &str) -> Vec<CoverSuggestion> {
    let Ok(v) = get_json("https://api.deezer.com/search/artist", &[("q", artist), ("limit", "1")]) else { return vec![] };
    v["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| {
            Some(CoverSuggestion {
                url: a["picture_xl"].as_str()?.to_string(),
                thumb: a["picture_medium"].as_str()?.to_string(),
                label: format!("{} (artist photo)", a["name"].as_str().unwrap_or("")),
                source: "Deezer".into(),
            })
        })
        .filter(|s| !s.url.contains("/artist//"))
        .collect()
}

fn itunes(q: &str) -> Vec<CoverSuggestion> {
    let Ok(v) = get_json("https://itunes.apple.com/search", &[("term", q), ("entity", "song"), ("limit", "8")]) else { return vec![] };
    v["results"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| {
            let small = t["artworkUrl100"].as_str()?.to_string();
            Some(CoverSuggestion {
                url: small.replace("100x100bb", "1000x1000bb"),
                thumb: small.replace("100x100bb", "300x300bb"),
                label: format!("{} — {}", t["artistName"].as_str().unwrap_or(""), t["collectionName"].as_str().unwrap_or("")),
                source: "Apple Music".into(),
            })
        })
        .collect()
}

fn ytm(q: &str) -> Vec<CoverSuggestion> {
    youtube::search(q, "song", None)
        .unwrap_or_default()
        .into_iter()
        .take(8)
        .filter_map(|r| {
            Some(CoverSuggestion {
                url: r.thumbnail_large.clone()?,
                thumb: r.thumbnail.clone().or(r.thumbnail_large.clone())?,
                label: format!("{} — {}", r.artist, r.album.clone().unwrap_or(r.title.clone())),
                source: "YouTube Music".into(),
            })
        })
        .collect()
}

/// Looks up artwork that fits the song (album covers first, then artist photos).
pub fn suggest(artist: &str, title: &str) -> Vec<CoverSuggestion> {
    let q = format!("{artist} {title}").trim().to_string();
    if q.is_empty() {
        return vec![];
    }
    let (a, b, c, d) = std::thread::scope(|s| {
        let a = s.spawn(|| ytm(&q));
        let b = s.spawn(|| deezer_tracks(&q));
        let c = s.spawn(|| itunes(&q));
        let d = s.spawn(|| if artist.trim().is_empty() { vec![] } else { deezer_artist(artist) });
        (a.join().unwrap_or_default(), b.join().unwrap_or_default(), c.join().unwrap_or_default(), d.join().unwrap_or_default())
    });
    // Interleave sources so the first row shows a bit of each.
    let mut out: Vec<CoverSuggestion> = Vec::new();
    let lists = [a, b, c];
    for i in 0..8 {
        for l in &lists {
            if let Some(s) = l.get(i) {
                if !out.iter().any(|o| o.url == s.url) {
                    out.push(s.clone());
                }
            }
        }
    }
    out.truncate(15);
    out.extend(d);
    out
}

/// Downloads a picture (https only).
pub fn download_image(url: &str) -> Result<Vec<u8>> {
    if !url.starts_with("https://") {
        bail!("only https images can be used");
    }
    let mut resp = youtube::agent().get(url).call()?;
    if !resp.status().is_success() {
        bail!("couldn't download the picture (HTTP {})", resp.status().as_u16());
    }
    Ok(resp.body_mut().with_config().limit(20 * 1024 * 1024).read_to_vec()?)
}

/// Downloads a suggested picture into the cache and returns the local file path.
pub fn fetch_cover(core: &Core, url: &str) -> Result<PathBuf> {
    let bytes = download_image(url)?;
    let jpeg = tags::to_cover_jpeg(&bytes, 1200, false)?;
    let dir = core.cache_dir.join("covers");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{:016x}.jpg", crate::util::hash64(url.as_bytes())));
    std::fs::write(&path, jpeg)?;
    Ok(path)
}

const WAVE_BARS: usize = 1000;

/// Loudness outline of a song (WAVE_BARS values 0..255), cached on disk.
pub fn waveform(core: &Core, id: i64) -> Result<Vec<u8>> {
    let snap = core.snapshot();
    let track = snap.index.get(&id).map(|&i| snap.tracks[i].clone()).context("song not found")?;
    drop(snap);
    let dir = core.cache_dir.join("waves");
    let cached = dir.join(format!("{}_{}.bin", id, track.mtime));
    if let Ok(data) = std::fs::read(&cached) {
        if data.len() == WAVE_BARS {
            return Ok(data);
        }
    }
    let ffmpeg = core.tools.read().require_ffmpeg()?.to_path_buf();
    let _permit = core.heavy.acquire();
    let out = tools::command(&ffmpeg)
        .args(["-hide_banner", "-v", "error", "-nostdin", "-i"])
        .arg(&track.path)
        .args(["-map", "0:a:0", "-ac", "1", "-ar", "4000", "-f", "s16le", "-"])
        .output()?;
    if !out.status.success() || out.stdout.len() < 4 {
        bail!("couldn't read the audio");
    }
    let samples: Vec<i16> = out.stdout.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect();
    let per = (samples.len() / WAVE_BARS).max(1);
    let mut bars: Vec<f32> = (0..WAVE_BARS)
        .map(|i| {
            let chunk = samples.get(i * per..((i + 1) * per).min(samples.len())).unwrap_or(&[]);
            if chunk.is_empty() {
                return 0.0;
            }
            // Root-mean-square follows perceived loudness better than raw peaks.
            let sum: f64 = chunk.iter().map(|&s| (s as f64) * (s as f64)).sum();
            (sum / chunk.len() as f64).sqrt() as f32
        })
        .collect();
    let max = bars.iter().cloned().fold(1.0f32, f32::max);
    for b in &mut bars {
        *b = (*b / max).powf(0.8);
    }
    let data: Vec<u8> = bars.iter().map(|b| (b * 255.0).round() as u8).collect();
    std::fs::create_dir_all(&dir)?;
    let _ = std::fs::write(&cached, &data);
    Ok(data)
}
