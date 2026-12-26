//! Playback, the play queue, and listening sessions for stats.
//!
//! A song counts as "listened" when at least 80% of it was actually heard. We track which
//! seconds were played (seeking ahead doesn't count, replaying doesn't count twice) and report
//! every session to the library, which turns them into stats and ratings.

use crate::app_state::Core;
use crate::audio::{AudioEvent, Engine, Source, StreamInfo};
use crate::history::{OnlineMeta, PlaySession};
use crate::model::Library;
use crate::radio::Station;
use crate::stats::Outcome;
use crate::{db, history, radio, util, youtube};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::thread::JoinHandle;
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
    /// A radio station: one live stream that doesn't end (not counted in stats).
    Station(Station),
}

impl Item {
    pub fn is_station(&self) -> bool {
        matches!(self, Item::Station(_))
    }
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
    /// A playlist made by hand.
    Mine { id: i64 },
    /// One of the mixes on the Mixes n' Radio page ("g:metal", "b:powerwolf").
    Made { id: String },
    /// YouTube Music radio: more songs are fetched as the queue runs low.
    Radio { list: String, video: Option<String> },
    /// A radio station.
    Station,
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
            Ctx::Mine { id } => format!("mine:{id}"),
            Ctx::Made { id } => format!("made:{id}"),
            Ctx::Radio { list, .. } => format!("radio:{list}"),
            Ctx::Station => "station:".into(),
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
    /// The queue waiting for the radio to be turned off.
    #[serde(default)]
    parked: Option<SavedParked>,
    #[serde(default)]
    last_radio: Option<Station>,
}

enum Pending {
    /// Resolving an online song (yt-dlp) on a worker thread.
    Online { seq: u64, rx: mpsc::Receiver<Result<youtube::PlaySource, String>>, start: f64, play: bool },
    /// Finding the address of a station's stream (yt-dlp for live videos).
    Station { seq: u64, rx: mpsc::Receiver<Result<String, String>>, play: bool },
}

/// Tries at a station that dropped out, before giving up.
const STATION_TRIES: u32 = 4;
/// A station that sent nothing for this long is connected to again.
const STATION_STALL: Duration = Duration::from_secs(20);
/// YouTube radio and the Mixes n' Radio mixes go on without end: more songs are fetched when
/// fewer than this many are left.
const RADIO_LOW: usize = 5;
/// The same for a mix: earlier, as its queue is there to be looked through (and finding its new
/// songs takes a few seconds).
const MIX_LOW: usize = 15;
/// When no more songs could be had, they're asked for again after this long…
const MORE_RETRY: Duration = Duration::from_secs(60);
/// …or this, when the queue is at its end waiting for them.
const MORE_RETRY_WAITING: Duration = Duration::from_secs(10);

/// The queue set aside while a radio plays.
struct Parked {
    queue: Vec<QItem>,
    index: Option<usize>,
    position: f64,
    context: Option<Context>,
    shuffle: bool,
    original: Option<Vec<QItem>>,
}

#[derive(Serialize, Deserialize)]
struct SavedParked {
    items: Vec<Item>,
    index: i64,
    position: f64,
    context: Option<Context>,
    shuffle: bool,
}

/// More songs of a YouTube radio or a mix, and the radio's next token.
type MoreSongs = Result<(Vec<Item>, Option<String>), String>;

/// More songs of a YouTube radio or a mix on their way.
struct RadioMore {
    rx: mpsc::Receiver<MoreSongs>,
}

type Write = Box<dyn FnOnce(&Core) + Send>;

/// The player's database writes (listens, heartbeats, the saved queue), done one after another
/// on a thread of its own: in the order they were made, so an older heartbeat or queue never
/// lands after a newer one.
struct Writer {
    tx: mpsc::Sender<Write>,
    thread: JoinHandle<()>,
}

impl Writer {
    fn start(core: Arc<Core>) -> Writer {
        let (tx, rx) = mpsc::channel::<Write>();
        let thread = std::thread::Builder::new()
            .name("player-db".into())
            .spawn(move || {
                for write in rx {
                    write(&core);
                }
            })
            .expect("spawn player writer thread");
        Writer { tx, thread }
    }
}

