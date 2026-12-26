//! Live streams (internet radio): read as they arrive and never seeked. Icecast and Shoutcast
//! servers slip the name of the song on air into the audio every so many bytes ("ICY
//! metadata"); those bits are taken out here and kept as the current title. Streams that come
//! in pieces (HLS) are put together by `hls`.

use super::{hls, ts};
use parking_lot::{Condvar, Mutex};
use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::Duration;

/// Bytes kept ahead of the decoder at most; the network waits while it's full.
const CAPACITY: usize = 1 << 20;

struct State {
    data: VecDeque<u8>,
    /// The station stopped sending.
    ended: bool,
    /// Nobody listens any more: the network side stops too.
    closed: bool,
}

/// Bytes from the network thread to the decoder.
pub struct Pipe {
    state: Mutex<State>,
    cv: Condvar,
}

impl Pipe {
    pub(super) fn new() -> Arc<Pipe> {
        Arc::new(Pipe { state: Mutex::new(State { data: VecDeque::new(), ended: false, closed: false }), cv: Condvar::new() })
    }

    /// False once the decoder's end is closed.
    pub(super) fn push(&self, bytes: &[u8]) -> bool {
        let mut s = self.state.lock();
        while s.data.len() >= CAPACITY && !s.closed {
            self.cv.wait_for(&mut s, Duration::from_millis(200));
        }
        if s.closed {
            return false;
        }
        s.data.extend(bytes);
        self.cv.notify_all();
        true
    }

    pub(super) fn end(&self) {
        self.state.lock().ended = true;
        self.cv.notify_all();
    }

    pub(super) fn is_closed(&self) -> bool {
        self.state.lock().closed
    }

    /// Ends reading at once (a waiting read returns "the end").
    pub fn close(&self) {
        self.state.lock().closed = true;
        self.cv.notify_all();
    }
}

/// The decoder's end of the pipe. Its clones read on together.
#[derive(Clone)]
pub struct LiveReader {
    reading: Arc<Mutex<Reading>>,
    /// The place in the stream this reader calls its start.
    from: u64,
}

struct Reading {
    pipe: Arc<Pipe>,
    /// What was read last: decoders step back over the headers they looked at.
    recent: Vec<u8>,
    /// Where `recent` starts in the stream, and where the next read is.
    start: u64,
    pos: u64,
}

/// How far back a decoder can step.
const RECENT: usize = 128 * 1024;

impl LiveReader {
    fn new(pipe: Arc<Pipe>) -> LiveReader {
        LiveReader { reading: Arc::new(Mutex::new(Reading { pipe, recent: Vec::new(), start: 0, pos: 0 })), from: 0 }
    }

    /// Goes back to where the newest song in an Ogg stream starts, if that's a later one than
    /// this reader started at.
    pub fn to_new_song(&self) -> Option<LiveReader> {
        let mut r = self.reading.lock();
        let over = {
            let s = r.pipe.state.lock();
            s.closed || s.ended && s.data.is_empty()
        };
        // At the end of the stream the newest song is the one that was just played.
        if over && r.pos == r.start + r.recent.len() as u64 {
            return None;
        }
        let at = r.recent.windows(6).rposition(|w| w.starts_with(b"OggS\0") && w[5] & 2 != 0)?;
        let at = r.start + at as u64;
        (at > self.from).then(|| {
            r.pos = at;
            LiveReader { reading: self.reading.clone(), from: at }
        })
    }
}

impl Reading {
    fn wait(&self, buf: &mut [u8]) -> usize {
        let mut s = self.pipe.state.lock();
        loop {
            if s.closed {
                return 0;
            }
            if !s.data.is_empty() {
                let n = buf.len().min(s.data.len());
                for (b, v) in buf.iter_mut().zip(s.data.drain(..n)) {
                    *b = v;
                }
                self.pipe.cv.notify_all();
                return n;
            }
            if s.ended {
                return 0;
            }
            self.pipe.cv.wait_for(&mut s, Duration::from_millis(250));
        }
    }
}

impl Read for LiveReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.reading.lock().read(buf)
    }
}

impl Seek for LiveReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let to = match to {
            SeekFrom::Start(p) => SeekFrom::Start(self.from.saturating_add(p)),
            other => other,
        };
        self.reading.lock().seek(to)?.checked_sub(self.from).ok_or_else(|| io::ErrorKind::Unsupported.into())
    }
}

