//! Reading and writing song metadata (tags + cover art).
//!
//! lofty handles MP3/M4A/MP4/FLAC/OGG/OPUS/WAV natively. Containers it can't touch
//! (WebM/MKV/WMA) fall back to ffprobe for reading and an ffmpeg remux for writing.

use crate::{tools, util};
use anyhow::{bail, Context, Result};
use lofty::config::{ParseOptions, WriteOptions};
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::prelude::*;
use lofty::probe::Probe;
use lofty::tag::{Tag, TagType};
use lofty::tag::items::Timestamp;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileInfo {
    pub duration: f64,
    pub bitrate: Option<u32>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub genre: Option<String>,
    pub year: Option<i64>,
    pub track: Option<u32>,
    pub comment: Option<String>,
    pub has_cover: bool,
    /// Fingerprint of the embedded cover, to spot one image reused on many songs.
    pub cover_hash: Option<String>,
}

/// FNV-1a: a fast, stable fingerprint for cover images.
fn fingerprint(data: &[u8]) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in data {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{h:016x}")
}

fn clean(v: Option<impl AsRef<str>>) -> Option<String> {
    v.map(|s| s.as_ref().trim().to_string()).filter(|s| !s.is_empty())
}

fn parse_year(s: &str) -> Option<i64> {
    let digits: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok().filter(|y| (1000..=9999).contains(y))
}

/// Formats lofty can write to.
pub fn lofty_writable(ext: &str) -> bool {
    matches!(
        ext,
        "mp3" | "m4a" | "mp4" | "m4b" | "aac" | "flac" | "ogg" | "oga" | "opus" | "wav" | "aiff" | "aif" | "ape" | "wv"
    )
}

fn is_video_container(ext: &str) -> bool {
    matches!(ext, "mp4" | "webm" | "mkv")
}

pub fn read_info(path: &Path, ffprobe: Option<&Path>) -> FileInfo {
    let ext = util::ext_of(path);
    let mut info = read_lofty(path).unwrap_or_default();
    if info.duration < 0.5 {
        if let Some(fp) = ffprobe {
            if let Ok(probe) = read_ffprobe(fp, path) {
                info.duration = probe.duration;
                info.bitrate = info.bitrate.or(probe.bitrate);
                info.title = info.title.or(probe.title);
                info.artist = info.artist.or(probe.artist);
                info.album = info.album.or(probe.album);
                info.album_artist = info.album_artist.or(probe.album_artist);
                info.genre = info.genre.or(probe.genre);
                info.year = info.year.or(probe.year);
                info.track = info.track.or(probe.track);
                info.comment = info.comment.or(probe.comment);
                info.has_cover |= probe.has_cover;
            }
        }
    }
    // Video files often have no embedded art, but a frame from the video works as a cover.
    if !info.has_cover && is_video_container(&ext) {
        info.has_cover = true;
    }
    info
}

fn open_tagged(path: &Path, read_cover_art: bool) -> Result<lofty::file::TaggedFile> {
    let tagged = Probe::open(path)?
        .options(ParseOptions::new().read_cover_art(read_cover_art))
        .guess_file_type()?
        .read()?;
    Ok(tagged)
}

fn read_lofty(path: &Path) -> Result<FileInfo> {
    let tagged = open_tagged(path, true)?;
    let props = tagged.properties();
    let mut info = FileInfo {
        duration: props.duration().as_secs_f64(),
        bitrate: props.audio_bitrate().or(props.overall_bitrate()),
        ..Default::default()
    };
    if let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) {
        info.title = clean(tag.title());
        info.artist = clean(tag.artist());
        info.album = clean(tag.album());
        info.genre = clean(tag.genre());
        info.album_artist = clean(tag.get_string(ItemKey::AlbumArtist));
        info.year = tag
            .date()
            .map(|d| d.year as i64)
            .filter(|y| *y > 0)
            .or_else(|| tag.get_string(ItemKey::Year).and_then(parse_year));
        info.track = tag.track();
        info.comment = clean(tag.comment());
    }
    let cover = tagged
        .tags()
        .iter()
        .flat_map(|t| t.pictures())
        .min_by_key(|p| if p.pic_type() == PictureType::CoverFront { 0 } else { 1 });
    info.has_cover = cover.is_some();
    info.cover_hash = cover.map(|p| fingerprint(p.data()));
    Ok(info)
}

