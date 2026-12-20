//! OS media controls: keyboard media keys (even while Playr is in the background), the Windows
//! media overlay with title and artwork, and MPRIS on Linux.

use super::actions;
use super::images::ImgKey;
use super::App;
use crate::player::{Item, Status};
use souvlaki::{MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig, SeekDirection};
use std::sync::mpsc;
use std::time::Duration;

pub struct MediaKeys {
    controls: Option<MediaControls>,
    rx: mpsc::Receiver<MediaControlEvent>,
    shown: Option<(u64, Option<usize>, Status, Option<String>)>,
}

impl MediaKeys {
    pub fn new(cc: &eframe::CreationContext<'_>) -> MediaKeys {
        let (tx, rx) = mpsc::channel();
        #[cfg(windows)]
        let hwnd = {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            match cc.window_handle().map(|h| h.as_raw()) {
                Ok(RawWindowHandle::Win32(h)) => Some(h.hwnd.get() as *mut std::ffi::c_void),
                _ => None,
            }
        };
        #[cfg(not(windows))]
        let hwnd = None;
        let config = PlatformConfig { display_name: "Playr", dbus_name: "playr", hwnd };
        let ctx = cc.egui_ctx.clone();
        let controls = MediaControls::new(config).ok().and_then(|mut c| {
            c.attach(move |e| {
                let _ = tx.send(e);
                ctx.request_repaint();
            })
            .ok()?;
            Some(c)
        });
        MediaKeys { controls, rx, shown: None }
    }
}

/// Shows the overlay again on the next update (the playing station's picture changed).
pub fn refresh(app: &mut App) {
    app.media_keys.shown = None;
}

/// Handles media key presses and keeps the OS overlay in sync with the player.
pub fn update(app: &mut App) {
    while let Ok(e) = app.media_keys.rx.try_recv() {
        let p = &mut app.player;
        match e {
            MediaControlEvent::Play => p.play(),
            MediaControlEvent::Pause => p.pause(),
            MediaControlEvent::Toggle => p.toggle(),
            MediaControlEvent::Next => p.next(),
            MediaControlEvent::Previous => p.prev(),
            MediaControlEvent::Stop => p.pause(),
            MediaControlEvent::Seek(dir) | MediaControlEvent::SeekBy(dir, _) => {
                let step = if let MediaControlEvent::SeekBy(_, d) = e { d.as_secs_f64() } else { 10.0 };
                let t = p.position() + if dir == SeekDirection::Forward { step } else { -step };
                p.seek(t.max(0.0));
            }
            MediaControlEvent::SetPosition(MediaPosition(d)) => p.seek(d.as_secs_f64()),
            MediaControlEvent::SetVolume(v) => p.set_volume(v as f32),
            MediaControlEvent::Raise => app.ctx.send_viewport_cmd(egui::ViewportCommand::Focus),
            _ => {}
        }
    }
    if app.media_keys.controls.is_none() {
        return;
    }
    let p = &app.player;
    let key = (p.queue_version, p.index, p.status, p.on_air());
    if app.media_keys.shown.as_ref() == Some(&key) {
        return;
    }
    app.media_keys.shown = Some(key);
    // A station's picture: the one chosen for its radio slot, or the station's own.
    let station_cover = match p.current().map(|q| &q.item) {
        Some(Item::Station(s)) => match super::mixes::station_picture(app, s) {
            Some(ImgKey::File(path)) => Some(format!("file://{path}")),
            Some(ImgKey::Web(url)) => Some(url),
            _ => None,
        },
        _ => None,
    };
    let Some(controls) = app.media_keys.controls.as_mut() else { return };
    let p = &app.player;
    match p.current().map(|q| q.item.clone()) {
        None => {
            let _ = controls.set_playback(MediaPlayback::Stopped);
        }
        Some(item) => {
            let (title, artist) = actions::item_title(&app.lib, &item);
            let (album, cover, duration) = match &item {
                Item::Local { id } => {
                    let t = app.lib.track(*id);
                    let cover = t.filter(|t| t.has_cover).and_then(|_| crate::covers::thumb_path(&app.core, *id));
                    (
                        t.and_then(|t| t.album.clone()),
                        cover.map(|p| format!("file://{}", crate::util::path_str(&p))),
                        t.map(|t| t.duration),
                    )
                }
                Item::Online(o) => (o.album.clone(), o.thumbnail_large.clone().or(o.thumbnail.clone()), o.duration),
                Item::Station(_) => (None, station_cover, None),
            };
            // A station: the song on air (when it says), by the station.
            let (title, artist) = match &item {
                Item::Station(s) => (p.on_air().unwrap_or_else(|| s.name.clone()), s.name.clone()),
                _ => (title, artist),
            };
            let _ = controls.set_metadata(MediaMetadata {
                title: Some(&title),
                artist: Some(&artist),
                album: album.as_deref(),
                cover_url: cover.as_deref(),
                duration: duration.filter(|d| *d > 0.0).map(Duration::from_secs_f64),
            });
            let progress = Some(MediaPosition(Duration::from_secs_f64(p.position().max(0.0))));
            let _ = controls.set_playback(match p.status {
                Status::Playing | Status::Loading => MediaPlayback::Playing { progress },
                _ => MediaPlayback::Paused { progress },
            });
        }
    }
}
