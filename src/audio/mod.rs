//! The audio engine: a decoder thread feeding a small buffer that the sound card's callback
//! plays from. Nothing here touches the interface; it is woken through `waker` when something
//! happens that the player has to react to (a song ended, failed, or finished loading).

mod decoder;
mod ffmpeg;
mod http;
mod live;
mod output;

pub use decoder::{read_clip, Source};
pub use http::StreamInfo;

use parking_lot::Mutex;
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::Arc;

/// Samples kept for the visualizer (mono, at the output rate).
pub const VIZ_LEN: usize = 4096;
/// Seconds of a live stream kept, to recognise the song on air.
pub const RECENT_SECS: f64 = 12.0;

/// State shared by the decoder thread, the sound card callback and the engine's owner.
pub(crate) struct Shared {
    /// Interleaved samples at the output rate and channel count, ready to play.
    pub buf: VecDeque<f32>,
    pub out_rate: u32,
    pub out_channels: usize,
    /// Song position (seconds) of the first sample put into `buf` after the last flush.
    pub base: f64,
    /// Frames played since the last flush.
    pub consumed: u64,
    pub duration: Option<f64>,
    pub playing: bool,
    /// The decoder has produced everything (the song ends when `buf` runs dry).
    pub eof: bool,
    /// Waiting for data (stream starting, network) while playing.
    pub starving: bool,
    pub volume: f32,
    pub viz: Box<[f32; VIZ_LEN]>,
    pub viz_pos: usize,
    /// A track is loaded (otherwise the output just plays silence).
    pub loaded: bool,
    /// Bumped on every flush, so the decoder can drop samples decoded for the old position.
    pub gen: u64,
    /// Stops the live stream that's playing, even while it waits on the network.
    pub interrupt: Option<Arc<dyn Fn() + Send + Sync>>,
    /// The song on air, when the live stream says.
    pub live_title: Option<Arc<Mutex<Option<String>>>>,
    /// The last `RECENT_SECS` heard (mono), kept while a live stream plays.
    pub recent: Option<VecDeque<f32>>,
}

impl Shared {
    pub fn position(&self) -> f64 {
        self.base + self.consumed as f64 / self.out_rate.max(1) as f64
    }

    pub fn flush(&mut self, base: f64) {
        self.buf.clear();
        self.base = base;
        self.consumed = 0;
        self.eof = false;
        self.gen += 1;
    }

    /// Stops the live stream (if one plays) and forgets its title and sound.
    pub fn end_live(&mut self) {
        if let Some(stop) = self.interrupt.take() {
            stop();
        }
        self.live_title = None;
        self.recent = None;
    }
}

#[derive(Debug, Clone)]
pub enum AudioEvent {
    /// The song is open and decoding; `duration` if known.
    Loaded { token: u64, duration: Option<f64> },
    /// The song played to its end.
    Ended { token: u64 },
    Failed { token: u64, message: String },
}

pub(crate) enum Cmd {
    Load { token: u64, source: Source, start: f64 },
    Seek(f64),
    Stop,
}

type Waker = Arc<dyn Fn() + Send + Sync>;

pub struct Engine {
    shared: Arc<Mutex<Shared>>,
    cmd: mpsc::Sender<Cmd>,
    events: Arc<Mutex<Vec<AudioEvent>>>,
    token: AtomicU64,
    output: output::Output,
}

impl Engine {
    pub fn new(waker: impl Fn() + Send + Sync + 'static) -> Engine {
        let waker: Waker = Arc::new(waker);
        let shared = Arc::new(Mutex::new(Shared {
            buf: VecDeque::new(),
            out_rate: 48_000,
            out_channels: 2,
            base: 0.0,
            consumed: 0,
            duration: None,
            playing: false,
            eof: false,
            starving: false,
            volume: 1.0,
            viz: Box::new([0.0; VIZ_LEN]),
            viz_pos: 0,
            loaded: false,
            gen: 0,
            interrupt: None,
            live_title: None,
            recent: None,
        }));
        let events = Arc::new(Mutex::new(Vec::new()));
        let (tx, rx) = mpsc::channel();
        let output = output::Output::start(shared.clone(), tx.clone());
        decoder::spawn(shared.clone(), rx, events.clone(), waker);
        Engine { shared, cmd: tx, events, token: AtomicU64::new(0), output }
    }

