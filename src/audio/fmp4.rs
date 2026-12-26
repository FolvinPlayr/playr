//! Takes the sound out of the fragmented MP4 pieces newer HLS stations send. AAC comes out as
//! an ADTS stream, the others in their own stream form.

use super::live::Format;

pub struct Init {
    pub format: Format,
    track: u32,
    /// The size of samples that don't give one.
    default_size: u32,
    /// The AAC settings every frame's header repeats.
    adts: [u8; 7],
    /// Goes first in the stream (FLAC's header).
    pub head: Vec<u8>,
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// The boxes in `data`: (name, content, where the box starts).
fn boxes(data: &[u8]) -> impl Iterator<Item = (&[u8], &[u8], usize)> {
    let mut at = 0;
    std::iter::from_fn(move || {
        let (mut len, mut head) = (be32(data, at)? as usize, 8);
        if len == 1 {
            len = u64::from_be_bytes(data.get(at + 8..at + 16)?.try_into().ok()?) as usize;
            head = 16;
        } else if len == 0 {
            len = data.len() - at;
        }
        let end = at.checked_add(len.max(head))?.min(data.len());
        let found = (data.get(at + 4..at + 8)?, data.get(at + head..end)?, at);
        at = end;
        Some(found)
    })
}

fn find<'a>(data: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    boxes(data).find(|b| b.0 == name).map(|b| b.1)
}

fn path<'a>(data: &'a [u8], names: &[&[u8]]) -> Option<&'a [u8]> {
    names.iter().try_fold(data, |d, n| find(d, n))
}

/// Reads the piece that describes the stream.
pub fn init(data: &[u8]) -> Option<Init> {
    let moov = find(data, b"moov")?;
    for (_, trak, _) in boxes(moov).filter(|b| b.0 == b"trak") {
        let mdia = find(trak, b"mdia")?;
        if find(mdia, b"hdlr").and_then(|h| h.get(8..12)) != Some(b"soun") {
            continue;
        }
        let tkhd = find(trak, b"tkhd")?;
        let track = be32(tkhd, if tkhd.first()? & 1 == 1 { 20 } else { 12 })?;
        let default_size = find(moov, b"mvex")
            .and_then(|m| boxes(m).filter(|b| b.0 == b"trex").map(|b| b.1).find(|t| be32(t, 4) == Some(track)))
            .and_then(|t| be32(t, 16))
            .unwrap_or(0);
        let stsd = path(mdia, &[b"minf", b"stbl", b"stsd"])?.get(8..)?;
        let (codec, entry, _) = boxes(stsd).next()?;
        let inner = entry.get(28..)?;
        let mut adts = [0; 7];
        let mut head = Vec::new();
        let format = match codec {
            b"mp4a" => match esds(find(inner, b"esds")?.get(4..)?)? {
                Some(config) => {
                    adts = adts_header(config)?;
                    Format::Aac
                }
                None => Format::Mp3,
            },
            b"fLaC" => {
                head.extend_from_slice(b"fLaC");
                head.extend_from_slice(find(inner, b"dfLa")?.get(4..)?);
                Format::Flac
            }
            _ => return None,
        };
        return Some(Init { format, track, default_size, adts, head });
    }
    None
}

/// The AAC setup in an "esds" box; `Some(None)` when it's MP3.
fn esds(data: &[u8]) -> Option<Option<&[u8]>> {
    let mut at = 0;
    let mut kind = 0;
    loop {
        let tag = *data.get(at)?;
        at += 1;
        let mut len = 0usize;
        for _ in 0..4 {
            let b = *data.get(at)?;
            at += 1;
            len = len << 7 | (b & 0x7f) as usize;
            if b & 0x80 == 0 {
                break;
            }
        }
        match tag {
            3 => {
                let flags = *data.get(at + 2)?;
                at += 3;
                at += if flags & 0x80 != 0 { 2 } else { 0 };
                at += if flags & 0x40 != 0 { 1 + *data.get(at)? as usize } else { 0 };
                at += if flags & 0x20 != 0 { 2 } else { 0 };
            }
            4 => {
                kind = *data.get(at)?;
                if matches!(kind, 0x69 | 0x6b) {
                    return Some(None);
                }
                at += 13;
            }
            5 if matches!(kind, 0x40 | 0x66..=0x68) => return data.get(at..at + len).map(Some),
            _ => at += len,
        }
    }
}

