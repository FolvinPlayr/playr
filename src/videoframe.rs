//! A picture out of a video file (WebM, MKV, MP4), to use as its cover: the first keyframe
//! from 20 seconds in. A keyframe is a complete picture by itself, so only that one frame is
//! decoded, not the video leading up to it.

use image::RgbImage;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use symphonia::core::codecs::video::well_known::extra_data as extra;
use symphonia::core::codecs::video::{well_known as id, VideoCodecParameters, VideoExtraData, VideoExtraDataId, CODEC_ID_NULL_VIDEO};
use symphonia::core::codecs::CodecParameters;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::Time;

/// Where to look first: past intros and fade-ins.
const START_SECS: f64 = 20.0;
/// Pictures of (almost) one colour tried before settling for one.
const MAX_BLANK: usize = 4;
/// Give up on a file whose keyframes don't show up after this many packets.
const MAX_PACKETS: usize = 20_000;

/// The picture, or None when there's no video in the file (or none Playr can decode).
pub fn grab(path: &Path) -> Option<RgbImage> {
    // From 20 s on; for short videos (or ones with no keyframe after that) from the start.
    from(path, Some(START_SECS)).or_else(|| from(path, None))
}

fn from(path: &Path, start: Option<f64>) -> Option<RgbImage> {
    let (file, hvcc) = open(path)?;
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let mut format = symphonia::default::get_probe()
        .probe(&hint, MediaSourceStream::new(file, Default::default()), FormatOptions::default(), MetadataOptions::default())
        .ok()?;
    let track = format.default_track(TrackType::Video).or_else(|| format.first_track(TrackType::Video))?;
    let track_id = track.id;
    let Some(CodecParameters::Video(mut params)) = track.codec_params.clone() else { return None };
    if let Some(data) = hvcc {
        params.for_codec(id::CODEC_ID_HEVC);
        params.add_extra_data(VideoExtraData { id: extra::VIDEO_EXTRA_DATA_ID_HEVC_DECODER_CONFIG, data });
    }
    if let Some(secs) = start {
        let to = SeekTo::Time { time: Time::try_from_secs_f64(secs)?, track_id: Some(track_id) };
        format.seek(SeekMode::Coarse, to).ok()?;
    }
    let mut fallback = None;
    let mut blank = 0;
    for _ in 0..MAX_PACKETS {
        let Some(packet) = next_packet(format.as_mut()) else { break };
        if packet.track_id != track_id {
            continue;
        }
        // Symphonia doesn't say which codec it is for AV1 and VP9 in MP4 files.
        if params.codec == CODEC_ID_NULL_VIDEO {
            if vp9_keyframe(&packet.data) {
                params.for_codec(id::CODEC_ID_VP9);
            } else if av1_has_sequence_header(&packet.data) {
                params.for_codec(id::CODEC_ID_AV1);
            }
        }
        if !is_keyframe(&params, &packet.data) {
            continue;
        }
        let Some(picture) = decode(&params, &packet.data) else { continue };
        if !is_blank(&picture) {
            return Some(picture);
        }
        fallback.get_or_insert(picture);
        blank += 1;
        if blank >= MAX_BLANK {
            break;
        }
    }
    fallback
}

/// Opens the file. Symphonia turns down MP4s whose HEVC setup ("hvcC") is over 1 KB, which is
/// what x265 makes: that box is hidden from it then, and handed back here.
fn open(path: &Path) -> Option<(Box<dyn MediaSource>, Option<Box<[u8]>>)> {
    let mut file = File::open(path).ok()?;
    let found = big_hvcc(&mut file);
    file.seek(SeekFrom::Start(0)).ok()?;
    Some(match found {
        Some((at, data)) => (Box::new(Hiding { file, at, pos: 0 }), Some(data)),
        None => (Box::new(file), None),
    })
}

/// Where an MP4's "hvcC" name is, and what's in the box, when it's over 1 KB.
fn big_hvcc(file: &mut File) -> Option<(u64, Box<[u8]>)> {
    let mut at = 0u64;
    loop {
        file.seek(SeekFrom::Start(at)).ok()?;
        let mut head = [0u8; 16];
        file.read_exact(&mut head).ok()?;
        if at == 0 && &head[4..8] != b"ftyp" {
            return None;
        }
        let (size, header) = match u32::from_be_bytes(head[..4].try_into().ok()?) {
            1 => (u64::from_be_bytes(head[8..].try_into().ok()?), 16),
            n => (n as u64, 8),
        };
        if size < header {
            return None;
        }
        if &head[4..8] == b"moov" {
            file.seek(SeekFrom::Start(at)).ok()?;
            let mut moov = Vec::new();
            file.take(size.min(64 << 20)).read_to_end(&mut moov).ok()?;
            let name = moov.windows(4).position(|w| w == b"hvcC").filter(|n| *n >= 4)?;
            let len = u32::from_be_bytes(moov[name - 4..name].try_into().ok()?) as usize;
            let data = moov.get(name + 4..(name - 4).checked_add(len)?)?;
            return (len > 1000).then(|| (at + name as u64, data.into()));
        }
        at = at.checked_add(size)?;
    }
}

