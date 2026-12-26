//! Installing yt-dlp and Deno for the user. The default puts them in Playr's own folder
//! (`<data dir>/tools`): no admin rights, no PATH changes, nothing installed system-wide. Each
//! download goes straight to disk and is checked against the SHA-256 checksums its makers
//! publish. Installing through the system's package manager instead is offered as an extra.

use crate::app_state::Core;
use crate::jobs::JobHandle;
use crate::{net, tools};
use anyhow::{bail, Context, Result};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use ureq::ResponseExt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tool {
    YtDlp,
    /// The JavaScript runtime yt-dlp needs for YouTube's stream checks.
    Deno,
}

const YTDLP_REPO: &str = "https://github.com/yt-dlp/yt-dlp";
const DENO_REPO: &str = "https://github.com/denoland/deno";

/// Where a tool is downloaded from on this computer.
#[derive(Debug, Clone, Copy)]
pub struct Source {
    /// Who publishes it, in words.
    pub from: &'static str,
    /// Their download page.
    pub site: &'static str,
    /// About how big the download is.
    pub size_mb: u32,
    kind: Kind,
}

#[derive(Debug, Clone, Copy)]
enum Kind {
    /// One program file from yt-dlp's GitHub releases (checksums in SHA2-256SUMS).
    YtDlp { asset: &'static str },
    /// A zip with the program from Deno's GitHub releases (checksum in <asset>.sha256sum).
    Deno { asset: &'static str },
}

impl Tool {
    pub const ALL: [Tool; 2] = [Tool::YtDlp, Tool::Deno];

    pub fn name(self) -> &'static str {
        match self {
            Tool::YtDlp => "yt-dlp",
            Tool::Deno => "deno",
        }
    }

    pub fn from_name(name: &str) -> Option<Tool> {
        Tool::ALL.into_iter().find(|t| t.name() == name)
    }

    /// Why Playr needs it.
    pub fn why(self) -> &'static str {
        match self {
            Tool::YtDlp => "For searching, streaming and downloading from YouTube.",
            Tool::Deno => "Gets yt-dlp past YouTube's checks. Without it, some songs can go missing.",
        }
    }

    /// The program file Playr keeps in its tools folder.
    fn file(self) -> &'static str {
        match (self, cfg!(windows)) {
            (Tool::YtDlp, true) => "yt-dlp.exe",
            (Tool::YtDlp, false) => "yt-dlp",
            (Tool::Deno, true) => "deno.exe",
            (Tool::Deno, false) => "deno",
        }
    }

    /// Where it comes from on this kind of computer; None where Playr can't install it.
    pub fn source(self) -> Option<Source> {
        let (windows, linux) = (cfg!(windows), cfg!(target_os = "linux"));
        let (x64, arm) = (cfg!(target_arch = "x86_64"), cfg!(target_arch = "aarch64"));
        let ytdlp = |asset, size_mb| Source { from: "yt-dlp's official releases on GitHub", site: "github.com/yt-dlp/yt-dlp", size_mb, kind: Kind::YtDlp { asset } };
        let deno = |asset, size_mb| Source { from: "Deno's official releases on GitHub", site: "github.com/denoland/deno", size_mb, kind: Kind::Deno { asset } };
        Some(match self {
            Tool::YtDlp if windows && x64 => ytdlp("yt-dlp.exe", 24),
            Tool::YtDlp if windows && arm => ytdlp("yt-dlp_arm64.exe", 23),
            Tool::YtDlp if linux && x64 => ytdlp("yt-dlp_linux", 42),
            Tool::YtDlp if linux && arm => ytdlp("yt-dlp_linux_aarch64", 41),
            Tool::Deno if windows && x64 => deno("deno-x86_64-pc-windows-msvc.zip", 44),
            Tool::Deno if windows && arm => deno("deno-aarch64-pc-windows-msvc.zip", 42),
            Tool::Deno if linux && x64 => deno("deno-x86_64-unknown-linux-gnu.zip", 43),
            Tool::Deno if linux && arm => deno("deno-aarch64-unknown-linux-gnu.zip", 41),
            _ => return None,
        })
    }
}

/// "yt-dlp" / "yt-dlp and deno".
pub fn names(tools: &[Tool]) -> String {
    tools.iter().map(|t| t.name()).collect::<Vec<_>>().join(" and ")
}

/// Playr's own tools folder.
pub fn dir(data_dir: &Path) -> PathBuf {
    data_dir.join("tools")
}

/// Tools being installed right now (one install of a tool at a time).
static BUSY: Mutex<Vec<Tool>> = Mutex::new(Vec::new());

pub fn busy(tool: Tool) -> bool {
    BUSY.lock().unwrap_or_else(|e| e.into_inner()).contains(&tool)
}

/// Marks tools as being installed until it's dropped.
struct Claim(Vec<Tool>);

impl Claim {
    fn take(tools: &[Tool]) -> Result<Claim> {
        let mut busy = BUSY.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(t) = tools.iter().find(|t| busy.contains(t)) {
            bail!("{} is being installed already", t.name());
        }
        busy.extend_from_slice(tools);
        Ok(Claim(tools.to_vec()))
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        BUSY.lock().unwrap_or_else(|e| e.into_inner()).retain(|t| !self.0.contains(t));
    }
}

