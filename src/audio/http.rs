//! A seekable, progressively downloaded stream (online songs). A background thread fetches the
//! file in 1 MB pieces with HTTP ranges — the piece being read first, then the rest in order —
//! and reads block until their bytes have arrived.

use parking_lot::{Condvar, Mutex};
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use symphonia::core::io::MediaSource;

const PIECE: u64 = 1024 * 1024;

#[derive(Clone, Debug)]
pub struct StreamInfo {
    pub url: String,
    pub headers: Vec<(String, String)>,
    /// Total size, if known up front.
    pub size: Option<u64>,
    /// Container extension ("m4a", "webm", ...), a hint for the demuxer.
    pub ext: String,
}

struct State {
    data: Vec<u8>,
    have: Vec<bool>,
    /// Piece the reader is waiting for (fetched next).
    wanted: Option<usize>,
    error: Option<String>,
}

struct Inner {
    info: StreamInfo,
    size: u64,
    state: Mutex<State>,
    cv: Condvar,
    closed: AtomicBool,
}

pub struct HttpSource {
    inner: Arc<Inner>,
    pos: u64,
    /// Stops the download when the last reader is gone.
    readers: Arc<Readers>,
}

struct Readers(Arc<Inner>);

fn fetch(info: &StreamInfo, start: u64, end: u64) -> Result<(Vec<u8>, Option<u64>), String> {
    let agent = crate::net::agent();
    let mut last = String::new();
    for attempt in 0..3 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(400 * attempt));
        }
        let mut req = agent.get(&info.url);
        for (k, v) in &info.headers {
            req = req.header(k.as_str(), v.as_str());
        }
        let resp = req.header("Range", format!("bytes={start}-{end}")).call();
        match resp {
            Ok(mut r) => {
                let status = r.status().as_u16();
                if status != 200 && status != 206 {
                    last = format!("HTTP {status}");
                    if status == 403 || status == 410 {
                        break;
                    }
                    continue;
                }
                let total = r
                    .headers()
                    .get("content-range")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.rsplit('/').next())
                    .and_then(|t| t.parse::<u64>().ok());
                match r.body_mut().with_config().limit(PIECE + 1024).read_to_vec() {
                    Ok(data) => return Ok((data, total)),
                    Err(e) => last = e.to_string(),
                }
            }
            Err(e) => last = e.to_string(),
        }
    }
    Err(format!("couldn't stream the song ({last})"))
}

impl HttpSource {
    /// Fetches the first piece (to learn the size) and starts downloading the rest.
    pub fn open(info: StreamInfo) -> Result<HttpSource, String> {
        let (first, total) = fetch(&info, 0, PIECE - 1)?;
        let size = total.or(info.size).unwrap_or(first.len() as u64);
        let pieces = size.div_ceil(PIECE) as usize;
        let mut data = vec![0u8; size as usize];
        let n = first.len().min(data.len());
        data[..n].copy_from_slice(&first[..n]);
        let mut have = vec![false; pieces.max(1)];
        have[0] = true;
        let inner = Arc::new(Inner {
            info,
            size,
            state: Mutex::new(State { data, have, wanted: None, error: None }),
            cv: Condvar::new(),
            closed: AtomicBool::new(false),
        });
        let worker = inner.clone();
        std::thread::Builder::new()
            .name("stream-fetch".into())
            .spawn(move || download(worker))
            .map_err(|e| e.to_string())?;
        Ok(HttpSource { readers: Arc::new(Readers(inner.clone())), inner, pos: 0 })
    }

    /// Another reader of the same download, at its start.
    pub fn again(&self) -> HttpSource {
        HttpSource { inner: self.inner.clone(), pos: 0, readers: self.readers.clone() }
    }
}

fn download(inner: Arc<Inner>) {
    loop {
        if inner.closed.load(Ordering::SeqCst) {
            return;
        }
        let next = {
            let mut st = inner.state.lock();
            let wanted = st.wanted.take().filter(|&w| !st.have[w]);
            match wanted.or_else(|| st.have.iter().position(|h| !h)) {
                Some(p) => p,
                None => return, // everything downloaded
            }
        };
        let start = next as u64 * PIECE;
        let end = (start + PIECE).min(inner.size) - 1;
        match fetch(&inner.info, start, end) {
            Ok((bytes, _)) => {
                let mut st = inner.state.lock();
                let s = start as usize;
                let n = bytes.len().min(st.data.len() - s);
                st.data[s..s + n].copy_from_slice(&bytes[..n]);
                st.have[next] = true;
                inner.cv.notify_all();
            }
            Err(e) => {
                inner.state.lock().error = Some(e);
                inner.cv.notify_all();
                return;
            }
        }
    }
}

impl Drop for Readers {
    fn drop(&mut self) {
        self.0.closed.store(true, Ordering::SeqCst);
        self.0.cv.notify_all();
    }
}

impl Read for HttpSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.inner.size || buf.is_empty() {
            return Ok(0);
        }
        let piece = (self.pos / PIECE) as usize;
        let mut st = self.inner.state.lock();
        while !st.have[piece] {
            if let Some(e) = &st.error {
                return Err(io::Error::other(e.clone()));
            }
            if self.inner.closed.load(Ordering::SeqCst) {
                return Err(io::Error::other("stream closed"));
            }
            st.wanted = Some(piece);
            self.inner.cv.wait_for(&mut st, Duration::from_millis(250));
        }
        let piece_end = ((piece as u64 + 1) * PIECE).min(self.inner.size);
        let n = (buf.len() as u64).min(piece_end - self.pos) as usize;
        let s = self.pos as usize;
        buf[..n].copy_from_slice(&st.data[s..s + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for HttpSource {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let size = self.inner.size as i64;
        let new = match to {
            SeekFrom::Start(p) => p as i64,
            SeekFrom::End(d) => size + d,
            SeekFrom::Current(d) => self.pos as i64 + d,
        };
        if new < 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "seek before start"));
        }
        self.pos = new as u64;
        Ok(self.pos)
    }
}

impl MediaSource for HttpSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.inner.size)
    }
}