impl Reading {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let back = &self.recent[(self.pos - self.start) as usize..];
        let n = if back.is_empty() {
            let n = self.wait(buf);
            if self.recent.len() + n > 2 * RECENT {
                let drop = self.recent.len().saturating_sub(RECENT);
                self.recent.drain(..drop);
                self.start += drop as u64;
            }
            self.recent.extend_from_slice(&buf[..n]);
            n
        } else {
            let n = back.len().min(buf.len());
            buf[..n].copy_from_slice(&back[..n]);
            n
        };
        self.pos += n as u64;
        Ok(n)
    }

    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let to = match to {
            SeekFrom::Start(p) => Some(p),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
            SeekFrom::End(_) => None,
        };
        match to {
            Some(p) if (self.start..=self.start + self.recent.len() as u64).contains(&p) => {
                self.pos = p;
                Ok(p)
            }
            _ => Err(io::Error::new(io::ErrorKind::Unsupported, "a live stream can't seek")),
        }
    }
}

/// What the sound comes as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Mp3,
    Aac,
    Ogg,
    Flac,
}

pub struct Live {
    pub reader: LiveReader,
    pub pipe: Arc<Pipe>,
    pub format: Format,
    /// The song on air, when the station says.
    pub title: Arc<Mutex<Option<String>>>,
}

/// An open connection to a station.
pub struct Connection {
    /// As the station says it ("audio/mpeg", "audio/aacp", ...), lower case.
    pub content_type: String,
    /// What the station calls itself.
    pub name: Option<String>,
    /// Titles come in between the sound.
    pub has_titles: bool,
    /// The address the station answered from, after redirects.
    pub url: String,
    pub body: Box<dyn Read + Send>,
    icy: Icy,
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(15)))
        .http_status_as_error(false)
        .user_agent(USER_AGENT)
        .build()
        .into()
}

const USER_AGENT: &str = "Playr/2 (internet radio)";

/// Connects to a station.
pub fn connect(url: &str, headers: &[(String, String)]) -> Result<Connection, String> {
    use ureq::ResponseExt;
    let mut req = agent().get(url).header("Icy-MetaData", "1");
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let resp = match req.call() {
        Ok(r) => r,
        // Old Shoutcast servers answer "ICY 200 OK", which isn't HTTP.
        Err(ureq::Error::Protocol(_)) => return connect_icy(url, headers),
        Err(e) => return Err(format!("couldn't reach the station ({e})")),
    };
    let status = resp.status().as_u16();
    if status >= 400 {
        return Err(format!("the station answered HTTP {status}"));
    }
    let fields: Vec<(String, String)> =
        resp.headers().iter().map(|(k, v)| (k.as_str().to_string(), String::from_utf8_lossy(v.as_bytes()).trim().to_string())).collect();
    let at = resp.get_uri().to_string();
    Ok(Connection::new(at, &fields, Box::new(resp.into_body().into_reader())))
}

/// Connects to an old Shoutcast server: like HTTP, but for the first line of the answer.
fn connect_icy(url: &str, headers: &[(String, String)]) -> Result<Connection, String> {
    let failed = |e: io::Error| format!("couldn't reach the station ({e})");
    let u = url::Url::parse(url).map_err(|e| format!("bad address ({e})"))?;
    let (Some(host), Some(port), "http") = (u.host_str(), u.port_or_known_default(), u.scheme()) else {
        return Err("the station's answer makes no sense".into());
    };
    let addr = (host, port).to_socket_addrs().map_err(failed)?.next().ok_or("the station's address doesn't exist")?;
    let mut tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(10)).map_err(failed)?;
    // A station that sends nothing for this long is gone.
    tcp.set_read_timeout(Some(Duration::from_secs(20))).map_err(failed)?;
    let path = &u[url::Position::BeforePath..url::Position::AfterQuery];
    let mut ask = format!("GET {path} HTTP/1.0\r\nHost: {host}:{port}\r\nUser-Agent: {USER_AGENT}\r\nAccept: */*\r\nIcy-MetaData: 1\r\n");
    for (k, v) in headers {
        ask += &format!("{k}: {v}\r\n");
    }
    tcp.write_all((ask + "\r\n").as_bytes()).map_err(failed)?;
    let mut answer = BufReader::new(tcp);
    let mut lines = Vec::new();
    loop {
        let mut line = Vec::new();
        (&mut answer).take(8192).read_until(b'\n', &mut line).map_err(failed)?;
        let line = String::from_utf8_lossy(&line).trim().to_string();
        if line.is_empty() || lines.len() > 100 {
            break;
        }
        lines.push(line);
    }
    let status = lines.first().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("nothing");
    if status != "200" {
        return Err(format!("the station answered {status}"));
    }
    let fields: Vec<(String, String)> =
        lines.iter().filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_string())).collect();
    Ok(Connection::new(url.to_string(), &fields, Box::new(answer)))
}