    /// Where ffmpeg is (used for formats the built-in decoders can't read).
    pub fn set_ffmpeg(&self, path: Option<PathBuf>) {
        *ffmpeg::FFMPEG.lock() = path;
    }

    /// Opens a song (paused unless `play`), starting `start` seconds in. Returns a token that
    /// the events for this song carry.
    pub fn load(&self, source: Source, start: f64, play: bool) -> u64 {
        let token = self.token.fetch_add(1, Ordering::SeqCst) + 1;
        {
            let mut s = self.shared.lock();
            // A radio waiting on the network would hold up the decoder: stop it now.
            s.end_live();
            s.flush(start);
            s.duration = source.duration_hint();
            s.loaded = true;
            s.playing = play;
            s.starving = play;
        }
        if play {
            self.output.resume();
        }
        let _ = self.cmd.send(Cmd::Load { token, source, start });
        token
    }

    pub fn play(&self) {
        let mut s = self.shared.lock();
        if !s.loaded {
            return;
        }
        s.playing = true;
        drop(s);
        self.output.resume();
    }

    pub fn pause(&self) {
        self.shared.lock().playing = false;
    }

    pub fn stop(&self) {
        {
            let mut s = self.shared.lock();
            s.end_live();
            s.playing = false;
            s.loaded = false;
            s.flush(0.0);
            s.duration = None;
        }
        let _ = self.cmd.send(Cmd::Stop);
    }

    pub fn seek(&self, secs: f64) {
        let secs = secs.max(0.0);
        {
            let mut s = self.shared.lock();
            if !s.loaded {
                return;
            }
            // Jump the clock now so the interface doesn't flicker back while the decoder catches up.
            s.flush(secs);
            s.starving = s.playing;
        }
        let _ = self.cmd.send(Cmd::Seek(secs));
    }

    /// Volume as an exact gain: 1.0 = 100 %, up to 3.0.
    pub fn set_volume(&self, v: f32) {
        self.shared.lock().volume = v.clamp(0.0, 3.0);
    }

    pub fn position(&self) -> f64 {
        let s = self.shared.lock();
        let p = s.position();
        match s.duration {
            Some(d) if d > 0.0 => p.min(d),
            _ => p,
        }
    }

    pub fn duration(&self) -> Option<f64> {
        self.shared.lock().duration
    }

    /// Playing but waiting for data (loading, buffering a stream).
    pub fn is_starving(&self) -> bool {
        let s = self.shared.lock();
        s.playing && s.starving
    }

    /// The most recent samples heard, oldest first (for the visualizer).
    pub fn recent_samples(&self, out: &mut [f32; VIZ_LEN]) -> u32 {
        let s = self.shared.lock();
        let (a, b) = s.viz.split_at(s.viz_pos);
        out[..b.len()].copy_from_slice(b);
        out[b.len()..].copy_from_slice(a);
        s.out_rate
    }

    /// The song on air, as the live stream playing says it.
    pub fn live_title(&self) -> Option<String> {
        let title = self.shared.lock().live_title.clone()?;
        let t = title.lock().clone();
        t
    }

    /// What was heard of the live stream lately (mono) and its sample rate.
    pub fn recent_audio(&self) -> (Vec<f32>, u32) {
        let s = self.shared.lock();
        (s.recent.as_ref().map(|r| r.iter().copied().collect()).unwrap_or_default(), s.out_rate)
    }

    /// Seconds of a live stream heard so far (up to `RECENT_SECS`).
    pub fn recent_secs(&self) -> f64 {
        let s = self.shared.lock();
        s.recent.as_ref().map_or(0.0, |r| r.len() as f64 / s.out_rate.max(1) as f64)
    }

    pub fn drain_events(&self) -> Vec<AudioEvent> {
        std::mem::take(&mut *self.events.lock())
    }
}
