//! The sound card side: one thread owns the output stream, rebuilds it when the device goes
//! away (headphones unplugged, default device changed) and stops it after a while in pause so
//! an idle player costs nothing.

use super::{Cmd, Shared, RECENT_SECS, VIZ_LEN};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, SampleFormat, SizedSample, StreamConfig};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

/// How long the device stays open in pause, so resuming is instant.
const IDLE_CLOSE: Duration = Duration::from_secs(8);
/// Volume / pause fades take about this long (seconds), so nothing clicks.
const FADE_SECS: f32 = 0.008;

pub struct Output {
    wake: mpsc::Sender<()>,
}

impl Output {
    pub fn start(shared: Arc<Mutex<Shared>>, decoder: mpsc::Sender<Cmd>) -> Output {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("audio-out".into())
            .spawn(move || run(shared, rx, decoder))
            .expect("spawn audio output thread");
        Output { wake: tx }
    }

    /// Make sure the device is open and running (called when playback starts).
    pub fn resume(&self) {
        let _ = self.wake.send(());
    }
}

fn run(shared: Arc<Mutex<Shared>>, wake: mpsc::Receiver<()>, decoder: mpsc::Sender<Cmd>) {
    loop {
        let broken = Arc::new(AtomicBool::new(false));
        let stream = match open(&shared, &broken, &decoder) {
            Some(s) => s,
            None => {
                // No usable device right now; try again in a bit (or when asked to play).
                let _ = wake.recv_timeout(Duration::from_secs(2));
                continue;
            }
        };
        let mut running = shared.lock().playing && stream.play().is_ok();
        let mut idle_since = Instant::now();
        loop {
            match wake.recv_timeout(Duration::from_millis(500)) {
                Ok(()) => {
                    if !running {
                        running = stream.play().is_ok();
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
            if broken.load(Ordering::SeqCst) {
                break; // rebuild on the (new) default device
            }
            if shared.lock().playing {
                idle_since = Instant::now();
            } else if running && idle_since.elapsed() > IDLE_CLOSE {
                let _ = stream.pause();
                running = false;
            }
        }
        drop(stream);
    }
}

fn open(shared: &Arc<Mutex<Shared>>, broken: &Arc<AtomicBool>, decoder: &mpsc::Sender<Cmd>) -> Option<cpal::Stream> {
    let host = cpal::default_host();
    let device = host.default_output_device()?;
    let supported = device.default_output_config().ok()?;
    let config: StreamConfig = supported.config();
    let (rate, channels) = (config.sample_rate, config.channels as usize);
    {
        // A different rate or layout than before: the decoder must start over at the same spot.
        let mut s = shared.lock();
        if s.out_rate != rate || s.out_channels != channels {
            s.out_rate = rate;
            s.out_channels = channels;
            if s.loaded {
                let pos = s.position();
                s.flush(pos);
                let _ = decoder.send(Cmd::Seek(pos));
            }
        }
    }
    let result = match supported.sample_format() {
        SampleFormat::F32 => build::<f32>(&device, config, shared, broken),
        SampleFormat::I16 => build::<i16>(&device, config, shared, broken),
        SampleFormat::I32 => build::<i32>(&device, config, shared, broken),
        SampleFormat::U16 => build::<u16>(&device, config, shared, broken),
        SampleFormat::F64 => build::<f64>(&device, config, shared, broken),
        other => {
            eprintln!("unsupported output sample format {other}");
            return None;
        }
    };
    match result {
        Ok(s) => Some(s),
        Err(e) => {
            eprintln!("couldn't open the audio device: {e}");
            None
        }
    }
}

fn build<T>(device: &cpal::Device, config: StreamConfig, shared: &Arc<Mutex<Shared>>, broken: &Arc<AtomicBool>) -> Result<cpal::Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = config.channels as usize;
    let step = 1.0 - (-1.0 / (FADE_SECS * config.sample_rate as f32)).exp();
    let shared = shared.clone();
    let broken_cb = broken.clone();
    let mut gain = 0.0f32;
    device.build_output_stream(
        config,
        move |data: &mut [T], _| {
            let mut s = shared.lock();
            let target = if s.playing && s.loaded { s.volume } else { 0.0 };
            let audible = s.playing || gain > 1e-4;
            let mut starved = false;
            for frame in data.chunks_mut(channels) {
                if audible && s.loaded && s.buf.len() >= channels {
                    gain += (target - gain) * step;
                    let mut mono = 0.0;
                    for out in frame.iter_mut() {
                        let v = s.buf.pop_front().unwrap_or(0.0);
                        mono += v;
                        *out = T::from_sample((v * gain).clamp(-1.0, 1.0));
                    }
                    s.consumed += 1;
                    let i = s.viz_pos;
                    s.viz[i] = mono / channels as f32;
                    s.viz_pos = (i + 1) % VIZ_LEN;
                    let keep = (RECENT_SECS * s.out_rate as f64) as usize;
                    if let Some(r) = &mut s.recent {
                        r.push_back(mono / channels as f32);
                        if r.len() > keep {
                            r.pop_front();
                        }
                    }
                } else {
                    if s.playing && s.loaded && !s.eof {
                        starved = true;
                    }
                    gain = if s.playing { gain } else { 0.0 };
                    for out in frame.iter_mut() {
                        *out = T::from_sample(0.0);
                    }
                }
            }
            s.starving = starved;
        },
        move |err: cpal::Error| {
            match err.kind() {
                ErrorKind::Xrun => {}
                ErrorKind::DeviceChanged | ErrorKind::DeviceNotAvailable | ErrorKind::StreamInvalidated => {
                    broken_cb.store(true, Ordering::SeqCst)
                }
                _ => {
                    eprintln!("audio output error: {err}");
                    broken_cb.store(true, Ordering::SeqCst)
                }
            }
        },
        None,
    )
}