/// Downloads `tools` into Playr's tools folder, one after another, as one job in Downloads &
/// tasks. Failures are reported on the job; an error here means it couldn't start.
pub fn install(core: &Arc<Core>, tools: &[Tool]) -> Result<()> {
    let _claim = Claim::take(tools)?;
    let job = core.jobs.start(&format!("Installing {}", names(tools)));
    let dir = dir(&core.data_dir);
    clean_leftovers(&dir);
    // Each tool's share of the progress bar follows its download size.
    let size = |t: &Tool| t.source().map_or(1.0, |s| s.size_mb as f64);
    let total: f64 = tools.iter().map(size).sum();
    let mut from = 0.0;
    let mut installed = Vec::new();
    let mut errors = Vec::new();
    for t in tools {
        let to = from + size(t) / total;
        let part = if tools.len() > 1 { job.part(from, to, t.name()) } else { job.clone() };
        from = to;
        match install_one(core, *t, &dir, &part) {
            Ok(path) => installed.push((*t, path)),
            Err(_) if job.cancelled() => break,
            Err(e) => errors.push(if tools.len() > 1 { format!("{}: {e:#}", t.name()) } else { format!("{e:#}") }),
        }
    }
    core.redetect_tools();
    if job.cancelled() {
        core.jobs.fail(&job, "");
    } else if errors.is_empty() {
        let path = installed.last().map(|(_, p)| crate::util::path_str(p));
        core.jobs.done(&job, "Ready to use", path);
    } else if installed.is_empty() {
        core.jobs.fail(&job, errors.join(" · "));
    } else {
        let ok: Vec<Tool> = installed.iter().map(|(t, _)| *t).collect();
        core.jobs.fail(&job, format!("{} is ready, but {}", names(&ok), errors.join(" · ")));
    }
    Ok(())
}

fn install_one(core: &Core, tool: Tool, dir: &Path, job: &JobHandle) -> Result<PathBuf> {
    let src = tool.source().context("Playr can't install it on this kind of computer")?;
    std::fs::create_dir_all(dir).with_context(|| format!("couldn't make the folder {}", dir.display()))?;
    core.jobs.progress(job, 0.0, "Looking up the newest version…");
    let dest = match src.kind {
        Kind::YtDlp { asset } => {
            let (sums, history) = get_text(&format!("{YTDLP_REPO}/releases/latest/download/SHA2-256SUMS"))?;
            let want = checksum_for(&sums, asset).with_context(|| format!("yt-dlp's checksum list has no {asset}"))?;
            // Download from the same release the checksums came from.
            let url = match release_tag(&history, YTDLP_REPO) {
                Some(tag) => format!("{YTDLP_REPO}/releases/download/{tag}/{asset}"),
                None => format!("{YTDLP_REPO}/releases/latest/download/{asset}"),
            };
            let dest = dir.join(tool.file());
            let part = Leftover(dest.with_file_name(format!("{}.part", tool.file())));
            download_checked(core, job, &url, &part.0, &want, 0.0, 0.95)?;
            make_runnable(&part.0)?;
            put_in_place(&part.0, &dest)?;
            dest
        }
        Kind::Deno { asset } => {
            let (sums, history) = get_text(&format!("{DENO_REPO}/releases/latest/download/{asset}.sha256sum"))?;
            // Written by PowerShell for Windows ("Hash : …"), by sha256sum for Linux.
            let want = any_sha256(&sums).context("Deno's checksum file has no checksum in it")?;
            let url = match release_tag(&history, DENO_REPO) {
                Some(tag) => format!("{DENO_REPO}/releases/download/{tag}/{asset}"),
                None => format!("{DENO_REPO}/releases/latest/download/{asset}"),
            };
            let work = dir.join(".unpacking");
            let _ = std::fs::remove_dir_all(&work);
            std::fs::create_dir_all(&work)?;
            let _cleanup = Leftover(work.clone());
            let archive = work.join("download.zip");
            download_checked(core, job, &url, &archive, &want, 0.0, 0.85)?;
            core.jobs.progress(job, 0.88, "Unpacking…");
            let name = tool.file();
            let unpacked = work.join(name);
            unzip_one(&archive, name, &unpacked, job)?;
            make_runnable(&unpacked)?;
            let dest = dir.join(name);
            put_in_place(&unpacked, &dest)?;
            dest
        }
    };
    core.jobs.progress(job, 0.98, "Making sure it starts…");
    let why = match tools::command(&dest).arg("--version").stdin(Stdio::null()).output() {
        Ok(out) if out.status.success() => return Ok(dest),
        Ok(out) => last_line(&out.stderr).unwrap_or("no message").to_string(),
        Err(e) => e.to_string(),
    };
    // A copy that can't run would only make Playr think the tool is there.
    let _ = std::fs::remove_file(&dest);
    bail!("it was downloaded but doesn't start on this computer: {why}")
}