fn read_ffprobe(ffprobe: &Path, path: &Path) -> Result<FileInfo> {
    let out = tools::command(ffprobe)
        .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams"])
        .arg(path)
        .output()?;
    if !out.status.success() {
        bail!("ffprobe failed");
    }
    let v: serde_json::Value = serde_json::from_slice(&out.stdout)?;
    let fmt = &v["format"];
    let num = |x: &serde_json::Value| -> Option<f64> {
        x.as_str().and_then(|s| s.parse::<f64>().ok()).or_else(|| x.as_f64())
    };
    let mut info = FileInfo {
        duration: num(&fmt["duration"]).unwrap_or(0.0),
        bitrate: num(&fmt["bit_rate"]).map(|b| (b / 1000.0) as u32),
        ..Default::default()
    };
    // Tags may live on the container or on the audio stream, with any key casing.
    let mut tag_maps = vec![&fmt["tags"]];
    if let Some(streams) = v["streams"].as_array() {
        for s in streams {
            tag_maps.push(&s["tags"]);
            if s["disposition"]["attached_pic"].as_i64() == Some(1) {
                info.has_cover = true;
            }
        }
    }
    let get = |key: &str| -> Option<String> {
        tag_maps.iter().find_map(|m| {
            m.as_object()?
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(key))
                .and_then(|(_, v)| v.as_str())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
    };
    info.title = get("title");
    info.artist = get("artist");
    info.album = get("album");
    info.album_artist = get("album_artist");
    info.genre = get("genre");
    info.year = get("date").or_else(|| get("year")).and_then(|s| parse_year(&s));
    info.track = get("track").and_then(|s| s.split('/').next()?.trim().parse().ok());
    info.comment = get("comment");
    Ok(info)
}

/// The lyrics kept in a song's tags (ID3 USLT, Vorbis LYRICS, MP4 ©lyr), if any.
pub fn read_lyrics(path: &Path) -> Option<String> {
    let tagged = open_tagged(path, false).ok()?;
    let found = tagged.tags().iter().find_map(|t| t.get_string(ItemKey::Lyrics).map(str::to_string));
    found.filter(|s| !s.trim().is_empty())
}

/// Embedded cover art: (bytes, mime type).
pub fn read_cover(path: &Path) -> Option<(Vec<u8>, &'static str)> {
    let tagged = open_tagged(path, true).ok()?;
    let mut best: Option<&Picture> = None;
    for tag in tagged.tags() {
        for pic in tag.pictures() {
            if pic.pic_type() == PictureType::CoverFront {
                best = Some(pic);
                break;
            }
            if best.is_none() {
                best = Some(pic);
            }
        }
    }
    let pic = best?;
    let data = pic.data().to_vec();
    let mime = sniff_image_mime(&data);
    Some((data, mime))
}

/// Grabs a frame from a video file (or its attached picture) as a JPEG.
pub fn extract_frame(ffmpeg: &Path, path: &Path) -> Option<Vec<u8>> {
    let attempt = |seek: Option<&str>| -> Option<Vec<u8>> {
        let mut cmd = tools::command(ffmpeg);
        cmd.args(["-hide_banner", "-v", "error", "-nostdin"]);
        if let Some(s) = seek {
            cmd.args(["-ss", s]);
        }
        cmd.arg("-i").arg(path).args([
            "-map", "0:v:0", "-frames:v", "1", "-vf", "scale=640:-2", "-f", "image2pipe", "-vcodec", "mjpeg", "-",
        ]);
        let out = cmd.output().ok()?;
        (out.status.success() && out.stdout.len() > 256).then_some(out.stdout)
    };
    attempt(Some("20")).or_else(|| attempt(None))
}

pub fn sniff_image_mime(data: &[u8]) -> &'static str {
    if data.starts_with(&[0x89, b'P', b'N', b'G']) {
        "image/png"
    } else if data.len() > 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        "image/webp"
    } else if data.starts_with(b"GIF8") {
        "image/gif"
    } else if data.starts_with(b"BM") {
        "image/bmp"
    } else {
        "image/jpeg"
    }
}