/// The header each AAC frame gets, without its length, from the stream's setup.
fn adts_header(config: &[u8]) -> Option<[u8; 7]> {
    if config.len() < 2 {
        return None;
    }
    let bits = config.iter().take(8).fold(0u64, |v, b| v << 8 | *b as u64) << (8 * (8 - config.len().min(8)));
    let take = |at: u32, n: u32| (bits << at >> (64 - n)) as u8;
    let (mut kind, rate, channels) = (take(0, 5), take(5, 4), take(9, 4));
    if rate > 12 {
        return None;
    }
    if matches!(kind, 5 | 29) {
        // HE-AAC: the plain AAC inside is what the header is about.
        kind = take(17, 5);
    }
    if !(1..=4).contains(&kind) || channels == 0 || channels > 7 {
        return None;
    }
    Some([0xff, 0xf1, (kind - 1) << 6 | rate << 2 | channels >> 2, (channels & 3) << 6, 0, 0x1f, 0xfc])
}

impl Init {
    /// Adds the sound in one piece to `out`.
    pub fn segment(&self, data: &[u8], out: &mut Vec<u8>) {
        for (_, moof, start) in boxes(data).filter(|b| b.0 == b"moof") {
            for (_, traf, _) in boxes(moof).filter(|b| b.0 == b"traf") {
                self.fragment(data, start, traf, out);
            }
        }
    }

    fn fragment(&self, data: &[u8], moof: usize, traf: &[u8], out: &mut Vec<u8>) -> Option<()> {
        let tfhd = find(traf, b"tfhd")?;
        let flags = be32(tfhd, 0)?;
        if be32(tfhd, 4)? != self.track {
            return None;
        }
        // Fields that may or may not be there, in this order.
        let mut at = 8;
        let mut field = |bit: u32, len: usize| {
            let here = at;
            let there = flags & bit != 0;
            at += if there { len } else { 0 };
            there.then_some(here)
        };
        let base = field(1, 8);
        field(2, 4);
        field(8, 4);
        let size = field(0x10, 4).and_then(|a| be32(tfhd, a)).unwrap_or(self.default_size);
        let base = match base {
            Some(a) => u64::from_be_bytes(tfhd.get(a..a + 8)?.try_into().ok()?) as usize,
            None => moof,
        };
        let mut pos = base;
        for (_, trun, _) in boxes(traf).filter(|b| b.0 == b"trun") {
            let flags = be32(trun, 0)?;
            let count = be32(trun, 4)?;
            let mut at = 8;
            if flags & 1 != 0 {
                pos = base.checked_add_signed(be32(trun, at)? as i32 as isize)?;
                at += 4;
            }
            at += if flags & 4 != 0 { 4 } else { 0 };
            for _ in 0..count {
                at += if flags & 0x100 != 0 { 4 } else { 0 };
                let len = if flags & 0x200 != 0 { be32(trun, at)? } else { size } as usize;
                at += if flags & 0x200 != 0 { 4 } else { 0 };
                at += if flags & 0x400 != 0 { 4 } else { 0 };
                at += if flags & 0x800 != 0 { 4 } else { 0 };
                let frame = data.get(pos..pos.checked_add(len)?)?;
                pos += len;
                self.frame(frame, out);
            }
        }
        Some(())
    }

    fn frame(&self, frame: &[u8], out: &mut Vec<u8>) {
        if self.format == Format::Aac {
            let len = frame.len() + 7;
            if len >= 1 << 13 {
                return;
            }
            let mut h = self.adts;
            h[3] |= (len >> 11) as u8;
            h[4] = (len >> 3) as u8;
            h[5] |= (len << 5) as u8;
            out.extend_from_slice(&h);
        }
        out.extend_from_slice(frame);
    }
}