/// A file with the four bytes at `at` blanked out.
struct Hiding {
    file: File,
    at: u64,
    pos: u64,
}

impl Read for Hiding {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.file.read(buf)?;
        for hidden in self.at..self.at + 4 {
            if (self.pos..self.pos + n as u64).contains(&hidden) {
                buf[(hidden - self.pos) as usize] = b'x';
            }
        }
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for Hiding {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.pos = self.file.seek(to)?;
        Ok(self.pos)
    }
}

impl MediaSource for Hiding {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        self.file.metadata().ok().map(|m| m.len())
    }
}

fn next_packet(format: &mut dyn FormatReader) -> Option<symphonia::core::packet::Packet> {
    format.next_packet().ok().flatten()
}

/// Black (or any single colour) all over.
fn is_blank(img: &RgbImage) -> bool {
    let (mut lo, mut hi) = (255u8, 0u8);
    for p in img.pixels().step_by(97) {
        lo = lo.min(p.0[1]);
        hi = hi.max(p.0[1]);
    }
    hi.saturating_sub(lo) < 24
}

fn is_keyframe(params: &VideoCodecParameters, data: &[u8]) -> bool {
    match params.codec {
        id::CODEC_ID_MJPEG => true,
        id::CODEC_ID_VP8 => data.first().is_some_and(|b| b & 1 == 0),
        id::CODEC_ID_VP9 => vp9_keyframe(data),
        id::CODEC_ID_H264 => nal_units(data, nal_length_size(params, extra::VIDEO_EXTRA_DATA_ID_AVC_DECODER_CONFIG, 4)).any(|n| n[0] & 0x1f == 5),
        id::CODEC_ID_HEVC => {
            nal_units(data, nal_length_size(params, extra::VIDEO_EXTRA_DATA_ID_HEVC_DECODER_CONFIG, 21)).any(|n| (16..=21).contains(&(n[0] >> 1 & 0x3f)))
        }
        // A sequence header comes with every keyframe.
        id::CODEC_ID_AV1 => av1_has_sequence_header(data),
        _ => false,
    }
}

fn decode(params: &VideoCodecParameters, data: &[u8]) -> Option<RgbImage> {
    match params.codec {
        id::CODEC_ID_MJPEG => Some(image::load_from_memory(data).ok()?.to_rgb8()),
        id::CODEC_ID_VP8 => vp8(data),
        id::CODEC_ID_VP9 => vp9(data),
        id::CODEC_ID_H264 => h264(config(params, extra::VIDEO_EXTRA_DATA_ID_AVC_DECODER_CONFIG), data),
        id::CODEC_ID_HEVC => hevc(config(params, extra::VIDEO_EXTRA_DATA_ID_HEVC_DECODER_CONFIG), data),
        id::CODEC_ID_AV1 => av1(config(params, extra::VIDEO_EXTRA_DATA_ID_AV1_DECODER_CONFIG), data),
        _ => None,
    }
}

fn config(params: &VideoCodecParameters, which: VideoExtraDataId) -> &[u8] {
    params.extra_data.iter().find(|e| e.id == which).map_or(&[], |e| &e.data)
}

// ---------------------------------------------------------------------------------------------
// Pictures

/// Bigger pictures than this are no video cover.
const MAX_PIXELS: u64 = 16_384 * 16_384;