/// Converts any supported image to a reasonably sized JPEG for embedding.
pub fn to_cover_jpeg(data: &[u8], max_side: u32, square: bool) -> Result<Vec<u8>> {
    let mut img = image::load_from_memory(data).context("unsupported image")?;
    if square {
        let side = img.width().min(img.height());
        img = img.crop_imm((img.width() - side) / 2, (img.height() - side) / 2, side, side);
    }
    if img.width() > max_side || img.height() > max_side {
        img = img.resize(max_side, max_side, image::imageops::FilterType::Lanczos3);
    }
    let rgb = image::DynamicImage::ImageRgb8(img.to_rgb8());
    let mut buf = Vec::new();
    rgb.write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 90))?;
    Ok(buf)
}

/// A tag change request. `None` = leave as is, `Some("")` = clear, `Some(x)` = set.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagEdit {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub genre: Option<String>,
    pub year: Option<String>,
    pub track: Option<String>,
    pub comment: Option<String>,
}

impl TagEdit {
    pub fn is_empty(&self) -> bool {
        [&self.title, &self.artist, &self.album, &self.album_artist, &self.genre, &self.year, &self.track, &self.comment]
            .iter()
            .all(|f| f.is_none())
    }
}

#[derive(Debug, Clone)]
pub enum CoverEdit {
    Keep,
    Remove,
    /// JPEG bytes.
    Set(Vec<u8>),
}

pub fn write_tags(path: &Path, edit: &TagEdit, cover: &CoverEdit, ffmpeg: Option<&Path>) -> Result<()> {
    let ext = util::ext_of(path);
    if lofty_writable(&ext) {
        return write_lofty(path, edit, cover);
    }
    if !matches!(cover, CoverEdit::Keep) {
        bail!("Cover art can't be changed in .{ext} files. Convert the file to MP3 first.");
    }
    if edit.is_empty() {
        return Ok(());
    }
    let ffmpeg = ffmpeg.with_context(|| format!("Editing .{ext} files needs ffmpeg, which wasn't found."))?;
    write_ffmpeg(ffmpeg, path, edit)
}

fn apply_text(tag: &mut Tag, value: &Option<String>, set: impl FnOnce(&mut Tag, String), remove: impl FnOnce(&mut Tag)) {
    match value {
        None => {}
        Some(v) if v.trim().is_empty() => remove(tag),
        Some(v) => set(tag, v.trim().to_string()),
    }
}

fn apply_edit(tag: &mut Tag, e: &TagEdit) {
    apply_text(tag, &e.title, |t, v| t.set_title(v), |t| t.remove_title());
    apply_text(tag, &e.artist, |t, v| t.set_artist(v), |t| t.remove_artist());
    apply_text(tag, &e.album, |t, v| t.set_album(v), |t| t.remove_album());
    apply_text(tag, &e.genre, |t, v| t.set_genre(v), |t| t.remove_genre());
    apply_text(tag, &e.comment, |t, v| t.set_comment(v), |t| t.remove_comment());
    apply_text(
        tag,
        &e.album_artist,
        |t, v| {
            t.insert_text(ItemKey::AlbumArtist, v);
        },
        |t| t.remove_key(ItemKey::AlbumArtist),
    );
    match &e.year {
        None => {}
        Some(v) => {
            tag.remove_date();
            tag.remove_key(ItemKey::Year);
            if let Some(year) = parse_year(v.trim()) {
                tag.set_date(Timestamp { year: year as u16, ..Default::default() });
            }
        }
    }
    match &e.track {
        None => {}
        Some(v) => match v.trim().split('/').next().and_then(|n| n.trim().parse::<u32>().ok()) {
            Some(n) if n > 0 => tag.set_track(n),
            _ => tag.remove_track(),
        },
    }
}

