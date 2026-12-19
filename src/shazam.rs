//! Recognises a song by its sound, the way the Shazam app does: the loudest spectral peaks of a
//! short clip are packed into a fingerprint and sent to Shazam, which answers with the song it
//! matches. Only the fingerprint leaves the computer, never the audio.

use anyhow::{bail, Context, Result};
use base64::Engine as _;
use rustfft::num_complex::Complex32;
use rustfft::FftPlanner;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The fingerprint works on 16 kHz mono audio.
const RATE: u32 = 16000;
/// How much of the song is listened to per attempt.
const CLIP_SECS: f64 = 12.0;

/// What Shazam says a song is. Its album details come from Apple's catalogue, so they're only
/// offered when no other service has the song.
#[derive(Debug, Clone)]
pub struct Heard {
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub year: Option<i64>,
    pub genre: Option<String>,
    pub cover: Option<String>,
}

pub enum Outcome {
    Heard(Heard),
    /// Shazam answered but doesn't know the song.
    Unknown,
    /// Couldn't read the file or reach Shazam.
    Failed(String),
}

/// Listens to a song file: first its middle, then a bit from its first half if that wasn't
/// recognised (quiet or spoken parts match badly). `duration` is the song's length in seconds.
pub fn listen(path: &Path, duration: Option<f64>) -> Outcome {
    let starts: Vec<f64> = match duration.filter(|d| *d > CLIP_SECS) {
        Some(d) => vec![d / 2.0 - CLIP_SECS / 2.0, d * 0.3 - CLIP_SECS / 2.0],
        None => vec![0.0],
    };
    let mut outcome = Outcome::Failed("couldn't listen to the song".into());
    for start in starts {
        let clip = match crate::audio::read_clip(path, start.max(0.0), CLIP_SECS, RATE) {
            Ok(c) if c.len() >= RATE as usize * 3 => c,
            Ok(_) => return Outcome::Failed("the song is too short to recognise".into()),
            Err(e) => return Outcome::Failed(format!("couldn't read the audio ({e})")),
        };
        let samples: Vec<i16> = clip.iter().map(|s| (s * 32767.0).clamp(-32768.0, 32767.0) as i16).collect();
        outcome = match identify(&signature(&samples), samples.len()) {
            Ok(Some(h)) => return Outcome::Heard(h),
            Ok(None) => Outcome::Unknown,
            Err(e) => return Outcome::Failed(format!("Shazam couldn't be reached ({e:#})")),
        };
    }
    outcome
}

/// Recognises a song from sound that was just heard (the radio's last seconds): `samples` are
/// mono at `rate`.
pub fn listen_samples(samples: &[f32], rate: u32) -> Outcome {
    let clip = to_16k(samples, rate);
    if clip.len() < RATE as usize * 3 {
        return Outcome::Failed("there isn't enough sound yet — try again in a few seconds".into());
    }
    let keep = (CLIP_SECS * RATE as f64) as usize;
    let clip = &clip[clip.len().saturating_sub(keep)..];
    let samples: Vec<i16> = clip.iter().map(|s| (s * 32767.0).clamp(-32768.0, 32767.0) as i16).collect();
    match identify(&signature(&samples), samples.len()) {
        Ok(Some(h)) => Outcome::Heard(h),
        Ok(None) => Outcome::Unknown,
        Err(e) => Outcome::Failed(format!("Shazam couldn't be reached ({e:#})")),
    }
}

