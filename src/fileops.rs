//! Operations on song files: tag editing, renaming, moving, deleting and converting.
//! Every operation keeps the song's database row (and therefore its play history).

use crate::app_state::Core;
use crate::jobs::JobHandle;
use crate::library::{self, file_stem};
use crate::{db, naming, settings, tags, tools, util};
use anyhow::{bail, Context, Result};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

fn same_file(a: &Path, b: &Path) -> bool {
    util::path_key(&util::path_str(a)) == util::path_key(&util::path_str(b))
}

/// Renames a song file (keeping its extension). Caller must hold `scan_lock`.
fn rename_locked(core: &Core, id: i64, new_stem: &str) -> Result<PathBuf> {
    let old = core.track_path(id).context("song not found")?;
    let ext = util::ext_of(&old);
    let stem = util::sanitize_file_name(new_stem);
    let new = old.with_file_name(format!("{stem}.{ext}"));
    if new == old {
        return Ok(old);
    }
    if new.exists() && !same_file(&old, &new) {
        bail!("A file named \"{stem}.{ext}\" already exists in that folder.");
    }
    std::fs::rename(&old, &new).with_context(|| format!("couldn't rename {}", old.display()))?;
    let conn = core.db.lock();
    let new_path = util::path_str(&new);
    if let Some(other) = db::track_id_by_path(&conn, &new_path)? {
        if other != id {
            db::merge_track_into(&conn, other, id)?;
        }
    }
    conn.execute(
        "UPDATE tracks SET path = ?2, file_name = ?3 WHERE id = ?1",
        params![id, new_path, new.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()],
    )?;
    drop(conn);
    // Keep the in-memory path current so follow-up operations in this batch find the file.
    {
        let mut guard = core.snapshot.write();
        let snap = Arc::make_mut(&mut guard);
        if let Some(&i) = snap.index.get(&id) {
            snap.tracks[i].path = new_path.clone();
            snap.tracks[i].file_name = new.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        }
    }
    Ok(new)
}

