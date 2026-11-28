//! Small helpers shared by the rest of the backend.

use parking_lot::{Condvar, Mutex};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// File extensions Playr treats as playable audio.
pub const AUDIO_EXTS: &[&str] = &[
    "mp3", "m4a", "mp4", "m4b", "aac", "flac", "ogg", "oga", "opus", "wav", "webm", "mkv", "mka",
    "wma", "aiff", "aif", "ape", "wv",
];

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn mtime_ms(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn ext_of(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default()
}

pub fn is_audio_ext(ext: &str) -> bool {
    AUDIO_EXTS.contains(&ext)
}

/// Leftovers from downloaders/converters that must never show up as songs.
pub fn is_temp_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.starts_with('.')
        || lower.starts_with("~$")
        || lower.ends_with(".part")
        || lower.ends_with(".ytdl")
        || lower.ends_with(".tmp")
        || lower.contains(".temp.")
        || lower.contains(".part.")
        || lower.contains(".playr-tmp")
}

/// True if this path looks like a song file Playr should index.
pub fn is_song_path(path: &Path) -> bool {
    let name = match path.file_name().and_then(|n| n.to_str()) {
        Some(n) => n,
        None => return false,
    };
    !is_temp_name(name) && is_audio_ext(&ext_of(path))
}

pub fn mime_for_ext(ext: &str) -> &'static str {
    match ext {
        "mp3" => "audio/mpeg",
        "m4a" | "m4b" | "aac" | "alac" => "audio/mp4",
        "mp4" => "video/mp4",
        "flac" => "audio/flac",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "wav" => "audio/wav",
        "webm" => "audio/webm",
        "mkv" | "mka" => "video/x-matroska",
        "wma" => "audio/x-ms-wma",
        "aiff" | "aif" => "audio/aiff",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "webp" => "image/webp",
        _ => "application/octet-stream",
    }
}

/// Makes a string safe to use as a file name on Windows *and* Linux.
pub fn sanitize_file_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        match c {
            '<' | '>' | '"' | '|' | '?' | '*' => {}
            ':' => out.push_str(" -"),
            '/' | '\\' => out.push_str(" - "),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    let collapsed = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut s = collapsed.trim_end_matches(['.', ' ']).trim().to_string();
    // Windows reserved device names.
    let upper = s.to_ascii_uppercase();
    let reserved = ["CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "LPT1", "LPT2", "LPT3"];
    if reserved.contains(&upper.as_str()) {
        s.push('_');
    }
    // Keep names comfortably below path limits.
    if s.chars().count() > 180 {
        s = s.chars().take(180).collect::<String>().trim_end().to_string();
    }
    if s.is_empty() {
        s = "untitled".into();
    }
    s
}

/// `dir/stem.ext`, or `dir/stem (2).ext` etc. if that already exists.
pub fn unique_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let first = dir.join(format!("{stem}.{ext}"));
    if !first.exists() {
        return first;
    }
    for n in 2..1000 {
        let p = dir.join(format!("{stem} ({n}).{ext}"));
        if !p.exists() {
            return p;
        }
    }
    dir.join(format!("{stem} ({}).{ext}", now()))
}

/// Normalised form of a path for comparisons (case-insensitive on Windows).
pub fn path_key(p: &str) -> String {
    let mut s = p.replace('\\', "/");
    while s.len() > 1 && s.ends_with('/') && !s.ends_with(":/") {
        s.pop();
    }
    if cfg!(windows) {
        s.to_lowercase()
    } else {
        s
    }
}

/// Is `path` (a file's folder) inside `root`?
pub fn folder_in(folder: &str, root: &str, recursive: bool) -> bool {
    let f = path_key(folder);
    let r = path_key(root);
    if f == r {
        return true;
    }
    if !recursive {
        return false;
    }
    let prefix = if r.ends_with('/') { r } else { format!("{r}/") };
    f.starts_with(&prefix)
}

pub fn path_str(p: &Path) -> String {
    p.to_string_lossy().to_string()
}

/// Standard base64 (for small data: URLs such as image previews).
pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// A tiny counting semaphore to limit heavy background work (ffmpeg, downloads).
pub struct Semaphore {
    count: Mutex<usize>,
    cv: Condvar,
}

pub struct Permit<'a>(&'a Semaphore);

impl Semaphore {
    pub const fn new(n: usize) -> Self {
        Self { count: Mutex::new(n), cv: Condvar::new() }
    }
    pub fn acquire(&self) -> Permit<'_> {
        let mut c = self.count.lock();
        while *c == 0 {
            self.cv.wait(&mut c);
        }
        *c -= 1;
        Permit(self)
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        *self.0.count.lock() += 1;
        self.0.cv.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_names() {
        assert_eq!(sanitize_file_name("AC/DC: thunderstruck?"), "AC - DC - thunderstruck");
        assert_eq!(sanitize_file_name("  hello.  "), "hello");
        assert_eq!(sanitize_file_name("CON"), "CON_");
        assert_eq!(sanitize_file_name(""), "untitled");
    }

    #[test]
    fn folder_membership() {
        assert!(folder_in("D:\\Music\\a\\b", "D:\\Music", true));
        assert!(!folder_in("D:\\Music\\a\\b", "D:\\Music", false));
        assert!(folder_in("D:\\Music", "D:\\Music\\", false));
        assert!(!folder_in("D:\\Musical", "D:\\Music", true));
    }

    #[test]
    fn base64_encodes() {
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"M"), "TQ==");
    }

    #[test]
    fn temp_names() {
        assert!(is_temp_name("Nightcore - Shooting Star [XULwY0rvQUk].webm.part"));
        assert!(is_temp_name("Faith of the Heart [B0azMOJ-h_o].temp.m4a"));
        assert!(!is_temp_name("ALESTORM chomp chomp.mp3"));
    }
}
