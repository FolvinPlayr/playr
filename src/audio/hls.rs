//! Stations that send their sound in pieces (HLS, ".m3u8"): a playlist names the newest pieces
//! and is asked for again and again. The sound inside the pieces is put back together into one
//! stream for the decoder.

use super::live::{frames, Format, Pipe};
use super::{fmp4, ts};
use aes::cipher::{generic_array::GenericArray, BlockDecrypt, KeyInit};
use std::collections::HashMap;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use url::Url;

/// Pieces from the newest one back that playing starts at.
const FROM_LIVE: usize = 3;
/// Failures in a row before the station counts as gone.
const TRIES: u32 = 5;
/// The largest piece taken.
const MAX_PIECE: u64 = 64 << 20;

struct Web {
    agent: ureq::Agent,
    headers: Vec<(String, String)>,
}

impl Web {
    fn get(&self, url: &Url, range: Option<(u64, u64)>) -> Result<(Vec<u8>, Url), String> {
        use ureq::ResponseExt;
        let mut req = self.agent.get(url.as_str());
        for (k, v) in &self.headers {
            req = req.header(k.as_str(), v.as_str());
        }
        if let Some((from, len)) = range {
            req = req.header("Range", format!("bytes={from}-{}", from + len.max(1) - 1));
        }
        let mut resp = req.call().map_err(|e| format!("couldn't reach the station ({e})"))?;
        if !resp.status().is_success() {
            return Err(format!("the station answered HTTP {}", resp.status().as_u16()));
        }
        let at = Url::parse(&resp.get_uri().to_string()).unwrap_or_else(|_| url.clone());
        let whole = resp.status().as_u16() == 200;
        let mut data = resp.body_mut().with_config().limit(MAX_PIECE).read_to_vec().map_err(|e| format!("the station broke off ({e})"))?;
        if let (Some((from, len)), true) = (range, whole) {
            // The server sent the whole file instead of the part.
            data = data.get(from as usize..((from + len) as usize).min(data.len())).unwrap_or_default().to_vec();
        }
        Ok((data, at))
    }
}

// ---------------------------------------------------------------------------------------------
// Playlists

#[derive(Clone, Debug, PartialEq)]
struct Key {
    url: Url,
    iv: Option<u128>,
}

#[derive(Clone, Debug, PartialEq)]
struct Piece {
    number: u64,
    url: Url,
    range: Option<(u64, u64)>,
    key: Option<Key>,
    /// Where the piece describing the stream is (MP4 pieces).
    init: Option<(Url, Option<(u64, u64)>)>,
}

#[derive(Debug, Default)]
struct Playlist {
    pieces: Vec<Piece>,
    /// Seconds a piece lasts at most.
    target: f64,
    /// No more pieces will come.
    ended: bool,
}

/// `A=1,B="x,y"` as its names and values.
fn attributes(text: &str) -> HashMap<&str, &str> {
    let mut out = HashMap::new();
    let mut rest = text;
    while let Some((name, value)) = rest.split_once('=') {
        let (value, after) = match value.strip_prefix('"') {
            Some(v) => v.split_once('"').unwrap_or((v, "")),
            None => value.split_at(value.find(',').unwrap_or(value.len())),
        };
        out.insert(name.trim(), value.trim());
        rest = after.trim_start_matches(|c| c != ',').trim_start_matches(',');
    }
    out
}

/// "length@start"; without a start it follows the piece before.
fn byte_range(text: &str, after: u64) -> Option<(u64, u64)> {
    let (len, from) = text.trim().split_once('@').map_or((text.trim(), None), |(l, f)| (l, Some(f)));
    Some((from.map_or(Some(after), |f| f.parse().ok())?, len.parse().ok()?))
}