pub struct Player {
    core: Arc<Core>,
    writer: Option<Writer>,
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
    /// Times in a row the station playing dropped out.
    station_tries: u32,
    /// Reconnect to the station then.
    station_retry: Option<(u64, Instant)>,
    /// Since when the station has sent nothing.
    stalled_since: Option<Instant>,
    radio_more: Option<RadioMore>,
    /// Where the YouTube radio goes on (None: start again from its last song).
    radio_token: Option<String>,
    /// Fetching more radio songs failed then (wait before trying again).
    radio_failed: Option<Instant>,
    /// The last song is over (or was skipped) before more came: go on as soon as they do.
    waiting_more: bool,
    /// The queue from before the radio was turned on.
    parked: Option<Parked>,
    last_radio: Option<Station>,
}

impl Player {
    pub fn new(core: Arc<Core>, waker: impl Fn() + Send + Sync + 'static) -> Player {
        let engine = Engine::new(waker);
        Player {
            writer: Some(Writer::start(core.clone())),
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
            station_tries: 0,
            station_retry: None,
            stalled_since: None,
            radio_more: None,
            radio_token: None,
            radio_failed: None,
            waiting_more: false,
            parked: None,
            last_radio: None,
        }
    }

    fn info(&mut self, msg: impl Into<String>) {
        self.notices.push(Notice::Info(msg.into()));
    }

    fn error(&mut self, msg: impl Into<String>) {
        self.notices.push(Notice::Error(msg.into()));
    }