/// Down to 16 kHz: each output sample is the average of the input samples it covers (which
/// also keeps out most of what's above 8 kHz).
fn to_16k(samples: &[f32], rate: u32) -> Vec<f32> {
    if rate == RATE {
        return samples.to_vec();
    }
    let step = rate as f64 / RATE as f64;
    let n = (samples.len() as f64 / step) as usize;
    (0..n)
        .map(|i| {
            let a = (i as f64 * step) as usize;
            let b = (((i + 1) as f64 * step) as usize).clamp(a + 1, samples.len());
            samples[a..b].iter().sum::<f32>() / (b - a) as f32
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Fingerprint

/// One spectral peak: when (in 128-sample steps), how loud (log scale) and at which frequency
/// (in 1/64ths of an FFT bin).
struct Peak {
    pass: u32,
    magnitude: u16,
    bin: u16,
}

const FFT_LEN: usize = 2048;
const BINS: usize = FFT_LEN / 2 + 1;
const HISTORY: usize = 256;

/// Builds the binary fingerprint of 16 kHz mono samples: every 128 samples a windowed FFT of
/// the last 2048, then the bins that stand out from their neighbours in frequency and time are
/// kept, sorted into four frequency bands.
fn signature(samples: &[i16]) -> Vec<u8> {
    let window: Vec<f32> = (0..FFT_LEN).map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * (i + 1) as f32 / 2049.0).cos()).collect();
    let fft = FftPlanner::<f32>::new().plan_fft_forward(FFT_LEN);
    let mut ring = [0i16; FFT_LEN];
    let mut ring_pos = 0;
    let mut buf = vec![Complex32::default(); FFT_LEN];
    // The last HISTORY spectra, raw and with each peak smeared over its neighbours.
    let mut ffts = vec![[0f32; BINS]; HISTORY];
    let mut spread = vec![[0f32; BINS]; HISTORY];
    let mut pos = 0;
    let mut done = 0u32;
    let mut bands: [Vec<Peak>; 4] = Default::default();

    for chunk in samples.chunks_exact(128) {
        ring[ring_pos..ring_pos + 128].copy_from_slice(chunk);
        ring_pos = (ring_pos + 128) % FFT_LEN;
        for (i, b) in buf.iter_mut().enumerate() {
            *b = Complex32::new(ring[(ring_pos + i) % FFT_LEN] as f32 * window[i], 0.0);
        }
        fft.process(&mut buf);
        for (o, c) in ffts[pos].iter_mut().zip(&buf) {
            *o = (c.norm_sqr() / (1 << 17) as f32).max(1e-10);
        }

        let mut s = ffts[pos];
        for i in 0..BINS - 2 {
            s[i] = s[i].max(s[i + 1]).max(s[i + 2]);
        }
        for i in 0..BINS {
            let mut m = s[i];
            for back in [1, 3, 6] {
                let v = &mut spread[(pos + HISTORY - back) % HISTORY][i];
                *v = v.max(m);
                m = *v;
            }
        }
        spread[pos] = s;
        pos = (pos + 1) % HISTORY;
        done += 1;
        if done >= 46 {
            find_peaks(&ffts, &spread, pos, done - 46, &mut bands);
        }
    }
    encode(&bands, samples.len() as u32)
}

/// Looks for peaks in the spectrum 46 steps back, now that the ones after it are known too.
fn find_peaks(ffts: &[[f32; BINS]], spread: &[[f32; BINS]], pos: usize, pass: u32, bands: &mut [Vec<Peak>; 4]) {
    let back = |n: i32| (pos as i32 + n).rem_euclid(HISTORY as i32) as usize;
    let cur = &ffts[back(-46)];
    let before = &spread[back(-49)];
    let level = |v: f32| v.max(1.0 / 64.0).ln() * 1477.3 + 6144.0;
    for bin in 10..1015 {
        let v = cur[bin];
        if v < 1.0 / 64.0 || v < before[bin - 1] {
            continue;
        }
        let mut around = 0f32;
        for off in [-10i32, -7, -4, -3, 1, 2, 5, 8] {
            around = around.max(before[(bin as i32 + off) as usize]);
        }
        if v <= around {
            continue;
        }
        for off in [-53, -45, 165, 172, 179, 186, 193, 200, 214, 221, 228, 235, 242, 249] {
            around = around.max(spread[back(off)][bin - 1]);
        }
        if v <= around {
            continue;
        }
        // Refine the frequency between bins from the shape of the peak.
        let (m, lo, hi) = (level(v), level(cur[bin - 1]), level(cur[bin + 1]));
        let curve = m * 2.0 - lo - hi;
        if curve <= 0.0 {
            continue;
        }
        let fine_bin = bin as f32 * 64.0 + (hi - lo) * 32.0 / curve;
        let hz = fine_bin * (RATE as f32 / 2.0 / 1024.0 / 64.0);
        let band = match hz {
            h if h < 250.0 => continue,
            h if h < 520.0 => 0,
            h if h < 1450.0 => 1,
            h if h < 3500.0 => 2,
            h if h <= 5500.0 => 3,
            _ => continue,
        };
        bands[band].push(Peak { pass, magnitude: m as u16, bin: fine_bin as u16 });
    }
}

/// Packs the peaks the way Shazam expects them: a 48-byte header, then one block per band.
fn encode(bands: &[Vec<Peak>; 4], samples: u32) -> Vec<u8> {
    let mut body = Vec::new();
    for (band, peaks) in bands.iter().enumerate() {
        if peaks.is_empty() {
            continue;
        }
        let mut data = Vec::new();
        let mut last = 0u32;
        for p in peaks {
            if p.pass - last >= 255 {
                data.push(0xff);
                data.extend_from_slice(&p.pass.to_le_bytes());
                last = p.pass;
            }
            data.push((p.pass - last) as u8);
            data.extend_from_slice(&p.magnitude.to_le_bytes());
            data.extend_from_slice(&p.bin.to_le_bytes());
            last = p.pass;
        }
        body.extend_from_slice(&(0x6003_0040u32 + band as u32).to_le_bytes());
        body.extend_from_slice(&(data.len() as u32).to_le_bytes());
        body.extend_from_slice(&data);
        body.resize(body.len().next_multiple_of(4), 0);
    }
    let size = body.len() as u32 + 8;
    let mut out = Vec::with_capacity(56 + body.len());
    for word in [
        0xcafe_2580,
        0, // checksum, filled in below
        size,
        0x9411_9c00,
        0,
        0,
        0,
        3 << 27, // 16 kHz
        0,
        0,
        samples + (RATE as f32 * 0.24) as u32,
        (15 << 19) + 0x40000,
        0x4000_0000,
        size,
    ] {
        out.extend_from_slice(&u32::to_le_bytes(word));
    }
    out.extend_from_slice(&body);
    let crc = crc32fast::hash(&out[8..]);
    out[4..8].copy_from_slice(&crc.to_le_bytes());
    out
}

// ---------------------------------------------------------------------------------------------
// Asking Shazam

static LAST: Mutex<Option<Instant>> = Mutex::new(None);

/// A random UUID (version 4), which Shazam wants in the request path.
fn uuid() -> String {
    use std::hash::{BuildHasher, Hasher};
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let mut n: u128 = 0;
    for i in 0..2u128 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u128(nanos ^ (i << 64));
        n = (n << 64) | h.finish() as u128;
    }
    n = (n & !(0xf << 76)) | (0x4 << 76);
    n = (n & !(0x3 << 62)) | (0x2 << 62);
    format!("{:08X}-{:04X}-{:04X}-{:04X}-{:012X}", n >> 96, (n >> 80) & 0xffff, (n >> 64) & 0xffff, (n >> 48) & 0xffff, n & 0xffff_ffff_ffff)
}