fn playlist(text: &str, base: &Url) -> Result<Playlist, String> {
    let mut out = Playlist { target: 6.0, ..Default::default() };
    let (mut number, mut key, mut init, mut range, mut after) = (0u64, None, None, None, 0u64);
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(v) = line.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            number = v.trim().parse().unwrap_or(0);
        } else if let Some(v) = line.strip_prefix("#EXT-X-TARGETDURATION:") {
            out.target = v.trim().parse().unwrap_or(6.0f64).clamp(1.0, 60.0);
        } else if line.starts_with("#EXT-X-ENDLIST") {
            out.ended = true;
        } else if let Some(v) = line.strip_prefix("#EXT-X-KEY:") {
            let a = attributes(v);
            key = match a.get("METHOD").copied() {
                None | Some("NONE") => None,
                Some("AES-128") => {
                    let url = a.get("URI").and_then(|u| base.join(u).ok()).ok_or("the station's playlist is broken")?;
                    let iv = a.get("IV").and_then(|v| u128::from_str_radix(v.trim_start_matches("0x").trim_start_matches("0X"), 16).ok());
                    Some(Key { url, iv })
                }
                Some(_) => return Err("the station's sound is locked".into()),
            };
        } else if let Some(v) = line.strip_prefix("#EXT-X-MAP:") {
            let a = attributes(v);
            let r = a.get("BYTERANGE").and_then(|r| byte_range(r, 0));
            init = a.get("URI").and_then(|u| base.join(u).ok()).map(|u| (u, r));
        } else if let Some(v) = line.strip_prefix("#EXT-X-BYTERANGE:") {
            range = byte_range(v, after);
        } else if !line.starts_with('#') {
            let url = base.join(line).map_err(|_| "the station's playlist is broken")?;
            after = range.map_or(0, |(from, len): (u64, u64)| from.saturating_add(len));
            out.pieces.push(Piece { number, url, range: range.take(), key: key.clone(), init: init.clone() });
            number += 1;
        }
    }
    Ok(out)
}

/// Picks one of the streams a station offers: the best that is only sound; otherwise a video
/// with decent sound that isn't larger than it needs to be.
fn choose(text: &str, base: &Url) -> Option<Url> {
    struct Offer<'a> {
        url: Url,
        bandwidth: u64,
        video: bool,
        group: Option<&'a str>,
    }
    let mut offers: Vec<Offer> = Vec::new();
    let mut sound: HashMap<&str, Url> = HashMap::new();
    let mut next = None;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(v) = line.strip_prefix("#EXT-X-STREAM-INF:") {
            next = Some(attributes(v));
        } else if let Some(v) = line.strip_prefix("#EXT-X-MEDIA:") {
            let a = attributes(v);
            if let (Some(&"AUDIO"), Some(group), Some(url)) = (a.get("TYPE"), a.get("GROUP-ID"), a.get("URI").and_then(|u| base.join(u).ok())) {
                if a.get("DEFAULT") == Some(&"YES") || !sound.contains_key(group) {
                    sound.insert(group, url);
                }
            }
        } else if !line.starts_with('#') {
            let (Some(a), Ok(url)) = (next.take(), base.join(line)) else { continue };
            let codecs = a.get("CODECS").copied().unwrap_or("");
            let has = |words: &[&str]| words.iter().any(|w| codecs.contains(w));
            if has(&["ac-3", "ec-3", "opus"]) && !has(&["mp4a"]) {
                continue;
            }
            offers.push(Offer {
                url,
                bandwidth: a.get("BANDWIDTH").and_then(|b| b.parse().ok()).unwrap_or(0),
                video: a.contains_key("RESOLUTION") || has(&["avc", "hvc", "hev", "vp0", "vp9", "av01", "dvh"]),
                group: a.get("AUDIO").copied(),
            });
        }
    }
    offers.sort_by_key(|o| o.bandwidth);
    let only_sound = offers.iter().rfind(|o| !o.video);
    let video = offers.iter().find(|o| o.video && o.bandwidth >= 700_000).or_else(|| offers.iter().rfind(|o| o.video));
    // A few kbit/s of sound next to a video is for weak connections.
    if let Some(o) = only_sound.filter(|o| o.bandwidth >= 96_000 || video.is_none()) {
        return Some(o.group.and_then(|g| sound.get(g)).unwrap_or(&o.url).clone());
    }
    let best = offers.iter().rfind(|o| o.video)?;
    match best.group.and_then(|g| sound.get(g)) {
        Some(url) => Some(url.clone()),
        None => video.map(|o| o.url.clone()),
    }
}

// ---------------------------------------------------------------------------------------------
// Pieces

/// Takes the sound out of the pieces.
#[derive(Default)]
struct Unpacker {
    ts: ts::Demux,
    init_from: Option<(Url, Option<(u64, u64)>)>,
    init: Option<fmp4::Init>,
    keys: HashMap<Url, [u8; 16]>,
}

