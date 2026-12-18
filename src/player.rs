//! Playback, the play queue, and listening sessions for stats.
//!
//! A song counts as "listened" when at least 80% of it was actually heard. We track which
//! seconds were played (seeking ahead doesn't count, replaying doesn't count twice) and report
//! every session to the library, which turns them into stats and ratings.

use crate::app_state::Core;
use crate::audio::{AudioEvent, Engine, Source, StreamInfo};
use crate::history::{OnlineMeta, PlaySession};
use crate::model::Library;
use crate::{db, history, util, youtube};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

pub const MAX_VOLUME: f32 = 3.0;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct OnlineItem {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub duration: Option<f64>,
    pub thumbnail: Option<String>,
    pub thumbnail_large: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Item {
    Local { id: i64 },
    Online(OnlineItem),
}

#[derive(Clone, Debug)]
pub struct QItem {
    /// Unique per queue entry (the same song can be queued twice).
    pub qid: u64,
    pub item: Item,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Repeat {
    Off,
    All,
    One,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Idle,
    Loading,
    Playing,
    Paused,
}

/// Where the queue came from; "live" contexts pick up new songs as files appear.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Ctx {
    All,
    Band { key: String },
    Playlist { id: i64 },
    Mix { keys: Vec<String> },
    Selection,
    Online,
    /// A playlist imported from YouTube.
    YouTube { id: i64 },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Context {
    #[serde(flatten)]
    pub kind: Ctx,
    pub label: String,
    #[serde(skip)]
    pub known: HashSet<i64>,
}

impl Context {
    pub fn new(kind: Ctx, label: impl Into<String>) -> Context {
        Context { kind, label: label.into(), known: HashSet::new() }
    }

    fn key(&self) -> String {
        match &self.kind {
            Ctx::All => "all:".into(),
            Ctx::Band { key } => format!("band:{key}"),
            Ctx::Playlist { id } => format!("playlist:{id}"),
            Ctx::Mix { keys } => format!("mix:{}", keys.join(",")),
            Ctx::Selection => "selection:".into(),
            Ctx::Online => "online:".into(),
            Ctx::YouTube { id } => format!("youtube:{id}"),
        }
    }
}

struct Session {
    item: Item,
    manual: bool,
    context: Option<String>,
    started_at: i64,
    covered: Option<Vec<u8>>,
    last_pos: f64,
}

/// Something the interface should show (the player can't draw toasts itself).
pub enum Notice {
    Info(String),
    Error(String),
}

#[derive(Serialize, Deserialize)]
struct Saved {
    items: Vec<Item>,
    index: i64,
    position: f64,
    context: Option<Context>,
    shuffle: bool,
    repeat: Repeat,
    volume: f32,
}

enum Pending {
    /// Resolving an online song (yt-dlp) on a worker thread.
    Online { seq: u64, rx: mpsc::Receiver<Result<youtube::PlaySource, String>>, start: f64, play: bool },
}

pub struct Player {
    core: Arc<Core>,
    pub engine: Engine,
    lib: Arc<Library>,
    pub queue: Vec<QItem>,
    pub index: Option<usize>,
    original: Option<Vec<QItem>>,
    pub shuffle: bool,
    pub repeat: Repeat,
    pub context: Option<Context>,
    pub status: Status,
    pub volume: f32,
    pub muted: bool,
    qid_seq: u64,
    load_seq: u64,
    engine_token: u64,
    session: Option<Session>,
    pending: Option<Pending>,
    /// Loaded paused at startup; the first play() continues from here.
    resume_at: f64,
    /// Next song to try after a failure (auto-skip), and when.
    retry: Option<(u64, Instant)>,
    last_persist: Instant,
    last_heartbeat: Instant,
    dirty: bool,
    pub notices: Vec<Notice>,
    /// Bumped whenever the queue changes (for views that cache it).
    pub queue_version: u64,
}

impl Player {
    pub fn new(core: Arc<Core>, waker: impl Fn() + Send + Sync + 'static) -> Player {
        let engine = Engine::new(waker);
        engine.set_ffmpeg(core.tools.read().ffmpeg.clone());
        Player {
            core,
            engine,
            lib: Arc::new(Library::default()),
            queue: Vec::new(),
            index: None,
            original: None,
            shuffle: false,
            repeat: Repeat::Off,
            context: None,
            status: Status::Idle,
            volume: 0.8,
            muted: false,
            qid_seq: 0,
            load_seq: 0,
            engine_token: 0,
            session: None,
            pending: None,
            resume_at: 0.0,
            retry: None,
            last_persist: Instant::now(),
            last_heartbeat: Instant::now(),
            dirty: false,
            notices: Vec::new(),
            queue_version: 0,
        }
    }

    fn info(&mut self, msg: impl Into<String>) {
        self.notices.push(Notice::Info(msg.into()));
    }

    fn error(&mut self, msg: impl Into<String>) {
        self.notices.push(Notice::Error(msg.into()));
    }

    pub fn current(&self) -> Option<&QItem> {
        self.index.and_then(|i| self.queue.get(i))
    }

    pub fn current_track_id(&self) -> Option<i64> {
        match self.current().map(|q| &q.item) {
            Some(Item::Local { id }) => Some(*id),
            _ => None,
        }
    }

    pub fn position(&self) -> f64 {
        if self.status == Status::Idle {
            return 0.0;
        }
        if self.status == Status::Paused && self.engine_token == 0 {
            return self.resume_at;
        }
        self.engine.position()
    }

    pub fn duration(&self) -> Option<f64> {
        self.engine.duration().or_else(|| match self.current().map(|q| &q.item) {
            Some(Item::Local { id }) => self.lib.track(*id).map(|t| t.duration),
            Some(Item::Online(o)) => o.duration,
            None => None,
        })
    }

    pub fn buffering(&self) -> bool {
        self.status == Status::Loading || (self.status == Status::Playing && self.engine.is_starving())
    }

    fn new_item(&mut self, item: Item) -> QItem {
        self.qid_seq += 1;
        QItem { qid: self.qid_seq, item }
    }

    fn changed_queue(&mut self) {
        self.queue_version += 1;
        self.dirty = true;
    }

    // -----------------------------------------------------------------------------------------
    // Library

    pub fn set_library(&mut self, lib: Arc<Library>) {
        let structural = lib.snap.tracks.len() != self.lib.snap.tracks.len() || lib.snap.version != self.lib.snap.version;
        self.lib = lib;
        if !structural || self.queue.is_empty() {
            return;
        }
        // Drop songs that disappeared; add new songs of the band / folder being played.
        let cur = self.current().map(|q| q.qid);
        let before = self.queue.len();
        let lib = self.lib.clone();
        self.queue.retain(|q| Some(q.qid) == cur || !matches!(q.item, Item::Local { id } if lib.track(id).is_none()));
        self.index = cur.and_then(|c| self.queue.iter().position(|q| q.qid == c));
        let mut added = 0;
        if let Some(ids) = self.context.as_ref().and_then(|c| live_ids(&lib, c)) {
            let fresh: Vec<i64> = {
                let ctx = self.context.as_mut().unwrap();
                ids.into_iter().filter(|id| ctx.known.insert(*id)).collect()
            };
            for id in fresh {
                let q = self.new_item(Item::Local { id });
                let at = self.index.map(|i| i + 1).unwrap_or(0);
                if self.shuffle && self.queue.len() > at {
                    let pos = at + fastrand(self.queue.len() - at + 1);
                    self.queue.insert(pos, q);
                } else {
                    self.queue.push(q);
                }
                added += 1;
            }
        }
        if added > 0 || self.queue.len() != before {
            self.changed_queue();
        }
    }

    // -----------------------------------------------------------------------------------------
    // Sessions

    fn start_session(&mut self, manual: bool) {
        let Some(item) = self.current().map(|q| q.item.clone()) else { return };
        self.session = Some(Session {
            item,
            manual,
            context: self.context.as_ref().map(|c| c.key()),
            started_at: util::now(),
            covered: None,
            last_pos: 0.0,
        });
    }

    fn ensure_coverage(&mut self) {
        let d = self.engine.duration();
        if let (Some(s), Some(d)) = (&mut self.session, d) {
            if s.covered.is_none() && d > 0.0 {
                s.covered = Some(vec![0; d.ceil().max(1.0) as usize]);
            }
        }
    }

    fn track_progress(&mut self) {
        if self.status != Status::Playing {
            return;
        }
        self.ensure_coverage();
        let pos = self.engine.position();
        let Some(s) = &mut self.session else { return };
        let delta = pos - s.last_pos;
        if let Some(covered) = &mut s.covered {
            // Normal playback moves a little at a time; big jumps are seeks and don't count.
            if delta > 0.0 && delta < 10.0 {
                let end = (pos.floor() as usize).min(covered.len());
                for c in covered.iter_mut().take(end).skip(s.last_pos.floor() as usize) {
                    *c = 1;
                }
            }
        }
        s.last_pos = pos;
    }

    fn payload(&self, s: &Session, outcome: &str) -> PlaySession {
        let (listened, total) = match &s.covered {
            Some(c) => (c.iter().map(|&v| v as f64).sum::<f64>(), c.len() as f64),
            None => (0.0, 0.0),
        };
        let fraction = if total > 0.0 { listened / total } else { 0.0 };
        let (track_id, online) = match &s.item {
            Item::Local { id } => (Some(*id), None),
            Item::Online(o) => (
                None,
                Some(OnlineMeta {
                    video_id: o.video_id.clone(),
                    title: o.title.clone(),
                    artist: o.artist.clone(),
                    album: o.album.clone(),
                    thumbnail: o.thumbnail_large.clone().or(o.thumbnail.clone()),
                    duration: o.duration.or(Some(total)),
                }),
            ),
        };
        PlaySession {
            track_id,
            online,
            started_at: s.started_at,
            listened,
            duration: total,
            fraction,
            outcome: outcome.into(),
            manual: s.manual,
            context: s.context.clone(),
        }
    }

    /// Ends the current listening session: "complete", "skip" or "stop".
    fn finish_session(&mut self, outcome: &str) {
        self.track_progress();
        let Some(s) = self.session.take() else { return };
        if s.covered.is_none() {
            return;
        }
        let payload = self.payload(&s, outcome);
        let core = self.core.clone();
        std::thread::spawn(move || {
            if let Err(e) = history::record(&core, &payload) {
                eprintln!("record_play failed: {e:#}");
            }
        });
    }

    // -----------------------------------------------------------------------------------------
    // Loading

    fn load(&mut self, index: usize, manual: bool, play: bool, start: f64) {
        self.retry = None;
        self.index = Some(index);
        let Some(item) = self.current().map(|q| q.item.clone()) else { return };
        self.load_seq += 1;
        self.status = if play { Status::Loading } else { Status::Paused };
        self.session = None;
        self.pending = None;
        self.resume_at = 0.0;
        match &item {
            Item::Local { id } => match self.lib.track(*id) {
                Some(t) => {
                    let source = Source::File { path: PathBuf::from(&t.path), duration: Some(t.duration) };
                    self.engine_token = self.engine.load(source, start, play);
                    if play {
                        self.status = Status::Playing;
                    }
                }
                None => {
                    self.failed("That song is no longer in your library.".into());
                    return;
                }
            },
            Item::Online(o) => {
                self.engine.stop();
                self.engine_token = 0;
                let (tx, rx) = mpsc::channel();
                let core = self.core.clone();
                let vid = o.video_id.clone();
                std::thread::spawn(move || {
                    let r = youtube::play_source(&core, &vid).map_err(|e| format!("{e:#}"));
                    let _ = tx.send(r);
                    core.events.wake();
                });
                self.pending = Some(Pending::Online { seq: self.load_seq, rx, start, play });
            }
        }
        self.start_session(manual);
        self.dirty = true;
        self.changed_queue();
    }

    fn failed(&mut self, message: String) {
        self.status = Status::Paused;
        self.session = None;
        self.error(message);
        if let Some(i) = self.index {
            if i + 1 < self.queue.len() {
                self.retry = Some((self.load_seq, Instant::now() + Duration::from_millis(1800)));
            }
        }
    }

    /// Call every frame (and whenever the waker fires): reacts to the audio engine and keeps
    /// stats/persistence going.
    pub fn tick(&mut self) {
        if let Some(Pending::Online { seq, rx, start, play }) = &self.pending {
            if let Ok(result) = rx.try_recv() {
                let (seq, start, play) = (*seq, *start, *play);
                self.pending = None;
                if seq == self.load_seq {
                    match result {
                        Ok(src) => {
                            let duration = match self.current().map(|q| &q.item) {
                                Some(Item::Online(o)) => o.duration,
                                _ => None,
                            };
                            let source = match src {
                                youtube::PlaySource::Stream(r) => Source::Stream {
                                    info: StreamInfo { url: r.url.clone(), headers: r.headers.clone(), size: r.filesize, ext: r.ext.clone() },
                                    duration: r.duration.or(duration),
                                },
                                youtube::PlaySource::File(path) => Source::File { path, duration },
                            };
                            let paused_meanwhile = self.status == Status::Paused;
                            let play = play && !paused_meanwhile;
                            self.engine_token = self.engine.load(source, start, play);
                            self.status = if play { Status::Playing } else { Status::Paused };
                        }
                        Err(e) => {
                            self.failed(format!("Couldn't load from YouTube Music: {e}"));
                            // Asking YouTube for song after song would only deepen its distrust.
                            let next_online = self.index.and_then(|i| self.queue.get(i + 1)).is_some_and(|q| matches!(q.item, Item::Online(_)));
                            if youtube::is_bot_check(&e) && next_online {
                                self.retry = None;
                            }
                        }
                    }
                }
            }
        }
        for ev in self.engine.drain_events() {
            match ev {
                AudioEvent::Loaded { token, duration } if token == self.engine_token => {
                    if let (Some(d), Some(QItem { item: Item::Online(o), .. })) = (duration, self.index.and_then(|i| self.queue.get_mut(i))) {
                        o.duration = Some(d);
                    }
                }
                AudioEvent::Ended { token } if token == self.engine_token => {
                    if let Some(s) = &mut self.session {
                        if let Some(c) = &mut s.covered {
                            let from = (s.last_pos.floor() as usize).min(c.len());
                            if c.len() as f64 - s.last_pos < 3.0 {
                                c[from..].fill(1);
                            }
                        }
                    }
                    self.next_auto();
                }
                AudioEvent::Failed { token, message } if token == self.engine_token => {
                    let title = self.current_title();
                    self.failed(format!("Can't play “{title}” — {message}."));
                }
                _ => {}
            }
        }
        if let Some((seq, at)) = self.retry {
            if seq == self.load_seq && Instant::now() >= at {
                self.retry = None;
                if let Some(i) = self.index {
                    if i + 1 < self.queue.len() {
                        self.load(i + 1, false, true, 0.0);
                    }
                }
            }
        }
        self.track_progress();
        // Report progress regularly so an unexpected close doesn't lose the listen.
        if self.status == Status::Playing && self.last_heartbeat.elapsed() > Duration::from_secs(10) {
            self.last_heartbeat = Instant::now();
            if let Some(s) = &self.session {
                if s.covered.is_some() {
                    let payload = self.payload(s, "stop");
                    let core = self.core.clone();
                    std::thread::spawn(move || history::heartbeat(&core, Some(payload)));
                }
            }
        }
        if self.dirty || (self.status == Status::Playing && self.last_persist.elapsed() > Duration::from_secs(5)) {
            self.persist();
        }
    }

    fn current_title(&self) -> String {
        match self.current().map(|q| &q.item) {
            Some(Item::Local { id }) => self.lib.track(*id).map(|t| t.title.clone()).unwrap_or_else(|| "this song".into()),
            Some(Item::Online(o)) => o.title.clone(),
            None => "this song".into(),
        }
    }

    // -----------------------------------------------------------------------------------------
    // Queue building

    fn weight(&self, item: &Item) -> f64 {
        match item {
            Item::Local { id } => {
                let r = self.lib.track(*id).map(|t| t.stats.rating).unwrap_or(3.0);
                (r / 3.0).powi(2)
            }
            Item::Online(_) => 1.0,
        }
    }

    /// Random order; "smart" shuffle lets well-liked songs come up sooner and more often.
    fn shuffled(&self, items: Vec<QItem>) -> Vec<QItem> {
        let smart = self.core.settings.read().smart_shuffle;
        let mut keyed: Vec<(f64, QItem)> = items
            .into_iter()
            .map(|q| {
                let w = if smart { self.weight(&q.item).max(0.05) } else { 1.0 };
                (fastrand_f64().powf(1.0 / w), q)
            })
            .collect();
        keyed.sort_by(|a, b| b.0.total_cmp(&a.0));
        keyed.into_iter().map(|(_, q)| q).collect()
    }

    /// Starts playing a list. `start`: index of the song to begin with (None = first / random).
    pub fn play_items(&mut self, items: Vec<Item>, start: Option<usize>, shuffle: bool, context: Option<Context>, manual: bool) {
        if items.is_empty() {
            return;
        }
        self.finish_session("skip");
        let mut context = context;
        if let Some(c) = &mut context {
            c.known = items.iter().filter_map(|i| if let Item::Local { id } = i { Some(*id) } else { None }).collect();
        }
        self.context = context;
        let items: Vec<QItem> = items.into_iter().map(|i| self.new_item(i)).collect();
        if shuffle {
            self.original = Some(items.clone());
            self.queue = match start.filter(|&s| s < items.len()) {
                Some(s) => {
                    let mut rest = items;
                    let first = rest.remove(s);
                    let mut q = vec![first];
                    q.extend(self.shuffled(rest));
                    q
                }
                None => self.shuffled(items),
            };
            self.index = Some(0);
        } else {
            self.original = None;
            self.queue = items;
            self.index = Some(start.unwrap_or(0));
        }
        self.shuffle = shuffle;
        self.changed_queue();
        let i = self.index.unwrap_or(0);
        self.load(i, manual && start.is_some(), true, 0.0);
    }

    pub fn play_ids(&mut self, ids: &[i64], start: Option<usize>, shuffle: bool, context: Option<Context>) {
        self.play_items(ids.iter().map(|&id| Item::Local { id }).collect(), start, shuffle, context, true);
    }

    pub fn shuffle_all(&mut self) {
        let ids = self.lib.all_ids();
        self.play_ids(&ids, None, true, Some(Context::new(Ctx::All, "All songs")));
    }

    pub fn play_next(&mut self, items: Vec<Item>) {
        if items.is_empty() {
            return;
        }
        let Some(i) = self.index.filter(|&i| i < self.queue.len()) else {
            return self.play_items(items, None, false, None, true);
        };
        let new: Vec<QItem> = items.into_iter().map(|it| self.new_item(it)).collect();
        self.queue.splice(i + 1..i + 1, new);
        self.changed_queue();
    }

    pub fn enqueue(&mut self, items: Vec<Item>) {
        if items.is_empty() {
            return;
        }
        if self.current().is_none() {
            return self.play_items(items, None, false, None, true);
        }
        let new: Vec<QItem> = items.into_iter().map(|it| self.new_item(it)).collect();
        self.queue.extend(new);
        self.changed_queue();
    }

    /// Puts songs into the queue at position `at` (dropped there from a song list).
    pub fn insert_at(&mut self, at: usize, items: Vec<Item>) {
        if items.is_empty() {
            return;
        }
        if self.current().is_none() {
            return self.play_items(items, None, false, None, true);
        }
        let at = at.min(self.queue.len());
        let count = items.len();
        let new: Vec<QItem> = items.into_iter().map(|it| self.new_item(it)).collect();
        self.queue.splice(at..at, new);
        if let Some(cur) = self.index {
            if at <= cur {
                self.index = Some(cur + count);
            }
        }
        self.changed_queue();
    }

    /// Plays one item right now, keeping the rest of the queue after it.
    pub fn play_now(&mut self, item: Item) {
        let Some(i) = self.index.filter(|&i| i < self.queue.len()) else {
            return self.play_items(vec![item], Some(0), false, Some(Context::new(Ctx::Online, "YouTube Music")), true);
        };
        self.finish_session("skip");
        let q = self.new_item(item);
        self.queue.insert(i + 1, q);
        self.changed_queue();
        self.load(i + 1, true, true, 0.0);
    }

    // -----------------------------------------------------------------------------------------
    // Transport

    fn next_auto(&mut self) {
        if self.queue.is_empty() {
            return;
        }
        if self.repeat == Repeat::One {
            self.finish_session("complete");
            let i = self.index.unwrap_or(0);
            self.load(i, false, true, 0.0);
            return;
        }
        self.advance(true);
    }

    pub fn next(&mut self) {
        self.advance(false);
    }

    fn advance(&mut self, auto: bool) {
        if self.queue.is_empty() {
            return;
        }
        let mut i = self.index.map(|i| i + 1).unwrap_or(0);
        if i >= self.queue.len() {
            if self.repeat != Repeat::All {
                if auto {
                    self.finish_session("complete");
                    self.resume_from_start();
                } else {
                    self.info("That was the last song in the queue.");
                }
                return;
            }
            if self.shuffle {
                let cur = self.current().cloned();
                let rest: Vec<QItem> = self.queue.iter().filter(|q| Some(q.qid) != cur.as_ref().map(|c| c.qid)).cloned().collect();
                let mut q = self.shuffled(rest);
                q.extend(cur);
                self.queue = q;
                self.changed_queue();
            }
            i = 0;
        }
        self.finish_session(if auto { "complete" } else { "skip" });
        self.load(i, false, true, 0.0);
    }

    /// After the queue ran out: the last song stays, ready to play again from the start.
    fn resume_from_start(&mut self) {
        self.session = None;
        if let Some(i) = self.index {
            self.load(i, false, false, 0.0);
        }
    }

    pub fn prev(&mut self) {
        let i = self.index.unwrap_or(0);
        if self.position() > 3.0 || i == 0 {
            self.seek(0.0);
            return;
        }
        self.finish_session("skip");
        self.load(i - 1, true, true, 0.0);
    }

    pub fn play(&mut self) {
        let Some(i) = self.index.filter(|&i| i < self.queue.len()) else {
            if !self.lib.tracks().is_empty() {
                self.shuffle_all();
            }
            return;
        };
        if self.engine_token == 0 && self.pending.is_none() {
            // Restored from last time: open it now, where it was left.
            let at = self.resume_at;
            self.load(i, true, true, at);
            return;
        }
        if self.session.is_none() {
            self.start_session(false);
        }
        if self.pending.is_some() {
            self.status = Status::Loading;
            if let Some(Pending::Online { play, .. }) = &mut self.pending {
                *play = true;
            }
            return;
        }
        self.engine.play();
        self.status = Status::Playing;
    }

    pub fn pause(&mut self) {
        self.engine.pause();
        if matches!(self.status, Status::Playing | Status::Loading) {
            self.status = Status::Paused;
            if let Some(Pending::Online { play, .. }) = &mut self.pending {
                *play = false;
            }
        }
        self.dirty = true;
    }

    pub fn toggle(&mut self) {
        match self.status {
            Status::Playing | Status::Loading => self.pause(),
            _ => self.play(),
        }
    }

    pub fn seek(&mut self, secs: f64) {
        let d = self.duration().unwrap_or(0.0);
        let secs = if d > 0.0 { secs.clamp(0.0, (d - 0.05).max(0.0)) } else { secs.max(0.0) };
        if self.engine_token == 0 {
            self.resume_at = secs;
            return;
        }
        self.engine.seek(secs);
        if let Some(s) = &mut self.session {
            s.last_pos = secs;
        }
    }

    pub fn set_volume(&mut self, v: f32) {
        self.volume = ((v * 100.0).round() / 100.0).clamp(0.0, MAX_VOLUME);
        self.muted = false;
        self.apply_volume();
        self.dirty = true;
    }

    fn apply_volume(&self) {
        self.engine.set_volume(if self.muted { 0.0 } else { self.volume });
    }

    pub fn toggle_mute(&mut self) {
        self.muted = !self.muted;
        self.apply_volume();
    }

    pub fn toggle_shuffle(&mut self) {
        let cur = self.current().map(|q| q.qid);
        if !self.shuffle {
            self.original = Some(self.queue.clone());
            let at = self.index.map(|i| i + 1).unwrap_or(0).min(self.queue.len());
            let rest = self.queue.split_off(at);
            let rest = self.shuffled(rest);
            self.queue.extend(rest);
            self.shuffle = true;
        } else {
            if let Some(orig) = self.original.take() {
                let ids: HashSet<u64> = self.queue.iter().map(|q| q.qid).collect();
                let orig_ids: HashSet<u64> = orig.iter().map(|q| q.qid).collect();
                let extra: Vec<QItem> = self.queue.iter().filter(|q| !orig_ids.contains(&q.qid)).cloned().collect();
                let mut q: Vec<QItem> = orig.into_iter().filter(|o| ids.contains(&o.qid)).collect();
                q.extend(extra);
                self.queue = q;
                self.index = cur.and_then(|c| self.queue.iter().position(|q| q.qid == c)).or(Some(0));
            }
            self.shuffle = false;
        }
        self.changed_queue();
    }

    pub fn cycle_repeat(&mut self) {
        self.repeat = match self.repeat {
            Repeat::Off => Repeat::All,
            Repeat::All => Repeat::One,
            Repeat::One => Repeat::Off,
        };
        self.dirty = true;
    }

    pub fn jump(&mut self, i: usize) {
        if i >= self.queue.len() {
            return;
        }
        self.finish_session("skip");
        self.load(i, true, true, 0.0);
    }

    pub fn remove_at(&mut self, i: usize) {
        if i >= self.queue.len() {
            return;
        }
        if Some(i) == self.index {
            self.finish_session("skip");
            self.queue.remove(i);
            if self.queue.is_empty() {
                self.stop();
            } else {
                self.load(i.min(self.queue.len() - 1), false, self.status != Status::Paused, 0.0);
            }
        } else {
            self.queue.remove(i);
            if let Some(cur) = self.index {
                if i < cur {
                    self.index = Some(cur - 1);
                }
            }
        }
        self.changed_queue();
    }

    pub fn move_item(&mut self, from: usize, to: usize) {
        if from == to || from >= self.queue.len() {
            return;
        }
        let cur = self.current().map(|q| q.qid);
        let item = self.queue.remove(from);
        let to = to.min(self.queue.len());
        self.queue.insert(to, item);
        self.index = cur.and_then(|c| self.queue.iter().position(|q| q.qid == c));
        self.changed_queue();
    }

    pub fn clear_upcoming(&mut self) {
        if let Some(i) = self.index {
            self.queue.truncate(i + 1);
            self.changed_queue();
        }
    }

    pub fn stop(&mut self) {
        self.finish_session("stop");
        self.engine.stop();
        self.engine_token = 0;
        self.pending = None;
        self.queue.clear();
        self.index = None;
        self.status = Status::Idle;
        self.context = None;
        self.changed_queue();
    }

    // -----------------------------------------------------------------------------------------
    // Persistence

    fn persist(&mut self) {
        self.dirty = false;
        self.last_persist = Instant::now();
        let saved = Saved {
            items: self.queue.iter().take(5000).map(|q| q.item.clone()).collect(),
            index: self.index.map(|i| i as i64).unwrap_or(-1),
            position: self.position(),
            context: self.context.clone(),
            shuffle: self.shuffle,
            repeat: self.repeat,
            volume: self.volume,
        };
        let Ok(json) = serde_json::to_string(&saved) else { return };
        let core = self.core.clone();
        std::thread::spawn(move || {
            let _ = db::kv_set(&core.db.lock(), "player", &json);
        });
    }

    /// Restores the last queue (paused) when the app starts.
    pub fn restore(&mut self) {
        let json = db::kv_get(&self.core.db.lock(), "player").ok().flatten();
        let Some(saved) = json.and_then(|j| serde_json::from_str::<Saved>(&j).ok()) else {
            self.apply_volume();
            return;
        };
        self.volume = saved.volume.clamp(0.0, MAX_VOLUME);
        self.repeat = saved.repeat;
        self.shuffle = saved.shuffle;
        self.apply_volume();
        let cur = usize::try_from(saved.index).ok().and_then(|i| saved.items.get(i)).cloned();
        let lib = self.lib.clone();
        let items: Vec<Item> = saved.items.into_iter().filter(|i| !matches!(i, Item::Local { id } if lib.track(*id).is_none())).collect();
        if items.is_empty() {
            return;
        }
        let index = cur.and_then(|c| items.iter().position(|i| *i == c)).unwrap_or(0);
        self.queue = items.into_iter().map(|i| self.new_item(i)).collect();
        self.index = Some(index);
        self.context = saved.context;
        if let Some(c) = &mut self.context {
            let mut known: HashSet<i64> = live_ids(&lib, c).unwrap_or_default().into_iter().collect();
            known.extend(self.queue.iter().filter_map(|q| if let Item::Local { id } = q.item { Some(id) } else { None }));
            c.known = known;
        }
        self.status = Status::Paused;
        self.resume_at = saved.position.max(0.0);
        self.queue_version += 1;
    }

    /// Saves the session when the app closes.
    pub fn shutdown(&mut self) {
        self.track_progress();
        self.persist_now();
        if let Some(s) = &self.session {
            if s.covered.is_some() {
                history::heartbeat(&self.core, Some(self.payload(s, "stop")));
            }
        }
    }

    fn persist_now(&mut self) {
        let saved = Saved {
            items: self.queue.iter().take(5000).map(|q| q.item.clone()).collect(),
            index: self.index.map(|i| i as i64).unwrap_or(-1),
            position: self.position(),
            context: self.context.clone(),
            shuffle: self.shuffle,
            repeat: self.repeat,
            volume: self.volume,
        };
        if let Ok(json) = serde_json::to_string(&saved) {
            let _ = db::kv_set(&self.core.db.lock(), "player", &json);
        }
    }
}

fn live_ids(lib: &Library, ctx: &Context) -> Option<Vec<i64>> {
    match &ctx.kind {
        Ctx::Band { key } => Some(lib.band_ids(key)),
        Ctx::Playlist { id } => lib.playlist(*id).map(|p| p.track_ids.clone()),
        Ctx::All => Some(lib.all_ids()),
        Ctx::Mix { keys } => Some(keys.iter().flat_map(|k| lib.band_ids(k)).collect()),
        _ => None,
    }
}

// A tiny PRNG (xorshift) is plenty for shuffling and avoids another dependency.
fn next_rand() -> u64 {
    use std::cell::Cell;
    thread_local! {
        static STATE: Cell<u64> = Cell::new(
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0x9e37_79b9_7f4a_7c15) | 1,
        );
    }
    STATE.with(|s| {
        let mut x = s.get();
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        s.set(x);
        x
    })
}

pub fn fastrand_f64() -> f64 {
    (next_rand() >> 11) as f64 / (1u64 << 53) as f64
}

pub fn fastrand(n: usize) -> usize {
    if n == 0 {
        0
    } else {
        (next_rand() % n as u64) as usize
    }
}
