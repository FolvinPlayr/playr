//! Artwork: embedded covers, small cached thumbnails, playlist pictures and online images.
//! Everything returns encoded image bytes (JPEG/PNG/...) for the interface to decode.

use crate::app_state::Core;
use crate::{tags, util};
use std::path::Path;

pub const THUMB_SIZE: u32 = 160;

fn cover_bytes(core: &Core, path: &Path) -> Option<Vec<u8>> {
    if let Some((data, _)) = tags::read_cover(path) {
        return Some(data);
    }
    let ffmpeg = core.tools.read().ffmpeg.clone()?;
    tags::extract_frame(&ffmpeg, path)
}

fn make_thumb(data: &[u8], size: u32) -> Option<Vec<u8>> {
    let img = image::load_from_memory(data).ok()?;
    let side = img.width().min(img.height());
    if side == 0 {
        return None;
    }
    let square = img.crop_imm((img.width() - side) / 2, (img.height() - side) / 2, side, side);
    let small = square.resize_exact(size, size, image::imageops::FilterType::Triangle);
    let rgb = image::DynamicImage::ImageRgb8(small.to_rgb8());
    let mut buf = Vec::new();
    rgb.write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 86)).ok()?;
    Some(buf)
}

/// A song's cover: a small square thumbnail (cached on disk) or the full picture.
pub fn track_cover(core: &Core, id: i64, thumb: bool) -> Option<Vec<u8>> {
    let snap = core.snapshot();
    let track = snap.index.get(&id).map(|&i| &snap.tracks[i])?;
    let path = Path::new(&track.path).to_path_buf();
    if !thumb {
        return cover_bytes(core, &path);
    }
    let dir = core.cache_dir.join("thumbs");
    let cached = dir.join(format!("{}_{}.jpg", id, track.mtime));
    let missing_marker = dir.join(format!("{}_{}.none", id, track.mtime));
    drop(snap);
    if let Ok(data) = std::fs::read(&cached) {
        return Some(data);
    }
    if missing_marker.exists() {
        return None;
    }
    let _ = std::fs::create_dir_all(&dir);
    match cover_bytes(core, &path).and_then(|data| make_thumb(&data, THUMB_SIZE)) {
        Some(t) => {
            let _ = std::fs::write(&cached, &t);
            Some(t)
        }
        None => {
            let _ = std::fs::write(&missing_marker, b"");
            None
        }
    }
}

/// The cached thumbnail file of a song's cover, if it has been made already.
pub fn thumb_path(core: &Core, id: i64) -> Option<std::path::PathBuf> {
    let snap = core.snapshot();
    let t = snap.index.get(&id).map(|&i| &snap.tracks[i])?;
    let p = core.cache_dir.join("thumbs").join(format!("{}_{}.jpg", id, t.mtime));
    p.exists().then_some(p)
}

pub fn playlist_image(core: &Core, id: i64) -> Option<Vec<u8>> {
    std::fs::read(crate::api::playlist_image_path(core, id)).ok()
}

/// An image from the web (YouTube thumbnails, cover suggestions), cached on disk.
pub fn web_image(core: &Core, url: &str) -> Option<Vec<u8>> {
    if !url.starts_with("https://") {
        return None;
    }
    let dir = core.cache_dir.join("web-images");
    let file = dir.join(format!("{:016x}", util::hash64(url.as_bytes())));
    if let Ok(data) = std::fs::read(&file) {
        return Some(data);
    }
    let data = crate::youtube::agent()
        .get(url)
        .call()
        .ok()?
        .body_mut()
        .with_config()
        .limit(8 * 1024 * 1024)
        .read_to_vec()
        .ok()?;
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(&file, &data);
    Some(data)
}

/// An image file on disk (e.g. a picture the user is about to use as cover).
pub fn file_image(path: &str) -> Option<Vec<u8>> {
    let bytes = std::fs::read(path).ok()?;
    tags::to_cover_jpeg(&bytes, 400, false).ok()
}