/// Fetches a small text file (a checksum list), with every address it was redirected through.
fn get_text(url: &str) -> Result<(String, Vec<String>)> {
    let mut resp = net::agent()
        .get(url)
        .config()
        .save_redirect_history(true)
        .build()
        .call()
        .with_context(|| format!("couldn't reach {}", host(url)))?;
    if !resp.status().is_success() {
        bail!("{} answered HTTP {}", host(url), resp.status().as_u16());
    }
    let history = resp.get_redirect_history().map(|h| h.iter().map(|u| u.to_string()).collect()).unwrap_or_default();
    let text = resp.body_mut().with_config().limit(1 << 20).read_to_string()?;
    Ok((text, history))
}

/// Downloads `url` into `dest`, straight to disk, and checks it against the published SHA-256.
/// A download that doesn't match is deleted. Progress fills `from..to` of the job's bar.
fn download_checked(core: &Core, job: &JobHandle, url: &str, dest: &Path, want: &str, from: f64, to: f64) -> Result<()> {
    let result = (|| {
        // The shared client gives up after 30 s in all; a big download only needs data to keep coming.
        let mut resp = net::agent()
            .get(url)
            .config()
            .timeout_global(None)
            .timeout_per_read(Some(Duration::from_secs(30)))
            .build()
            .call()
            .with_context(|| format!("couldn't reach {}", host(url)))?;
        if !resp.status().is_success() {
            bail!("{} answered HTTP {}", host(url), resp.status().as_u16());
        }
        // (A compressed answer's length isn't the file's.)
        let total = resp
            .headers()
            .get("content-length")
            .filter(|_| !resp.headers().contains_key("content-encoding"))
            .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
            .filter(|&t| t > 0);
        let mut reader = resp.body_mut().as_reader();
        let mut file = std::fs::File::create(dest).with_context(|| format!("couldn't write {}", dest.display()))?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; 64 * 1024];
        let mut got = 0u64;
        let mut shown: Option<Instant> = None;
        loop {
            if job.cancelled() {
                bail!("cancelled");
            }
            let n = reader.read(&mut buf).context("the download broke off")?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            file.write_all(&buf[..n]).context("couldn't save the download (is the disk full?)")?;
            got += n as u64;
            if shown.is_none_or(|t| t.elapsed() >= Duration::from_millis(100)) {
                shown = Some(Instant::now());
                let (share, text) = match total {
                    Some(t) => (got as f64 / t as f64, format!("Downloading… {} of {}", mb(got), mb(t))),
                    None => (0.0, format!("Downloading… {}", mb(got))),
                };
                core.jobs.progress(job, from + share.min(1.0) * (to - from), text);
            }
        }
        file.sync_all()?;
        if total.is_some_and(|t| t != got) {
            bail!("the download broke off");
        }
        let have = format!("{:x}", hasher.finalize());
        if !have.eq_ignore_ascii_case(want) {
            bail!("the download doesn't match the checksum its makers publish, so Playr threw it away. Try again later");
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(dest);
    }
    result
}

/// Takes the file called `name` out of a zip (stored or deflated, as Deno's are) into `dest`,
/// streaming it from disk, and checks it against the CRC the zip lists for it.
fn unzip_one(archive: &Path, name: &str, dest: &Path, job: &JobHandle) -> Result<()> {
    use std::io::{Seek, SeekFrom};
    // Little-endian numbers in the zip's records.
    let num = |b: &[u8], at: usize, len: usize| -> Result<u64> {
        let bytes = b.get(at..at + len).context("the zip is damaged")?;
        Ok(bytes.iter().rev().fold(0u64, |n, &x| n << 8 | x as u64))
    };
    let mut file = std::fs::File::open(archive)?;
    let size = file.metadata()?.len();
    // The directory at the end says where each file is.
    let tail_len = size.min(22 + 65_535);
    file.seek(SeekFrom::Start(size - tail_len))?;
    let mut tail = vec![0u8; tail_len as usize];
    file.read_exact(&mut tail)?;
    let end = tail.windows(4).rposition(|w| w == b"PK\x05\x06").context("the download isn't a zip file")?;
    let end = &tail[end..];
    let (count, dir_len, dir_at) = (num(end, 10, 2)?, num(end, 12, 4)?, num(end, 16, 4)?);
    if dir_at == 0xFFFF_FFFF || dir_len > 16 << 20 {
        bail!("the zip is too big for Playr to read");
    }
    file.seek(SeekFrom::Start(dir_at))?;
    let mut entries = vec![0u8; dir_len as usize];
    file.read_exact(&mut entries)?;
    let mut at = 0;
    for _ in 0..count {
        if num(&entries, at, 4)? != 0x0201_4b50 {
            bail!("the zip is damaged");
        }
        let (method, crc) = (num(&entries, at + 10, 2)?, num(&entries, at + 16, 4)? as u32);
        let (packed, unpacked) = (num(&entries, at + 20, 4)?, num(&entries, at + 24, 4)?);
        let name_len = num(&entries, at + 28, 2)? as usize;
        let more = num(&entries, at + 30, 2)? as usize + num(&entries, at + 32, 2)? as usize;
        let local_at = num(&entries, at + 42, 4)?;
        let entry = entries.get(at + 46..at + 46 + name_len).context("the zip is damaged")?;
        at += 46 + name_len + more;
        if entry.rsplit(|&b| b == b'/').next() != Some(name.as_bytes()) {
            continue;
        }
        if [packed, unpacked, local_at].contains(&0xFFFF_FFFF) {
            bail!("the zip is too big for Playr to read");
        }
        // The file's own header, then its data.
        file.seek(SeekFrom::Start(local_at))?;
        let mut header = [0u8; 30];
        file.read_exact(&mut header)?;
        if num(&header, 0, 4)? != 0x0403_4b50 {
            bail!("the zip is damaged");
        }
        file.seek(SeekFrom::Current((num(&header, 26, 2)? + num(&header, 28, 2)?) as i64))?;
        let data = (&mut file).take(packed);
        let mut reader: Box<dyn Read + '_> = match method {
            0 => Box::new(data),
            8 => Box::new(flate2::read::DeflateDecoder::new(data)),
            m => bail!("the zip uses a kind of compression Playr can't unpack ({m})"),
        };
        let mut out = std::fs::File::create(dest).with_context(|| format!("couldn't write {}", dest.display()))?;
        let mut hasher = crc32fast::Hasher::new();
        let mut buf = vec![0u8; 64 * 1024];
        let mut written = 0u64;
        loop {
            if job.cancelled() {
                bail!("cancelled");
            }
            let n = reader.read(&mut buf).context("couldn't unpack the download")?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            out.write_all(&buf[..n]).context("couldn't save the unpacked file (is the disk full?)")?;
            written += n as u64;
        }
        if written != unpacked || hasher.finalize() != crc {
            bail!("the unpacked file is damaged");
        }
        return Ok(());
    }
    bail!("{name} isn't in the download")
}