/// Sends a fingerprint; `None` when Shazam doesn't know the song.
fn identify(sig: &[u8], samples: usize) -> Result<Option<Heard>> {
    crate::lookup::throttle(&LAST, Duration::from_millis(1200));
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
    let body = json!({
        "timezone": "Europe/Paris",
        "signature": {
            "uri": format!("data:audio/vnd.shazam.sig;base64,{}", base64::engine::general_purpose::STANDARD.encode(sig)),
            "samplems": (samples as u64 * 1000 / RATE as u64),
        },
        "timestamp": now,
        "context": {},
        "geolocation": {},
    });
    let url = format!("https://amp.shazam.com/discovery/v5/en/US/iphone/-/tag/{}/{}", uuid(), uuid());
    let mut req = crate::youtube::agent()
        .post(&url)
        .header("X-Shazam-Platform", "IPHONE")
        .header("X-Shazam-AppVersion", "14.1.0")
        .header("Accept", "*/*")
        .header("Accept-Language", "en")
        .header("User-Agent", "Shazam/3685 CFNetwork/1197 Darwin/20.0.0");
    for (k, v) in [
        ("sync", "true"),
        ("webv3", "true"),
        ("sampling", "true"),
        ("connected", ""),
        ("shazamapiversion", "v3"),
        ("sharehub", "true"),
        ("hubv5minorversion", "v5.1"),
        ("hidelb", "true"),
        ("video", "v3"),
    ] {
        req = req.query(k, v);
    }
    let mut resp = req.send_json(&body)?;
    if !resp.status().is_success() {
        bail!("HTTP {}", resp.status().as_u16());
    }
    let v: Value = resp.body_mut().with_config().limit(4 * 1024 * 1024).read_json().context("unexpected answer")?;
    Ok(parse(&v))
}