/// Makes a picture of decoded planes: `at(plane, x, y)` in 8 bits, chroma halved `sub` ways.
fn to_rgb(w: u32, h: u32, sub: (u32, u32), mono: bool, at: impl Fn(usize, usize, usize) -> u8) -> Option<RgbImage> {
    if w == 0 || h == 0 || w > 16_384 || h > 16_384 {
        return None;
    }
    // Limited-range YCbCr in 16.16 fixed point: BT.709 for HD, BT.601 for smaller videos.
    let (rv, gu, gv, bu) = if h > 576 { (117_489, 13_975, 34_925, 138_438) } else { (104_597, 25_675, 53_279, 132_201) };
    let mut img = RgbImage::new(w, h);
    for (y, row) in img.chunks_exact_mut(w as usize * 3).enumerate() {
        for (x, px) in row.as_chunks_mut::<3>().0.iter_mut().enumerate() {
            let l = (at(0, x, y) as i32 - 16) * 76_309 + 32_768;
            let (u, v) = if mono { (0, 0) } else {
                let (cx, cy) = (x >> sub.0, y >> sub.1);
                (at(1, cx, cy) as i32 - 128, at(2, cx, cy) as i32 - 128)
            };
            px[0] = ((l + rv * v) >> 16).clamp(0, 255) as u8;
            px[1] = ((l - gu * u - gv * v) >> 16).clamp(0, 255) as u8;
            px[2] = ((l + bu * u) >> 16).clamp(0, 255) as u8;
        }
    }
    Some(img)
}