impl Connection {
    fn new(url: String, fields: &[(String, String)], body: Box<dyn Read + Send>) -> Connection {
        let field = |name: &str| fields.iter().find(|f| f.0.eq_ignore_ascii_case(name)).map(|f| f.1.clone()).filter(|v| !v.is_empty());
        let every = field("icy-metaint").and_then(|v| v.parse::<usize>().ok()).filter(|n| *n > 0);
        Connection {
            content_type: field("content-type").unwrap_or_default().to_lowercase(),
            name: field("icy-name"),
            has_titles: every.is_some(),
            url,
            body,
            icy: Icy::new(every),
        }
    }
}

/// How much of a stream is looked at to tell what it is.
const LOOK: usize = 16 * 1024;

enum Kind {
    Plain(Format),
    /// A transport stream, starting at this byte.
    Transport(usize),
    Playlist,
}

/// Connects to a station and starts reading it on a thread of its own.
pub fn open(url: &str, headers: &[(String, String)]) -> Result<Live, String> {
    let mut conn = connect(url, headers)?;
    let title = Arc::new(Mutex::new(None));
    // The first bytes say what it is; stations aren't always right about it.
    let mut head = Vec::new();
    let mut buf = vec![0u8; 16 * 1024];
    let mut ended = false;
    let kind = loop {
        if let Some(k) = look(&head) {
            break Some(k);
        }
        if ended || head.len() >= LOOK {
            break said(&conn.content_type).map(Kind::Plain);
        }
        match conn.body.read(&mut buf) {
            Ok(0) | Err(_) => ended = true,
            Ok(n) => conn.icy.feed(&buf[..n], &mut head, &mut |t| *title.lock() = t),
        }
    };
    if head.is_empty() {
        return Err("the station sends nothing".into());
    }
    let pipe = Pipe::new();
    let format = match kind {
        Some(Kind::Playlist) => {
            let mut text = head;
            let _ = conn.body.take(2 << 20).read_to_end(&mut text);
            hls::start(&conn.url, headers, String::from_utf8_lossy(&text).into_owned(), pipe.clone())?
        }
        Some(Kind::Plain(f)) => {
            pipe.push(&head);
            pump(conn, pipe.clone(), title.clone(), None)?;
            f
        }
        Some(Kind::Transport(from)) => {
            let mut demux = ts::Demux::default();
            let mut sound = Vec::new();
            demux.feed(&head[from..], &mut sound);
            while demux.format().is_none() {
                match conn.body.read(&mut buf) {
                    Ok(n) if n > 0 && head.len() < 4 << 20 => {
                        head.extend_from_slice(&buf[..n]);
                        demux.feed(&buf[..n], &mut sound);
                    }
                    _ => return Err("there's no sound we can play in that stream".into()),
                }
            }
            let format = demux.format().unwrap_or(Format::Aac);
            pipe.push(&sound);
            pump(conn, pipe.clone(), title.clone(), Some(demux))?;
            format
        }
        None => return Err(UNKNOWN.into()),
    };
    Ok(Live { reader: LiveReader::new(pipe.clone()), pipe, format, title })
}

/// `open`'s answer for something that isn't a stream it knows (a plain audio file, say).
pub const UNKNOWN: &str = "the station sends something Playr can't play";

