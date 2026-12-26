//! Turning songs into MP3 (with LAME), and putting YouTube's Opus sound into an Ogg file as it
//! is.

use crate::audio::{self, Converter, Sound};
use anyhow::{anyhow, bail, ensure, Context, Result};
use mp3lame_encoder::{Bitrate, Builder, Encoder, FlushGap, InterleavedPcm, Mode, MonoPcm, Quality, VbrMode};
use ogg::writing::{PacketWriteEndInfo, PacketWriter};
use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;
use symphonia::core::codecs::audio::well_known::CODEC_ID_OPUS;
use symphonia::core::codecs::CodecParameters;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;

/// How an MP3 is made: "320", "256", "192", "128" (kbit/s) or "v2", "v0" (as many as it takes).
fn encoder(quality: &str, rate: u32, channels: usize) -> Result<Encoder> {
    let failed = |e| anyhow!("the MP3 encoder didn't start ({e})");
    let mut b = Builder::new().context("the MP3 encoder didn't start")?;
    b.set_sample_rate(rate).map_err(failed)?;
    b.set_num_channels(channels as u8).map_err(failed)?;
    b.set_mode(if channels == 1 { Mode::Mono } else { Mode::JointStereo }).map_err(failed)?;
    let fixed = match quality {
        "320" => Some(Bitrate::Kbps320),
        "256" => Some(Bitrate::Kbps256),
        "192" => Some(Bitrate::Kbps192),
        "128" => Some(Bitrate::Kbps128),
        _ => None,
    };
    match fixed {
        Some(rate) => b.set_brate(rate).map_err(failed)?,
        None => {
            b.set_vbr_mode(VbrMode::default()).map_err(failed)?;
            b.set_vbr_quality(if quality == "v2" { Quality::NearBest } else { Quality::Best }).map_err(failed)?;
        }
    }
    // Room for the frame with the exact length, for playing without gaps and seeking well.
    b.set_to_write_vbr_tag(true).map_err(failed)?;
    b.build().map_err(failed)
}

/// The rate MP3 can have that's closest to a song's.
fn mp3_rate(rate: u32) -> u32 {
    match rate {
        8_000 | 11_025 | 12_000 | 16_000 | 22_050 | 24_000 | 32_000 | 44_100 | 48_000 => rate,
        r if r > 48_000 && r % 44_100 == 0 => 44_100,
        r if r > 32_000 => 48_000,
        r => [11_025, 12_000, 16_000, 22_050, 24_000].into_iter().find(|m| *m >= r).unwrap_or(32_000),
    }
}

