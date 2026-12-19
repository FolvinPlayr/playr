//! The decoder thread: opens songs, decodes them a little ahead of playback, converts them to
//! the sound card's rate and channel layout, and reports when a song loads, fails or ends.

use super::ffmpeg::{self, FfmpegStream};
use super::http::{HttpSource, StreamInfo};
use super::{live, AudioEvent, Cmd, Shared, Waker};
use parking_lot::Mutex;
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Resampler};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::time::Duration;
use symphonia::core::codecs::audio::{AudioDecoder, AudioDecoderOptions};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{Time, TimeBase};

/// How much decoded audio is kept ready ahead of the sound card (seconds).
const AHEAD_SECS: f64 = 1.0;
const RESAMPLE_CHUNK: usize = 1024;

pub enum Source {
    File { path: PathBuf, duration: Option<f64> },
    Stream { info: StreamInfo, duration: Option<f64> },
    /// A live stream (radio): no length, no seeking. `ffmpeg`: let ffmpeg read it (HLS,
    /// YouTube live), otherwise Playr reads it and picks up the titles of the songs on air.
    Live { url: String, headers: Vec<(String, String)>, ffmpeg: bool },
}

impl Source {
    pub fn duration_hint(&self) -> Option<f64> {
        match self {
            Source::File { duration, .. } | Source::Stream { duration, .. } => duration.filter(|d| *d > 0.0),
            Source::Live { .. } => None,
        }
    }
}

pub fn spawn(shared: Arc<Mutex<Shared>>, rx: mpsc::Receiver<Cmd>, events: Arc<Mutex<Vec<AudioEvent>>>, waker: Waker) {
    std::thread::Builder::new()
        .name("audio-decode".into())
        .spawn(move || Decoder { shared, events, waker, cur: None }.run(rx))
        .expect("spawn decoder thread");
}

struct Decoder {
    shared: Arc<Mutex<Shared>>,
    events: Arc<Mutex<Vec<AudioEvent>>>,
    waker: Waker,
    cur: Option<Playing>,
}

struct Playing {
    token: u64,
    source: Source,
    reader: Reader,
    conv: Converter,
    /// Everything decoded; waiting for the buffer to play out.
    finished: bool,
    /// The buffer generation our samples belong to (see `Shared::gen`).
    gen: u64,
}

impl Decoder {
    fn emit(&self, e: AudioEvent) {
        self.events.lock().push(e);
        (self.waker)();
    }

    fn run(mut self, rx: mpsc::Receiver<Cmd>) {
        loop {
            let busy = self.cur.as_ref().is_some_and(|p| !p.finished) && self.wants_more();
            let cmd = if busy {
                match rx.try_recv() {
                    Ok(c) => Some(c),
                    Err(mpsc::TryRecvError::Empty) => None,
                    Err(mpsc::TryRecvError::Disconnected) => return,
                }
            } else {
                // Nothing to decode right now: sleep until a command or the buffer drains a bit.
                let wait = if self.shared.lock().playing { 15 } else { 120 };
                match rx.recv_timeout(Duration::from_millis(wait)) {
                    Ok(c) => Some(c),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
            };
            if let Some(cmd) = cmd {
                self.handle(cmd);
                continue;
            }
            if busy {
                self.decode_some();
            } else {
                self.check_ended();
            }
        }
    }

    fn wants_more(&self) -> bool {
        let s = self.shared.lock();
        (s.buf.len() as f64) < AHEAD_SECS * s.out_rate as f64 * s.out_channels as f64
    }

    fn handle(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Stop => self.cur = None,
            Cmd::Load { token, source, start } => {
                self.cur = None;
                let (rate, channels) = {
                    let mut s = self.shared.lock();
                    s.end_live();
                    (s.out_rate, s.out_channels)
                };
                let opened = match &source {
                    Source::Live { .. } => open_live(&source, rate, channels, &self.shared),
                    _ => open(&source, start, rate, channels),
                };
                match opened {
                    Ok((reader, duration, actual)) => {
                        let conv = Converter::new(reader.rate(rate), reader.channels(channels), rate, channels);
                        let duration = duration.or(source.duration_hint());
                        let gen = {
                            let mut s = self.shared.lock();
                            s.flush(actual);
                            s.duration = duration;
                            s.gen
                        };
                        self.cur = Some(Playing { token, source, reader, conv, finished: false, gen });
                        self.emit(AudioEvent::Loaded { token, duration });
                    }
                    Err(message) => {
                        self.shared.lock().starving = false;
                        self.emit(AudioEvent::Failed { token, message });
                    }
                }
            }
            Cmd::Seek(secs) => {
                let Some(p) = &mut self.cur else { return };
                let (rate, channels) = {
                    let s = self.shared.lock();
                    (s.out_rate, s.out_channels)
                };
                // The sound card may have changed in the meantime.
                if p.conv.out_rate != rate || p.conv.out_ch != channels {
                    p.conv = Converter::new(p.reader.rate(rate), p.reader.channels(channels), rate, channels);
                }
                let actual = match &mut p.reader {
                    // A live stream can't go back or ahead: pick it up again where it is now
                    // (the sound card changed, most likely).
                    _ if matches!(p.source, Source::Live { .. }) => {
                        self.shared.lock().end_live();
                        match open_live(&p.source, rate, channels, &self.shared) {
                            Ok((reader, _, _)) => {
                                p.conv = Converter::new(reader.rate(rate), reader.channels(channels), rate, channels);
                                p.reader = reader;
                                Ok(secs)
                            }
                            Err(e) => Err(e),
                        }
                    }
                    Reader::Native(n) => n.seek(secs),
                    Reader::Ffmpeg(_) => match open_ffmpeg(&p.source, secs, rate, channels) {
                        Ok(f) => {
                            p.reader = Reader::Ffmpeg(f);
                            Ok(secs)
                        }
                        Err(e) => Err(e),
                    },
                };
                p.conv.reset();
                p.finished = false;
                match actual {
                    Ok(t) => {
                        let mut s = self.shared.lock();
                        s.flush(t);
                        p.gen = s.gen;
                    }
                    Err(message) => {
                        let token = p.token;
                        self.cur = None;
                        self.emit(AudioEvent::Failed { token, message });
                    }
                }
            }
        }
    }