/// Moves a finished file to `dest`. A running program can't be replaced on Windows, but it can
/// be renamed, so an old copy that's in use is moved aside and deleted later.
fn put_in_place(new: &Path, dest: &Path) -> Result<()> {
    if dest.exists() && std::fs::remove_file(dest).is_err() {
        std::fs::rename(dest, aside(dest)).with_context(|| format!("{} is in use", file_name(dest)))?;
    }
    std::fs::rename(new, dest).with_context(|| format!("couldn't put {} in place", file_name(dest)))
}

/// A name to move a file in use to; `clean_leftovers` deletes it later.
fn aside(path: &Path) -> PathBuf {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    path.with_file_name(format!("{}.old-{stamp}", file_name(path)))
}

fn make_runnable(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).with_context(|| format!("couldn't make {} runnable", file_name(path)))?;
    }
    let _ = path;
    Ok(())
}

/// Deletes what an interrupted install or a replaced program left in the tools folder.
pub fn clean_leftovers(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let path = e.path();
        if name == ".unpacking" {
            let _ = std::fs::remove_dir_all(&path);
        } else if name.ends_with(".part") || name.contains(".old-") {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Deletes Playr's own copy of `tool`.
pub fn remove(core: &Core, tool: Tool) -> Result<()> {
    if busy(tool) {
        bail!("{} is being installed right now", tool.name());
    }
    let dir = dir(&core.data_dir);
    let path = dir.join(tool.file());
    if path.exists() && std::fs::remove_file(&path).is_err() {
        // In use (Windows): move it aside; it's deleted once it's no longer running.
        let old = aside(&path);
        std::fs::rename(&path, &old).with_context(|| format!("{} is in use right now", tool.name()))?;
        let _ = std::fs::remove_file(&old);
    }
    clean_leftovers(&dir);
    core.redetect_tools();
    Ok(())
}

/// A file or folder that's deleted when this goes out of scope (unless it was moved away).
struct Leftover(PathBuf);

impl Drop for Leftover {
    fn drop(&mut self) {
        if self.0.is_dir() {
            let _ = std::fs::remove_dir_all(&self.0);
        } else {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

/// The checksum listed for `name` in a SHA-256 list ("<hash>  <file>" lines).
fn checksum_for(sums: &str, name: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let mut it = line.split_whitespace();
        let hash = it.next()?;
        let file = it.next().unwrap_or_default().trim_start_matches('*');
        (is_sha256(hash) && file == name).then(|| hash.to_ascii_lowercase())
    })
}

/// The first SHA-256 anywhere in a checksum file, whatever its layout.
fn any_sha256(text: &str) -> Option<String> {
    text.split(|c: char| !c.is_ascii_alphanumeric()).find(|w| is_sha256(w)).map(str::to_ascii_lowercase)
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The release tag in a GitHub redirect from …/releases/latest/download/… to …/releases/download/<tag>/….
fn release_tag(history: &[String], repo: &str) -> Option<String> {
    let prefix = format!("{repo}/releases/download/");
    history.iter().find_map(|u| u.strip_prefix(&prefix)?.split('/').next().filter(|t| !t.is_empty() && *t != "latest").map(str::to_string))
}

fn host(url: &str) -> &str {
    url.split("://").nth(1).and_then(|r| r.split('/').next()).unwrap_or(url)
}

fn file_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
}

fn mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_000_000.0)
}

fn last_line(bytes: &[u8]) -> Option<&str> {
    std::str::from_utf8(bytes).ok()?.lines().map(str::trim).rfind(|l| !l.is_empty())
}

// ---------------------------------------------------------------------------------------------
// The system's package manager (optional; the download above is the default)

/// A package manager Playr can install the tools with.
#[derive(Debug, Clone)]
pub struct SystemManager {
    /// "winget", "apt", "dnf", "pacman" or "zypper".
    pub name: &'static str,
    /// Linux: pkexec is there to ask for the system password (else the user runs the command).
    pkexec: bool,
}

/// The exact commands for installing some tools with a package manager.
#[derive(Debug, Clone)]
pub struct SystemPlan {
    pub manager: &'static str,
    pub tools: Vec<Tool>,
    /// Tools this package manager doesn't have (Deno isn't packaged by most distributions).
    pub missing: Vec<Tool>,
    /// As shown to the user, one command per line.
    pub shown: Vec<String>,
    /// What Playr runs; empty when it can't run them itself (no pkexec: the user runs `shown`
    /// in a terminal).
    commands: Vec<Vec<String>>,
}

impl SystemPlan {
    pub fn can_run(&self) -> bool {
        !self.commands.is_empty()
    }
}

/// The package manager on this computer, if Playr knows how to use it: winget on Windows;
/// on Linux apt, dnf, pacman or zypper, picked from /etc/os-release.
pub fn system_manager() -> Option<SystemManager> {
    if cfg!(windows) {
        return which::which("winget").ok().map(|_| SystemManager { name: "winget", pkexec: false });
    }
    if !cfg!(target_os = "linux") {
        return None;
    }
    let release = std::fs::read_to_string("/etc/os-release").or_else(|_| std::fs::read_to_string("/usr/lib/os-release")).ok()?;
    let name = distro_manager(&release)?;
    let program = if name == "apt" { "apt-get" } else { name };
    which::which(program).ok()?;
    Some(SystemManager { name, pkexec: which::which("pkexec").is_ok() })
}

/// The package manager of a Linux distribution, from its os-release ID and ID_LIKE.
fn distro_manager(os_release: &str) -> Option<&'static str> {
    let field = |key: &str| {
        os_release
            .lines()
            .find_map(|l| l.trim().strip_prefix(key)?.strip_prefix('='))
            .map(|v| v.trim().trim_matches(['"', '\'']).to_lowercase())
            .unwrap_or_default()
    };
    let ids = format!("{} {}", field("ID"), field("ID_LIKE"));
    ids.split_whitespace().find_map(|id| {
        Some(match id {
            "debian" | "ubuntu" | "linuxmint" | "pop" | "elementary" | "zorin" | "kali" | "raspbian" | "neon" | "mx" => "apt",
            "fedora" | "rhel" | "centos" | "rocky" | "almalinux" | "nobara" | "ultramarine" => "dnf",
            "arch" | "manjaro" | "endeavouros" | "garuda" | "cachyos" | "artix" => "pacman",
            id if id.starts_with("opensuse") || id == "suse" || id == "sles" => "zypper",
            _ => return None,
        })
    })
}