pub fn rename_track(core: &Core, id: i64, new_stem: &str) -> Result<String> {
    let new = {
        let _g = core.scan_lock.lock();
        rename_locked(core, id, new_stem)?
    };
    library::refresh(core)?;
    Ok(util::path_str(&new))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagWriteRequest {
    pub ids: Vec<i64>,
    #[serde(default)]
    pub edit: tags::TagEdit,
    /// "keep" (default), "remove", or a path to an image file.
    pub cover: Option<String>,
    /// Set artist + title from each file name ("ALESTORM drink" → artist ALESTORM, title drink).
    #[serde(default)]
    pub fill_from_names: bool,
    /// Rename files from their (new) artist + title using the naming style.
    #[serde(default)]
    pub rename_from_tags: bool,
    /// Rename a single file to this name (without extension).
    pub new_file_name: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchResult {
    pub done: usize,
    pub renamed: usize,
    pub errors: Vec<String>,
}

pub fn write_tags_batch(core: &Core, req: &TagWriteRequest, job: Option<&JobHandle>) -> Result<BatchResult> {
    let ffmpeg = core.tools.read().ffmpeg.clone();
    let style = core.settings.read().name_style.clone();
    let cover = match req.cover.as_deref() {
        None | Some("") | Some("keep") => tags::CoverEdit::Keep,
        Some("remove") => tags::CoverEdit::Remove,
        Some(path) => {
            let bytes = std::fs::read(path).with_context(|| format!("can't read image {path}"))?;
            tags::CoverEdit::Set(tags::to_cover_jpeg(&bytes, 1000, false)?)
        }
    };
    let mut result = BatchResult::default();
    let total = req.ids.len().max(1);
    let _g = core.scan_lock.lock();
    for (n, id) in req.ids.iter().enumerate() {
        if let Some(j) = job {
            if j.cancelled() {
                break;
            }
            core.jobs.progress(j, n as f64 / total as f64, format!("{} of {}", n + 1, total));
        }
        let snap = core.snapshot();
        let Some(track) = snap.index.get(id).map(|&i| snap.tracks[i].clone()) else {
            result.errors.push(format!("Song #{id} is no longer in the library"));
            continue;
        };
        drop(snap);
        let mut path = PathBuf::from(&track.path);
        let mut edit = req.edit.clone();
        if req.fill_from_names {
            let parsed = naming::parse_single(file_stem(&track.file_name));
            if let Some(band) = parsed.band {
                edit.artist = Some(band);
            }
            edit.title = Some(parsed.title);
        }
        if let Err(e) = tags::write_tags(&path, &edit, &cover, ffmpeg.as_deref()) {
            result.errors.push(format!("{}: {e:#}", track.file_name));
            continue;
        }
        let new_name = match (&req.new_file_name, req.rename_from_tags) {
            (Some(name), _) if req.ids.len() == 1 => Some(name.clone()),
            (_, true) => {
                let pick = |edited: &Option<String>, current: &Option<String>, fallback: &str| {
                    edited.clone().filter(|s| !s.trim().is_empty()).or_else(|| current.clone()).unwrap_or_else(|| fallback.to_string())
                };
                let artist = pick(&edit.artist, &track.tag_artist, &track.band);
                let title = pick(&edit.title, &track.tag_title, &track.title);
                Some(naming::format_name(&artist, &title, &style))
            }
            _ => None,
        };
        if let Some(name) = new_name.filter(|n| !n.trim().is_empty()) {
            match rename_locked(core, *id, &name) {
                Ok(p) => {
                    if p != path {
                        result.renamed += 1;
                    }
                    path = p;
                }
                Err(e) => result.errors.push(format!("{}: {e:#}", track.file_name)),
            }
        }
        if let Err(e) = library::reread_file(core, *id, &path) {
            result.errors.push(format!("{}: {e:#}", track.file_name));
        }
        result.done += 1;
    }
    drop(_g);
    library::refresh(core)?;
    Ok(result)
}

/// One song's own tag changes, for `write_tags_each`.
#[derive(Debug, Clone)]
pub struct TagItem {
    pub id: i64,
    pub edit: tags::TagEdit,
    /// Picture to download and embed as the cover.
    pub cover_url: Option<String>,
}

/// Writes different tags to each song (e.g. details looked up online).
pub fn write_tags_each(core: &Core, items: &[TagItem], job: Option<&JobHandle>) -> Result<BatchResult> {
    let ffmpeg = core.tools.read().ffmpeg.clone();
    let mut result = BatchResult::default();
    let total = items.len().max(1);
    for (n, item) in items.iter().enumerate() {
        if let Some(j) = job {
            if j.cancelled() {
                break;
            }
            core.jobs.progress(j, n as f64 / total as f64, format!("{} of {}", n + 1, total));
        }
        let snap = core.snapshot();
        let track = snap.index.get(&item.id).map(|&i| snap.tracks[i].clone());
        drop(snap);
        let Some(track) = track else {
            result.errors.push(format!("Song #{} is no longer in the library", item.id));
            continue;
        };
        // Download before taking the lock, so the library isn't held up by the network.
        let cover = match &item.cover_url {
            Some(url) => match crate::extras::download_image(url).and_then(|b| tags::to_cover_jpeg(&b, 1000, false)) {
                Ok(jpeg) => tags::CoverEdit::Set(jpeg),
                Err(e) => {
                    result.errors.push(format!("{}: cover — {e:#}", track.file_name));
                    tags::CoverEdit::Keep
                }
            },
            None => tags::CoverEdit::Keep,
        };
        let _g = core.scan_lock.lock();
        let path = PathBuf::from(&track.path);
        if let Err(e) = tags::write_tags(&path, &item.edit, &cover, ffmpeg.as_deref()) {
            result.errors.push(format!("{}: {e:#}", track.file_name));
            continue;
        }
        if let Err(e) = library::reread_file(core, item.id, &path) {
            result.errors.push(format!("{}: {e:#}", track.file_name));
        }
        result.done += 1;
    }
    library::refresh(core)?;
    Ok(result)
}

pub fn move_tracks(core: &Core, ids: &[i64], dest: &Path, copy: bool) -> Result<BatchResult> {
    if !dest.is_dir() {
        bail!("That folder doesn't exist.");
    }
    let mut result = BatchResult::default();
    {
        let _g = core.scan_lock.lock();
        for id in ids {
            let Some(src) = core.track_path(*id) else { continue };
            if src.parent().is_some_and(|p| same_file(p, dest)) && !copy {
                continue;
            }
            let name = src.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            let target = util::unique_path(dest, file_stem(&name), &util::ext_of(&src));
            let outcome = if copy {
                std::fs::copy(&src, &target).map(|_| ())
            } else {
                std::fs::rename(&src, &target).or_else(|_| {
                    // Different drive: copy, then remove the original.
                    std::fs::copy(&src, &target)?;
                    std::fs::remove_file(&src)
                })
            };
            match outcome {
                Ok(()) => {
                    if !copy {
                        let conn = core.db.lock();
                        conn.execute(
                            "UPDATE tracks SET path = ?2, folder = ?3, file_name = ?4 WHERE id = ?1",
                            params![
                                id,
                                util::path_str(&target),
                                util::path_str(dest),
                                target.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
                            ],
                        )?;
                    }
                    result.done += 1;
                }
                Err(e) => result.errors.push(format!("{name}: {e}")),
            }
        }
    }
    library::refresh(core)?;
    core.request_rescan();
    Ok(result)
}

pub fn delete_tracks(core: &Core, ids: &[i64]) -> Result<BatchResult> {
    let mut result = BatchResult::default();
    {
        let _g = core.scan_lock.lock();
        for id in ids {
            let Some(path) = core.track_path(*id) else { continue };
            match trash::delete(&path) {
                Ok(()) => {
                    core.db.lock().execute(
                        "UPDATE tracks SET missing_since = ?2 WHERE id = ?1",
                        params![id, util::now()],
                    )?;
                    result.done += 1;
                }
                Err(e) => result.errors.push(format!(
                    "{}: {e}",
                    path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
                )),
            }
        }
    }
    library::refresh(core)?;
    Ok(result)
}

/// Runs ffmpeg, reporting progress from its `-progress` output. Returns stderr on failure.
fn run_ffmpeg_with_progress(
    ffmpeg: &Path,
    args: &[std::ffi::OsString],
    duration: f64,
    job: &JobHandle,
    mut on_progress: impl FnMut(f64),
) -> Result<()> {
    let mut child = tools::command(ffmpeg)
        .args(["-hide_banner", "-v", "error", "-nostdin", "-y", "-progress", "pipe:1", "-nostats"])
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("couldn't start ffmpeg")?;
    let stderr = child.stderr.take();
    let err_thread = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(mut e) = stderr {
            let _ = e.read_to_string(&mut s);
        }
        s
    });
    if let Some(stdout) = child.stdout.take() {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if job.cancelled() {
                let _ = child.kill();
                break;
            }
            if let Some(us) = line.strip_prefix("out_time_us=").or_else(|| line.strip_prefix("out_time_ms=")) {
                if let Ok(us) = us.trim().parse::<f64>() {
                    if duration > 0.0 {
                        on_progress((us / 1_000_000.0 / duration).clamp(0.0, 1.0));
                    }
                }
            }
        }
    }
    let status = child.wait()?;
    let err = err_thread.join().unwrap_or_default();
    if job.cancelled() {
        bail!("cancelled");
    }
    if !status.success() {
        bail!("{}", err.lines().last().unwrap_or("ffmpeg failed").trim());
    }
    Ok(())
}