fn apply_cover(tag: &mut Tag, cover: &CoverEdit) {
    match cover {
        CoverEdit::Keep => {}
        CoverEdit::Remove => {
            while tag.picture_count() > 0 {
                tag.remove_picture(0);
            }
        }
        CoverEdit::Set(data) => {
            while tag.picture_count() > 0 {
                tag.remove_picture(0);
            }
            let mime = match sniff_image_mime(data) {
                "image/png" => MimeType::Png,
                _ => MimeType::Jpeg,
            };
            tag.push_picture(
                Picture::unchecked(data.clone())
                    .pic_type(PictureType::CoverFront)
                    .mime_type(mime)
                    .build(),
            );
        }
    }
}

fn write_lofty(path: &Path, edit: &TagEdit, cover: &CoverEdit) -> Result<()> {
    let mut tagged = open_tagged(path, true).with_context(|| format!("can't read {}", path.display()))?;
    let primary = tagged.primary_tag_type();
    if tagged.tag(primary).is_none() {
        tagged.insert_tag(Tag::new(primary));
    }
    let types: Vec<TagType> = tagged.tags().iter().map(|t| t.tag_type()).collect();
    for tt in types {
        if let Some(tag) = tagged.tag_mut(tt) {
            apply_edit(tag, edit);
            if tt == primary {
                apply_cover(tag, cover);
            } else if matches!(cover, CoverEdit::Remove | CoverEdit::Set(_)) {
                apply_cover(tag, &CoverEdit::Remove);
            }
        }
    }
    // ID3v2.3 is what Mp3tag writes by default and what Windows Explorer reads best.
    let options = WriteOptions::new().use_id3v23(true);
    tagged
        .save_to_path(path, options)
        .with_context(|| format!("can't save tags to {}", path.display()))?;
    Ok(())
}

fn write_ffmpeg(ffmpeg: &Path, path: &Path, edit: &TagEdit) -> Result<()> {
    let ext = util::ext_of(path);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("track");
    let tmp = path.with_file_name(format!("{stem}.playr-tmp.{ext}"));
    let mut cmd = tools::command(ffmpeg);
    cmd.args(["-hide_banner", "-v", "error", "-nostdin", "-y", "-i"])
        .arg(path)
        .args(["-map", "0", "-c", "copy", "-map_metadata", "0"]);
    let fields = [
        ("title", &edit.title),
        ("artist", &edit.artist),
        ("album", &edit.album),
        ("album_artist", &edit.album_artist),
        ("genre", &edit.genre),
        ("date", &edit.year),
        ("track", &edit.track),
        ("comment", &edit.comment),
    ];
    for (key, value) in fields {
        if let Some(v) = value {
            cmd.arg("-metadata").arg(format!("{key}={}", v.trim()));
        }
    }
    cmd.arg(&tmp);
    let out = cmd.output()?;
    if !out.status.success() {
        let _ = std::fs::remove_file(&tmp);
        let err = String::from_utf8_lossy(&out.stderr);
        if err.contains("supported for WebM") {
            bail!("This .webm has embedded cover art, which WebM can't keep when re-saved. Convert it to MP3 (right-click → Convert to MP3) and then edit its tags.");
        }
        bail!("ffmpeg couldn't update tags: {}", err.lines().last().unwrap_or("").trim());
    }
    std::fs::rename(&tmp, path).context("couldn't replace the original file")?;
    Ok(())
}
