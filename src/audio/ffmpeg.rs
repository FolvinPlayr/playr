//! Fallback decoder for formats the built-in decoders don't handle (Opus/WebM, WMA, APE, ...):
//! ffmpeg decodes straight to raw samples at the output rate. Seeking restarts it at the new spot.

use parking_lot::Mutex;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Stdio};

pub static FFMPEG: Mutex<Option<PathBuf>> = Mutex::new(None);

pub struct FfmpegStream {
    child: Child,
    out: ChildStdout,
    leftover: Vec<u8>,
}

/// `input` is a file path or URL; `headers` are sent for URLs.
pub fn open(input: &str, headers: &[(String, String)], start: f64, rate: u32, channels: usize) -> Result<FfmpegStream, String> {
    let ffmpeg = FFMPEG.lock().clone().ok_or_else(|| "this format needs ffmpeg, which wasn't found".to_string())?;
    let mut cmd = crate::tools::command(&ffmpeg);
    cmd.args(["-hide_banner", "-v", "error", "-nostdin"]);
    if !headers.is_empty() {
        let h: String = headers.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
        cmd.arg("-headers").arg(h);
    }
    if start > 0.0 {
        cmd.arg("-ss").arg(format!("{start:.3}"));
    }
    cmd.arg("-i").arg(input);
    cmd.args(["-vn", "-f", "f32le", "-ac"]).arg(channels.to_string()).arg("-ar").arg(rate.to_string()).arg("-");
    cmd.stdout(Stdio::piped()).stderr(Stdio::null()).stdin(Stdio::null());
    let mut child = cmd.spawn().map_err(|e| format!("couldn't start ffmpeg: {e}"))?;
    let out = child.stdout.take().ok_or("ffmpeg gave no output")?;
    Ok(FfmpegStream { child, out, leftover: Vec::new() })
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
}

fn to_f32(bytes: &[u8], leftover: &mut Vec<u8>) -> Vec<f32> {
    let whole = bytes.len() / 4 * 4;
    leftover.extend_from_slice(&bytes[whole..]);
    bytes[..whole].chunks_exact(4).map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}

impl Drop for FfmpegStream {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