    /// Queues a database write (see `Writer`).
    fn write(&self, write: impl FnOnce(&Core) + Send + 'static) {
        if let Some(w) = &self.writer {
            let _ = w.tx.send(Box::new(write));
        }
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
            Some(Item::Station(_)) | None => None,
        })
    }

    /// The station playing (or paused), if it's one.
    pub fn station(&self) -> Option<&Station> {
        match self.current().map(|q| &q.item) {
            Some(Item::Station(s)) => Some(s),
            _ => None,
        }
    }

    /// The song on air at the station playing, as the station says it.
    pub fn on_air(&self) -> Option<String> {
        self.station()?;
        self.engine.live_title()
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

    /// Starts a listening session for the current song, playing from `at` seconds in (what
    /// came before that isn't heard this time).
    fn start_session(&mut self, manual: bool, at: f64) {
        let Some(item) = self.current().map(|q| q.item.clone()) else { return };
        if item.is_station() {
            return;
        }
        self.session = Some(Session {
            item,
            manual,
            context: self.context.as_ref().map(|c| c.key()),
            started_at: util::now(),
            covered: None,
            last_pos: at,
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

    fn payload(&self, s: &Session, outcome: Outcome) -> PlaySession {
        let (listened, total) = match &s.covered {
            Some(c) => (c.iter().map(|&v| v as f64).sum::<f64>(), c.len() as f64),
            None => (0.0, 0.0),
        };
        let fraction = if total > 0.0 { listened / total } else { 0.0 };
        let (track_id, online) = match &s.item {
            Item::Local { id } => (Some(*id), None),
            Item::Station(_) => (None, None),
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
            outcome,
            manual: s.manual,
            context: s.context.clone(),
        }
    }

    /// Ends the current listening session.
    fn finish_session(&mut self, outcome: Outcome) {
        self.track_progress();
        let Some(s) = self.session.take() else { return };
        if s.covered.is_none() {
            return;
        }
        let payload = self.payload(&s, outcome);
        self.write(move |core| {
            if let Err(e) = history::record(core, &payload) {
                eprintln!("record_play failed: {e:#}");
            }
        });
    }

    // -----------------------------------------------------------------------------------------
    // Loading

    fn load(&mut self, index: usize, manual: bool, play: bool, start: f64) {
        self.retry = None;
        self.station_retry = None;
        self.stalled_since = None;
        self.waiting_more = false;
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
            Item::Station(st) => {
                self.engine.stop();
                self.engine_token = 0;
                let (tx, rx) = mpsc::channel();
                let core = self.core.clone();
                let st = st.clone();
                std::thread::spawn(move || {
                    let r = radio::stream_source(&core, &st).map_err(|e| format!("{e:#}"));
                    let _ = tx.send(r);
                    core.events.wake();
                });
                self.pending = Some(Pending::Station { seq: self.load_seq, rx, play });
            }
        }
        self.start_session(manual, start);
        self.changed_queue();
    }

    /// The station playing dropped out: connect again in a moment, a few times, then give up.
    fn station_lost(&mut self, why: String) -> bool {
        if self.station().is_none() {
            return false;
        }
        self.station_tries += 1;
        if self.station_tries > STATION_TRIES {
            self.station_tries = 0;
            let name = self.station().map(|s| s.name.clone()).unwrap_or_default();
            self.engine.stop();
            self.engine_token = 0;
            self.status = Status::Paused;
            self.error(format!("Lost “{name}” — {why}."));
            return true;
        }
        self.engine.stop();
        self.engine_token = 0;
        self.status = Status::Loading;
        let wait = Duration::from_secs(2 * self.station_tries as u64);
        self.station_retry = Some((self.load_seq, Instant::now() + wait));
        true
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
        if let Some(Pending::Station { seq, rx, play }) = &self.pending {
            if let Ok(result) = rx.try_recv() {
                let (seq, play) = (*seq, *play);
                self.pending = None;
                if seq == self.load_seq {
                    match result {
                        Ok(url) => {
                            let play = play && self.status != Status::Paused;
                            self.engine_token = self.engine.load(Source::Live { url, headers: Vec::new() }, 0.0, play);
                            self.status = if play { Status::Playing } else { Status::Paused };
                        }
                        Err(e) => {
                            if !self.station_lost(e.clone()) {
                                self.failed(e);
                            }
                        }
                    }
                }
            }
        }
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
                AudioEvent::Loaded { token, .. } if token == self.engine_token && self.station().is_some() => {
                    self.station_tries = 0;
                }
                AudioEvent::Ended { token } if token == self.engine_token && self.station().is_some() => {
                    self.station_lost("it stopped sending".into());
                }
                AudioEvent::Failed { token, message } if token == self.engine_token && self.station().is_some() => {
                    self.station_lost(message);
                }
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
        if let Some((seq, at)) = self.station_retry {
            if seq == self.load_seq && Instant::now() >= at {
                self.station_retry = None;
                if let Some(i) = self.index {
                    self.load(i, false, true, 0.0);
                }
            }
        }
        // A station that went quiet (the connection hangs): connect again.
        if self.station().is_some() && self.status == Status::Playing && self.engine_token != 0 && self.engine.is_starving() {
            let since = *self.stalled_since.get_or_insert_with(Instant::now);
            if since.elapsed() > STATION_STALL {
                self.stalled_since = None;
                self.station_lost("it went quiet".into());
            }
        } else {
            self.stalled_since = None;
        }
        self.top_up_radio();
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
                    let payload = self.payload(s, Outcome::Stop);
                    self.write(move |core| history::heartbeat(core, Some(payload)));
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
            Some(Item::Station(s)) => s.name.clone(),
            None => "this song".into(),
        }
    }

    /// YouTube radio and the Mixes n' Radio mixes: fetches more songs when the queue runs low.
    fn top_up_radio(&mut self) {
        if let Some(more) = &self.radio_more {
            match more.rx.try_recv() {
                Ok(Ok((songs, token))) => {
                    self.radio_more = None;
                    self.radio_token = token;
                    if songs.is_empty() {
                        // Nothing more to be had right now: ask again in a while.
                        self.radio_failed = Some(Instant::now());
                    }
                    self.append_more(songs);
                }
                Ok(Err(e)) => {
                    self.radio_more = None;
                    self.radio_failed = Some(Instant::now());
                    eprintln!("radio: couldn't get more songs: {e}");
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.radio_more = None;
                    self.radio_failed = Some(Instant::now());
                }
            }
            return;
        }
        let low = if matches!(self.context.as_ref().map(|c| &c.kind), Some(Ctx::Made { .. })) { MIX_LOW } else { RADIO_LOW };
        let left = self.index.map_or(0, |i| self.queue.len().saturating_sub(i + 1));
        if left < low {
            self.fetch_more();
        }
    }

    /// The songs that came for a radio or a mix, at the end of the queue (the online ones that
    /// are there already left out).
    fn append_more(&mut self, songs: Vec<Item>) {
        let have: HashSet<String> = self
            .queue
            .iter()
            .filter_map(|q| match &q.item {
                Item::Online(o) => Some(o.video_id.clone()),
                _ => None,
            })
            .collect();
        let lib = self.lib.clone();
        let new: Vec<QItem> = songs
            .into_iter()
            .filter(|i| !matches!(i, Item::Online(o) if have.contains(&o.video_id)))
            .map(|i| match i {
                Item::Online(o) => match lib.snap.local_copy(&o) {
                    Some(id) => Item::Local { id },
                    None => Item::Online(o),
                },
                other => other,
            })
            .map(|i| self.new_item(i))
            .collect();
        if new.is_empty() {
            return;
        }
        self.queue.extend(new);
        self.changed_queue();
        if self.waiting_more {
            if let Some(i) = self.index.filter(|i| i + 1 < self.queue.len()) {
                self.finish_session(Outcome::Skip);
                self.load(i + 1, false, true, 0.0);
            }
        }
    }

    /// The queue goes on without end: a mix, or YouTube radio (unless YouTube turns us away).
    fn endless(&self) -> bool {
        match self.context.as_ref().map(|c| &c.kind) {
            Some(Ctx::Made { .. }) => true,
            Some(Ctx::Radio { .. }) => !self.core.yt.turned_away(),
            _ => false,
        }
    }

    /// The queue is at its end and goes on as soon as more songs come.
    pub fn waiting_for_more(&self) -> bool {
        self.waiting_more
    }

    /// The queue was scrolled to its end: when it's a mix's, more of it now.
    pub fn scrolled_to_end(&mut self) {
        if matches!(self.context.as_ref().map(|c| &c.kind), Some(Ctx::Made { .. })) && self.radio_more.is_none() {
            self.fetch_more();
        }
    }

    /// More songs were added to a mix on its page: when it's the one playing, they go on its
    /// queue too.
    pub fn mix_grew(&mut self, id: &str, songs: &[Item]) {
        if !matches!(self.context.as_ref().map(|c| &c.kind), Some(Ctx::Made { id: playing }) if playing == id) {
            return;
        }
        let new = songs.iter().filter(|s| !self.queue.iter().any(|q| q.item == **s)).cloned().collect();
        self.append_more(new);
    }

    /// Asks for more songs of the radio or mix playing (not again right after that failed).
    fn fetch_more(&mut self) {
        let wait = if self.waiting_more { MORE_RETRY_WAITING } else { MORE_RETRY };
        if self.radio_failed.is_some_and(|at| at.elapsed() < wait) {
            return;
        }
        let (list, video) = match self.context.as_ref().map(|c| c.kind.clone()) {
            Some(Ctx::Radio { list, video }) if !self.core.yt.turned_away() => (list, video),
            // A mix goes on: more songs made the way it was.
            Some(Ctx::Made { id }) => {
                let queued: Vec<Item> = self.queue.iter().map(|q| q.item.clone()).collect();
                let (tx, rx) = mpsc::channel();
                let (core, lib) = (self.core.clone(), self.lib.clone());
                std::thread::spawn(move || {
                    let r = crate::mixes::more(&core, &lib, &id, &queued).map(|items| (items, None)).map_err(|e| format!("{e:#}"));
                    let _ = tx.send(r);
                    core.events.wake();
                });
                self.radio_more = Some(RadioMore { rx });
                return;
            }
            _ => return,
        };
        // Without a token (after a restart), the radio starts again from its last song.
        let token = self.radio_token.clone();
        let last = self.queue.iter().rev().find_map(|q| match &q.item {
            Item::Online(o) => Some(o.video_id.clone()),
            _ => None,
        });
        let seed = if token.is_none() { last.or(video) } else { video };
        let (tx, rx) = mpsc::channel();
        let core = self.core.clone();
        std::thread::spawn(move || {
            let r = youtube::radio(&list, seed.as_deref(), token.as_deref())
                .map(|(songs, next)| (songs.into_iter().map(|r| Item::Online(crate::ytplaylists::online_item(r))).collect(), next))
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(r);
            core.events.wake();
        });
        self.radio_more = Some(RadioMore { rx });
    }

    // -----------------------------------------------------------------------------------------
    // Radio: the queue playing before is set aside and comes back, where it was, afterwards.

    /// A radio (station or YouTube radio) is on.
    pub fn on_radio(&self) -> bool {
        matches!(self.context.as_ref().map(|c| &c.kind), Some(Ctx::Station | Ctx::Radio { .. }))
    }

    /// Songs in the queue waiting for the radio to be turned off.
    pub fn parked_len(&self) -> Option<usize> {
        self.parked.as_ref().map(|p| p.queue.len())
    }

    /// The music queue, as the queue panel shows it: while a radio is on, the queue waiting for
    /// it (the radio itself shows above it). Jumping, removing, moving and inserting act on
    /// this queue too.
    pub fn shown_queue(&self) -> &[QItem] {
        if self.on_radio() {
            self.parked.as_ref().map_or(&[], |p| p.queue.as_slice())
        } else {
            &self.queue
        }
    }

    /// The song of the shown queue that plays, or where it stopped for the radio.
    pub fn shown_index(&self) -> Option<usize> {
        if self.on_radio() {
            self.parked.as_ref().and_then(|p| p.index)
        } else {
            self.index
        }
    }

    /// Where the shown queue came from.
    pub fn shown_context(&self) -> Option<&Context> {
        if self.on_radio() {
            self.parked.as_ref().and_then(|p| p.context.as_ref())
        } else {
            self.context.as_ref()
        }
    }

    /// Sets the queue aside (not when a radio already plays: the queue from before it stays).
    fn park(&mut self) {
        if self.on_radio() {
            self.finish_session(Outcome::Skip);
            return;
        }
        let position = self.position();
        self.finish_session(Outcome::Stop);
        self.parked = (!self.queue.is_empty()).then(|| Parked {
            queue: std::mem::take(&mut self.queue),
            index: self.index,
            position,
            context: self.context.take(),
            shuffle: self.shuffle,
            original: self.original.take(),
        });
    }

    /// Tunes in to a station.
    pub fn play_station(&mut self, st: Station) {
        self.park();
        self.radio_more = None;
        self.radio_token = None;
        self.last_radio = Some(st.clone());
        let q = self.new_item(Item::Station(st.clone()));
        self.queue = vec![q];
        self.index = Some(0);
        self.original = None;
        self.shuffle = false;
        self.context = Some(Context::new(Ctx::Station, st.name.clone()));
        self.station_tries = 0;
        self.changed_queue();
        self.load(0, true, true, 0.0);
    }

    /// Starts a YouTube radio with its first songs.
    pub fn play_radio(&mut self, songs: Vec<OnlineItem>, token: Option<String>, st: Station) {
        let crate::radio::Kind::YouTube { list, video } = st.kind.clone() else { return };
        if songs.is_empty() {
            return;
        }
        self.park();
        self.radio_more = None;
        self.radio_failed = None;
        self.radio_token = token;
        self.last_radio = Some(st.clone());
        let lib = self.lib.clone();
        let items: Vec<Item> = songs
            .into_iter()
            .map(|o| match lib.snap.local_copy(&o) {
                Some(id) => Item::Local { id },
                None => Item::Online(o),
            })
            .collect();
        self.queue = items.into_iter().map(|i| self.new_item(i)).collect();
        self.index = Some(0);
        self.original = None;
        self.shuffle = false;
        self.context = Some(Context::new(Ctx::Radio { list, video }, st.name.clone()));
        self.changed_queue();
        self.load(0, true, true, 0.0);
    }

    /// The radio last turned on (for the radio button).
    pub fn last_radio(&self) -> Option<&Station> {
        self.last_radio.as_ref()
    }

    /// Turns the radio off: the queue from before comes back and goes on where it was.
    pub fn leave_radio(&mut self) {
        self.leave_radio_to(None);
    }

    /// Turns the radio off and plays song `to` of the queue from before (None: where it was).
    fn leave_radio_to(&mut self, to: Option<usize>) {
        if !self.on_radio() {
            return;
        }
        self.finish_session(Outcome::Skip);
        self.radio_more = None;
        self.radio_token = None;
        let Some(p) = self.parked.take() else {
            self.stop();
            return;
        };
        self.engine.stop();
        self.engine_token = 0;
        self.pending = None;
        self.queue = p.queue;
        self.index = p.index.filter(|&i| i < self.queue.len()).or(Some(0));
        self.context = p.context;
        self.shuffle = p.shuffle;
        self.original = p.original;
        self.changed_queue();
        // Another song than the one it stopped at starts from its beginning.
        let (at, start) = match to.filter(|&t| t < self.queue.len()) {
            Some(t) if Some(t) != self.index => (Some(t), 0.0),
            _ => (self.index, p.position),
        };
        if self.queue.is_empty() {
            self.stop();
        } else if let Some(i) = at {
            self.load(i, true, true, start);
        }
    }

    /// The queue waiting for the radio (made when there was none). Songs added while a radio is
    /// on go there: a station never ends, and a YouTube radio never runs out of songs.
    fn parked_queue(&mut self) -> &mut Parked {
        self.parked.get_or_insert_with(|| Parked { queue: Vec::new(), index: None, position: 0.0, context: None, shuffle: false, original: None })
    }

    // -----------------------------------------------------------------------------------------
    // Queue building

    fn weight(&self, item: &Item) -> f64 {
        match item {
            Item::Local { id } => {
                let r = self.lib.track(*id).map(|t| t.stats.rating).unwrap_or(3.0);
                (r / 3.0).powi(2)
            }
            Item::Online(_) | Item::Station(_) => 1.0,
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
        self.finish_session(Outcome::Skip);
        self.radio_token = None;
        self.radio_more = None;
        self.radio_failed = None;
        // Something else chosen to play while the radio is on: the queue set aside is let go.
        self.parked = None;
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
        // While a radio is on: next in the queue waiting for it (what the queue panel shows).
        if self.on_radio() {
            let new: Vec<QItem> = items.into_iter().map(|it| self.new_item(it)).collect();
            let p = self.parked_queue();
            let at = p.index.map_or(0, |i| i + 1).min(p.queue.len());
            p.queue.splice(at..at, new);
            p.index.get_or_insert(0);
            self.changed_queue();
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
        if self.on_radio() {
            let new: Vec<QItem> = items.into_iter().map(|it| self.new_item(it)).collect();
            let p = self.parked_queue();
            p.queue.extend(new);
            p.index.get_or_insert(0);
            self.changed_queue();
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
        if self.on_radio() {
            let new: Vec<QItem> = items.into_iter().map(|it| self.new_item(it)).collect();
            let count = new.len();
            let p = self.parked_queue();
            let at = at.min(p.queue.len());
            p.queue.splice(at..at, new);
            match p.index {
                Some(cur) if at <= cur => p.index = Some(cur + count),
                None => p.index = Some(0),
                _ => {}
            }
            self.changed_queue();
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
        // A song picked while a station plays: back to the queue from before, the song first.
        if self.station().is_some() {
            self.leave_radio();
        }
        let Some(i) = self.index.filter(|&i| i < self.queue.len()) else {
            return self.play_items(vec![item], Some(0), false, Some(Context::new(Ctx::Online, "YouTube Music")), true);
        };
        self.finish_session(Outcome::Skip);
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
            self.finish_session(Outcome::Complete);
            let i = self.index.unwrap_or(0);
            self.load(i, false, true, 0.0);
            return;
        }
        self.advance(true);
    }

    pub fn next(&mut self) {
        // "Next" on a station: back to the music from before.
        if self.station().is_some() {
            return self.leave_radio();
        }
        self.advance(false);
    }

    fn advance(&mut self, auto: bool) {
        if self.queue.is_empty() {
            return;
        }
        let mut i = self.index.map(|i| i + 1).unwrap_or(0);
        if i >= self.queue.len() {
            if self.repeat != Repeat::All && self.endless() {
                // More songs are on their way: it goes on once they're here.
                if auto {
                    self.finish_session(Outcome::Complete);
                    self.resume_from_start();
                } else {
                    self.info("Getting more songs…");
                }
                self.waiting_more = true;
                return;
            }
            if self.repeat != Repeat::All {
                if auto {
                    self.finish_session(Outcome::Complete);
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
        self.finish_session(if auto { Outcome::Complete } else { Outcome::Skip });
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
        if self.station().is_some() {
            return;
        }
        let i = self.index.unwrap_or(0);
        if self.position() > 3.0 || i == 0 {
            self.seek(0.0);
            return;
        }
        self.finish_session(Outcome::Skip);
        self.load(i - 1, true, true, 0.0);
    }

    pub fn play(&mut self) {
        self.waiting_more = false;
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
            let at = self.position();
            self.start_session(false, at);
        }
        if self.pending.is_some() {
            self.status = Status::Loading;
            if let Some(Pending::Online { play, .. } | Pending::Station { play, .. }) = &mut self.pending {
                *play = true;
            }
            return;
        }
        if self.station().is_some() {
            // Live: tune in again rather than play what was buffered before the pause.
            self.load(i, true, true, 0.0);
            return;
        }
        self.engine.play();
        self.status = Status::Playing;
    }

    pub fn pause(&mut self) {
        self.waiting_more = false;
        self.engine.pause();
        if matches!(self.status, Status::Playing | Status::Loading) {
            self.status = Status::Paused;
            if let Some(Pending::Online { play, .. } | Pending::Station { play, .. }) = &mut self.pending {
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
        if self.station().is_some() {
            return;
        }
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
        if self.on_radio() {
            return self.leave_radio_to(Some(i));
        }
        if i >= self.queue.len() {
            return;
        }
        self.finish_session(Outcome::Skip);
        self.load(i, true, true, 0.0);
    }

    pub fn remove_at(&mut self, i: usize) {
        if self.on_radio() {
            let Some(p) = self.parked.as_mut() else { return };
            if i >= p.queue.len() {
                return;
            }
            p.queue.remove(i);
            match p.index {
                Some(cur) if i < cur => p.index = Some(cur - 1),
                Some(cur) if i == cur => {
                    // The song it stopped at is gone: it goes on with the next one.
                    p.position = 0.0;
                    if cur >= p.queue.len() {
                        p.index = p.queue.len().checked_sub(1);
                    }
                }
                _ => {}
            }
            self.changed_queue();
            return;
        }
        if i >= self.queue.len() {
            return;
        }
        if Some(i) == self.index {
            self.finish_session(Outcome::Skip);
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
        if self.on_radio() {
            let Some(p) = self.parked.as_mut() else { return };
            if from == to || from >= p.queue.len() {
                return;
            }
            let cur = p.index.and_then(|i| p.queue.get(i)).map(|q| q.qid);
            let item = p.queue.remove(from);
            let to = to.min(p.queue.len());
            p.queue.insert(to, item);
            p.index = cur.and_then(|c| p.queue.iter().position(|q| q.qid == c));
            self.changed_queue();
            return;
        }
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
        if self.on_radio() {
            if let Some(p) = self.parked.as_mut() {
                if let Some(i) = p.index {
                    p.queue.truncate(i + 1);
                }
            }
            self.changed_queue();
            return;
        }
        if let Some(i) = self.index {
            self.queue.truncate(i + 1);
            self.changed_queue();
        }
    }

    pub fn stop(&mut self) {
        self.finish_session(Outcome::Stop);
        self.engine.stop();
        self.engine_token = 0;
        self.pending = None;
        self.queue.clear();
        self.index = None;
        self.status = Status::Idle;
        self.context = None;
        self.parked = None;
        self.radio_more = None;
        self.waiting_more = false;
        self.changed_queue();
    }

    // -----------------------------------------------------------------------------------------
    // Persistence

    fn saved(&self) -> Saved {
        Saved {
            items: self.queue.iter().take(5000).map(|q| q.item.clone()).collect(),
            index: self.index.map(|i| i as i64).unwrap_or(-1),
            position: self.position(),
            context: self.context.clone(),
            shuffle: self.shuffle,
            repeat: self.repeat,
            volume: self.volume,
            parked: self.parked.as_ref().map(|p| SavedParked {
                items: p.queue.iter().take(5000).map(|q| q.item.clone()).collect(),
                index: p.index.map(|i| i as i64).unwrap_or(-1),
                position: p.position,
                context: p.context.clone(),
                shuffle: p.shuffle,
            }),
            last_radio: self.last_radio.clone(),
        }
    }

    fn persist(&mut self) {
        self.dirty = false;
        self.last_persist = Instant::now();
        let Ok(json) = serde_json::to_string(&self.saved()) else { return };
        self.write(move |core| {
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
        self.last_radio = saved.last_radio;
        let lib = self.lib.clone();
        if let Some(p) = saved.parked {
            if let Some((items, index)) = still_present(&lib, p.items, p.index) {
                let queue = items.into_iter().map(|i| self.new_item(i)).collect();
                self.parked = Some(Parked { queue, index: Some(index), position: p.position.max(0.0), context: p.context, shuffle: p.shuffle, original: None });
            }
        }
        let Some((items, index)) = still_present(&lib, saved.items, saved.index) else { return };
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
        // Let the writes still queued land first, then save the latest state right here.
        if let Some(w) = self.writer.take() {
            drop(w.tx);
            let _ = w.thread.join();
        }
        if let Ok(json) = serde_json::to_string(&self.saved()) {
            let _ = db::kv_set(&self.core.db.lock(), "player", &json);
        }
        if let Some(s) = &self.session {
            if s.covered.is_some() {
                history::heartbeat(&self.core, Some(self.payload(s, Outcome::Stop)));
            }
        }
    }
}

/// The saved queue `items` that are still there to play (a file may have gone since), and where
/// the song at `index` is among them.
fn still_present(lib: &Library, items: Vec<Item>, index: i64) -> Option<(Vec<Item>, usize)> {
    let cur = usize::try_from(index).ok().and_then(|i| items.get(i)).cloned();
    let items: Vec<Item> = items.into_iter().filter(|i| !matches!(i, Item::Local { id } if lib.track(*id).is_none())).collect();
    if items.is_empty() {
        return None;
    }
    let at = cur.and_then(|c| items.iter().position(|i| *i == c)).unwrap_or(0);
    Some((items, at))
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A mix whose queue is at its end goes on by itself once more songs come, whether its last
    /// song was skipped or ended; pausing meanwhile leaves it paused. Plays muted:
    /// `PLAYR_DATA_DIR=<copy> cargo test live_mix_end -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_mix_end() {
        assert!(std::env::var_os("PLAYR_DATA_DIR").is_some(), "use a copied profile");
        let core = Core::init().unwrap();
        crate::library::refresh(&core).unwrap();
        let mix = crate::mixes::load(&core).unwrap().bands.remove(0);
        let mine = mix.items.iter().find(|i| matches!(i, Item::Local { .. })).unwrap().clone();
        let mut p = Player::new(core.clone(), || {});
        p.set_library(Arc::new(Library::new(core.snapshot.read().clone())));
        p.set_volume(0.0);
        for (ended, pause) in [(false, false), (true, false), (true, true)] {
            p.play_items(vec![mine.clone()], None, false, Some(Context::new(Ctx::Made { id: mix.id() }, mix.title())), true);
            if ended { p.next_auto() } else { p.next() }
            assert!(p.waiting_for_more());
            if pause {
                p.pause();
            }
            let start = Instant::now();
            while p.queue.len() < 2 && start.elapsed() < Duration::from_secs(20) {
                p.tick();
                std::thread::sleep(Duration::from_millis(20));
            }
            println!("ended {ended}, paused {pause}: {} songs after {:.1} s, at {:?}", p.queue.len(), start.elapsed().as_secs_f64(), p.index);
            assert!(p.queue.len() > 1);
            assert_eq!((p.index, p.waiting_for_more()), (Some(if pause { 0 } else { 1 }), false));
            assert_eq!(p.status == Status::Paused, pause);
        }
        p.stop();
    }
}