/// Reads the station until it stops or nobody listens any more.
fn pump(mut conn: Connection, pipe: Arc<Pipe>, title: Arc<Mutex<Option<String>>>, mut demux: Option<ts::Demux>) -> Result<(), String> {
    std::thread::Builder::new()
        .name("radio-net".into())
        .spawn(move || {
            let mut buf = vec![0u8; 16 * 1024];
            let (mut audio, mut inner) = (Vec::with_capacity(buf.len()), Vec::new());
            while let Ok(n) = conn.body.read(&mut buf) {
                if n == 0 {
                    break;
                }
                audio.clear();
                conn.icy.feed(&buf[..n], &mut audio, &mut |t| *title.lock() = t);
                if let Some(d) = &mut demux {
                    inner.clear();
                    d.feed(&audio, &mut inner);
                    std::mem::swap(&mut audio, &mut inner);
                }
                if !pipe.push(&audio) {
                    return;
                }
            }
            pipe.end();
        })
        .map(|_| ())
        .map_err(|e| format!("couldn't start reading the station ({e})"))
}

/// What a stream is, from its first bytes. A stream joined half-way starts anywhere, so MP3
/// and AAC take three frames in a row.
fn look(head: &[u8]) -> Option<Kind> {
    if head.trim_ascii_start().starts_with(b"#EXTM3U") {
        return Some(Kind::Playlist);
    }
    if head.starts_with(b"OggS") {
        return Some(Kind::Plain(Format::Ogg));
    }
    if head.starts_with(b"fLaC") {
        return Some(Kind::Plain(Format::Flac));
    }
    if let Some(at) = ts::find(head) {
        return Some(Kind::Transport(at));
    }
    if head.get(4..8) == Some(b"ftyp") {
        return None; // the sound in an MP4 file is no stream of frames
    }
    frames(head).map(Kind::Plain)
}

/// MP3 or AAC, when three frames in a row are found.
pub(super) fn frames(head: &[u8]) -> Option<Format> {
    let run = |from: usize, len: fn(&[u8]) -> Option<usize>| {
        let mut at = from;
        (0..3).all(|_| match head.get(at..).and_then(len) {
            Some(n) => {
                at += n;
                true
            }
            None => false,
        })
    };
    (0..head.len()).filter(|&i| head[i] == 0xff).find_map(|i| {
        if run(i, adts_len) {
            Some(Format::Aac)
        } else if run(i, mp3_len) {
            Some(Format::Mp3)
        } else {
            None
        }
    })
}

/// The length of the AAC frame that starts here.
fn adts_len(b: &[u8]) -> Option<usize> {
    let h = b.get(..7)?;
    let len = ((h[3] & 3) as usize) << 11 | (h[4] as usize) << 3 | (h[5] >> 5) as usize;
    (h[0] == 0xff && h[1] & 0xf6 == 0xf0 && h[2] >> 2 & 15 < 13 && len > 7).then_some(len)
}

