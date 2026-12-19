//! Live streams (internet radio): read as they arrive and never seeked. Icecast and Shoutcast
//! servers slip the name of the song on air into the audio every so many bytes ("ICY
//! metadata"); those bits are taken out here and kept as the current title.

use parking_lot::{Condvar, Mutex};
use std::collections::VecDeque;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::Arc;
use std::time::Duration;
use symphonia::core::io::MediaSource;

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
    fn new() -> Arc<Pipe> {
        Arc::new(Pipe { state: Mutex::new(State { data: VecDeque::new(), ended: false, closed: false }), cv: Condvar::new() })
    }

    /// False once the decoder's end is closed.
    fn push(&self, bytes: &[u8]) -> bool {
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

    fn end(&self) {
        self.state.lock().ended = true;
        self.cv.notify_all();
    }

    /// Ends reading at once (a waiting read returns "the end").
    pub fn close(&self) {
        self.state.lock().closed = true;
        self.cv.notify_all();
    }
}

/// The decoder's end of the pipe.
pub struct LiveReader {
    pipe: Arc<Pipe>,
}

impl Read for LiveReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let mut s = self.pipe.state.lock();
        loop {
            if s.closed {
                return Ok(0);
            }
            if !s.data.is_empty() {
                let n = buf.len().min(s.data.len());
                for (b, v) in buf.iter_mut().zip(s.data.drain(..n)) {
                    *b = v;
                }
                self.pipe.cv.notify_all();
                return Ok(n);
            }
            if s.ended {
                return Ok(0);
            }
            self.pipe.cv.wait_for(&mut s, Duration::from_millis(250));
        }
    }
}

impl Seek for LiveReader {
    fn seek(&mut self, _: SeekFrom) -> io::Result<u64> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "a live stream can't seek"))
    }
}

impl MediaSource for LiveReader {
    fn is_seekable(&self) -> bool {
        false
    }

    fn byte_len(&self) -> Option<u64> {
        None
    }
}

pub struct Live {
    pub reader: LiveReader,
    pub pipe: Arc<Pipe>,
    /// As the station says it ("audio/mpeg", "audio/aacp", ...), lower case.
    pub content_type: String,
    /// The song on air, when the station says.
    pub title: Arc<Mutex<Option<String>>>,
}

/// Connects to a station and starts reading it on a thread of its own.
pub fn open(url: &str, headers: &[(String, String)]) -> Result<Live, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(15)))
        .http_status_as_error(false)
        .user_agent("Playr/2 (internet radio)")
        .build()
        .into();
    let mut req = agent.get(url).header("Icy-MetaData", "1");
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let resp = req.call().map_err(|e| format!("couldn't reach the station ({e})"))?;
    let status = resp.status().as_u16();
    if status >= 400 {
        return Err(format!("the station answered HTTP {status}"));
    }
    let header = |name: &str| resp.headers().get(name).and_then(|v| v.to_str().ok()).map(|v| v.trim().to_string());
    let metaint = header("icy-metaint").and_then(|v| v.parse::<usize>().ok()).filter(|n| *n > 0);
    let content_type = header("content-type").unwrap_or_default().to_lowercase();
    let mut body = resp.into_body().into_reader();
    let pipe = Pipe::new();
    let title = Arc::new(Mutex::new(None));
    {
        let (pipe, title) = (pipe.clone(), title.clone());
        std::thread::Builder::new()
            .name("radio-net".into())
            .spawn(move || {
                let mut icy = Icy::new(metaint);
                let mut buf = vec![0u8; 16 * 1024];
                let mut audio = Vec::with_capacity(buf.len());
                loop {
                    match body.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            audio.clear();
                            icy.feed(&buf[..n], &mut audio, &mut |t| *title.lock() = t);
                            if !pipe.push(&audio) {
                                return;
                            }
                        }
                    }
                }
                pipe.end();
            })
            .map_err(|e| format!("couldn't start reading the station ({e})"))?;
    }
    Ok(Live { reader: LiveReader { pipe: pipe.clone() }, pipe, content_type, title })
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
    let meta = match meta.iter().rposition(|&b| b != 0) {
        Some(end) => &meta[..=end],
        None => return None,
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