/// Little-endian samples of 9 to 16 bits, brought down to 8.
fn sample(plane: &[u8], stride: usize, depth: u32, x: usize, y: usize) -> u8 {
    if depth > 8 {
        let i = y * stride + x * 2;
        let v = plane.get(i..i + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
        (v >> (depth - 8)).min(255) as u8
    } else {
        plane.get(y * stride + x).copied().unwrap_or(0)
    }
}

// ---------------------------------------------------------------------------------------------
// VP8, VP9

/// A VP8 keyframe is what a lossy WebP picture holds.
fn vp8(data: &[u8]) -> Option<RgbImage> {
    let pad = data.len() & 1;
    let mut webp = Vec::with_capacity(data.len() + 21);
    webp.extend_from_slice(b"RIFF");
    webp.extend_from_slice(&((data.len() + pad + 12) as u32).to_le_bytes());
    webp.extend_from_slice(b"WEBPVP8 ");
    webp.extend_from_slice(&(data.len() as u32).to_le_bytes());
    webp.extend_from_slice(data);
    webp.resize(webp.len() + pad, 0);
    Some(image::load_from_memory_with_format(&webp, image::ImageFormat::WebP).ok()?.to_rgb8())
}

/// The start of a VP9 frame: marker "10", two profile bits (and a spare one in profile 3),
/// "show an old frame", then 0 for a keyframe, which goes on with a fixed code.
fn vp9_keyframe(data: &[u8]) -> bool {
    let &[b, c1, c2, c3, ..] = data else { return false };
    if b & 0x30 == 0x30 {
        return b >> 6 == 2 && b & 0b0110 == 0;
    }
    b >> 6 == 2 && b & 0b1100 == 0 && [c1, c2, c3] == [0x49, 0x83, 0x42]
}

fn vp9(data: &[u8]) -> Option<RgbImage> {
    let mut dec = rusty_vp9::Vp9Decoder::new();
    dec.push(data, None).ok()?;
    let f = dec.next_frame().ok()?;
    to_rgb(f.width, f.height, (f.subsampling_x, f.subsampling_y), false, |p, x, y| sample(&f.planes[p], f.strides[p], f.bit_depth, x, y))
}

// ---------------------------------------------------------------------------------------------
// H.264, HEVC

fn nal_length_size(params: &VideoCodecParameters, which: VideoExtraDataId, at: usize) -> usize {
    config(params, which).get(at).map_or(4, |b| (b & 3) as usize + 1)
}

/// The units in a packet, each behind its length.
fn nal_units(mut data: &[u8], length_size: usize) -> impl Iterator<Item = &[u8]> {
    std::iter::from_fn(move || loop {
        let len = data.get(..length_size)?.iter().fold(0usize, |n, b| n << 8 | *b as usize);
        let unit = data.get(length_size..length_size.checked_add(len)?)?;
        data = &data[length_size + len..];
        if !unit.is_empty() {
            return Some(unit);
        }
    })
}

fn h264(config: &[u8], data: &[u8]) -> Option<RgbImage> {
    use rust_h264::{decoder::Decoder, nal};
    let mut dec = Decoder::new();
    let mut length_size = 4;
    if let Ok(c) = nal::parse_avcc_config(config) {
        length_size = c.length_size;
        for n in c.sps_nals.iter().chain(&c.pps_nals) {
            dec.decode_nal(n).ok()?;
        }
    }
    for n in &nal::parse_avcc(data, length_size) {
        dec.decode_nal(n).ok()?;
    }
    let f = dec.flush()?;
    let bytes = f.bytes_per_sample();
    let (w, cw) = (f.width as usize * bytes, f.chroma_width() as usize * bytes);
    let sub = ((f.chroma_width() < f.width) as u32, (f.chroma_height() < f.height) as u32);
    let depth = f.bit_depth as u32;
    to_rgb(f.width, f.height, sub, false, |p, x, y| match p {
        0 => sample(&f.y, w, depth, x, y),
        1 => sample(&f.u, cw, depth, x, y),
        _ => sample(&f.v, cw, depth, x, y),
    })
}

/// The parameter sets in an hvcC box: arrays of units, each behind a two-byte length.
fn hvcc_units(config: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let Some(&arrays) = config.get(22) else { return out };
    let mut at = 23;
    let u16_at = |i: usize| config.get(i..i + 2).map(|b| u16::from_be_bytes([b[0], b[1]]) as usize);
    for _ in 0..arrays {
        let Some(count) = u16_at(at + 1) else { return out };
        at += 3;
        for _ in 0..count {
            let Some(unit) = u16_at(at).and_then(|len| config.get(at + 2..at + 2 + len)) else { return out };
            at += 2 + unit.len();
            out.push(unit);
        }
    }
    out
}

fn hevc(config: &[u8], data: &[u8]) -> Option<RgbImage> {
    use rust_h265::{Decoder, PixelData};
    let mut dec = Decoder::new();
    let length_size = config.get(21).map_or(4, |b| (b & 3) as usize + 1);
    let mut frame = None;
    for unit in hvcc_units(config).into_iter().chain(nal_units(data, length_size)) {
        let Some(n) = rust_h265::parse_nal(unit) else { continue };
        if let Some(f) = dec.decode_nal(&n).ok()? {
            frame.get_or_insert(f);
        }
    }
    let f = frame.or_else(|| dec.flush())?;
    let sub = match f.chroma_format_idc {
        1 => (1, 1),
        2 => (1, 0),
        _ => (0, 0),
    };
    let shift = (f.bit_depth as u32).saturating_sub(8);
    let (w, cw) = (f.width as usize, (f.width as usize).div_ceil(1 << sub.0));
    let get = |p: &PixelData, i: usize| match p {
        PixelData::U8(v) => v.get(i).copied().unwrap_or(0),
        PixelData::U16(v) => v.get(i).map_or(0, |s| (s >> shift).min(255) as u8),
    };
    to_rgb(f.width, f.height, sub, f.chroma_format_idc == 0, |p, x, y| match p {
        0 => get(&f.y, y * w + x),
        1 => get(&f.u, y * cw + x),
        _ => get(&f.v, y * cw + x),
    })
}

// ---------------------------------------------------------------------------------------------
// AV1

/// Walks the units ("OBUs") in a packet, looking for a sequence header.
fn av1_has_sequence_header(mut data: &[u8]) -> bool {
    while let Some(&head) = data.first() {
        if head >> 3 & 15 == 1 {
            return true;
        }
        let mut at = 1 + (head >> 2 & 1) as usize;
        if head & 2 == 0 {
            return false; // no size: it runs to the end
        }
        let mut len = 0usize;
        for shift in 0..8 {
            let Some(&b) = data.get(at) else { return false };
            at += 1;
            len |= ((b & 0x7f) as usize) << (shift * 7);
            if b & 0x80 == 0 {
                break;
            }
        }
        match at.checked_add(len).and_then(|n| data.get(n..)) {
            Some(rest) => data = rest,
            None => return false,
        }
    }
    false
}

fn av1(config: &[u8], data: &[u8]) -> Option<RgbImage> {
    use heifer_av1_dec::{frames, Decoder, SamplePlanes};

    // The sequence header kept in the container, for files that have it only there.
    let frames = frames(data, config.get(4..).unwrap_or(&[])).ok()?;
    let mut decoder = Decoder::new().with_max_pixels(MAX_PIXELS);
    // A packet can carry hidden pictures ahead of the one that's shown.
    for frame in &frames {
        let Some(pic) = decoder.decode_native(frame).ok()? else { continue };
        let sub = (pic.subsampling_x as u32, pic.subsampling_y as u32);
        let (sy, sc) = (pic.width as usize, pic.width.div_ceil(1 << sub.0) as usize);
        let stride = |p| if p == 0 { sy } else { sc };
        return match &pic.planes {
            SamplePlanes::U8(p) => to_rgb(pic.width, pic.height, sub, p.len() < 3, |i, x, y| {
                p[i].get(y * stride(i) + x).copied().unwrap_or(0)
            }),
            SamplePlanes::U16(p) => to_rgb(pic.width, pic.height, sub, p.len() < 3, |i, x, y| {
                let v = p[i].get(y * stride(i) + x).copied().unwrap_or(0);
                (v >> pic.bit_depth.saturating_sub(8)).min(255) as u8
            }),
        };
    }
    None
}
