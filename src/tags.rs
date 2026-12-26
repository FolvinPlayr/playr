//! Reading and writing song metadata (tags + cover art).
//!
//! lofty handles MP3/M4A/MP4/FLAC/OGG/OPUS/WAV and the like; what it doesn't know (WebM, MKV,
//! WMA) goes through karbon's tag code.

use crate::{util, videoframe};
use anyhow::{Context, Result};
use karbon_audio::metadata::read_metadata;
use karbon_audio::tags as wide;
use lofty::config::{ParseOptions, WriteOptions};
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::prelude::*;
use lofty::probe::Probe;
use lofty::tag::items::Timestamp;
use lofty::tag::{ItemValue, Tag, TagItem, TagType};
use std::path::Path;

#[derive(Debug, Clone, Default)]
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
fn lofty_writable(ext: &str) -> bool {
    matches!(
        ext,
        "mp3" | "m4a" | "mp4" | "m4b" | "aac" | "flac" | "ogg" | "oga" | "opus" | "wav" | "aiff" | "aif" | "ape" | "wv"
    )
}

/// `util::guarded` for things that may simply not be there.
fn attempt<T>(read: impl FnOnce() -> Option<T>) -> Option<T> {
    util::guarded(|| Ok(read())).ok().flatten()
}

fn is_video_container(ext: &str) -> bool {
    matches!(ext, "mp4" | "webm" | "mkv")
}

pub fn read_info(path: &Path) -> FileInfo {
    let ext = util::ext_of(path);
    let mut info = util::guarded(|| read_lofty(path)).unwrap_or_default();
    if info.duration < 0.5 {
        if let Some(found) = attempt(|| read_wide(path)) {
            info.duration = found.duration;
            info.bitrate = info.bitrate.or(found.bitrate);
            info.title = info.title.or(found.title);
            info.artist = info.artist.or(found.artist);
            info.album = info.album.or(found.album);
            info.album_artist = info.album_artist.or(found.album_artist);
            info.genre = info.genre.or(found.genre);
            info.year = info.year.or(found.year);
            info.track = info.track.or(found.track);
            info.comment = info.comment.or(found.comment);
            info.has_cover |= found.has_cover;
            info.cover_hash = info.cover_hash.or(found.cover_hash);
        }
    }
    // Video files often have no embedded art, but a frame from the video works as a cover.
    if !info.has_cover && is_video_container(&ext) {
        info.has_cover = true;
    }
    info
}

