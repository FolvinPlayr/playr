//! The `media://` protocol the UI uses for audio and artwork:
//!
//! * `/track/<id>` – a local song file (with HTTP byte ranges so seeking works)
//! * `/cover/<id>` – embedded cover art (full size)
//! * `/thumb/<id>` – a small square thumbnail of the cover (cached on disk)
//! * `/yt/<videoId>` – an online song, proxied from YouTube

use crate::app_state::Core;
use crate::{tags, util, youtube};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;
use tauri::http::{header, Request, Response, StatusCode};
use tauri::{AppHandle, Manager};

const FILE_CHUNK: u64 = 2 * 1024 * 1024;
const THUMB_SIZE: u32 = 160;

type Resp = Response<Vec<u8>>;

fn plain(status: StatusCode, msg: &str) -> Resp {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "text/plain; charset=utf-8")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(msg.as_bytes().to_vec())
        .unwrap()
}

pub fn handle(app: &AppHandle, req: Request<Vec<u8>>) -> Resp {
    let Some(core) = app.try_state::<Arc<Core>>().map(|s| s.inner().clone()) else {
        return plain(StatusCode::SERVICE_UNAVAILABLE, "starting");
    };
    let path = req.uri().path().trim_start_matches('/').to_string();
    let mut parts = path.splitn(2, '/');
    let (kind, arg) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let range = req.headers().get(header::RANGE).and_then(|v| v.to_str().ok()).map(str::to_string);
    match kind {
        "track" => match arg.parse::<i64>().ok().and_then(|id| core.track_path(id)) {
            Some(p) => serve_file(&p, range.as_deref()),
            None => plain(StatusCode::NOT_FOUND, "unknown track"),
        },
        "cover" | "thumb" => match arg.parse::<i64>() {
            Ok(id) => serve_cover(&core, id, kind == "thumb"),
            Err(_) => plain(StatusCode::NOT_FOUND, "bad id"),
        },
        "yt" if youtube::valid_video_id(arg) => serve_youtube(&core, arg, range.as_deref()),
        "plimg" => match arg.parse::<i64>().ok().and_then(|id| std::fs::read(crate::commands::playlist_image_path(&core, id)).ok()) {
            Some(data) => image_response(data, "image/jpeg"),
            None => plain(StatusCode::NOT_FOUND, "no image"),
        },
        _ => plain(StatusCode::NOT_FOUND, "not found"),
    }
}

/// Parses `bytes=a-b`, `bytes=a-`, `bytes=-n` into an inclusive range.
fn parse_range(h: &str, len: u64) -> Option<(u64, Option<u64>)> {
    let spec = h.trim().strip_prefix("bytes=")?.split(',').next()?.trim();
    let (a, b) = spec.split_once('-')?;
    if a.is_empty() {
        let n: u64 = b.parse().ok()?;
        if n == 0 || len == 0 {
            return None;
        }
        return Some((len.saturating_sub(n), Some(len - 1)));
    }
    let start: u64 = a.parse().ok()?;
    let end = if b.is_empty() { None } else { Some(b.parse::<u64>().ok()?) };
    Some((start, end))
}