impl SystemManager {
    /// The package that has `tool`, if this package manager has one (of the Linux ones, only
    /// Arch packages Deno).
    fn package(&self, tool: Tool) -> Option<&'static str> {
        Some(match (tool, self.name) {
            (Tool::YtDlp, "winget") => "yt-dlp.yt-dlp",
            (Tool::Deno, "winget") => "DenoLand.Deno",
            (Tool::YtDlp, _) => "yt-dlp",
            (Tool::Deno, "pacman") => "deno",
            (Tool::Deno, _) => return None,
        })
    }

    pub fn plan(&self, wanted: &[Tool]) -> SystemPlan {
        let (tools, missing): (Vec<Tool>, Vec<Tool>) = wanted.iter().partition(|t| self.package(**t).is_some());
        let packages: Vec<&str> = tools.iter().filter_map(|t| self.package(*t)).collect();
        let words = |list: &[&str]| list.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        let (shown, commands): (Vec<String>, Vec<Vec<String>>) = if packages.is_empty() {
            (Vec::new(), Vec::new())
        } else if self.name == "winget" {
            let commands: Vec<Vec<String>> = packages
                .iter()
                .map(|id| {
                    words(&["winget", "install", "--id", id, "--exact", "--source", "winget", "--accept-source-agreements", "--accept-package-agreements", "--disable-interactivity"])
                })
                .collect();
            (commands.iter().map(|c| c.join(" ")).collect(), commands)
        } else {
            let base: &[&str] = match self.name {
                "apt" => &["apt-get", "install", "-y"],
                "dnf" => &["dnf", "install", "-y"],
                "pacman" => &["pacman", "-S", "--needed", "--noconfirm"],
                _ => &["zypper", "--non-interactive", "install"],
            };
            let mut cmd = words(base);
            cmd.extend(words(&packages));
            if self.pkexec {
                cmd.insert(0, "pkexec".into());
                (vec![cmd.join(" ")], vec![cmd])
            } else {
                (vec![format!("sudo {}", cmd.join(" "))], Vec::new())
            }
        };
        SystemPlan { manager: self.name, tools, missing, shown, commands }
    }
}