fn open_tagged(path: &Path, read_cover_art: bool) -> Result<lofty::file::TaggedFile> {
    // It would search a whole video for something it knows.
    anyhow::ensure!(!matches!(util::ext_of(path).as_str(), "webm" | "mkv" | "mka" | "wma"), "not a format lofty reads");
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

fn read_wide(path: &Path) -> Option<FileInfo> {
    let meta = read_metadata(path).ok()?;
    let tags = &meta.tags;
    let date = tags.get(&wide::TagKey::Date);
    let cover = wide_cover(path, tags);
    Some(FileInfo {
        duration: meta.properties.duration().map_or(0.0, |d| d.as_secs_f64()),
        bitrate: meta.properties.bitrate().map(|b| b / 1000),
        title: clean(tags.title()),
        artist: clean(tags.artist()),
        album: clean(tags.album()),
        album_artist: clean(tags.album_artist()),
        genre: clean(tags.get(&wide::TagKey::Genre)),
        year: date.and_then(|d| parse_year(d.trim())).or_else(|| tags.year().map(i64::from)),
        track: tags.track_number(),
        comment: clean(tags.get(&wide::TagKey::Comment)),
        has_cover: cover.is_some(),
        cover_hash: cover.map(|c| fingerprint(&c)),
    })
}

fn wide_cover(path: &Path, tags: &wide::Tags) -> Option<Vec<u8>> {
    let picture = tags.front_cover()?;
    wide::load_picture(&mut std::fs::File::open(path).ok()?, picture).ok().filter(|d| !d.is_empty())
}

/// The lyrics kept in a song's tags (ID3 USLT, Vorbis LYRICS, MP4 ©lyr), if any.
pub fn read_lyrics(path: &Path) -> Option<String> {
    attempt(|| match open_tagged(path, false) {
        Ok(tagged) => tagged.tags().iter().find_map(|t| t.get_string(ItemKey::Lyrics).map(str::to_string)),
        Err(_) => wide::read_tags(path).ok()?.get(&wide::TagKey::Lyrics).map(str::to_string),
    })
    .filter(|s| !s.trim().is_empty())
}

/// Embedded cover art: (bytes, mime type).
pub fn read_cover(path: &Path) -> Option<(Vec<u8>, &'static str)> {
    let data = attempt(|| match open_tagged(path, true) {
        Ok(tagged) => {
            let front = |p: &&Picture| p.pic_type() == PictureType::CoverFront;
            let pictures = || tagged.tags().iter().flat_map(|t| t.pictures());
            pictures().find(front).or_else(|| pictures().next()).map(|p| p.data().to_vec())
        }
        Err(_) => wide_cover(path, &wide::read_tags(path).ok()?),
    })?;
    let mime = sniff_image_mime(&data);
    Some((data, mime))
}

/// A picture out of a video file, as a JPEG.
pub fn extract_frame(path: &Path) -> Option<Vec<u8>> {
    if !is_video_container(&util::ext_of(path)) {
        return None;
    }
    let frame = image::DynamicImage::ImageRgb8(attempt(|| videoframe::grab(path))?);
    let small = if frame.width() > 640 { frame.resize(640, u32::MAX, image::imageops::FilterType::Triangle) } else { frame };
    jpeg(&small, 90).ok()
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
    jpeg(&image::DynamicImage::ImageRgb8(img.to_rgb8()), 90)
}

fn jpeg(img: &image::DynamicImage, quality: u8) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    img.write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality))?;
    Ok(buf)
}

/// A tag change request. `None` = leave as is, `Some("")` = clear, `Some(x)` = set.
#[derive(Debug, Clone, Default)]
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

