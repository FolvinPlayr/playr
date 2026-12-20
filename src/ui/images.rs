//! Cover art textures: decoded on worker threads, uploaded to the GPU on demand, and dropped
//! again when they haven't been drawn for a while (so memory stays small). The newest request
//! is loaded first: scrolling through a long list asks for lots of covers, and the ones on
//! screen now shouldn't wait behind the ones scrolled past.

use crate::app_state::Core;
use crate::covers;
use egui::{ColorImage, TextureHandle, TextureOptions};
use parking_lot::{Condvar, Mutex};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ImgKey {
    /// A song's cover as a small square thumbnail.
    Thumb(i64),
    /// A song's cover, bigger (now-playing, info dialog).
    Cover(i64),
    /// A playlist's own picture (the stamp changes when the picture does).
    Playlist(i64, i64),
    /// An image from the web (YouTube thumbnails, cover suggestions).
    Web(String),
    /// A local image file (picked as new cover art).
    File(String),
}

enum Slot {
    Loading,
    Ready(TextureHandle, u64),
    Missing,
}

pub struct Images {
    slots: HashMap<ImgKey, Slot>,
    requests: Arc<Requests>,
    done: Arc<Mutex<Vec<(ImgKey, Loaded)>>>,
    frame: u64,
}

/// Images waiting for a worker, newest last.
#[derive(Default)]
struct Requests {
    waiting: Mutex<Vec<(ImgKey, Instant)>>,
    added: Condvar,
}

/// A request that waited longer than this is dropped unloaded (it was most likely scrolled
/// past); if it's still drawn, drawing it asks again.
const STALE: Duration = Duration::from_millis(1500);

enum Loaded {
    Image(ColorImage),
    Missing,
    Dropped,
}

/// Longest side textures are scaled down to, per kind.
fn max_side(key: &ImgKey) -> u32 {
    match key {
        ImgKey::Thumb(_) => 96,
        ImgKey::Web(_) => 240,
        _ => 360,
    }
}

const KEEP: usize = 220;

impl Images {
    pub fn new(core: Arc<Core>, ctx: egui::Context) -> Images {
        let requests = Arc::new(Requests::default());
        let done = Arc::new(Mutex::new(Vec::new()));
        for n in 0..2 {
            let (requests, done, core, ctx) = (requests.clone(), done.clone(), core.clone(), ctx.clone());
            std::thread::Builder::new()
                .name(format!("images-{n}"))
                .spawn(move || loop {
                    let (key, asked) = {
                        let mut waiting = requests.waiting.lock();
                        loop {
                            match waiting.pop() {
                                Some(r) => break r,
                                None => requests.added.wait(&mut waiting),
                            }
                        }
                    };
                    if asked.elapsed() > STALE {
                        done.lock().push((key, Loaded::Dropped));
                        ctx.request_repaint();
                        continue;
                    }
                    let bytes = match &key {
                        ImgKey::Thumb(id) => covers::track_cover(&core, *id, true),
                        ImgKey::Cover(id) => covers::track_cover(&core, *id, false),
                        ImgKey::Playlist(id, _) => covers::playlist_image(&core, *id),
                        ImgKey::Web(url) => covers::web_image(&core, url),
                        ImgKey::File(path) => covers::file_image(path),
                    };
                    let img = bytes.and_then(|b| decode(&b, max_side(&key)));
                    done.lock().push((key, img.map_or(Loaded::Missing, Loaded::Image)));
                    ctx.request_repaint();
                })
                .expect("spawn image thread");
        }
        Images { slots: HashMap::new(), requests, done, frame: 0 }
    }

    /// Call once per frame: uploads finished images and forgets ones not drawn lately.
    pub fn begin_frame(&mut self, ctx: &egui::Context) {
        self.frame += 1;
        let finished = std::mem::take(&mut *self.done.lock());
        for (key, img) in finished {
            let slot = match img {
                Loaded::Image(img) => Slot::Ready(ctx.load_texture(format!("{key:?}"), img, TextureOptions::LINEAR), self.frame),
                Loaded::Missing => Slot::Missing,
                Loaded::Dropped => {
                    self.slots.remove(&key);
                    continue;
                }
            };
            self.slots.insert(key, slot);
        }
        if self.slots.len() > KEEP * 2 {
            let mut ready: Vec<(u64, ImgKey)> = self
                .slots
                .iter()
                .filter_map(|(k, s)| if let Slot::Ready(_, used) = s { Some((*used, k.clone())) } else { None })
                .collect();
            ready.sort_by_key(|(used, _)| *used);
            let drop_n = ready.len().saturating_sub(KEEP);
            for (_, k) in ready.into_iter().take(drop_n) {
                self.slots.remove(&k);
            }
        }
    }

    /// The texture, if it's ready; starts loading it otherwise.
    pub fn get(&mut self, key: &ImgKey) -> Option<TextureHandle> {
        match self.slots.get_mut(key) {
            Some(Slot::Ready(tex, used)) => {
                *used = self.frame;
                Some(tex.clone())
            }
            Some(_) => None,
            None => {
                self.slots.insert(key.clone(), Slot::Loading);
                self.requests.waiting.lock().push((key.clone(), Instant::now()));
                self.requests.added.notify_one();
                None
            }
        }
    }

    /// Forget a song's images (its cover changed).
    pub fn invalidate_track(&mut self, id: i64) {
        self.slots.remove(&ImgKey::Thumb(id));
        self.slots.remove(&ImgKey::Cover(id));
    }
}

fn decode(bytes: &[u8], max: u32) -> Option<ColorImage> {
    let img = image::load_from_memory(bytes).ok()?;
    let img = if img.width() > max || img.height() > max { img.thumbnail(max, max) } else { img };
    let rgba = img.to_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    Some(ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()))
}