fn parse(v: &Value) -> Option<Heard> {
    if v["matches"].as_array().is_none_or(|m| m.is_empty()) {
        return None;
    }
    let t = &v["track"];
    let text = |s: &Value| s.as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let meta = |name: &str| {
        t["sections"]
            .as_array()?
            .iter()
            .filter(|s| s["type"] == "SONG")
            .flat_map(|s| s["metadata"].as_array().into_iter().flatten())
            .find(|m| m["title"] == name)
            .and_then(|m| text(&m["text"]))
    };
    // Apple's artwork URLs carry the size; ask for a large one.
    let cover = text(&t["images"]["coverarthq"]).or_else(|| text(&t["images"]["coverart"])).map(|u| u.replace("/400x400cc.", "/1000x1000cc."));
    Some(Heard {
        title: text(&t["title"])?,
        artist: text(&t["subtitle"])?,
        album: meta("Album"),
        year: meta("Released").and_then(|y| y.get(..4)?.parse().ok()),
        genre: text(&t["genres"]["primary"]),
        cover: cover.filter(|u| u.starts_with("https://")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_layout() {
        // Short notes between 700 and 1300 Hz: every peak lands in the 520–1450 Hz band.
        let note = RATE as usize / 4;
        let mut seed = 1u32;
        let mut freq = 1000.0;
        let samples: Vec<i16> = (0..RATE as usize * 4)
            .map(|i| {
                if i % note == 0 {
                    seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                    freq = 700.0 + (seed >> 16) as f64 / 65536.0 * 600.0;
                }
                let env = (std::f64::consts::PI * (i % note) as f64 / note as f64).sin().powi(2);
                ((2.0 * std::f64::consts::PI * freq * i as f64 / RATE as f64).sin() * env * 8000.0) as i16
            })
            .collect();
        let sig = signature(&samples);
        let word = |at: usize| u32::from_le_bytes(sig[at..at + 4].try_into().unwrap());
        assert_eq!(word(0), 0xcafe_2580);
        assert_eq!(word(8) as usize, sig.len() - 48);
        assert_eq!(word(4), crc32fast::hash(&sig[8..]));
        assert_eq!(word(40), RATE * 4 + 3840);
        // Walk the band blocks to the end, counting peaks.
        let mut counts = [0usize; 4];
        let mut at = 56;
        while at < sig.len() {
            let band = (word(at) - 0x6003_0040) as usize;
            let len = word(at + 4) as usize;
            // Entries are 5 bytes: a peak (step, level, bin) or 0xff + a full step number.
            let mut p = at + 8;
            while p < at + 8 + len {
                if sig[p] != 0xff {
                    counts[band] += 1;
                    let hz = u16::from_le_bytes([sig[p + 3], sig[p + 4]]) as f32 * (RATE as f32 / 2.0 / 1024.0 / 64.0);
                    if band == 1 {
                        assert!((690.0..1310.0).contains(&hz), "{hz} Hz");
                    }
                }
                p += 5;
            }
            assert_eq!(p, at + 8 + len);
            at = (at + 8 + len).next_multiple_of(4);
        }
        assert_eq!(at, sig.len());
        // About one peak per note (quantisation of the quiet note edges adds a few elsewhere).
        assert!(counts[1] >= 10, "{counts:?}");
    }

    /// Listens to real files, given in PLAYR_SHAZAM_FILES separated by `|`, and looks up what
    /// they were recognised as: `cargo test live_shazam -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_shazam() {
        use lofty::file::AudioFile;
        let files = std::env::var("PLAYR_SHAZAM_FILES").unwrap_or_default();
        for f in files.split('|').filter(|f| !f.is_empty()) {
            let t = Instant::now();
            let duration = lofty::read_from_path(f).ok().map(|x| x.properties().duration().as_secs_f64());
            let heard = match listen(Path::new(f), duration) {
                Outcome::Heard(h) => h,
                Outcome::Unknown => {
                    println!("{f}\n   not recognised");
                    continue;
                }
                Outcome::Failed(e) => {
                    println!("{f}\n   failed: {e}");
                    continue;
                }
            };
            println!("{f}\n   heard {} — {} ({:.1} s)", heard.artist, heard.title, t.elapsed().as_secs_f64());
            let r = crate::lookup::lookup("", "", duration, Some(heard));
            println!("   matched {:?}", r.matched);
            for k in ["title", "artist", "album", "albumArtist", "genre", "year", "track"] {
                if let Some(x) = r.field(k) {
                    println!("   {k:12} {:50} {:?}{}", x.value, x.sources, if x.confirmed() { "" } else { "  (unconfirmed)" });
                }
            }
        }
    }
}