/// The length of the MP3 (or MP2) frame that starts here.
fn mp3_len(b: &[u8]) -> Option<usize> {
    let h = b.get(..4)?;
    let (version, layer) = (h[1] >> 3 & 3, h[1] >> 1 & 3);
    if h[0] != 0xff || h[1] & 0xe0 != 0xe0 || version == 1 || !matches!(layer, 1 | 2) {
        return None;
    }
    const V1L3: [usize; 15] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
    const V1L2: [usize; 15] = [0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384];
    const V2: [usize; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
    let v1 = version == 3;
    let table = match (v1, layer) {
        (true, 1) => V1L3,
        (true, _) => V1L2,
        _ => V2,
    };
    let kbps = *table.get((h[2] >> 4) as usize).filter(|k| **k > 0)?;
    let rate = *[44_100, 48_000, 32_000].get((h[2] >> 2 & 3) as usize)? >> match version { 3 => 0, 2 => 1, _ => 2 };
    let samples = if !v1 && layer == 1 { 72 } else { 144 };
    Some(samples * kbps * 1000 / rate + (h[2] >> 1 & 1) as usize)
}

/// What the station says it sends.
fn said(content_type: &str) -> Option<Format> {
    let has = |words: &[&str]| words.iter().any(|w| content_type.contains(w));
    if has(&["aac", "adts"]) {
        Some(Format::Aac)
    } else if has(&["ogg", "opus", "vorbis"]) {
        Some(Format::Ogg)
    } else if has(&["flac"]) {
        Some(Format::Flac)
    } else if has(&["mpeg", "mp3"]) && !has(&["url"]) {
        Some(Format::Mp3)
    } else {
        None
    }
}

/// Splits a stream with ICY metadata into its audio and its titles.
struct Icy {
    /// Audio bytes between two metadata blocks (None: the station sends none).
    every: Option<usize>,
    /// Audio bytes left before the next block.
    left: usize,
    /// The block being read and its full length.
    meta: Vec<u8>,
    meta_len: Option<usize>,
}

impl Icy {
    fn new(every: Option<usize>) -> Icy {
        Icy { every, left: every.unwrap_or(0), meta: Vec::new(), meta_len: None }
    }

    fn feed(&mut self, mut bytes: &[u8], audio: &mut Vec<u8>, on_title: &mut impl FnMut(Option<String>)) {
        let Some(every) = self.every else {
            audio.extend_from_slice(bytes);
            return;
        };
        while !bytes.is_empty() {
            if let Some(len) = self.meta_len {
                let take = (len - self.meta.len()).min(bytes.len());
                self.meta.extend_from_slice(&bytes[..take]);
                bytes = &bytes[take..];
                if self.meta.len() == len {
                    if let Some(t) = stream_title(&self.meta) {
                        on_title(Some(t).filter(|t| !t.is_empty()));
                    }
                    self.meta.clear();
                    self.meta_len = None;
                    self.left = every;
                }
            } else if self.left == 0 {
                // A length byte (in 16-byte units); 0 = no news this time.
                let len = bytes[0] as usize * 16;
                bytes = &bytes[1..];
                if len == 0 {
                    self.left = every;
                } else {
                    self.meta_len = Some(len);
                }
            } else {
                let take = self.left.min(bytes.len());
                audio.extend_from_slice(&bytes[..take]);
                bytes = &bytes[take..];
                self.left -= take;
            }
        }
    }
}

/// "StreamTitle='Volbeat - Shotgun Blues';StreamUrl='';" → "Volbeat - Shotgun Blues". UTF-8,
/// or Latin-1 from older servers.
fn stream_title(meta: &[u8]) -> Option<String> {
    let meta = {
        let end = meta.iter().rposition(|&b| b != 0)?;
        &meta[..=end]
    };
    let text = match std::str::from_utf8(meta) {
        Ok(t) => t.to_string(),
        Err(_) => meta.iter().map(|&b| b as char).collect(),
    };
    let start = text.find("StreamTitle='")? + "StreamTitle='".len();
    let rest = &text[start..];
    let end = rest.find("';").or_else(|| rest.rfind('\'')).unwrap_or(rest.len());
    Some(rest[..end].trim().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(text: &str) -> Vec<u8> {
        let mut b = text.as_bytes().to_vec();
        b.resize(text.len().div_ceil(16) * 16, 0);
        let mut out = vec![(b.len() / 16) as u8];
        out.extend(b);
        out
    }

    #[test]
    fn metadata_is_taken_out_of_the_audio() {
        let mut stream = vec![1u8; 8];
        stream.extend(block("StreamTitle='Volbeat - Shotgun Blues';StreamUrl='';"));
        stream.extend([2u8; 8]);
        stream.push(0); // no news
        stream.extend([3u8; 5]);
        let mut icy = Icy::new(Some(8));
        let mut titles = Vec::new();
        let mut audio = Vec::new();
        // Fed in awkward pieces, the way the network delivers them.
        for piece in stream.chunks(3) {
            icy.feed(piece, &mut audio, &mut |t| titles.push(t));
        }
        assert_eq!(audio, [[1u8; 8].as_slice(), &[2u8; 8], &[3u8; 5]].concat());
        assert_eq!(titles, vec![Some("Volbeat - Shotgun Blues".to_string())]);
    }

    #[test]
    fn titles() {
        assert_eq!(stream_title(b"StreamTitle='';\0\0").as_deref(), Some(""));
        assert_eq!(stream_title(b"StreamTitle='Rock 'n' Roll Train';\0").as_deref(), Some("Rock 'n' Roll Train"));
        assert_eq!(stream_title(b"StreamTitle='Mot\xf6rhead - Ace';").as_deref(), Some("Motörhead - Ace"));
        assert_eq!(stream_title(b"\0\0\0"), None);
    }
}