/// Makes an MP3 of a song's sound (no tags). `progress` gets how far it is (0 to 1) and says
/// whether to go on. False when the song turned out to be damaged and only its start could be
/// read. What was written stays behind when it fails.
pub fn to_mp3(from: &Path, to: &Path, quality: &str, mut progress: impl FnMut(f64) -> bool) -> Result<bool> {
    let mut reader = audio::open_file(from).map_err(anyhow::Error::msg)?;
    let rate = mp3_rate(reader.rate());
    let channels = reader.layout().channels().clamp(1, 2);
    let expected = reader.duration().unwrap_or(0.0) * rate as f64;
    let mut mp3 = encoder(quality, rate, channels)?;
    let mut conv = Converter::new(reader.rate(), reader.layout(), rate, channels);
    let mut file = BufWriter::with_capacity(256 * 1024, File::create(to).context("couldn't create the MP3")?);
    let (mut sound, mut pcm, mut bytes) = (Sound::default(), Vec::new(), Vec::new());
    let (mut frames, mut told) = (0u64, 0u64);
    let (mut more, mut whole) = (true, true);
    while more {
        more = reader.next(&mut sound).unwrap_or_else(|e| {
            eprintln!("convert: {}: {e}", from.display());
            whole = false;
            false
        });
        pcm.clear();
        if more {
            conv.follow(&sound, &mut pcm);
            conv.push(&sound.samples, &mut pcm);
        } else {
            conv.finish(&mut pcm);
        }
        // LAME takes sound in pieces of any length; long ones would need a large buffer.
        for piece in pcm.chunks(64 * 1024) {
            bytes.clear();
            bytes.reserve(piece.len() * 5 / 4 + 7200);
            match channels {
                1 => mp3.encode_to_vec(MonoPcm(piece), &mut bytes),
                _ => mp3.encode_to_vec(InterleavedPcm(piece), &mut bytes),
            }
            .map_err(|e| anyhow!("the MP3 encoder failed ({e})"))?;
            file.write_all(&bytes)?;
        }
        frames += (pcm.len() / channels) as u64;
        if frames - told > rate as u64 * 2 {
            told = frames;
            if !progress(if expected > 0.0 { (frames as f64 / expected).min(1.0) } else { 0.0 }) {
                bail!("cancelled");
            }
        }
    }
    ensure!(frames > 0, "there's no sound in it");
    // A file cut short just ends early.
    whole &= frames as f64 >= expected * 0.9;
    bytes.clear();
    bytes.reserve(16 * 1024);
    mp3.flush_to_vec::<FlushGap>(&mut bytes).map_err(|e| anyhow!("the MP3 encoder failed ({e})"))?;
    file.write_all(&bytes)?;
    // The first frame was kept free for this one.
    bytes.clear();
    bytes.reserve(mp3.lame_tag_size());
    if mp3.lame_tag_encode_to_vec(&mut bytes).is_some() {
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&bytes)?;
    }
    file.into_inner().map_err(|e| anyhow!("couldn't write the MP3 ({e})"))?.sync_all()?;
    Ok(whole)
}

/// Samples (at 48 kHz) in an Opus packet.
fn opus_len(packet: &[u8]) -> u64 {
    let Some(&toc) = packet.first() else { return 0 };
    let frame = match toc >> 3 {
        c @ 0..=11 => [480, 960, 1920, 2880][(c & 3) as usize],
        c @ 12..=15 => [480, 960][(c & 1) as usize],
        c => [120, 240, 480, 960][(c & 3) as usize],
    };
    let count = match toc & 3 {
        0 => 1,
        1 | 2 => 2,
        _ => packet.get(1).map_or(0, |b| (b & 0x3f) as u64),
    };
    frame * count
}

/// Samples (at 48 kHz) to leave out at the end of a WebM file's last packet: what's written
/// right after it, in the group they share (DiscardPadding), in nanoseconds.
fn end_trim(from: &Path, last: &[u8]) -> Option<u64> {
    // Only an index follows the sound.
    let mut file = File::open(from).ok()?;
    let start = file.metadata().ok()?.len().saturating_sub(4 << 20);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail).ok()?;
    let at = tail.windows(last.len().max(1)).rposition(|w| w == last)?;
    let mut rest = &tail[at + last.len()..];
    loop {
        let id = match rest {
            [0x75, 0xa2, ..] => 2,
            // How long it is, and what it builds on.
            [0x9b | 0xfb, ..] => 1,
            _ => return None,
        };
        let len = (*rest.get(id)? ^ 0x80) as usize;
        let value = rest.get(id + 1..id + 1 + len).filter(|_| (1..=8).contains(&len))?;
        if id == 2 {
            let ns = value.iter().fold(if value[0] >= 0x80 { -1i64 } else { 0 }, |n, b| n << 8 | *b as i64);
            return Some((ns.max(0) as u64 * 48 + 500_000) / 1_000_000);
        }
        rest = &rest[id + 1 + len..];
    }
}