impl Unpacker {
    /// The sound in one piece, and what it is.
    fn piece(&mut self, web: &Web, piece: &Piece) -> Result<(Format, Vec<u8>), String> {
        let mut out = Vec::new();
        if piece.init != self.init_from {
            self.init = match &piece.init {
                Some((url, range)) => {
                    let init = fmp4::init(&web.get(url, *range)?.0).ok_or("the station sends something Playr can't play")?;
                    out.extend_from_slice(&init.head);
                    Some(init)
                }
                None => None,
            };
            self.init_from = piece.init.clone();
        }
        let mut data = web.get(&piece.url, piece.range)?.0;
        if let Some(key) = &piece.key {
            let k = match self.keys.get(&key.url) {
                Some(k) => *k,
                None => {
                    let k: [u8; 16] = web.get(&key.url, None)?.0.try_into().map_err(|_| "the station's sound is locked")?;
                    self.keys.insert(key.url.clone(), k);
                    k
                }
            };
            unlock(&k, key.iv.unwrap_or(piece.number as u128), &mut data);
        }
        if let Some(init) = &self.init {
            init.segment(&data, &mut out);
            return Ok((init.format, out));
        }
        if let Some(from) = ts::find(&data) {
            self.ts.feed(&data[from..], &mut out);
            return Ok((self.ts.format().ok_or("there's no sound we can play in that stream")?, out));
        }
        // Plain AAC or MP3, after a tag that says what time it is.
        let sound = &data[id3_len(&data).min(data.len())..];
        out.extend_from_slice(sound);
        Ok((frames(sound).ok_or("the station sends something Playr can't play")?, out))
    }
}

fn id3_len(data: &[u8]) -> usize {
    match data {
        [b'I', b'D', b'3', _, _, _, a, b, c, d, ..] => 10 + [a, b, c, d].iter().fold(0usize, |n, x| n << 7 | (**x & 0x7f) as usize),
        _ => 0,
    }
}

/// AES-128 in CBC mode, with the padding at the end taken off.
fn unlock(key: &[u8; 16], iv: u128, data: &mut Vec<u8>) {
    let aes = aes::Aes128::new(GenericArray::from_slice(key));
    let mut before = iv.to_be_bytes();
    for block in data.as_chunks_mut::<16>().0 {
        let locked = *block;
        aes.decrypt_block(GenericArray::from_mut_slice(block));
        block.iter_mut().zip(before).for_each(|(b, x)| *b ^= x);
        before = locked;
    }
    let pad = data.last().map_or(0, |p| *p as usize);
    if (1..=16).contains(&pad) && pad <= data.len() {
        data.truncate(data.len() - pad);
    }
}

// ---------------------------------------------------------------------------------------------
// Reading along

/// Starts reading the station whose playlist this is; returns what its sound comes as.
pub fn start(url: &str, headers: &[(String, String)], text: String, pipe: Arc<Pipe>) -> Result<Format, String> {
    let mut url = Url::parse(url).map_err(|e| format!("bad address ({e})"))?;
    let agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(30)))
        .http_status_as_error(false)
        .user_agent("Playr/2 (internet radio)")
        .build();
    let web = Web { agent: agent.into(), headers: headers.to_vec() };
    let mut text = text;
    if text.contains("#EXT-X-STREAM-INF") {
        let chosen = choose(&text, &url).ok_or("there's no sound we can play in that stream")?;
        let (data, at) = web.get(&chosen, None)?;
        url = at;
        text = String::from_utf8_lossy(&data).into_owned();
    }
    let first = playlist(&text, &url)?;
    let (tx, rx) = mpsc::channel();
    let wait = pipe.clone();
    std::thread::Builder::new()
        .name("radio-net".into())
        .spawn(move || {
            follow(&web, &url, first, &pipe, &tx);
            pipe.end();
        })
        .map_err(|e| format!("couldn't start reading the station ({e})"))?;
    match rx.recv_timeout(Duration::from_secs(30)) {
        Ok(r) => r,
        Err(_) => {
            wait.close();
            Err("the station sends nothing".into())
        }
    }
}

