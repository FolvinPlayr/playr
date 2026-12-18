//! Locating and running the external helpers: yt-dlp, ffmpeg and ffprobe.

use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Default)]
pub struct Tools {
    pub ytdlp: Option<PathBuf>,
    pub ffmpeg: Option<PathBuf>,
    pub ffprobe: Option<PathBuf>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolStatus {
    pub name: String,
    pub path: Option<String>,
    pub version: Option<String>,
    pub install_hint: String,
}

/// A `Command` that never flashes a console window on Windows.
pub fn command(program: &Path) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn extra_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(home) = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }) {
        let home = PathBuf::from(home);
        if cfg!(windows) {
            dirs.push(home.join("scoop").join("shims"));
            if let Some(local) = std::env::var_os("LOCALAPPDATA") {
                dirs.push(PathBuf::from(local).join("Microsoft").join("WinGet").join("Links"));
            }
        } else {
            dirs.push(home.join(".local").join("bin"));
            dirs.push(PathBuf::from("/usr/local/bin"));
            dirs.push(PathBuf::from("/usr/bin"));
            dirs.push(PathBuf::from("/snap/bin"));
            dirs.push(home.join(".local").join("share").join("pipx").join("venvs").join("yt-dlp").join("bin"));
        }
    }
    dirs
}

fn find(name: &str, configured: Option<&str>) -> Option<PathBuf> {
    if let Some(c) = configured.map(str::trim).filter(|c| !c.is_empty()) {
        let p = PathBuf::from(c);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(p) = which::which(name) {
        return Some(p);
    }
    let exe = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    extra_dirs().into_iter().map(|d| d.join(&exe)).find(|p| p.is_file())
}

impl Tools {
    pub fn detect(ytdlp_cfg: Option<&str>, ffmpeg_cfg: Option<&str>) -> Tools {
        let ffmpeg = find("ffmpeg", ffmpeg_cfg);
        // Prefer the ffprobe that sits next to the chosen ffmpeg.
        let ffprobe = ffmpeg
            .as_ref()
            .and_then(|f| f.parent())
            .map(|dir| dir.join(if cfg!(windows) { "ffprobe.exe" } else { "ffprobe" }))
            .filter(|p| p.is_file())
            .or_else(|| find("ffprobe", None));
        Tools { ytdlp: find("yt-dlp", ytdlp_cfg), ffmpeg, ffprobe }
    }

    pub fn require_ytdlp(&self) -> anyhow::Result<&Path> {
        self.ytdlp.as_deref().ok_or_else(|| {
            anyhow::anyhow!("yt-dlp was not found. Install it (see Settings → Tools) or set its location.")
        })
    }

    pub fn require_ffmpeg(&self) -> anyhow::Result<&Path> {
        self.ffmpeg.as_deref().ok_or_else(|| {
            anyhow::anyhow!("ffmpeg was not found. Install it (see Settings → Tools) or set its location.")
        })
    }

    pub fn status(&self) -> Vec<ToolStatus> {
        let win = cfg!(windows);
        vec![
            ToolStatus {
                name: "yt-dlp".into(),
                path: self.ytdlp.as_ref().map(|p| p.to_string_lossy().to_string()),
                version: self.ytdlp.as_ref().and_then(|p| version(p, &["--version"])),
                install_hint: if win {
                    "winget install yt-dlp.yt-dlp".into()
                } else {
                    "pipx install yt-dlp   (or: sudo apt install yt-dlp)".into()
                },
            },
            ToolStatus {
                name: "ffmpeg".into(),
                path: self.ffmpeg.as_ref().map(|p| p.to_string_lossy().to_string()),
                version: self.ffmpeg.as_ref().and_then(|p| version(p, &["-version"])),
                install_hint: if win {
                    "winget install Gyan.FFmpeg".into()
                } else {
                    "sudo apt install ffmpeg   (or your distro's package manager)".into()
                },
            },
        ]
    }
}

static LAST_YTDLP_UPDATE: Mutex<Option<Instant>> = Mutex::new(None);

/// Runs `yt-dlp -U` at most every few hours; true when a newer version got installed.
/// (Installs from a package manager just say to update through it, which is harmless.)
pub fn update_ytdlp_now_and_then(ytdlp: &Path) -> bool {
    let mut last = LAST_YTDLP_UPDATE.lock().unwrap_or_else(|e| e.into_inner());
    if last.is_some_and(|t| t.elapsed() < Duration::from_secs(6 * 3600)) {
        return false;
    }
    *last = Some(Instant::now());
    command(ytdlp)
        .arg("-U")
        .output()
        .is_ok_and(|out| out.status.success() && String::from_utf8_lossy(&out.stdout).contains("Updated yt-dlp to"))
}

fn version(program: &Path, args: &[&str]) -> Option<String> {
    let out = command(program).args(args).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().next()?.trim().to_string();
    // "ffmpeg version N-1234-g... Copyright" → keep it short.
    let short = line
        .strip_prefix("ffmpeg version ")
        .map(|v| v.split_whitespace().next().unwrap_or(v).to_string())
        .unwrap_or(line);
    Some(short)
}