pub fn write_tags(path: &Path, edit: &TagEdit, cover: &CoverEdit) -> Result<()> {
    let ext = util::ext_of(path);
    util::guarded(|| if lofty_writable(&ext) { write_lofty(path, edit, cover) } else { write_wide(path, edit, cover) })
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

/// What went wrong, in words: karbon's own explanations are French.
fn wide_error(e: std::io::Error) -> anyhow::Error {
    use std::io::ErrorKind::*;
    match e.kind() {
        InvalidData | UnexpectedEof => anyhow::anyhow!("the file is damaged"),
        Unsupported | InvalidInput => anyhow::anyhow!("this file can't be changed"),
        _ => e.into(),
    }
}

fn write_wide(path: &Path, edit: &TagEdit, cover: &CoverEdit) -> Result<()> {
    use wide::TagKey as Key;
    let mut tags = wide::read_tags(path).map_err(wide_error).with_context(|| format!("can't read {}", path.display()))?;
    let before = tags.clone();
    let year = edit.year.as_ref().map(|y| parse_year(y.trim()).map(|y| y.to_string()).unwrap_or_default());
    let track = edit.track.as_ref().map(|t| {
        let number = t.trim().split('/').next().and_then(|n| n.trim().parse::<u32>().ok());
        number.filter(|n| *n > 0).map(|n| n.to_string()).unwrap_or_default()
    });
    let fields = [
        (Key::Title, &edit.title),
        (Key::Artist, &edit.artist),
        (Key::Album, &edit.album),
        (Key::AlbumArtist, &edit.album_artist),
        (Key::Genre, &edit.genre),
        (Key::Date, &year),
        (Key::TrackNumber, &track),
        (Key::Comment, &edit.comment),
    ];
    for (key, value) in fields {
        match value.as_deref().map(str::trim) {
            None => {}
            Some("") => tags.remove(&key),
            Some(v) => tags.set(key, v),
        }
    }
    match cover {
        CoverEdit::Keep => {}
        CoverEdit::Remove => tags.pictures.clear(),
        CoverEdit::Set(data) => {
            tags.pictures = vec![wide::Picture {
                kind: wide::PictureKind::FrontCover,
                mime: sniff_image_mime(data).into(),
                description: String::new(),
                data: wide::PictureData::Loaded(data.clone()),
            }];
        }
    }
    if tags != before {
        wide::write_tags(path, &tags, &wide::WriteOptions::default()).map_err(wide_error).with_context(|| format!("can't save tags to {}", path.display()))?;
    }
    Ok(())
}

/// Gives an MP3 made from a song all its tags, and `cover` as its picture.
pub fn copy_to_mp3(from: &Path, mp3: &Path, cover: Option<Vec<u8>>) -> Result<()> {
    let known = attempt(|| {
        let tagged = open_tagged(from, false).ok()?;
        tagged.primary_tag().or_else(|| tagged.first_tag()).cloned()
    });
    let mut tag = known.or_else(|| {
        attempt(|| {
            let mut tag = Tag::new(TagType::VorbisComments);
            for item in wide::read_tags(from).ok()?.items() {
                // Its names for the fields are the ones Vorbis comments use.
                let Some(key) = ItemKey::from_key(TagType::VorbisComments, item.key.name()) else { continue };
                for value in &item.values {
                    tag.push(TagItem::new(key, ItemValue::Text(value.clone())));
                }
            }
            Some(tag)
        })
    });
    let mut tag = tag.take().unwrap_or_else(|| Tag::new(TagType::Id3v2));
    // What made the original says nothing about the MP3.
    tag.remove_key(ItemKey::EncoderSoftware);
    tag.remove_key(ItemKey::EncoderSettings);
    // Vorbis comments often keep the comment as the description, which ID3 has no place for.
    if tag.comment().is_none() {
        if let Some(text) = tag.get_string(ItemKey::Description).map(str::to_string) {
            tag.set_comment(text);
        }
    }
    tag.re_map(TagType::Id3v2);
    apply_cover(&mut tag, &cover.map_or(CoverEdit::Remove, CoverEdit::Set));
    let mut song = open_tagged(mp3, false)?;
    song.insert_tag(tag);
    song.save_to_path(mp3, WriteOptions::new().use_id3v23(true)).with_context(|| format!("can't save tags to {}", mp3.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Prints what's read from the files in PLAYR_MEDIA; with PLAYR_EDIT, changes their tags and
    /// covers first (use copies!): `cargo test tag_files -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn tag_files() {
        let edit = std::env::var("PLAYR_EDIT").unwrap_or_default();
        for path in std::env::var("PLAYR_MEDIA").unwrap().lines().map(Path::new) {
            let text = |v: &str| Some(v.to_string());
            let new = TagEdit { title: text("Nýtt ナイト"), artist: text("Ban & <d>"), year: text("2003"), track: text("4/9"), genre: text(""), comment: text("x".repeat(3000).as_str()), ..Default::default() };
            let picture = || CoverEdit::Set(to_cover_jpeg(&std::fs::read(std::env::var("PLAYR_COVER").unwrap()).unwrap(), 300, false).unwrap());
            let done = match edit.as_str() {
                "tags" => write_tags(path, &new, &CoverEdit::Keep),
                "cover" => write_tags(path, &TagEdit::default(), &picture()),
                "uncover" => write_tags(path, &TagEdit::default(), &CoverEdit::Remove),
                _ => Ok(()),
            };
            let t = std::time::Instant::now();
            let i = read_info(path);
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            let c = i.comment.as_deref().map(|c| c.chars().take(8).collect::<String>());
            println!(
                "{:<16} {ms:5.1} ms {:8.3} s {:?} kbps | {:?} {:?} {:?} {:?} {:?} {:?} {:?} {c:?} cover {} {}{}",
                path.file_name().unwrap().to_string_lossy(), i.duration, i.bitrate, i.title, i.artist, i.album, i.album_artist, i.genre, i.year, i.track,
                read_cover(path).map_or(0, |c| c.0.len()), extract_frame(path).map_or(0, |c| c.len()),
                done.err().map_or(String::new(), |e| format!(" FAILED {e:#}")),
            );
        }
    }
}