fn follow(web: &Web, url: &Url, mut list: Playlist, pipe: &Pipe, started: &mpsc::Sender<Result<Format, String>>) {
    let mut unpacker = Unpacker::default();
    let mut format = None;
    let mut next = match list.ended {
        true => list.pieces.first().map(|p| p.number),
        false => list.pieces.iter().rev().take(FROM_LIVE).next_back().map(|p| p.number),
    };
    let mut failed = 0;
    loop {
        let asked = Instant::now();
        // The station started counting anew.
        if let (Some(n), Some(last)) = (next, list.pieces.last()) {
            if last.number + 1 < n {
                next = list.pieces.iter().rev().take(FROM_LIVE).next_back().map(|p| p.number);
            }
        }
        let new: Vec<&Piece> = list.pieces.iter().filter(|p| next.is_none_or(|n| p.number >= n)).collect();
        let any = !new.is_empty();
        for piece in new {
            if pipe.is_closed() {
                return;
            }
            next = Some(piece.number + 1);
            let sound = unpacker.piece(web, piece).or_else(|_| unpacker.piece(web, piece));
            match sound {
                Ok((f, sound)) => {
                    if format.is_none() {
                        format = Some(f);
                        let _ = started.send(Ok(f));
                    }
                    if format != Some(f) || !pipe.push(&sound) {
                        return;
                    }
                    failed = 0;
                }
                Err(e) => {
                    failed += 1;
                    if failed >= TRIES || (format.is_none() && list.ended) {
                        let _ = started.send(Err(e));
                        return;
                    }
                }
            }
        }
        if list.ended {
            return;
        }
        // Ask again when the next piece should be there.
        let wait = Duration::from_secs_f64(if any { list.target } else { list.target / 2.0 });
        while asked.elapsed() < wait {
            if pipe.is_closed() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        match web.get(url, None).and_then(|(data, at)| playlist(&String::from_utf8_lossy(&data), &at)) {
            Ok(l) => {
                list = l;
                failed = 0;
            }
            Err(e) => {
                list.pieces.clear();
                failed += 1;
                if failed >= TRIES {
                    let _ = started.send(Err(e));
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Url {
        Url::parse("https://radio.example/live/index.m3u8?token=1").unwrap()
    }

    #[test]
    fn media_playlists() {
        let text = "#EXTM3U\n#EXT-X-TARGETDURATION:10\n#EXT-X-MEDIA-SEQUENCE:41\n#EXT-X-MAP:URI=\"init.mp4\",BYTERANGE=\"600@0\"\n#EXTINF:9.9,\n#EXT-X-BYTERANGE:1000@600\na.mp4\n#EXT-X-KEY:METHOD=AES-128,URI=\"k?a=1,2\",IV=0x10\n#EXTINF:9.9,Song, by someone\n#EXT-X-BYTERANGE:500\na.mp4\n#EXT-X-KEY:METHOD=NONE\n#EXTINF:3,\n/c.ts\n";
        let p = playlist(text, &base()).unwrap();
        assert_eq!((p.target, p.ended, p.pieces.len()), (10.0, false, 3));
        assert_eq!(p.pieces[0].number, 41);
        assert_eq!(p.pieces[0].range, Some((600, 1000)));
        assert_eq!(p.pieces[0].init.as_ref().unwrap().1, Some((0, 600)));
        assert_eq!(p.pieces[1].range, Some((1600, 500)));
        assert_eq!(p.pieces[1].key, Some(Key { url: Url::parse("https://radio.example/live/k?a=1,2").unwrap(), iv: Some(16) }));
        assert_eq!(p.pieces[2].url.as_str(), "https://radio.example/c.ts");
        assert_eq!((p.pieces[2].key.clone(), p.pieces[2].range), (None, None));
        assert!(playlist("#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"x\"\na.ts", &base()).is_err());
    }

    #[test]
    fn picks_a_stream() {
        let pick = |t: &str| choose(t, &base()).map(|u| u.path().rsplit('/').next().unwrap().to_string());
        // Radio: the best sound.
        let radio = "#EXT-X-STREAM-INF:BANDWIDTH=64000,CODECS=\"mp4a.40.5\"\nlo.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=320000,CODECS=\"mp4a.40.2\"\nhi.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=128000\nmid.m3u8\n";
        assert_eq!(pick(radio).as_deref(), Some("hi.m3u8"));
        // Video with sound inside: not the largest picture, nor the poorest sound.
        let video = "#EXT-X-STREAM-INF:BANDWIDTH=290000,RESOLUTION=256x144,CODECS=\"avc1.4d400c,mp4a.40.5\"\n91\n#EXT-X-STREAM-INF:BANDWIDTH=1200000,RESOLUTION=640x360\n93\n#EXT-X-STREAM-INF:BANDWIDTH=5000000,RESOLUTION=1920x1080\n96\n";
        assert_eq!(pick(video).as_deref(), Some("93"));
        // Video with its sound apart.
        let apart = "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"x\",URI=\"sound.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=5000000,RESOLUTION=1x1,AUDIO=\"a\"\nv.m3u8\n";
        assert_eq!(pick(apart).as_deref(), Some("sound.m3u8"));
    }

    #[test]
    fn unlocks() {
        // The example in RFC 3602, case 1, with its missing padding left as it is.
        let hex = |s: &str| u128::from_str_radix(s, 16).unwrap();
        let mut data = hex("e353779c1079aeb82708942dbe77181a").to_be_bytes().to_vec();
        unlock(&hex("06a9214036b8a15b512e03d534120006").to_be_bytes(), hex("3dafba429d9eb430b422da802c9fac41"), &mut data);
        assert_eq!(data, b"Single block msg");
    }
}
