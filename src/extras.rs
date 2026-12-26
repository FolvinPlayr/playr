//! Cover art suggestions from the web, and waveforms for the seek bar.

use crate::app_state::Core;
use crate::audio::{self, Sound};
use crate::{net, tags, youtube};
use anyhow::{bail, ensure, Context, Result};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct CoverSuggestion {
    /// Full-size image.
    pub url: String,
    /// Small preview.
    pub thumb: String,
    pub label: String,
    pub source: String,
}

fn deezer_tracks(q: &str) -> Vec<CoverSuggestion> {
    let Ok(v) = net::get_json("https://api.deezer.com/search", &[("q", q), ("limit", "8")], None) else { return vec![] };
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
    let Ok(v) = net::get_json("https://api.deezer.com/search/artist", &[("q", artist), ("limit", "1")], None) else { return vec![] };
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
    let Ok(v) = net::get_json("https://itunes.apple.com/search", &[("term", q), ("entity", "song"), ("limit", "8")], None) else { return vec![] };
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
    net::get_bytes(url, 20 * 1024 * 1024).context("couldn't download the picture")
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
    let _permit = core.heavy.acquire();
    let data = crate::util::guarded(|| outline(Path::new(&track.path)))?;
    std::fs::create_dir_all(&dir)?;
    let _ = std::fs::write(&cached, &data);
    Ok(data)
}

/// The loudness outline of a sound file.
fn outline(path: &Path) -> Result<Vec<u8>> {
    // Loudness at this many spots a second is plenty for WAVE_BARS bars.
    const SPOTS: usize = 100;
    let mut reader = audio::open_file(path).map_err(anyhow::Error::msg)?;
    let mut sound = Sound::default();
    // Mean of the squares of each spot, and of the one being filled.
    let mut spots: Vec<f32> = Vec::new();
    let (mut sum, mut n) = (0.0f32, 0usize);
    while reader.next(&mut sound).unwrap_or(false) {
        let ch = sound.layout.channels().max(1);
        let per = (sound.rate as usize / SPOTS).max(1);
        for f in sound.samples.chunks_exact(ch) {
            let m = f.iter().sum::<f32>() / ch as f32;
            sum += m * m;
            n += 1;
            if n >= per {
                spots.push(sum / n as f32);
                (sum, n) = (0.0, 0);
            }
        }
    }
    if n > 0 {
        spots.push(sum / n as f32);
    }
    ensure!(!spots.is_empty(), "couldn't read the audio");
    // Root-mean-square follows perceived loudness better than raw peaks.
    let mut bars: Vec<f32> = (0..WAVE_BARS)
        .map(|i| {
            let from = i * spots.len() / WAVE_BARS;
            let to = ((i + 1) * spots.len() / WAVE_BARS).max(from + 1);
            let part = &spots[from..to.min(spots.len())];
            (part.iter().sum::<f32>() / part.len().max(1) as f32).sqrt()
        })
        .collect();
    let max = bars.iter().copied().fold(1.0 / 32768.0, f32::max);
    for b in &mut bars {
        *b = (*b / max).powf(0.8);
    }
    Ok(bars.iter().map(|b| (b * 255.0).round() as u8).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Prints the outlines of the songs in PLAYR_MEDIA: `cargo test outlines -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn outlines() {
        for path in std::env::var("PLAYR_MEDIA").unwrap().lines() {
            let t = std::time::Instant::now();
            let bars = outline(Path::new(path)).unwrap();
            println!("{path}|{:.0}|{bars:?}", t.elapsed().as_secs_f64() * 1000.0);
        }
    }
}