pub fn convert_to_mp3(core: &Arc<Core>, ids: &[i64], quality: &str, delete_original: bool, job: &JobHandle) -> Result<BatchResult> {
    let ffmpeg = core.tools.read().require_ffmpeg()?.to_path_buf();
    let quality_args = settings::mp3_quality_args(quality);
    let snap = core.snapshot();
    let items: Vec<(i64, PathBuf, f64)> = ids
        .iter()
        .filter_map(|id| snap.index.get(id).map(|&i| &snap.tracks[i]))
        .filter(|t| t.ext != "mp3")
        .map(|t| (t.id, PathBuf::from(&t.path), t.duration))
        .collect();
    drop(snap);
    let mut result = BatchResult::default();
    let mut converted: Vec<(i64, PathBuf, bool)> = Vec::new();
    let total = items.len().max(1) as f64;
    for (n, (id, src, duration)) in items.iter().enumerate() {
        if job.cancelled() {
            break;
        }
        let name = src.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        let base = n as f64 / total;
        core.jobs.progress(job, base, format!("{name} ({}/{})", n + 1, items.len()));
        let dir = src.parent().context("bad path")?.to_path_buf();
        let stem = file_stem(&name).to_string();
        let part = dir.join(format!("{stem}.playr-tmp.mp3"));
        let mut args: Vec<std::ffi::OsString> = vec!["-i".into(), src.clone().into_os_string()];
        for a in ["-map", "0:a:0", "-vn", "-c:a", "libmp3lame"] {
            args.push(a.into());
        }
        args.extend(quality_args.iter().map(Into::into));
        for a in ["-map_metadata", "0", "-id3v2_version", "3", "-f", "mp3"] {
            args.push(a.into());
        }
        args.push(part.clone().into_os_string());
        let permit = core.heavy.acquire();
        let run = run_ffmpeg_with_progress(&ffmpeg, &args, *duration, job, |f| {
            core.jobs.progress(job, base + f / total, format!("{name} ({}/{}) – {}%", n + 1, items.len(), (f * 100.0) as u32));
        });
        drop(permit);
        if let Err(e) = run {
            let _ = std::fs::remove_file(&part);
            if job.cancelled() {
                break;
            }
            result.errors.push(format!("{name}: {e:#}"));
            continue;
        }
        // Carry over the cover art (or a frame of the video).
        let cover = tags::read_cover(src)
            .map(|(d, _)| d)
            .or_else(|| tags::extract_frame(&ffmpeg, src))
            .and_then(|d| tags::to_cover_jpeg(&d, 1000, false).ok());
        if let Some(c) = cover {
            let _ = tags::write_tags(&part, &tags::TagEdit::default(), &tags::CoverEdit::Set(c), None);
        }
        let target = util::unique_path(&dir, &stem, "mp3");
        if let Err(e) = std::fs::rename(&part, &target) {
            result.errors.push(format!("{name}: {e}"));
            continue;
        }
        let deleted = delete_original && trash::delete(src).is_ok();
        converted.push((*id, target, deleted));
        result.done += 1;
    }
    // Index the new files, then move each original's history onto its MP3.
    library::reconcile(core)?;
    {
        let conn = core.db.lock();
        for (old_id, target, deleted) in &converted {
            if !deleted {
                continue;
            }
            if let Ok(Some(new_id)) = db::track_id_by_path(&conn, &util::path_str(target)) {
                let _ = db::merge_track_into(&conn, *old_id, new_id);
            }
        }
    }
    library::refresh(core)?;
    Ok(result)
}