/// Runs a package-manager plan as a job in Downloads & tasks.
pub fn install_with_system(core: &Arc<Core>, plan: &SystemPlan) -> Result<()> {
    if !plan.can_run() {
        bail!("run the command in a terminal");
    }
    let _claim = Claim::take(&plan.tools)?;
    let job = core.jobs.start(&format!("Installing {} with {}", names(&plan.tools), plan.manager));
    let result = plan.commands.iter().try_for_each(|cmd| run_manager(core, &job, plan.manager, cmd));
    core.redetect_tools();
    match result {
        Ok(()) => core.jobs.done(&job, "Ready to use", None),
        Err(e) => core.jobs.fail(&job, format!("{e:#}")),
    }
    Ok(())
}

fn run_manager(core: &Core, job: &JobHandle, manager: &str, cmd: &[String]) -> Result<()> {
    let (program, args) = cmd.split_first().context("empty command")?;
    core.jobs.progress(job, 0.0, if program == "pkexec" { "Waiting for your password…" } else { "Starting…" });
    let mut child = tools::command(Path::new(program))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("couldn't run {program}"))?;
    // The newest line either stream printed, shown as the job's message.
    let last = Arc::new(Mutex::new(String::new()));
    let readers = [
        child.stdout.take().map(|r| follow(r, last.clone())),
        child.stderr.take().map(|r| follow(r, last.clone())),
    ];
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if job.cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            bail!("cancelled");
        }
        let line = last.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if !line.is_empty() {
            core.jobs.progress(job, 0.0, line);
        }
        std::thread::sleep(Duration::from_millis(200));
    };
    for r in readers.into_iter().flatten() {
        let _ = r.join();
    }
    let line = last.lock().unwrap_or_else(|e| e.into_inner()).clone();
    match status.code() {
        Some(0) => Ok(()),
        Some(126) if program == "pkexec" => bail!("the password prompt was closed"),
        Some(127) if program == "pkexec" => bail!("not allowed to install system-wide"),
        _ if line.is_empty() => bail!("{manager} stopped with an error ({status})"),
        _ => bail!("{manager} stopped with an error: {line}"),
    }
}