    fn decode_some(&mut self) {
        let Some(p) = &mut self.cur else { return };
        let mut out = Vec::new();
        let more = match &mut p.reader {
            Reader::Native(n) => match n.next_block() {
                Ok(Some(block)) => {
                    p.conv.push(&block, &mut out);
                    true
                }
                Ok(None) => false,
                Err(message) => {
                    // A broken file part-way through: play what we have, then end.
                    eprintln!("decode error: {message}");
                    false
                }
            },
            Reader::Ffmpeg(f) => match f.next_block() {
                Some(block) => {
                    out = block; // already at the output rate and layout
                    true
                }
                None => false,
            },
        };
        if !more {
            p.conv.finish(&mut out);
            p.finished = true;
        }
        let mut s = self.shared.lock();
        if s.gen != p.gen {
            // Seeked or switched while we were decoding: these samples are for the old spot.
            p.finished = false;
            return;
        }
        s.buf.extend(out);
        if p.finished {
            s.eof = true;
        }
    }

    fn check_ended(&mut self) {
        let Some(p) = &self.cur else { return };
        if !p.finished {
            return;
        }
        let done = {
            let s = self.shared.lock();
            s.eof && s.buf.is_empty() && s.loaded
        };
        if done {
            let token = p.token;
            self.cur = None;
            self.shared.lock().playing = false;
            self.emit(AudioEvent::Ended { token });
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Readers

enum Reader {
    Native(Native),
    Ffmpeg(FfmpegStream),
}

impl Reader {
    fn rate(&self, out_rate: u32) -> u32 {
        match self {
            Reader::Native(n) => n.rate,
            Reader::Ffmpeg(_) => out_rate,
        }
    }

    fn channels(&self, out_channels: usize) -> usize {
        match self {
            Reader::Native(n) => n.channels,
            Reader::Ffmpeg(_) => out_channels,
        }
    }
}

struct Native {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    time_base: Option<TimeBase>,
    rate: u32,
    channels: usize,
    /// Frames to drop after an exact seek (decoding restarts a little before the target).
    skip: usize,
    samples: Vec<f32>,
}

/// Opens a song. Returns the reader, its duration if known, and the position it starts at.
fn open(source: &Source, start: f64, rate: u32, channels: usize) -> Result<(Reader, Option<f64>, f64), String> {
    match open_native(source) {
        Ok(mut n) => {
            let duration = n.duration();
            let actual = if start > 0.0 { n.seek(start)? } else { 0.0 };
            Ok((Reader::Native(n), duration, actual))
        }
        Err(native_err) => match open_ffmpeg(source, start, rate, channels) {
            Ok(f) => Ok((Reader::Ffmpeg(f), None, start)),
            Err(e) => Err(if ffmpeg::FFMPEG.lock().is_some() { e } else { native_err }),
        },
    }
}

/// Decodes `secs` seconds of a song file from `start` on, mixed down to mono at `rate`.
/// Used to recognise songs by their sound; doesn't touch playback.
pub fn read_clip(path: &Path, start: f64, secs: f64, rate: u32) -> Result<Vec<f32>, String> {
    let source = Source::File { path: path.to_path_buf(), duration: None };
    let (mut reader, _, _) = open(&source, start, rate, 1)?;
    let want = (secs * rate as f64) as usize;
    let mut out = Vec::with_capacity(want + RESAMPLE_CHUNK);
    match &mut reader {
        Reader::Native(n) => {
            let ch = n.channels;
            let mut conv = Converter::new(n.rate, 1, rate, 1);
            let mut mono = Vec::new();
            while out.len() < want {
                let block = match n.next_block() {
                    Ok(Some(b)) => b,
                    Ok(None) => break,
                    Err(e) if out.is_empty() => return Err(e),
                    Err(_) => break,
                };
                mono.clear();
                mono.extend(block.chunks(ch).map(|f| f.iter().sum::<f32>() / f.len() as f32));
                conv.push(&mono, &mut out);
            }
            if out.len() < want {
                conv.finish(&mut out);
            }
        }
        Reader::Ffmpeg(f) => {
            while out.len() < want {
                match f.next_block() {
                    Some(block) => out.extend(block),
                    None => break,
                }
            }
        }
    }
    out.truncate(want);
    Ok(out)
}

fn open_native(source: &Source) -> Result<Native, String> {
    let (media, ext): (Box<dyn MediaSource>, String) = match source {
        Source::File { path, .. } => {
            let f = std::fs::File::open(path).map_err(|e| format!("can't open the file: {e}"))?;
            (Box::new(f), crate::util::ext_of(path))
        }
        Source::Stream { info, .. } => (Box::new(HttpSource::open(info.clone())?), info.ext.clone()),
        Source::Live { .. } => return Err("a live stream opens with open_live".into()),
    };
    native_from(media, &ext)
}

type Interrupt = Arc<dyn Fn() + Send + Sync>;
type Title = Arc<Mutex<Option<String>>>;

/// Opens a live stream and tells the engine how to stop it and where its titles are. MP3, Ogg
/// and FLAC radio is decoded here; AAC (often HE-AAC, which our decoder only half supports),
/// Opus and the rest by ffmpeg, from the bytes Playr reads, so titles keep coming either way.
fn open_live(source: &Source, rate: u32, channels: usize, shared: &Arc<Mutex<Shared>>) -> Result<(Reader, Option<f64>, f64), String> {
    let Source::Live { url, headers, ffmpeg: via_ffmpeg } = source else { return Err("not a live stream".into()) };
    let register = |interrupt: Interrupt, title: Option<Title>| {
        let mut s = shared.lock();
        s.interrupt = Some(interrupt);
        s.live_title = title;
        s.recent = Some(std::collections::VecDeque::new());
    };
    if *via_ffmpeg {
        let f = ffmpeg::open_live(url, headers, rate, channels)?;
        register(Arc::new(f.killer()), None);
        return Ok((Reader::Ffmpeg(f), None, 0.0));
    }
    let stream = live::open(url, headers)?;
    let ct = stream.content_type.clone();
    let native_ext = if ct.contains("mpeg") || ct.contains("mp3") {
        Some("mp3")
    } else if ct.contains("flac") {
        Some("flac")
    } else if (ct.contains("ogg") || ct.contains("vorbis")) && !ct.contains("opus") {
        Some("ogg")
    } else {
        None
    };
    let Some(ext) = native_ext else { return live_through_ffmpeg(stream, rate, channels, register) };
    let pipe = stream.pipe.clone();
    let title = stream.title.clone();
    match native_from(Box::new(stream.reader), ext) {
        Ok(n) => {
            register(Arc::new(move || pipe.close()), Some(title));
            Ok((Reader::Native(n), None, 0.0))
        }
        Err(e) => {
            pipe.close();
            eprintln!("radio: the built-in decoder can't read it ({e}), trying ffmpeg");
            // The bytes the decoder looked at are gone: start again for ffmpeg.
            live_through_ffmpeg(live::open(url, headers)?, rate, channels, register)
        }
    }
}

fn live_through_ffmpeg(stream: live::Live, rate: u32, channels: usize, register: impl Fn(Interrupt, Option<Title>)) -> Result<(Reader, Option<f64>, f64), String> {
    let ct = stream.content_type.as_str();
    let format = if ct.contains("aac") || ct.contains("mp4a") {
        Some("aac")
    } else if ct.contains("ogg") || ct.contains("opus") {
        Some("ogg")
    } else if ct.contains("mpeg") || ct.contains("mp3") {
        Some("mp3")
    } else {
        None
    };
    let pipe = stream.pipe.clone();
    let f = match ffmpeg::open_reader(stream.reader, format, rate, channels) {
        Ok(f) => f,
        Err(e) => {
            pipe.close();
            return Err(e);
        }
    };
    let kill = f.killer();
    register(
        Arc::new(move || {
            pipe.close();
            kill();
        }),
        Some(stream.title),
    );
    Ok((Reader::Ffmpeg(f), None, 0.0))
}

fn native_from(media: Box<dyn MediaSource>, ext: &str) -> Result<Native, String> {
    let mss = MediaSourceStream::new(media, Default::default());
    let mut hint = Hint::new();
    if !ext.is_empty() {
        hint.with_extension(ext);
    }
    let format = symphonia::default::get_probe()
        .probe(&hint, mss, FormatOptions::default(), MetadataOptions::default())
        .map_err(|e| format!("unsupported format ({e})"))?;
    let track = format.default_track(TrackType::Audio).ok_or("no audio in this file")?;
    let params = track.codec_params.as_ref().and_then(|p| p.audio()).ok_or("unknown audio codec")?;
    let decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .map_err(|e| format!("unsupported codec ({e})"))?;
    let rate = params.sample_rate.ok_or("unknown sample rate")?;
    let channels = params.channels.as_ref().map(|c| c.count()).unwrap_or(2).max(1);
    Ok(Native {
        track_id: track.id,
        time_base: track.time_base,
        format,
        decoder,
        rate,
        channels,
        skip: 0,
        samples: Vec::new(),
    })
}

fn open_ffmpeg(source: &Source, start: f64, rate: u32, channels: usize) -> Result<FfmpegStream, String> {
    match source {
        Source::File { path, .. } => ffmpeg::open(&crate::util::path_str(path), &[], start, rate, channels),
        Source::Stream { info, .. } => ffmpeg::open(&info.url, &info.headers, start, rate, channels),
        Source::Live { url, headers, .. } => ffmpeg::open_live(url, headers, rate, channels),
    }
}

impl Native {
    fn duration(&self) -> Option<f64> {
        let track = self.format.tracks().iter().find(|t| t.id == self.track_id)?;
        if let Some(n) = track.num_frames {
            return Some(n as f64 / self.rate as f64);
        }
        let (tb, dur) = (track.time_base?, track.duration?);
        tb.calc_duration(dur).map(|t| t.as_secs_f64())
    }

    /// Seeks to `secs`; returns the position playback continues from.
    fn seek(&mut self, secs: f64) -> Result<f64, String> {
        let time = Time::try_from_secs_f64(secs.max(0.0)).ok_or("bad seek position")?;
        let to = SeekTo::Time { time, track_id: Some(self.track_id) };
        let seeked = match self.format.seek(SeekMode::Accurate, to) {
            Ok(s) => s,
            // Past the end (or unseekable): treat as the end of the song.
            Err(e) => return Err(format!("can't seek here ({e})")),
        };
        self.decoder.reset();
        self.skip = 0;
        if let Some(tb) = self.time_base {
            let req = tb.calc_time(seeked.required_ts).map(|t| t.as_secs_f64());
            let act = tb.calc_time(seeked.actual_ts).map(|t| t.as_secs_f64());
            if let (Some(req), Some(act)) = (req, act) {
                self.skip = ((req - act).max(0.0) * self.rate as f64).round() as usize;
                return Ok(req);
            }
        }
        Ok(secs)
    }

    /// Decodes the next packet; `None` at the end.
    fn next_block(&mut self) -> Result<Option<Vec<f32>>, String> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => return Ok(None),
                Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
                Err(SymError::ResetRequired) => return Ok(None),
                Err(e) => return Err(e.to_string()),
            };
            if packet.track_id != self.track_id {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(buf) => {
                    let ch = buf.spec().channels().count().max(1);
                    buf.copy_to_vec_interleaved(&mut self.samples);
                    let frames = self.samples.len() / ch;
                    if self.skip >= frames {
                        self.skip -= frames;
                        continue;
                    }
                    let from = self.skip * ch;
                    self.skip = 0;
                    if ch != self.channels {
                        // Channel count changed mid-stream (rare): remix to what we expect.
                        let mut fixed = Vec::with_capacity((frames - from / ch) * self.channels);
                        for f in self.samples[from..].chunks(ch) {
                            for c in 0..self.channels {
                                fixed.push(f[c.min(ch - 1)]);
                            }
                        }
                        return Ok(Some(fixed));
                    }
                    return Ok(Some(self.samples[from..].to_vec()));
                }
                Err(SymError::DecodeError(_)) => continue,
                Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
                Err(e) => return Err(e.to_string()),
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Channel layout + sample rate conversion

struct Converter {
    src_ch: usize,
    out_ch: usize,
    out_rate: u32,
    resampler: Option<Fft<f32>>,
    /// Frames (in the output layout) waiting to fill a resampler chunk.
    pending: Vec<f32>,
    scratch: Vec<f32>,
    /// Output frames still to drop: the resampler's start-up delay.
    delay: usize,
    ratio: f64,
}

impl Converter {
    fn new(src_rate: u32, src_ch: usize, out_rate: u32, out_ch: usize) -> Converter {
        let resampler = if src_rate != out_rate {
            Fft::<f32>::new(src_rate as usize, out_rate as usize, RESAMPLE_CHUNK, out_ch, FixedSync::Input).ok()
        } else {
            None
        };
        let delay = resampler.as_ref().map(|r| r.output_delay()).unwrap_or(0);
        Converter {
            src_ch: src_ch.max(1),
            out_ch: out_ch.max(1),
            out_rate,
            resampler,
            pending: Vec::new(),
            scratch: Vec::new(),
            delay,
            ratio: out_rate as f64 / src_rate.max(1) as f64,
        }
    }

    fn reset(&mut self) {
        self.pending.clear();
        if let Some(r) = &mut self.resampler {
            r.reset();
            self.delay = r.output_delay();
        }
    }

    fn remix(&mut self, src: &[f32]) {
        let (sc, oc) = (self.src_ch, self.out_ch);
        if sc == oc {
            self.pending.extend_from_slice(src);
            return;
        }
        for f in src.chunks(sc) {
            for c in 0..oc {
                let v = if sc == 1 {
                    f[0]
                } else if c < sc && c < 2 {
                    f[c]
                } else if oc <= 2 {
                    // Down-mix: fold extra channels into left/right lightly.
                    f[c.min(sc - 1)]
                } else {
                    0.0
                };
                self.pending.push(v);
            }
        }
    }

    fn push(&mut self, src: &[f32], out: &mut Vec<f32>) {
        self.remix(src);
        if self.resampler.is_none() {
            out.append(&mut self.pending);
            return;
        }
        let chunk = RESAMPLE_CHUNK * self.out_ch;
        while self.pending.len() >= chunk {
            self.run_chunk(chunk, out);
        }
    }

    /// Resamples one full chunk from the front of `pending`.
    fn run_chunk(&mut self, chunk: usize, out: &mut Vec<f32>) {
        let r = self.resampler.as_mut().unwrap();
        let oc = self.out_ch;
        let max = r.output_frames_max();
        self.scratch.resize(max * oc, 0.0);
        let input = InterleavedSlice::new(&self.pending[..chunk], oc, RESAMPLE_CHUNK).unwrap();
        let mut output = InterleavedSlice::new_mut(&mut self.scratch[..], oc, max).unwrap();
        let (_, written) = match r.process_into_buffer(&input, &mut output, None) {
            Ok(x) => x,
            Err(_) => (0, 0),
        };
        self.pending.drain(..chunk);
        let skip = self.delay.min(written);
        self.delay -= skip;
        out.extend_from_slice(&self.scratch[skip * oc..written * oc]);
    }

    /// Flushes what's left at the end of a song.
    fn finish(&mut self, out: &mut Vec<f32>) {
        if self.resampler.is_none() {
            out.append(&mut self.pending);
            return;
        }
        let oc = self.out_ch;
        let left = self.pending.len() / oc;
        // Expected output for the leftover input, plus what is still inside the resampler.
        let mut want = (left as f64 * self.ratio).round() as usize + self.resampler.as_ref().unwrap().output_delay() - self.delay;
        let chunk = RESAMPLE_CHUNK * oc;
        let mut tail = Vec::new();
        // Push silence through until the real tail has come out.
        for _ in 0..4 {
            if want == 0 {
                break;
            }
            self.pending.resize(chunk.max(self.pending.len()), 0.0);
            self.run_chunk(chunk, &mut tail);
            let take = (tail.len() / oc).min(want);
            out.extend_from_slice(&tail[..take * oc]);
            want -= take;
            tail.clear();
        }
        self.pending.clear();
    }
}
