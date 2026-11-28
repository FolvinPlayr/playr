//! Cover art textures: decoded on worker threads, uploaded to the GPU on demand, and dropped
//! again when they haven't been drawn for a while (so memory stays small).

use crate::app_state::Core;
use crate::covers;
use egui::{ColorImage, TextureHandle, TextureOptions};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::{mpsc, Arc};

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
    tx: mpsc::Sender<ImgKey>,
    done: Arc<Mutex<Vec<(ImgKey, Option<ColorImage>)>>>,
    frame: u64,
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
        let (tx, rx) = mpsc::channel::<ImgKey>();
        let rx = Arc::new(Mutex::new(rx));
        let done = Arc::new(Mutex::new(Vec::new()));
        for n in 0..2 {
            let (rx, done, core, ctx) = (rx.clone(), done.clone(), core.clone(), ctx.clone());
            std::thread::Builder::new()
                .name(format!("images-{n}"))
                .spawn(move || loop {
                    let key = match rx.lock().recv() {
                        Ok(k) => k,
                        Err(_) => return,
                    };
                    let bytes = match &key {
                        ImgKey::Thumb(id) => covers::track_cover(&core, *id, true),
                        ImgKey::Cover(id) => covers::track_cover(&core, *id, false),
                        ImgKey::Playlist(id, _) => covers::playlist_image(&core, *id),
                        ImgKey::Web(url) => covers::web_image(&core, url),
                        ImgKey::File(path) => covers::file_image(path),
                    };
                    let img = bytes.and_then(|b| decode(&b, max_side(&key)));
                    done.lock().push((key, img));
                    ctx.request_repaint();
                })
                .expect("spawn image thread");
        }
        Images { slots: HashMap::new(), tx, done, frame: 0 }
    }

    /// Call once per frame: uploads finished images and forgets ones not drawn lately.
    pub fn begin_frame(&mut self, ctx: &egui::Context) {
        self.frame += 1;
        let finished = std::mem::take(&mut *self.done.lock());
        for (key, img) in finished {
            let slot = match img {
                Some(img) => Slot::Ready(ctx.load_texture(format!("{key:?}"), img, TextureOptions::LINEAR), self.frame),
                None => Slot::Missing,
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
                let _ = self.tx.send(key.clone());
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