/// Keeps the newest line of a program's output in `last` (progress bars redraw with \r).
fn follow(mut stream: impl Read + Send + 'static, last: Arc<Mutex<String>>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let keep = |line: &[u8]| {
            let text = String::from_utf8_lossy(line).trim().to_string();
            if text.chars().any(char::is_alphanumeric) {
                *last.lock().unwrap_or_else(|e| e.into_inner()) = text;
            }
        };
        let mut buf = [0u8; 4096];
        let mut line = Vec::new();
        while let Ok(n) = stream.read(&mut buf) {
            if n == 0 {
                break;
            }
            for &b in &buf[..n] {
                if b == b'\r' || b == b'\n' {
                    keep(&line);
                    line.clear();
                } else {
                    line.push(b);
                }
            }
        }
        keep(&line);
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksums() {
        let sums = "64dc23fcd1838b1c085d20b4e60c63add7d8847f93348f58f28dc91ddf9a07cf  yt-dlp\n\
                    4ECF269CF8D492DF9A1E5C8B52658A2B531BB18CB7739045229707FA3D8C76B6 *yt-dlp.exe\n";
        assert_eq!(checksum_for(sums, "yt-dlp.exe").as_deref(), Some("4ecf269cf8d492df9a1e5c8b52658a2b531bb18cb7739045229707fa3d8c76b6"));
        assert_eq!(checksum_for(sums, "yt-dlp").as_deref(), Some("64dc23fcd1838b1c085d20b4e60c63add7d8847f93348f58f28dc91ddf9a07cf"));
        assert_eq!(checksum_for(sums, "yt-dlp_linux"), None);
        assert_eq!(checksum_for("not a hash", "a"), None);
        // Deno's: PowerShell's Get-FileHash layout for Windows, sha256sum's for Linux.
        let powershell = "\r\nAlgorithm : SHA256\r\nHash      : EFDEB5D780FABA02B4AF2DDDAAAE6B360C188F97F0E43774DF56E0240B7AEADE\r\nPath      : C:\\a\\deno-x86_64-pc-windows-msvc.zip\r\n";
        assert_eq!(any_sha256(powershell).as_deref(), Some("efdeb5d780faba02b4af2dddaaae6b360c188f97f0e43774df56e0240b7aeade"));
        let linux = "96d071a7efe3104f3aab665ea4cfd7be8268a9b0e1ecdb4648b0108da91dd909  deno-x86_64-unknown-linux-gnu.zip\n";
        assert_eq!(any_sha256(linux).as_deref(), Some("96d071a7efe3104f3aab665ea4cfd7be8268a9b0e1ecdb4648b0108da91dd909"));
        assert_eq!(any_sha256("Hash : nothing here"), None);
    }

    /// A zip with the given (name, data, deflate?) files, as zip tools write them.
    fn make_zip(files: &[(&str, &[u8], bool)]) -> Vec<u8> {
        use flate2::write::DeflateEncoder;
        let (mut out, mut dir) = (Vec::new(), Vec::new());
        let le16 = |v: &mut Vec<u8>, n: u16| v.extend_from_slice(&n.to_le_bytes());
        let le32 = |v: &mut Vec<u8>, n: u32| v.extend_from_slice(&n.to_le_bytes());
        for (name, data, deflate) in files {
            let packed = if *deflate {
                let mut e = DeflateEncoder::new(Vec::new(), flate2::Compression::default());
                e.write_all(data).unwrap();
                e.finish().unwrap()
            } else {
                data.to_vec()
            };
            let crc = crc32fast::hash(data);
            let at = out.len() as u32;
            let method = if *deflate { 8 } else { 0 };
            le32(&mut out, 0x0403_4b50);
            for n in [20, 0, method, 0, 0] {
                le16(&mut out, n);
            }
            for n in [crc, packed.len() as u32, data.len() as u32] {
                le32(&mut out, n);
            }
            le16(&mut out, name.len() as u16);
            le16(&mut out, 4);
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(b"\xfe\xca\0\0");
            out.extend_from_slice(&packed);
            le32(&mut dir, 0x0201_4b50);
            for n in [20, 20, 0, method, 0, 0] {
                le16(&mut dir, n);
            }
            for n in [crc, packed.len() as u32, data.len() as u32] {
                le32(&mut dir, n);
            }
            for n in [name.len() as u16, 0, 0, 0, 0] {
                le16(&mut dir, n);
            }
            le32(&mut dir, 0);
            le32(&mut dir, at);
            dir.extend_from_slice(name.as_bytes());
        }
        let dir_at = out.len() as u32;
        out.extend_from_slice(&dir);
        le32(&mut out, 0x0605_4b50);
        for n in [0, 0, files.len() as u16, files.len() as u16] {
            le16(&mut out, n);
        }
        le32(&mut out, dir.len() as u32);
        le32(&mut out, dir_at);
        le16(&mut out, 0);
        out
    }

    #[test]
    fn unzips_one_file() {
        let tmp = std::env::temp_dir().join(format!("playr-unzip-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let jobs = crate::jobs::Jobs::new(Arc::new(crate::events::Events::default()));
        let job = jobs.start("unzip");
        let program: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let zip = tmp.join("t.zip");
        std::fs::write(&zip, make_zip(&[("README.md", b"hello", false), ("deno-x/deno.exe", &program, true), ("deno", b"stored", false)])).unwrap();
        let out = tmp.join("out");
        unzip_one(&zip, "deno.exe", &out, &job).unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), program);
        unzip_one(&zip, "deno", &out, &job).unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), b"stored");
        assert!(unzip_one(&zip, "other", &out, &job).is_err());
        // A damaged file inside is caught by its CRC.
        let mut bad = std::fs::read(&zip).unwrap();
        let at = bad.windows(5).position(|w| w == b"hello").unwrap();
        bad[at] = b'j';
        std::fs::write(&zip, bad).unwrap();
        let err = unzip_one(&zip, "README.md", &out, &job).unwrap_err();
        assert!(format!("{err}").contains("damaged"), "{err}");
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn release_tag_from_redirects() {
        let history = vec![
            "https://github.com/yt-dlp/yt-dlp/releases/latest/download/SHA2-256SUMS".to_string(),
            "https://github.com/yt-dlp/yt-dlp/releases/download/2026.12.12/SHA2-256SUMS".to_string(),
            "https://release-assets.githubusercontent.com/github-production-release-asset/123".to_string(),
        ];
        assert_eq!(release_tag(&history, YTDLP_REPO).as_deref(), Some("2026.12.12"));
        assert_eq!(release_tag(&history[..1], YTDLP_REPO), None);
    }

    #[test]
    fn linux_package_managers() {
        assert_eq!(distro_manager("NAME=\"Ubuntu\"\nID=ubuntu\nID_LIKE=debian\nVERSION_ID=\"24.04\""), Some("apt"));
        assert_eq!(distro_manager("ID=linuxmint\nID_LIKE=\"ubuntu debian\""), Some("apt"));
        assert_eq!(distro_manager("ID=fedora\nVERSION_ID=41"), Some("dnf"));
        assert_eq!(distro_manager("ID=\"rocky\"\nID_LIKE=\"rhel centos fedora\""), Some("dnf"));
        assert_eq!(distro_manager("ID=arch"), Some("pacman"));
        assert_eq!(distro_manager("ID=endeavouros\nID_LIKE=arch"), Some("pacman"));
        assert_eq!(distro_manager("ID=\"opensuse-tumbleweed\"\nID_LIKE=\"opensuse suse\""), Some("zypper"));
        assert_eq!(distro_manager("ID=someos\nID_LIKE=debian"), Some("apt"));
        assert_eq!(distro_manager("ID=nixos"), None);
    }

    #[test]
    fn package_commands() {
        let apt = SystemManager { name: "apt", pkexec: true }.plan(&Tool::ALL);
        assert_eq!(apt.shown, vec!["pkexec apt-get install -y yt-dlp"]);
        assert_eq!(apt.missing, vec![Tool::Deno]);
        assert!(apt.can_run());
        let deno_only = SystemManager { name: "apt", pkexec: true }.plan(&[Tool::Deno]);
        assert!(deno_only.shown.is_empty() && !deno_only.can_run());
        let dnf = SystemManager { name: "dnf", pkexec: false }.plan(&[Tool::YtDlp]);
        assert_eq!(dnf.shown, vec!["sudo dnf install -y yt-dlp"]);
        assert!(!dnf.can_run());
        let pacman = SystemManager { name: "pacman", pkexec: true }.plan(&[Tool::YtDlp, Tool::Deno]);
        assert_eq!(pacman.shown, vec!["pkexec pacman -S --needed --noconfirm yt-dlp deno"]);
        let winget = SystemManager { name: "winget", pkexec: false }.plan(&Tool::ALL);
        assert_eq!(winget.shown.len(), 2);
        assert!(winget.shown[1].starts_with("winget install --id DenoLand.Deno --exact"));
    }

    #[test]
    fn every_tool_has_a_source_here() {
        // Windows and Linux on x86-64 and ARM64 are covered.
        if cfg!(any(windows, target_os = "linux")) && cfg!(any(target_arch = "x86_64", target_arch = "aarch64")) {
            assert!(Tool::ALL.iter().all(|t| t.source().is_some()));
        }
    }

    /// A real install into a scratch profile, checksums and all:
    /// `PLAYR_DATA_DIR=<empty scratch dir> cargo test live_install -- --ignored --nocapture`
    /// (PLAYR_TOOLS=yt-dlp or deno for just one).
    #[test]
    #[ignore]
    fn live_install() {
        assert!(std::env::var_os("PLAYR_DATA_DIR").is_some(), "use a scratch profile");
        let core = Core::init().unwrap();
        let tools: Vec<Tool> = match std::env::var("PLAYR_TOOLS") {
            Ok(list) => list.split(',').filter_map(|n| Tool::from_name(n.trim())).collect(),
            Err(_) => Tool::ALL.to_vec(),
        };
        let started = Instant::now();
        install(&core, &tools).unwrap();
        let job = core.jobs.list().pop().unwrap();
        println!("{:?} after {:.0?}: {}", job.status, started.elapsed(), job.message);
        assert_eq!(job.status, crate::jobs::JobStatus::Done, "{}", job.message);
        let found = core.tools.read().clone();
        println!("{found:#?}");
        let own = dir(&core.data_dir);
        for t in &tools {
            assert!(own.join(t.file()).is_file(), "{} missing", t.name());
        }
        let left: Vec<String> = std::fs::read_dir(&own).unwrap().flatten().map(|e| e.file_name().to_string_lossy().to_string()).collect();
        println!("in the tools folder: {left:?}");
        assert!(!left.iter().any(|f| f.ends_with(".part") || f.contains(".old-") || f == ".unpacking"), "leftovers: {left:?}");
    }

    /// yt-dlp finds the Deno Playr found, even off the PATH: in a scratch profile with Playr's
    /// own yt-dlp and Deno installed,
    /// `PLAYR_TEST_NO_SYSTEM_TOOLS=1 PLAYR_DATA_DIR=<scratch> cargo test live_ytdlp_finds_deno -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_ytdlp_finds_deno() {
        assert!(std::env::var_os("PLAYR_DATA_DIR").is_some(), "use a scratch profile");
        let core = Core::init().unwrap();
        let deno = core.tools.read().deno.clone();
        println!("deno: {deno:?}");
        assert!(deno.is_some(), "install Deno into the profile first (live_install with PLAYR_TOOLS=deno)");
        let dl = crate::youtube::YtDlp::from_core(&core).unwrap();
        println!("yt-dlp: {:?}", dl.path);
        let out = dl
            .command(false)
            .args(["-v", "--simulate", "--no-playlist", "-f", "bestaudio", "https://music.youtube.com/watch?v=dQw4w9WgXcQ"])
            .output()
            .unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        for line in err.lines().filter(|l| {
            let l = l.to_lowercase();
            l.contains("js") || l.contains("javascript") || l.contains("deno") || l.contains("challenge") || l.contains("error")
        }) {
            println!("{line}");
        }
        assert!(out.status.success(), "yt-dlp failed");
        assert!(!err.contains("No supported JavaScript runtime"), "yt-dlp didn't find Deno");
        let runtimes = err.lines().find(|l| l.contains("JS runtimes")).unwrap_or_default();
        assert!(runtimes.contains("deno"), "{runtimes}");
    }

    /// A download that doesn't match its checksum is refused and deleted:
    /// `PLAYR_DATA_DIR=<empty scratch dir> cargo test live_bad_checksum -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_bad_checksum() {
        assert!(std::env::var_os("PLAYR_DATA_DIR").is_some(), "use a scratch profile");
        let core = Core::init().unwrap();
        let job = core.jobs.start("checksum test");
        let dest = core.data_dir.join("sums.part");
        let url = format!("{YTDLP_REPO}/releases/latest/download/SHA2-256SUMS");
        let wrong = "0".repeat(64);
        let err = download_checked(&core, &job, &url, &dest, &wrong, 0.0, 1.0).unwrap_err();
        println!("{err:#}");
        assert!(format!("{err:#}").contains("checksum"));
        assert!(!dest.exists(), "a refused download must be deleted");
        // The same file against its real checksum (from a second copy) goes through.
        let (text, _) = get_text(&url).unwrap();
        let right = format!("{:x}", Sha256::digest(text.as_bytes()));
        download_checked(&core, &job, &url, &dest, &right, 0.0, 1.0).unwrap();
        assert!(dest.is_file());
        std::fs::remove_file(&dest).unwrap();
    }
}
