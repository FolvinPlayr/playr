//! Takes the sound out of an MPEG transport stream, what most HLS stations and all live videos
//! send. What comes out is the plain AAC or MP3 stream inside.

use super::live::Format;

const PACKET: usize = 188;
const SYNC: u8 = 0x47;

#[derive(Default)]
pub struct Demux {
    /// Bytes not yet making up a packet.
    left: Vec<u8>,
    /// Where the list of streams is, and that list as it comes in.
    pmt: Option<u16>,
    pat_section: Vec<u8>,
    pmt_section: Vec<u8>,
    audio: Option<(u16, Format)>,
    /// Bytes of the current block's header still to come.
    header_left: usize,
    /// The start of a block has been seen.
    started: bool,
}

/// Whether this looks like a transport stream; returns where its first packet starts.
pub fn find(head: &[u8]) -> Option<usize> {
    (0..PACKET.min(head.len())).find(|&i| (0..3).all(|k| head.get(i + k * PACKET) == Some(&SYNC)))
}

impl Demux {
    /// The kind of sound inside, once known.
    pub fn format(&self) -> Option<Format> {
        self.audio.map(|a| a.1)
    }

    pub fn feed(&mut self, bytes: &[u8], out: &mut Vec<u8>) {
        self.left.extend_from_slice(bytes);
        let data = std::mem::take(&mut self.left);
        let mut at = 0;
        while at + PACKET <= data.len() {
            if data[at] != SYNC {
                at += 1; // lost: look for the next packet
                continue;
            }
            self.packet(&data[at..at + PACKET], out);
            at += PACKET;
        }
        self.left = data[at..].to_vec();
    }

    fn packet(&mut self, p: &[u8], out: &mut Vec<u8>) {
        let start = p[1] & 0x40 != 0;
        let pid = u16::from_be_bytes([p[1] & 0x1f, p[2]]);
        let (adaptation, has_payload) = (p[3] & 0x20 != 0, p[3] & 0x10 != 0);
        let from = if adaptation { 5 + p[4] as usize } else { 4 };
        // Damaged or scrambled packets are left out.
        if !has_payload || from >= PACKET || p[1] & 0x80 != 0 || p[3] & 0xc0 != 0 {
            return;
        }
        let payload = &p[from..];
        if pid == 0 {
            if let Some(section) = section(&mut self.pat_section, payload, start) {
                self.pmt = programs(&section);
            }
        } else if Some(pid) == self.pmt {
            if let Some(section) = section(&mut self.pmt_section, payload, start) {
                if let Some(found) = streams(&section) {
                    if self.audio != Some(found) {
                        self.started = false;
                    }
                    self.audio = Some(found);
                }
            }
        } else if self.audio.is_some_and(|a| a.0 == pid) {
            let mut payload = payload;
            if start {
                self.started = payload.len() >= 9 && payload.starts_with(&[0, 0, 1]);
                if !self.started {
                    return;
                }
                self.header_left = 9 + payload[8] as usize;
            }
            if self.started {
                let skip = self.header_left.min(payload.len());
                self.header_left -= skip;
                payload = &payload[skip..];
                out.extend_from_slice(payload);
            }
        }
    }
}

/// Puts a table together from its packets; returns it when complete.
fn section(buf: &mut Vec<u8>, payload: &[u8], start: bool) -> Option<Vec<u8>> {
    if start {
        buf.clear();
        buf.extend_from_slice(payload.get(1 + payload[0] as usize..)?);
    } else if !buf.is_empty() {
        buf.extend_from_slice(payload);
    }
    if buf.len() < 3 {
        return None;
    }
    let len = 3 + (u16::from_be_bytes([buf[1], buf[2]]) & 0xfff) as usize;
    if buf.len() < len {
        return None;
    }
    let mut whole = std::mem::take(buf);
    whole.truncate(len);
    Some(whole)
}

/// The first program's list of streams, from the program table.
fn programs(s: &[u8]) -> Option<u16> {
    let entries = s.get(8..s.len().checked_sub(4)?)?;
    entries.as_chunks::<4>().0.iter().find(|e| e[0] != 0 || e[1] != 0).map(|e| u16::from_be_bytes([e[2] & 0x1f, e[3]]))
}

/// The first stream of sound we can play, from a program's list.
fn streams(s: &[u8]) -> Option<(u16, Format)> {
    let info = (u16::from_be_bytes([*s.get(10)?, *s.get(11)?]) & 0xfff) as usize;
    let mut rest = s.get(12 + info..s.len().checked_sub(4)?)?;
    while let [kind, p1, p2, l1, l2, ..] = *rest {
        let format = match kind {
            0x0f => Some(Format::Aac),
            0x03 | 0x04 => Some(Format::Mp3),
            _ => None,
        };
        if let Some(f) = format {
            return Some((u16::from_be_bytes([p1 & 0x1f, p2]), f));
        }
        rest = rest.get(5 + (u16::from_be_bytes([l1, l2]) & 0xfff) as usize..)?;
    }
    None
}
