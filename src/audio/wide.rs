//! The second decoder, for what Symphonia can't play: Opus, HE-AAC and surround AAC, WMA, APE,
//! WavPack, AC-3, DTS, live streams...

use super::decoder::{Layout, Sound};
use super::live::{Format, Live, LiveReader};
use karbon_audio::decoder::{open_audio_decoder_from, open_stream_decoder, AudioBlock, AudioDecoder, AudioSpec, DecoderOptions, InputFormat, ReadSeek, SampleFormat, StreamInput, StreamKind};
use karbon_audio::tags::Tags;
use parking_lot::Mutex;
use std::io::ErrorKind;
use std::sync::Arc;

/// Damaged spots skipped in a row before giving a song up.
const MAX_ERRORS: usize = 200;

pub struct Wide {
    decoder: Box<dyn AudioDecoder>,
    live: Option<OnAir>,
}

struct OnAir {
    reader: LiveReader,
    format: Format,
    /// Where the titles in the stream's own tags go (Ogg radio).
    title: Arc<Mutex<Option<String>>>,
}

impl Wide {
    /// Opens a song, from its start.
    pub fn open(source: Box<dyn ReadSeek>) -> Result<Wide, String> {
        Wide::new(open_audio_decoder_from(source, DecoderOptions::default()), None)
    }

    pub fn open_live(live: Live) -> Result<Wide, String> {
        let on_air = OnAir { reader: live.reader, format: live.format, title: live.title };
        Wide::new(on_air.decoder(), Some(on_air))
    }

    fn new(opened: std::io::Result<Box<dyn AudioDecoder>>, live: Option<OnAir>) -> Result<Wide, String> {
        let decoder = opened.map_err(|e| match e.kind() {
            ErrorKind::Unsupported | ErrorKind::InvalidData | ErrorKind::UnexpectedEof => "unsupported format".to_string(),
            _ => format!("can't read it: {e}"),
        })?;
        let spec = decoder.spec();
        if spec.sample_rate == 0 || spec.channels == 0 || spec.format == SampleFormat::Dsd {
            return Err("unsupported format".into());
        }
        Ok(Wide { decoder, live })
    }

    pub fn rate(&self) -> u32 {
        self.decoder.spec().sample_rate
    }

    pub fn layout(&self) -> Layout {
        Layout::of(self.decoder.spec().channels as usize)
    }

    pub fn duration(&self) -> Option<f64> {
        let frames = self.decoder.estimated_total_frames().filter(|n| *n > 0)?;
        Some(frames as f64 / self.rate() as f64)
    }

    /// Seeks to `secs`; returns the position playback continues from.
    pub fn seek(&mut self, secs: f64) -> Result<f64, String> {
        let rate = self.rate() as f64;
        let at = self.decoder.seek((secs.max(0.0) * rate).round() as u64).map_err(|_| "can't seek here")?;
        Ok(at as f64 / rate)
    }

    /// Decodes the next piece into `out`; false at the end.
    pub fn next(&mut self, out: &mut Sound) -> Result<bool, String> {
        let mut errors = 0;
        loop {
            match self.decoder.next_block() {
                Ok(Some(block)) if block.frames == 0 => {}
                Ok(Some(block)) => {
                    interleave(&block, out)?;
                    break;
                }
                // Damaged data: go on after it.
                Err(e) if e.kind() == ErrorKind::InvalidData && errors < MAX_ERRORS => errors += 1,
                Err(e) if e.kind() != ErrorKind::UnexpectedEof && e.kind() != ErrorKind::InvalidData => return Err(e.to_string()),
                Ok(None) | Err(_) => match self.live.as_mut().and_then(OnAir::next_song) {
                    Some(d) => self.decoder = d,
                    None => return Ok(false),
                },
            }
        }
        if let (Some(live), Some(tags)) = (&self.live, self.decoder.take_stream_tags()) {
            *live.title.lock() = on_air(&tags);
        }
        Ok(true)
    }
}

impl OnAir {
    fn decoder(&self) -> std::io::Result<Box<dyn AudioDecoder>> {
        let format = match self.format {
            Format::Mp3 => InputFormat::Mp3,
            Format::Aac => InputFormat::Aac,
            Format::Ogg => InputFormat::Ogg,
            Format::Flac => InputFormat::Flac,
        };
        let input = StreamInput { reader: Box::new(self.reader.clone()), kind: StreamKind::Live, format: Some(format) };
        open_stream_decoder(input, DecoderOptions::default())
    }

    /// An Ogg stream's decoder stops where the next song comes at another sample rate: this
    /// is the one for that song.
    fn next_song(&mut self) -> Option<Box<dyn AudioDecoder>> {
        if self.format != Format::Ogg {
            return None;
        }
        self.reader = self.reader.to_new_song()?;
        self.decoder().ok()
    }
}

/// "Artist - Title", the way stations write it.
fn on_air(tags: &Tags) -> Option<String> {
    let clean = |s: Option<&str>| s.map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    match (clean(tags.artist()), clean(tags.title())) {
        (Some(a), Some(t)) => Some(format!("{a} - {t}")),
        (None, t) => t,
        (a, None) => a,
    }
}

fn interleave(block: &AudioBlock, out: &mut Sound) -> Result<(), String> {
    let AudioSpec { sample_rate, channels, format } = block.spec;
    let ch = channels as usize;
    out.rate = sample_rate;
    out.layout = Layout::of(ch);
    out.samples.clear();
    out.samples.resize(block.frames * ch, 0.0);
    for c in 0..ch {
        let to = out.samples.iter_mut().skip(c).step_by(ch);
        match format {
            SampleFormat::Float => to.zip(block.float_plane(c).unwrap_or_default()).for_each(|(o, s)| *o = *s),
            SampleFormat::Int { bits } => {
                let scale = 1.0 / (1u64 << (bits.clamp(1, 32) - 1)) as f32;
                to.zip(block.int_plane(c).unwrap_or_default()).for_each(|(o, s)| *o = *s as f32 * scale)
            }
            SampleFormat::Dsd => return Err("unsupported format".into()),
        }
    }
    Ok(())
}
