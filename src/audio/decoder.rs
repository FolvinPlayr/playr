//! The decoder thread: opens songs, decodes them a little ahead of playback, converts them to
//! the sound card's rate and channel layout, and reports when a song loads, fails or ends.

use super::http::{HttpSource, StreamInfo};
use super::wide::Wide;
use super::{live, AudioEvent, Cmd, Shared, Waker};
use parking_lot::Mutex;
use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{Fft, FixedSync, Resampler};
use karbon_audio::decoder::ReadSeek;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc};
use std::time::Duration;
use symphonia::core::audio::Channels;
use symphonia::core::codecs::audio::well_known::CODEC_ID_AAC;
use symphonia::core::codecs::audio::{AudioCodecParameters, AudioDecoder, AudioDecoderOptions};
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
    /// A live stream (radio, YouTube live): no length, no seeking.
    Live { url: String, headers: Vec<(String, String)> },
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
        .spawn(move || Decoder { shared, events, waker, cur: None, loading: None, sound: Sound::default() }.run(rx))
        .expect("spawn decoder thread");
}

struct Decoder {
    shared: Arc<Mutex<Shared>>,
    events: Arc<Mutex<Vec<AudioEvent>>>,
    waker: Waker,
    cur: Option<Playing>,
    /// The song being opened.
    loading: Option<u64>,
    /// What was decoded last (kept, so its memory is used again).
    sound: Sound,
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
            // A broken file must not take the player down with it.
            let went = catch_unwind(AssertUnwindSafe(|| match cmd {
                Some(cmd) => self.handle(cmd),
                None if busy => self.decode_some(),
                None => self.check_ended(),
            }));
            if went.is_err() {
                self.gave_up();
            }
        }
    }

    /// A decoder tripped over the song: it can't be played on.
    fn gave_up(&mut self) {
        let token = self.loading.take().or(self.cur.take().map(|p| p.token));
        self.cur = None;
        self.shared.lock().starving = false;
        if let Some(token) = token {
            self.emit(AudioEvent::Failed { token, message: "the file is damaged".into() });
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
                self.loading = Some(token);
                let (rate, channels) = {
                    let mut s = self.shared.lock();
                    s.end_live();
                    (s.out_rate, s.out_channels)
                };
                let opened = match &source {
                    Source::Live { url, headers } => open_live(url, headers, &self.shared),
                    _ => open(&source, start),
                };
                self.loading = None;
                match opened {
                    Ok((reader, duration, actual)) => {
                        let conv = Converter::new(reader.rate(), reader.layout(), rate, channels);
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
                    p.conv = Converter::new(p.reader.rate(), p.reader.layout(), rate, channels);
                }
                let actual = match &p.source {
                    // A live stream can't go back or ahead: pick it up again where it is now
                    // (the sound card changed, most likely).
                    Source::Live { url, headers } => {
                        self.shared.lock().end_live();
                        open_live(url, headers, &self.shared).map(|(reader, _, _)| {
                            p.conv = Converter::new(reader.rate(), reader.layout(), rate, channels);
                            p.reader = reader;
                            secs
                        })
                    }
                    // Symphonia can't go back in an MP4 file it read to the end.
                    source if p.finished && matches!(p.reader, Reader::Native(_)) => open(source, secs).map(|(reader, _, at)| {
                        p.reader = reader;
                        at
                    }),
                    _ => p.reader.seek(secs),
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
        let more = p.reader.next(&mut self.sound).unwrap_or_else(|message| {
            // A broken file part-way through: play what we have, then end.
            eprintln!("decode error: {message}");
            false
        });
        if more {
            p.conv.follow(&self.sound, &mut out);
            p.conv.push(&self.sound.samples, &mut out);
        }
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

/// Where a stream's channels belong: a bit for each speaker, in the order WAVE files use, which
/// is also the order of the channels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Layout(u32);

const FRONT_LEFT: u32 = 1;
const FRONT_RIGHT: u32 = 1 << 1;
const CENTER: u32 = 1 << 2;
const LFE: u32 = 1 << 3;
const LEFT_SIDE: u32 = 1 << 4 | 1 << 9;
const RIGHT_SIDE: u32 = 1 << 5 | 1 << 10;
const BACK_CENTER: u32 = 1 << 8;

impl Layout {
    /// The usual speakers for so many channels.
    pub fn of(channels: usize) -> Layout {
        Layout(match channels {
            1 => CENTER,
            2 => 0x3,
            3 => 0x7,
            4 => 0x33,
            5 => 0x37,
            6 => 0x3f,
            7 => 0x70f,
            8 => 0x63f,
            n => ((1u64 << n.clamp(1, 32)) - 1) as u32,
        })
    }

    fn from_symphonia(c: &Channels) -> Layout {
        match c {
            Channels::Positioned(p) if p.bits() != 0 => u32::try_from(p.bits()).map_or(Layout::of(c.count()), Layout),
            _ => Layout::of(c.count()),
        }
    }

    pub fn channels(self) -> usize {
        self.0.count_ones() as usize
    }

    /// How much of each channel goes to the left and the right when there are only two
    /// speakers (ITU-R BS.775).
    fn to_stereo(self) -> Vec<[f32; 2]> {
        const LESS: f32 = std::f32::consts::FRAC_1_SQRT_2;
        (0..32)
            .map(|i| 1u32 << i)
            .filter(|bit| self.0 & bit != 0)
            .map(|bit| match bit {
                FRONT_LEFT => [1.0, 0.0],
                FRONT_RIGHT => [0.0, 1.0],
                CENTER => [LESS, LESS],
                LFE => [0.0, 0.0],
                BACK_CENTER => [0.5, 0.5],
                b if b & LEFT_SIDE != 0 => [LESS, 0.0],
                b if b & RIGHT_SIDE != 0 => [0.0, LESS],
                _ => [0.0, 0.0],
            })
            .collect()
    }
}

/// A piece of decoded sound.
#[derive(Default)]
pub struct Sound {
    /// Interleaved.
    pub samples: Vec<f32>,
    pub rate: u32,
    pub layout: Layout,
}

pub enum Reader {
    /// Symphonia: MP3, AAC, FLAC, Vorbis, WAV...
    Native(Box<Native>),
    /// Everything else.
    Wide(Wide),
}

impl Reader {
    pub fn rate(&self) -> u32 {
        match self {
            Reader::Native(n) => n.rate,
            Reader::Wide(w) => w.rate(),
        }
    }

    pub fn layout(&self) -> Layout {
        match self {
            Reader::Native(n) => n.layout,
            Reader::Wide(w) => w.layout(),
        }
    }

    pub fn duration(&self) -> Option<f64> {
        match self {
            Reader::Native(n) => n.duration(),
            Reader::Wide(w) => w.duration(),
        }
    }

    /// Seeks to `secs`; returns the position playback continues from.
    pub fn seek(&mut self, secs: f64) -> Result<f64, String> {
        match self {
            Reader::Native(n) => n.seek(secs),
            Reader::Wide(w) => w.seek(secs),
        }
    }

    /// Decodes the next piece into `out`; false at the end.
    pub fn next(&mut self, out: &mut Sound) -> Result<bool, String> {
        match self {
            Reader::Native(n) => n.next(out),
            Reader::Wide(w) => w.next(out),
        }
    }
}

pub struct Native {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    time_base: Option<TimeBase>,
    rate: u32,
    layout: Layout,
    /// Frames to drop after an exact seek (decoding restarts a little before the target).
    skip: usize,
}

/// Opens a song. Returns the reader, its duration if known, and the position it starts at.
fn open(source: &Source, start: f64) -> Result<(Reader, Option<f64>, f64), String> {
    let mut reader = open_reader(source)?;
    let duration = reader.duration();
    let actual = if start > 0.0 { reader.seek(start)? } else { 0.0 };
    Ok((reader, duration, actual))
}

/// Opens a song file to decode it from its start (not for playing it).
pub fn open_file(path: &Path) -> Result<Reader, String> {
    open_reader(&Source::File { path: path.to_path_buf(), duration: None })
}

fn open_reader(source: &Source) -> Result<Reader, String> {
    match source {
        Source::File { path, .. } => {
            let open = || std::fs::File::open(path).map_err(|e| format!("can't open the file: {e}"));
            open_with(open, &crate::util::ext_of(path), true)
        }
        Source::Stream { info, .. } => {
            let media = HttpSource::open(info.clone())?;
            open_with(|| Ok(media.again()), &info.ext, false)
        }
        Source::Live { .. } => Err("a live stream opens with open_live".into()),
    }
}

/// Opens a song with the decoder that suits it, or else with the other one. `local`: all of
/// it is there already.
fn open_with<M: MediaSource + ReadSeek + 'static>(open: impl Fn() -> Result<M, String>, ext: &str, local: bool) -> Result<Reader, String> {
    let native = || native_from(Box::new(open()?), ext, local).map(|n| Reader::Native(Box::new(n)));
    let wide = || Wide::open(Box::new(open()?)).map(Reader::Wide);
    let mut head = [0; 16];
    let _ = open()?.read(&mut head);
    // Symphonia takes what it doesn't know for MP3 when some bytes happen to look like it.
    // Of what comes in Matroska files (WebM, MKV) it plays little, and doesn't know how long;
    // in Ogg files it mixes up surround channels and seeks less exactly.
    if matches!(ext, "ape" | "wv" | "wma" | "opus") || [b"MAC ", b"wvpk", b"0&\xb2u", b"\x1aE\xdf\xa3", b"OggS"].iter().any(|m| head.starts_with(*m)) {
        wide().or_else(|e| native().map_err(|_| e))
    } else {
        native().or_else(|e| wide().map_err(|_| e))
    }
}

/// Decodes `secs` seconds of a song file from `start` on, mixed down to mono at `rate`.
/// Used to recognise songs by their sound; doesn't touch playback.
pub fn read_clip(path: &Path, start: f64, secs: f64, rate: u32) -> Result<Vec<f32>, String> {
    let mut reader = open_file(path)?;
    if start > 0.0 {
        reader.seek(start)?;
    }
    let want = (secs * rate as f64) as usize;
    let mut out = Vec::with_capacity(want + RESAMPLE_CHUNK);
    let mut conv = Converter::new(reader.rate(), reader.layout(), rate, 1);
    let mut sound = Sound::default();
    while out.len() < want {
        match reader.next(&mut sound) {
            Ok(true) => {
                conv.follow(&sound, &mut out);
                conv.push(&sound.samples, &mut out);
            }
            Err(e) if out.is_empty() => return Err(e),
            _ => break,
        }
    }
    if out.len() < want {
        conv.finish(&mut out);
    }
    out.truncate(want);
    Ok(out)
}

/// Opens a live stream and tells the engine how to stop it and where its titles are.
fn open_live(url: &str, headers: &[(String, String)], shared: &Arc<Mutex<Shared>>) -> Result<(Reader, Option<f64>, f64), String> {
    let live = match live::open(url, headers) {
        Ok(l) => l,
        // Not a stream but maybe a plain sound file on a web server.
        Err(e) if e == live::UNKNOWN => {
            let info = StreamInfo { url: url.to_string(), headers: headers.to_vec(), size: None, ext: String::new() };
            return open(&Source::Stream { info, duration: None }, 0.0).map_err(|_| e);
        }
        Err(e) => return Err(e),
    };
    let pipe = live.pipe.clone();
    {
        let (pipe, mut s) = (pipe.clone(), shared.lock());
        s.interrupt = Some(Arc::new(move || pipe.close()));
        s.live_title = Some(live.title.clone());
        s.recent = Some(std::collections::VecDeque::new());
    }
    match Wide::open_live(live) {
        Ok(w) => Ok((Reader::Wide(w), None, 0.0)),
        Err(e) => {
            pipe.close();
            shared.lock().end_live();
            Err(e)
        }
    }
}

/// HE-AAC, of which Symphonia only plays the lower half: it says so in its setup, or has half
/// the usual sample rate. Plain AAC at such a rate is told apart by the other decoder.
fn maybe_he_aac(p: &AudioCodecParameters) -> bool {
    match p.extra_data.as_deref() {
        Some([a, b, ..]) => matches!(a >> 3, 5 | 29) || matches!((a & 7) << 1 | b >> 7, 6..=12),
        _ => p.sample_rate.is_some_and(|r| r <= 24_000),
    }
}

fn native_from(media: Box<dyn MediaSource>, ext: &str, local: bool) -> Result<Native, String> {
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
    // The other decoder leaves out the silence encoders put around AAC, but may have to read
    // through all of an MP4 first: no good for a song that's still coming in.
    if params.codec == CODEC_ID_AAC && (local || maybe_he_aac(params)) {
        return Err("unsupported codec (AAC)".into());
    }
    let decoder = symphonia::default::get_codecs()
        .make_audio_decoder(params, &AudioDecoderOptions::default())
        .map_err(|e| format!("unsupported codec ({e})"))?;
    let rate = params.sample_rate.ok_or("unknown sample rate")?;
    let layout = params.channels.as_ref().filter(|c| c.count() > 0).map_or(Layout::of(2), Layout::from_symphonia);
    Ok(Native {
        track_id: track.id,
        time_base: track.time_base,
        format,
        decoder,
        rate,
        layout,
        skip: 0,
    })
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

    /// Decodes the next packet into `out`; false at the end.
    fn next(&mut self, out: &mut Sound) -> Result<bool, String> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => return Ok(false),
                Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(false),
                Err(SymError::ResetRequired) => return Ok(false),
                Err(e) => return Err(e.to_string()),
            };
            if packet.track_id != self.track_id {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(buf) => {
                    out.rate = buf.spec().rate();
                    out.layout = Layout::from_symphonia(buf.spec().channels());
                    let ch = buf.spec().channels().count().max(1);
                    buf.copy_to_vec_interleaved(&mut out.samples);
                    let frames = out.samples.len() / ch;
                    if self.skip >= frames {
                        self.skip -= frames;
                        continue;
                    }
                    out.samples.drain(..self.skip * ch);
                    self.skip = 0;
                    return Ok(true);
                }
                Err(SymError::DecodeError(_)) => continue,
                Err(SymError::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(false),
                Err(e) => return Err(e.to_string()),
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Channel layout + sample rate conversion

pub struct Converter {
    src_rate: u32,
    src: Layout,
    /// How the source's channels make up stereo, when it has more than two.
    mix: Vec<[f32; 2]>,
    out_ch: usize,
    out_rate: u32,
    resampler: Option<Fft<f32>>,
    /// Frames (in the output layout) waiting to fill a resampler chunk.
    pending: Vec<f32>,
    scratch: Vec<f32>,
    /// Output frames still to drop: the resampler's start-up delay.
    delay: usize,
    /// Frames that went into the resampler and came out of it.
    taken: u64,
    given: u64,
}

impl Converter {
    pub fn new(src_rate: u32, src: Layout, out_rate: u32, out_ch: usize) -> Converter {
        let resampler = if src_rate != out_rate {
            Fft::<f32>::new(src_rate as usize, out_rate as usize, RESAMPLE_CHUNK, out_ch, FixedSync::Input).ok()
        } else {
            None
        };
        let delay = resampler.as_ref().map(|r| r.output_delay()).unwrap_or(0);
        Converter {
            src_rate,
            src,
            mix: if src.channels() > 2 { src.to_stereo() } else { Vec::new() },
            out_ch: out_ch.max(1),
            out_rate,
            resampler,
            pending: Vec::new(),
            scratch: Vec::new(),
            delay,
            taken: 0,
            given: 0,
        }
    }

    fn reset(&mut self) {
        self.pending.clear();
        if let Some(r) = &mut self.resampler {
            r.reset();
            self.delay = r.output_delay();
        }
        (self.taken, self.given) = (0, 0);
    }

    /// Changes over when a stream goes on at another rate or with other channels.
    pub fn follow(&mut self, sound: &Sound, out: &mut Vec<f32>) {
        if (sound.rate, sound.layout) != (self.src_rate, self.src) && sound.rate > 0 {
            self.finish(out);
            *self = Converter::new(sound.rate, sound.layout, self.out_rate, self.out_ch);
        }
    }

    /// Mono goes to every output channel. Stereo goes to the first two (the others stay
    /// silent), and surround sound too, mixed down, unless there's a speaker for each channel.
    fn remix(&mut self, src: &[f32]) {
        let (sc, oc) = (self.src.channels().max(1), self.out_ch);
        if sc == oc {
            self.pending.extend_from_slice(src);
            return;
        }
        for f in src.chunks_exact(sc) {
            let [l, r] = match f {
                [m] => {
                    self.pending.extend(std::iter::repeat_n(*m, oc));
                    continue;
                }
                [l, r] => [*l, *r],
                _ => f.iter().zip(&self.mix).fold([0.0; 2], |[l, r], (s, m)| [l + s * m[0], r + s * m[1]]),
            };
            if oc == 1 {
                self.pending.push((l + r) / 2.0);
            } else {
                self.pending.extend([l, r]);
                self.pending.extend(std::iter::repeat_n(0.0, oc - 2));
            }
        }
    }

    pub fn push(&mut self, src: &[f32], out: &mut Vec<f32>) {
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
        let (_, written) = r.process_into_buffer(&input, &mut output, None).unwrap_or_default();
        self.pending.drain(..chunk);
        let skip = self.delay.min(written);
        self.delay -= skip;
        self.taken += RESAMPLE_CHUNK as u64;
        self.given += (written - skip) as u64;
        out.extend_from_slice(&self.scratch[skip * oc..written * oc]);
    }

    /// Flushes what's left at the end of a song.
    pub fn finish(&mut self, out: &mut Vec<f32>) {
        if self.resampler.is_none() {
            out.append(&mut self.pending);
            return;
        }
        let oc = self.out_ch;
        // What all the input comes to, less what is out already.
        let input = self.taken + (self.pending.len() / oc) as u64;
        let total = (input as f64 * self.out_rate as f64 / self.src_rate.max(1) as f64).round() as u64;
        let mut want = total.saturating_sub(self.given) as usize;
        let chunk = RESAMPLE_CHUNK * oc;
        let mut tail = Vec::new();
        // Push silence through until the real tail has come out.
        for _ in 0..6 {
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
        self.reset();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn converted(samples: &[f32], src: Layout, out_ch: usize) -> Vec<f32> {
        let mut out = Vec::new();
        Converter::new(48_000, src, 48_000, out_ch).push(samples, &mut out);
        out
    }

    #[test]
    fn layouts() {
        assert_eq!(converted(&[0.5, -0.5], Layout::of(1), 2), [0.5, 0.5, -0.5, -0.5]);
        assert_eq!(converted(&[0.5, 0.25], Layout::of(2), 4), [0.5, 0.25, 0.0, 0.0]);
        assert_eq!(converted(&[0.5, 0.25], Layout::of(2), 1), [0.375]);
        // 5.1: left, right, centre, bass, left and right behind.
        let s = std::f32::consts::FRAC_1_SQRT_2;
        assert_eq!(converted(&[0.1, 0.2, 0.0, 0.9, 0.0, 0.0], Layout::of(6), 2), [0.1, 0.2]);
        assert_eq!(converted(&[0.0, 0.0, 1.0, 0.0, 0.0, 0.0], Layout::of(6), 2), [s, s]);
        assert_eq!(converted(&[0.0, 0.0, 0.0, 0.0, 1.0, 0.0], Layout::of(6), 2), [s, 0.0]);
        assert_eq!(converted(&[0.1, 0.2, 0.3, 0.4, 0.5, 0.6], Layout::of(6), 6), [0.1, 0.2, 0.3, 0.4, 0.5, 0.6]);
        for n in 1..=8 {
            assert_eq!(Layout::of(n).channels(), n);
        }
    }

    /// Decodes every file in PLAYR_MEDIA the way playing does (48 kHz stereo) and saves the
    /// samples as `<file>.f32` in PLAYR_OUT, and checks that seeking lands on the same sound:
    /// `cargo test --release decode_files -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn decode_files() {
        let (dir, to) = (std::env::var("PLAYR_MEDIA").unwrap(), std::env::var("PLAYR_OUT").unwrap());
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).filter(|p| crate::util::is_audio_ext(&crate::util::ext_of(p))).collect();
        files.sort();
        let next = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    while let Some(path) = files.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                        println!("{}", decode_file(path, Path::new(&to)));
                    }
                });
            }
        });
    }

    /// Reads the stations in PLAYR_URLS (separated by spaces) for up to PLAYR_SECS seconds of
    /// sound and saves it as `<last part of the address>.f32` in PLAYR_OUT:
    /// `cargo test live_decode -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_decode() {
        let (urls, to) = (std::env::var("PLAYR_URLS").unwrap(), std::env::var("PLAYR_OUT").unwrap());
        let secs: usize = std::env::var("PLAYR_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(30);
        std::thread::scope(|scope| {
            for url in urls.split_whitespace() {
                let to = &to;
                scope.spawn(move || {
                    let shared = Arc::new(Mutex::new(Shared::new()));
                    let t = std::time::Instant::now();
                    let mut reader = match open_live(url, &[], &shared) {
                        Ok(r) => r.0,
                        Err(e) => return println!("{url}: FAILED {e}"),
                    };
                    let opened = t.elapsed().as_secs_f64();
                    let mut conv = Converter::new(reader.rate(), reader.layout(), 48_000, 2);
                    let (mut out, mut sound, mut titles) = (Vec::new(), Sound::default(), Vec::new());
                    let first = (reader.rate(), reader.layout().channels());
                    let mut end = "still going".to_string();
                    while out.len() < secs * 96_000 {
                        match reader.next(&mut sound) {
                            Ok(true) => {}
                            Ok(false) => {
                                end = "ended".into();
                                break;
                            }
                            Err(e) => {
                                end = e;
                                break;
                            }
                        }
                        conv.follow(&sound, &mut out);
                        conv.push(&sound.samples, &mut out);
                        let title = shared.lock().live_title.as_ref().and_then(|t| t.lock().clone());
                        if title.is_some() && title.as_ref() != titles.last() {
                            titles.extend(title);
                        }
                    }
                    let bytes: Vec<u8> = out.iter().flat_map(|s| s.to_le_bytes()).collect();
                    let name = url.split('?').next().unwrap().rsplit('/').next().unwrap();
                    std::fs::write(Path::new(to).join(format!("{name}.f32")), bytes).unwrap();
                    let t = t.elapsed().as_secs_f64();
                    println!("{url}: {first:?}, opened in {opened:.2} s, {:.2} s of sound in {t:.2} s, {end}; on air: {titles:?}", out.len() as f64 / 96_000.0);
                    shared.lock().end_live();
                });
            }
        });
    }

    fn all(reader: &mut Reader, frames: usize) -> Vec<f32> {
        let mut conv = Converter::new(reader.rate(), reader.layout(), 48_000, 2);
        let (mut out, mut sound) = (Vec::new(), Sound::default());
        while out.len() < frames * 2 && reader.next(&mut sound).unwrap_or(false) {
            conv.follow(&sound, &mut out);
            conv.push(&sound.samples, &mut out);
        }
        if out.len() < frames * 2 {
            conv.finish(&mut out);
        }
        out.truncate(frames.saturating_mul(2));
        out
    }

    fn decode_file(path: &Path, to: &Path) -> String {
        let name = path.file_name().unwrap().to_string_lossy();
        // PLAYR_STREAMED: with the decoder a song being streamed gets.
        let open_file = |path: &Path| match std::env::var_os("PLAYR_STREAMED") {
            Some(_) => open_with(|| std::fs::File::open(path).map_err(|e| e.to_string()), &crate::util::ext_of(path), false),
            None => open_file(path),
        };
        let mut reader = match open_file(path) {
            Ok(r) => r,
            Err(e) => return format!("{name}: FAILED {e}"),
        };
        let by = if matches!(reader, Reader::Native(_)) { "symphonia" } else { "wide" };
        let duration = reader.duration();
        let whole = all(&mut reader, usize::MAX / 2);
        let bytes: Vec<u8> = whole.iter().flat_map(|s| s.to_le_bytes()).collect();
        std::fs::write(to.join(format!("{name}.f32")), bytes).unwrap();
        // Seeking is checked at the song's own rate, where samples line up exactly.
        let rate = reader.rate();
        let read = |reader: &mut Reader, frames: usize| {
            let (mut out, mut sound) = (Vec::new(), Sound::default());
            while out.len() < frames && reader.next(&mut sound).unwrap_or(false) {
                out.extend(sound.samples.chunks(sound.layout.channels()).map(|f| f[0]));
            }
            out
        };
        let mut reader = open_file(path).unwrap();
        let plain = read(&mut reader, usize::MAX);
        let mut seeks = String::new();
        for part in [0.1, 0.51, 0.83] {
            let want = duration.unwrap() * part;
            let mut reader = open_file(path).unwrap();
            let at = reader.seek(want).unwrap();
            let got = read(&mut reader, 6000);
            let from = (at * rate as f64).round() as i64;
            // How far off the sound is from where it says, and how alike it is there.
            let snr = |lag: i64, n: usize| {
                let (mut signal, mut noise) = (0.0f64, 1e-12f64);
                for i in 2500..(2500 + n).min(got.len()) {
                    let Some(w) = usize::try_from(from + lag + i as i64).ok().and_then(|i| plain.get(i)) else { return -99.0 };
                    signal += (*w as f64).powi(2);
                    noise += (*w as f64 - got[i] as f64).powi(2);
                }
                10.0 * (signal / noise).log10()
            };
            let lag = (-6000i64..6000).max_by(|a, b| snr(*a, 300).total_cmp(&snr(*b, 300))).unwrap();
            seeks += &format!(" [{:+.3} s, off {lag}, {:.0} dB]", at - want, snr(lag, 3000));
        }
        format!("{name}: {by}, {:.3} s (says {:.3}), seeks{seeks}", whole.len() as f64 / 96_000.0, duration.unwrap())
    }
}