fn serve_file(path: &Path, range: Option<&str>) -> Resp {
    let mime = util::mime_for_ext(&util::ext_of(path));
    let Ok(mut file) = std::fs::File::open(path) else {
        return plain(StatusCode::NOT_FOUND, "file missing");
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let builder = Response::builder()
        .header(header::CONTENT_TYPE, mime)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header(header::CACHE_CONTROL, "no-cache");
    match range {
        None => {
            let mut buf = Vec::with_capacity(len as usize);
            if file.read_to_end(&mut buf).is_err() {
                return plain(StatusCode::INTERNAL_SERVER_ERROR, "read failed");
            }
            builder.status(StatusCode::OK).header(header::CONTENT_LENGTH, len).body(buf).unwrap()
        }
        Some(r) => {
            let Some((start, end)) = parse_range(r, len).filter(|(s, _)| *s < len) else {
                return Response::builder()
                    .status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header(header::CONTENT_RANGE, format!("bytes */{len}"))
                    .body(Vec::new())
                    .unwrap();
            };
            let end = end.unwrap_or(len - 1).min(len - 1).min(start + FILE_CHUNK - 1);
            let count = (end - start + 1) as usize;
            let mut buf = vec![0u8; count];
            if file.seek(SeekFrom::Start(start)).is_err() || file.read_exact(&mut buf).is_err() {
                return plain(StatusCode::INTERNAL_SERVER_ERROR, "read failed");
            }
            builder
                .status(StatusCode::PARTIAL_CONTENT)
                .header(header::CONTENT_RANGE, format!("bytes {start}-{end}/{len}"))
                .header(header::CONTENT_LENGTH, count)
                .body(buf)
                .unwrap()
        }
    }
}

fn image_response(data: Vec<u8>, mime: &str) -> Resp {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header(header::CACHE_CONTROL, "max-age=31536000, immutable")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(data)
        .unwrap()
}

fn cover_bytes(core: &Core, path: &Path) -> Option<(Vec<u8>, &'static str)> {
    if let Some(c) = tags::read_cover(path) {
        return Some(c);
    }
    let ffmpeg = core.tools.read().ffmpeg.clone()?;
    tags::extract_frame(&ffmpeg, path).map(|d| (d, "image/jpeg"))
}

fn make_thumb(data: &[u8]) -> Option<Vec<u8>> {
    let img = image::load_from_memory(data).ok()?;
    let side = img.width().min(img.height());
    if side == 0 {
        return None;
    }
    let square = img.crop_imm((img.width() - side) / 2, (img.height() - side) / 2, side, side);
    let small = square.resize_exact(THUMB_SIZE, THUMB_SIZE, image::imageops::FilterType::Triangle);
    let rgb = image::DynamicImage::ImageRgb8(small.to_rgb8());
    let mut buf = Vec::new();
    rgb.write_with_encoder(image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 86)).ok()?;
    Some(buf)
}

fn serve_cover(core: &Core, id: i64, thumb: bool) -> Resp {
    let snap = core.snapshot();
    let Some(track) = snap.index.get(&id).map(|&i| &snap.tracks[i]) else {
        return plain(StatusCode::NOT_FOUND, "unknown track");
    };
    let path = Path::new(&track.path).to_path_buf();
    if !thumb {
        return match cover_bytes(core, &path) {
            Some((data, mime)) => image_response(data, mime),
            None => plain(StatusCode::NOT_FOUND, "no cover"),
        };
    }
    let dir = core.cache_dir.join("thumbs");
    let cached = dir.join(format!("{}_{}.jpg", id, track.mtime));
    let missing_marker = dir.join(format!("{}_{}.none", id, track.mtime));
    if let Ok(data) = std::fs::read(&cached) {
        return image_response(data, "image/jpeg");
    }
    if missing_marker.exists() {
        return plain(StatusCode::NOT_FOUND, "no cover");
    }
    drop(snap);
    let _ = std::fs::create_dir_all(&dir);
    match cover_bytes(core, &path).and_then(|(data, _)| make_thumb(&data)) {
        Some(t) => {
            let _ = std::fs::write(&cached, &t);
            image_response(t, "image/jpeg")
        }
        None => {
            let _ = std::fs::write(&missing_marker, b"");
            plain(StatusCode::NOT_FOUND, "no cover")
        }
    }
}

fn serve_youtube(core: &Core, id: &str, range: Option<&str>) -> Resp {
    let (start, end) = range
        .and_then(|r| r.trim().strip_prefix("bytes="))
        .and_then(|spec| spec.split_once('-'))
        .map(|(a, b)| (a.parse::<u64>().unwrap_or(0), b.parse::<u64>().ok()))
        .unwrap_or((0, None));
    match youtube::stream_chunk(core, id, start, end) {
        Ok(chunk) => {
            let last = chunk.start + chunk.data.len().saturating_sub(1) as u64;
            Response::builder()
                .status(StatusCode::PARTIAL_CONTENT)
                .header(header::CONTENT_TYPE, chunk.mime)
                .header(header::ACCEPT_RANGES, "bytes")
                .header(header::CONTENT_RANGE, format!("bytes {}-{}/{}", chunk.start, last, chunk.total))
                .header(header::CONTENT_LENGTH, chunk.data.len())
                .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                .header(header::CACHE_CONTROL, "no-cache")
                .body(chunk.data)
                .unwrap()
        }
        Err(e) => plain(StatusCode::BAD_GATEWAY, &format!("{e:#}")),
    }
}

#[cfg(test)]
mod tests {
    use super::parse_range;

    #[test]
    fn ranges() {
        assert_eq!(parse_range("bytes=0-", 100), Some((0, None)));
        assert_eq!(parse_range("bytes=10-19", 100), Some((10, Some(19))));
        assert_eq!(parse_range("bytes=-10", 100), Some((90, Some(99))));
        assert_eq!(parse_range("items=0-1", 100), None);
    }
}