/// Moves the Opus sound in a WebM file over to an Ogg Opus file, untouched.
pub fn webm_to_opus(from: &Path, to: &Path) -> Result<()> {
    let media = MediaSourceStream::new(Box::new(File::open(from)?), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("webm");
    let mut format = symphonia::default::get_probe()
        .probe(&hint, media, FormatOptions::default(), MetadataOptions::default())
        .map_err(|e| anyhow!("couldn't read the downloaded sound ({e})"))?;
    let (track, head) = format
        .tracks()
        .iter()
        .find_map(|t| match &t.codec_params {
            Some(CodecParameters::Audio(a)) if a.codec == CODEC_ID_OPUS => Some((t.id, a.extra_data.clone())),
            _ => None,
        })
        .context("YouTube sent this song in another form. Download it as MP3 instead")?;
    let head = match head {
        Some(h) if h.starts_with(b"OpusHead") && h.len() >= 19 => h.into_vec(),
        // Stereo at 48 kHz, with the usual 312 samples to skip.
        _ => b"OpusHead\x01\x02\x38\x01\x80\xbb\x00\x00\x00\x00\x00".to_vec(),
    };
    let serial = crate::util::hash64(&std::fs::metadata(from)?.len().to_le_bytes()) as u32;
    let mut ogg = PacketWriter::new(BufWriter::with_capacity(256 * 1024, File::create(to)?));
    ogg.write_packet(head, serial, PacketWriteEndInfo::EndPage, 0)?;
    let mut tags = b"OpusTags\x05\x00\x00\x00Playr".to_vec();
    tags.extend_from_slice(&0u32.to_le_bytes());
    ogg.write_packet(tags, serial, PacketWriteEndInfo::EndPage, 0)?;
    // Each packet is written once the one after it is known: the last one says so.
    let (mut at, mut page, mut last) = (0u64, 0u64, None::<(Box<[u8]>, u64)>);
    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(symphonia::core::errors::Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => None,
            Err(e) => bail!("couldn't read the downloaded sound ({e})"),
        };
        let Some(packet) = packet else { break };
        if packet.track_id != track {
            continue;
        }
        if let Some((data, end)) = last.take() {
            // A page holds about a second.
            let full = end - page >= 48_000;
            page = if full { end } else { page };
            ogg.write_packet(data.into_vec(), serial, if full { PacketWriteEndInfo::EndPage } else { PacketWriteEndInfo::NormalPacket }, end)?;
        }
        at += opus_len(&packet.data);
        last = Some((packet.data, at));
    }
    let (data, end) = last.context("there's no sound in it")?;
    let end = end - end_trim(from, &data).unwrap_or(0).min(opus_len(&data));
    ogg.write_packet(data.into_vec(), serial, PacketWriteEndInfo::EndStream, end)?;
    ogg.into_inner().into_inner().map_err(|e| anyhow!("couldn't write the song ({e})"))?.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates() {
        assert_eq!([44_100, 48_000, 96_000, 88_200, 192_000, 37_800, 22_050, 6_000].map(mp3_rate), [44_100, 48_000, 48_000, 44_100, 48_000, 48_000, 22_050, 11_025]);
    }

    #[test]
    fn opus_packets() {
        // 20 ms, one frame; 20 ms twice; 60 ms of speech; 3 × 2.5 ms.
        assert_eq!([&[0xfcu8][..], &[0xfd], &[0x18], &[0x83, 3], &[]].map(opus_len), [960, 1920, 2880, 360, 0]);
    }

    /// Converts a song: PLAYR_IN → PLAYR_OUT (.mp3 or .opus), PLAYR_QUALITY:
    /// `cargo test convert_file -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn convert_file() {
        let quality = std::env::var("PLAYR_QUALITY").unwrap_or_default();
        for pair in std::env::var("PLAYR_PAIRS").unwrap().lines() {
            let (from, to) = pair.split_once('|').unwrap();
            let (from, to) = (Path::new(from), Path::new(to));
            let t = std::time::Instant::now();
            let mut steps = 0;
            let r = if to.extension().unwrap() == "opus" {
                webm_to_opus(from, to)
            } else {
                to_mp3(from, to, &quality, |_| {
                    steps += 1;
                    true
                })
                .and_then(|_| crate::tags::copy_to_mp3(from, to, crate::covers::embedded_or_frame(from)))
            };
            println!("{} {r:?} in {:.2} s ({steps} steps)", to.file_name().unwrap().to_string_lossy(), t.elapsed().as_secs_f64());
        }
    }
}
