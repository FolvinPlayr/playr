//! Fallback decoder for formats the built-in decoders don't handle (Opus/WebM, WMA, APE, ...):
//! ffmpeg decodes straight to raw samples at the output rate. Seeking restarts it at the new spot.
//! Live streams (radio) also go through it when they need a decoder we don't have.

use parking_lot::Mutex;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::Arc;

pub static FFMPEG: Mutex<Option<PathBuf>> = Mutex::new(None);

pub struct FfmpegStream {
    child: Arc<Mutex<Child>>,
    out: ChildStdout,
    leftover: Vec<u8>,
}

fn command() -> Result<Command, String> {
    let ffmpeg = FFMPEG.lock().clone().ok_or_else(|| "this format needs ffmpeg, which wasn't found".to_string())?;
    let mut cmd = crate::tools::command(&ffmpeg);
    cmd.args(["-hide_banner", "-v", "error", "-nostdin"]);
    Ok(cmd)
}

fn headers_arg(cmd: &mut Command, headers: &[(String, String)]) {
    if !headers.is_empty() {
        let h: String = headers.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
        cmd.arg("-headers").arg(h);
    }
}

fn start(mut cmd: Command, rate: u32, channels: usize, stdin: Stdio) -> Result<FfmpegStream, String> {
    cmd.args(["-vn", "-f", "f32le", "-ac"]).arg(channels.to_string()).arg("-ar").arg(rate.to_string()).arg("-");
    cmd.stdout(Stdio::piped()).stderr(Stdio::null()).stdin(stdin);
    let mut child = cmd.spawn().map_err(|e| format!("couldn't start ffmpeg: {e}"))?;
    let out = child.stdout.take().ok_or("ffmpeg gave no output")?;
    Ok(FfmpegStream { child: Arc::new(Mutex::new(child)), out, leftover: Vec::new() })
}

/// `input` is a file path or URL; `headers` are sent for URLs.
pub fn open(input: &str, headers: &[(String, String)], start_at: f64, rate: u32, channels: usize) -> Result<FfmpegStream, String> {
    let mut cmd = command()?;
    headers_arg(&mut cmd, headers);
    if start_at > 0.0 {
        cmd.arg("-ss").arg(format!("{start_at:.3}"));
    }
    cmd.arg("-i").arg(input);
    start(cmd, rate, channels, Stdio::null())
}

/// A live stream at `url` (HLS, a radio stream): ffmpeg reconnects when the connection drops.
pub fn open_live(url: &str, headers: &[(String, String)], rate: u32, channels: usize) -> Result<FfmpegStream, String> {
    let mut cmd = command()?;
    headers_arg(&mut cmd, headers);
    if url.starts_with("http") {
        cmd.args(["-reconnect", "1", "-reconnect_streamed", "1", "-reconnect_delay_max", "5"]);
    }
    cmd.arg("-i").arg(url);
    start(cmd, rate, channels, Stdio::null())
}

/// Decodes what `input` gives (a live stream read by Playr itself); `format` is ffmpeg's name
/// for it when known ("aac", "ogg", ...).
pub fn open_reader(mut input: impl Read + Send + 'static, format: Option<&str>, rate: u32, channels: usize) -> Result<FfmpegStream, String> {
    let mut cmd = command()?;
    if let Some(f) = format {
        cmd.args(["-f", f]);
    }
    cmd.args(["-i", "pipe:0"]);
    let stream = start(cmd, rate, channels, Stdio::piped())?;
    let mut stdin = stream.child.lock().stdin.take().ok_or("ffmpeg takes no input")?;
    std::thread::Builder::new()
        .name("radio-feed".into())
        .spawn(move || {
            let mut buf = vec![0u8; 16 * 1024];
            loop {
                match input.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if stdin.write_all(&buf[..n]).is_err() {
                            break;
                        }
                    }
                }
            }
        })
        .map_err(|e| format!("couldn't start feeding ffmpeg ({e})"))?;
    Ok(stream)
}

impl FfmpegStream {
    /// Reads the next block of interleaved samples; `None` at the end.
    pub fn next_block(&mut self) -> Option<Vec<f32>> {
        let mut bytes = std::mem::take(&mut self.leftover);
        let mut chunk = [0u8; 32 * 1024];
        loop {
            match self.out.read(&mut chunk) {
                Ok(0) => {
                    return if bytes.len() >= 4 { Some(to_f32(&bytes, &mut self.leftover)) } else { None };
                }
                Ok(n) => {
                    bytes.extend_from_slice(&chunk[..n]);
                    if bytes.len() >= 16 * 1024 {
                        return Some(to_f32(&bytes, &mut self.leftover));
                    }
                }
                Err(_) => return None,
            }
        }
    }

    /// Stops ffmpeg from another thread (a read waiting on it then ends).
    pub fn killer(&self) -> impl Fn() + Send + Sync + 'static {
        let child = self.child.clone();
        move || {
            let _ = child.lock().kill();
        }
    }
}

fn to_f32(bytes: &[u8], leftover: &mut Vec<u8>) -> Vec<f32> {
    let whole = bytes.len() / 4 * 4;
    leftover.extend_from_slice(&bytes[whole..]);
    bytes[..whole].chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

impl Drop for FfmpegStream {
    fn drop(&mut self) {
        let mut child = self.child.lock();
        let _ = child.kill();
        let _ = child.wait();
    }
}
