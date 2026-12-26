//! Locating and running the external helpers: yt-dlp, and the Deno it runs YouTube's checks with.

use crate::settings::Settings;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Default)]
pub struct Tools {
    pub ytdlp: Option<PathBuf>,
    pub deno: Option<PathBuf>,
    /// The PATH yt-dlp runs with, so it finds `deno` there (the only place it looks). None
    /// when that Deno is the one the PATH gives anyway.
    pub ytdlp_path_env: Option<OsString>,
    /// Playr's own tools folder, where it installs them for the user.
    pub own_dir: PathBuf,
}

#[derive(Debug, Clone)]
pub struct ToolStatus {
    pub name: String,
    pub path: Option<String>,
    pub version: Option<String>,
    /// The copy in use is the one Playr installed.
    pub own: bool,
    /// Playr's own copy is there too, but another one comes first.
    pub own_unused: bool,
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
        // Where Deno's own install script puts it.
        dirs.push(home.join(".deno").join("bin"));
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

fn exe_name(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

/// PLAYR_TEST_NO_SYSTEM_TOOLS=1 hides the tools installed on the system (PATH, Scoop, WinGet,
/// /usr/bin…), to try what a new user without them sees. A location set in Settings and
/// Playr's own copies still count.
fn hide_system_tools() -> bool {
    std::env::var_os("PLAYR_TEST_NO_SYSTEM_TOOLS").is_some_and(|v| !v.is_empty() && v != "0")
}

/// The location the user set first, then whatever is installed on the system, then Playr's own
/// copy: Playr never overrides someone's own setup.
fn find(name: &str, configured: Option<&str>, own_dir: &Path) -> Option<PathBuf> {
    if let Some(c) = configured.map(str::trim).filter(|c| !c.is_empty()) {
        let p = PathBuf::from(c);
        if p.is_file() {
            return Some(p);
        }
    }
    let exe = exe_name(name);
    if !hide_system_tools() {
        if let Ok(p) = which::which(name) {
            return Some(p);
        }
        if let Some(p) = extra_dirs().into_iter().map(|d| d.join(&exe)).find(|p| p.is_file()) {
            return Some(p);
        }
    }
    Some(own_dir.join(&exe)).filter(|p| p.is_file())
}

/// The PATH for yt-dlp with `deno`'s folder on it, or None when the PATH already gives this
/// Deno. A location the user set goes first; Playr's own folder or another found elsewhere goes
/// last, so nothing else on the PATH is shadowed.
fn ytdlp_path_env(deno: &Path, chosen: bool) -> Option<OsString> {
    let current = std::env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<PathBuf> = std::env::split_paths(&current).collect();
    if hide_system_tools() {
        // Hidden from yt-dlp as well.
        let exe = exe_name("deno");
        dirs.retain(|d| !d.join(&exe).is_file());
    } else if which::which("deno").is_ok_and(|p| p == deno) {
        return None;
    }
    let dir = deno.parent()?.to_path_buf();
    if chosen {
        dirs.insert(0, dir);
    } else {
        dirs.push(dir);
    }
    std::env::join_paths(dirs).ok()
}

impl Tools {
    pub fn detect(s: &Settings, own_dir: &Path) -> Tools {
        let deno_cfg = s.deno_path.as_deref().map(str::trim).filter(|c| !c.is_empty());
        let deno = find("deno", deno_cfg, own_dir);
        let ytdlp_path_env = deno.as_deref().and_then(|d| ytdlp_path_env(d, deno_cfg.is_some_and(|c| Path::new(c) == d)));
        Tools {
            ytdlp: find("yt-dlp", s.ytdlp_path.as_deref(), own_dir),
            deno,
            ytdlp_path_env,
            own_dir: own_dir.to_path_buf(),
        }
    }

    pub fn require_ytdlp(&self) -> anyhow::Result<&Path> {
        self.ytdlp.as_deref().ok_or_else(|| {
            anyhow::anyhow!("yt-dlp was not found. Playr can install it for you, or you can set its location, in Settings → Tools.")
        })
    }

    pub fn status(&self) -> Vec<ToolStatus> {
        [("yt-dlp", &self.ytdlp), ("deno", &self.deno)]
            .into_iter()
            .map(|(name, path)| {
                let own = path.as_ref().is_some_and(|p| p.parent() == Some(self.own_dir.as_path()));
                ToolStatus {
                    name: name.into(),
                    path: path.as_ref().map(|p| p.to_string_lossy().to_string()),
                    version: path.as_ref().and_then(|p| version(p)),
                    own,
                    own_unused: !own && self.own_dir.join(exe_name(name)).is_file(),
                }
            })
            .collect()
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

fn version(program: &Path) -> Option<String> {
    let out = command(program).arg("--version").output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().next()?.trim();
    // "deno 2.9.9 (stable, release, …)" → "2.9.9".
    Some(line.strip_prefix("deno ").and_then(|v| v.split_whitespace().next()).unwrap_or(line).to_string())
}
