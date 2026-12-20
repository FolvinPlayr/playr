//! The native interface (egui). Nothing is drawn unless something changed: while idle the app
//! sleeps, while playing it redraws a few times a second for the progress bar.

mod actions;
mod bands;
mod dialogs;
mod images;
mod keys;
mod lyrics;
mod media_keys;
pub mod mini;
mod mixes;
mod mylist;
mod playerbar;
mod queue;
mod search;
mod settings_view;
mod sidebar;
mod skin;
mod songs;
mod stats_view;
mod theme;
mod toasts;
mod tracklist;
mod viz;
mod widgets;
mod ytdialogs;
mod ytlist;

pub use actions::Action;

use crate::app_state::Core;
use crate::jobs::Job;
use crate::model::Library;
use crate::player::{Player, Status};
use crate::settings::Settings;
use crate::{api, db};
use images::Images;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::{mpsc, Arc};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "name", content = "param", rename_all = "camelCase")]
pub enum Route {
    Songs,
    Bands,
    Band(String),
    Playlist(i64),
    Stats,
    Settings,
    /// A playlist imported from YouTube.
    YtPlaylist(i64),
    /// A playlist made by hand.
    MyPlaylist(i64),
    /// Mixes n' Radio.
    Mixes,
    /// One of its mixes ("g:metal", "b:powerwolf").
    Mix(String),
}

/// Interface preferences remembered between runs.
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct UiPrefs {
    pub queue_open: bool,
    /// The queue panel shows the playing song's lyrics instead of the queue.
    pub queue_lyrics: bool,
    pub viz_open: bool,
    pub viz_mode: String,
    /// Sort per list kind ("all", "band", "playlist") → (key, descending).
    pub sorts: HashMap<String, (String, bool)>,
    pub band_sort: String,
    pub card_size: f32,
    pub route: Option<Route>,
    pub dismissed_merges: HashSet<String>,
    pub sidebar_width: f32,
    pub queue_width: f32,
    /// Song list columns the user collapsed ("album", "plays", ...).
    pub hidden_cols: HashSet<String>,
    /// Song lists show each song's cover in place of its row number.
    pub song_covers: bool,
    /// How the text columns share a list's width, after the user dragged the lines between
    /// them: list layout ("songs", "band") → column ("title", ...) → share.
    pub col_weights: HashMap<String, HashMap<String, f32>>,
    /// Widths of the song list's rating, plays and time columns, after the user dragged the
    /// lines next to them: column → points.
    pub col_widths: HashMap<String, f32>,
    /// Sidebar sections the user folded away ("library", "folders", "mine", "youtube").
    pub folded: HashSet<String>,
    /// Showing the mini player instead of the full window.
    pub mini: bool,
    pub mini_width: f32,
    /// The queue drop-down of the mini player is open.
    pub mini_queue: bool,
    pub mini_on_top: bool,
    /// The full window's place before the mini player: [x, y, width, height].
    pub full_window: Option<[f32; 4]>,
    pub full_maximized: bool,
}

impl Default for UiPrefs {
    fn default() -> Self {
        UiPrefs {
            queue_open: false,
            queue_lyrics: false,
            viz_open: false,
            viz_mode: "bars".into(),
            sorts: HashMap::new(),
            band_sort: "name".into(),
            card_size: 150.0,
            route: None,
            dismissed_merges: HashSet::new(),
            sidebar_width: 220.0,
            queue_width: 320.0,
            hidden_cols: HashSet::new(),
            song_covers: false,
            col_weights: HashMap::new(),
            col_widths: HashMap::new(),
            folded: HashSet::new(),
            mini: false,
            mini_width: mini::DEFAULT_WIDTH,
            mini_queue: false,
            mini_on_top: false,
            full_window: None,
            full_maximized: false,
        }
    }
}

type Done = Box<dyn FnOnce(&mut App) + Send>;

pub struct App {
    pub core: Arc<Core>,
    pub player: Player,
    pub lib: Arc<Library>,
    pub settings: Settings,
    pub images: Images,
    pub prefs: UiPrefs,
    pub route: Route,
    back_stack: Vec<Route>,
    pub actions: Vec<Action>,
    tasks_tx: mpsc::Sender<Done>,
    tasks_rx: mpsc::Receiver<Done>,
    pub ctx: egui::Context,
    pub songs: songs::SongsView,
    pub yt_view: ytlist::YtListView,
    pub my_view: mylist::MyListView,
    pub mixes: mixes::MixesView,
    pub lyrics: lyrics::LyricsView,
    pub bands_view: bands::BandsView,
    pub stats_view: stats_view::StatsView,
    pub settings_view: settings_view::SettingsView,
    pub search: search::Search,
    pub dialogs: dialogs::Dialogs,
    pub toasts: toasts::Toasts,
    pub jobs: Vec<Job>,
    pub jobs_open: bool,
    pub viz: viz::Viz,
    /// The visualizer was drawn this frame (it only is on list pages and in the mini player).
    pub viz_drawn: bool,
    pub bar: playerbar::Bar,
    pub mini: mini::Mini,
    media_keys: media_keys::MediaKeys,
    /// Scroll the queue to the playing song on its next draw.
    pub queue_scroll: bool,
    /// Queue position of the song being dragged to a new place.
    pub queue_drag: Option<usize>,
    /// That song is carried out of the queue (towards a playlist), as of the last frame.
    pub queue_drag_out: bool,
    /// Scroll the queue so this position is in the middle, on its next draw.
    pub queue_reveal: Option<usize>,
    /// Queue entry (qid) outlined as the current "find in queue" match.
    pub queue_mark: Option<u64>,
    /// Songs being carried from a song list to drop into the queue or onto a playlist.
    pub song_drag: Option<Vec<crate::player::Item>>,
    /// What letting go of the carried songs would do, said by the drop target under the
    /// pointer this frame (false: it won't take them).
    pub song_drop: Option<(String, bool)>,
    /// YouTube playlists songs are being added to right now (how many drops are still going).
    pub yt_adding: HashMap<i64, usize>,
    pub scanning: bool,
    pub scan_progress: Option<(u64, u64)>,
    pub has_ytdlp: bool,
    pub has_ffmpeg: bool,
    title: String,
    prefs_dirty: bool,
    applied_style: (String, String, f64),
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, core: Arc<Core>) -> App {
        let ctx = cc.egui_ctx.clone();
        ctx.options_mut(|o| {
            // Ctrl+Q is the queue here, and zoom goes through our own (saved) setting.
            o.quit_shortcuts.clear();
            o.zoom_with_keyboard = false;
            // Textures live on the GPU only; no CPU-side copies.
            o.reduce_texture_memory = true;
        });
        {
            let ctx = ctx.clone();
            core.events.set_waker(move || ctx.request_repaint());
        }
        let snap = core.snapshot();
        let need_cjk = theme::has_cjk(
            snap.tracks
                .iter()
                .flat_map(|t| [t.title.as_str(), t.band.as_str()])
                .chain(snap.playlists.iter().map(|p| p.name.as_str())),
        );
        theme::install_fonts(&ctx, need_cjk as u8);
        let settings = core.settings.read().clone();
        theme::apply(&ctx, &settings.accent, &settings.skin);
        ctx.set_zoom_factor(settings.ui_zoom.clamp(0.6, 2.5) as f32);

        let lib = Arc::new(Library::new(snap));
        let waker_ctx = ctx.clone();
        let mut player = Player::new(core.clone(), move || waker_ctx.request_repaint());
        player.set_library(lib.clone());
        player.restore();

        let prefs: UiPrefs = db::kv_get(&core.db.lock(), "ui")
            .ok()
            .flatten()
            .and_then(|j| serde_json::from_str(&j).ok())
            .unwrap_or_default();
        let tools = core.tools.read().clone();
        let route = if lib.tracks().is_empty() && settings.library_folders.is_empty() {
            Route::Settings
        } else {
            match prefs.route.clone() {
                Some(r @ (Route::Songs | Route::Bands | Route::Band(_) | Route::Playlist(_) | Route::Stats | Route::Settings | Route::YtPlaylist(_) | Route::MyPlaylist(_) | Route::Mixes | Route::Mix(_))) => r,
                None => Route::Bands,
            }
        };
        let (tasks_tx, tasks_rx) = mpsc::channel();
        let mixes = mixes::MixesView::new(&core);
        let mut app = App {
            images: Images::new(core.clone(), ctx.clone()),
            jobs: core.jobs.list(),
            core,
            player,
            lib,
            settings: settings.clone(),
            prefs,
            route: Route::Bands,
            back_stack: Vec::new(),
            actions: Vec::new(),
            tasks_tx,
            tasks_rx,
            ctx,
            songs: songs::SongsView::default(),
            yt_view: ytlist::YtListView::default(),
            my_view: mylist::MyListView::default(),
            mixes,
            lyrics: lyrics::LyricsView::default(),
            bands_view: bands::BandsView::default(),
            stats_view: stats_view::StatsView::default(),
            settings_view: settings_view::SettingsView::default(),
            search: search::Search::default(),
            dialogs: dialogs::Dialogs::default(),
            toasts: toasts::Toasts::default(),
            jobs_open: false,
            viz: viz::Viz::default(),
            viz_drawn: false,
            bar: playerbar::Bar::default(),
            mini: mini::Mini::default(),
            media_keys: media_keys::MediaKeys::new(cc),
            queue_scroll: false,
            queue_drag: None,
            queue_drag_out: false,
            queue_reveal: None,
            queue_mark: None,
            song_drag: None,
            song_drop: None,
            yt_adding: HashMap::new(),
            scanning: false,
            scan_progress: None,
            has_ytdlp: tools.ytdlp.is_some(),
            has_ffmpeg: tools.ffmpeg.is_some(),
            title: String::new(),
            prefs_dirty: false,
            applied_style: (settings.accent.clone(), settings.skin.clone(), settings.ui_zoom),
        };
        app.go(route);
        app.back_stack.clear();
        app
    }

    /// Runs `work` on a worker thread, then `done` with its result on the interface thread.
    pub fn spawn<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(&mut App, T) + Send + 'static) {
        let tx = self.tasks_tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let result = work();
            let _ = tx.send(Box::new(move |app: &mut App| done(app, result)));
            ctx.request_repaint();
        });
    }

    /// Runs `work` with the core on a worker thread, then `done` on the interface thread.
    pub fn spawn_core<T: Send + 'static>(&self, work: impl FnOnce(&Arc<Core>) -> T + Send + 'static, done: impl FnOnce(&mut App, T) + Send + 'static) {
        let core = self.core.clone();
        self.spawn(move || work(&core), done);
    }

    /// Runs a library call in the background and reports failures as a toast.
    pub fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce(&Arc<Core>) -> Result<T, String> + Send + 'static,
        done: impl FnOnce(&mut App, T) + Send + 'static,
    ) {
        let core = self.core.clone();
        self.spawn(move || work(&core), move |app, r| match r {
            Ok(v) => done(app, v),
            Err(e) => app.toasts.error(e),
        });
    }

    pub fn go(&mut self, route: Route) {
        if route == self.route {
            return;
        }
        let prev = std::mem::replace(&mut self.route, route.clone());
        self.back_stack.push(prev);
        if self.back_stack.len() > 50 {
            self.back_stack.remove(0);
        }
        self.prefs.route = Some(route.clone());
        self.prefs_dirty = true;
        self.on_route_changed();
    }

    pub fn back(&mut self) {
        if let Some(r) = self.back_stack.pop() {
            self.route = r.clone();
            self.prefs.route = Some(r);
            self.prefs_dirty = true;
            self.on_route_changed();
        }
    }

    pub fn can_go_back(&self) -> bool {
        !self.back_stack.is_empty()
    }

    fn on_route_changed(&mut self) {
        match self.route.clone() {
            Route::Songs | Route::Band(_) | Route::Playlist(_) => self.songs.open(&self.route),
            Route::Stats => stats_view::load(self),
            Route::Settings => settings_view::opened(self),
            Route::YtPlaylist(id) => ytlist::opened(self, id),
            Route::MyPlaylist(id) => self.my_view.open(id),
            Route::Mixes | Route::Mix(_) => mixes::opened(self),
            Route::Bands => {}
        }
    }

    pub fn save_prefs(&mut self) {
        self.prefs_dirty = true;
    }

    pub fn update_settings(&mut self, patch: serde_json::Value) {
        self.run(move |core| api::update_settings(core, patch), |app, s| app.set_settings(s));
    }

    pub fn set_settings(&mut self, s: Settings) {
        let style = (s.accent.clone(), s.skin.clone(), s.ui_zoom);
        if style != self.applied_style {
            theme::apply(&self.ctx, &s.accent, &s.skin);
            self.ctx.set_zoom_factor(s.ui_zoom.clamp(0.6, 2.5) as f32);
            self.applied_style = style;
        }
        self.settings = s;
    }

    fn reload_library(&mut self, stats_only: bool) {
        let snap = self.core.snapshot();
        let lib = if stats_only { self.lib.with_stats(snap) } else { Library::new(snap) };
        self.lib = Arc::new(lib);
        self.player.set_library(self.lib.clone());
        self.songs.library_changed();
    }

    fn handle_core_events(&mut self) {
        let mut library = false;
        let mut stats = false;
        for (name, payload) in self.core.events.drain() {
            match name.as_str() {
                "library-updated" => library = true,
                "stats-updated" => stats = true,
                "scan-state" => {
                    self.scanning = payload.as_bool().unwrap_or(false);
                    if !self.scanning {
                        self.scan_progress = None;
                    }
                }
                "scan-progress" => {
                    let done = payload["done"].as_u64().unwrap_or(0);
                    let total = payload["total"].as_u64().unwrap_or(0);
                    self.scan_progress = Some((done, total));
                }
                "scan-report" => {
                    let added = payload["added"].as_u64().unwrap_or(0);
                    let removed = payload["removed"].as_u64().unwrap_or(0);
                    if added > 0 || removed > 0 {
                        let mut parts = Vec::new();
                        if added > 0 {
                            parts.push(format!("{added} new"));
                        }
                        if removed > 0 {
                            parts.push(format!("{removed} removed"));
                        }
                        self.toasts.info(format!("Library updated: {}", parts.join(", ")));
                    }
                }
                "toast" => {
                    let msg = payload["message"].as_str().unwrap_or("").to_string();
                    if payload["kind"].as_str() == Some("error") {
                        self.toasts.error(msg);
                    } else {
                        self.toasts.info(msg);
                    }
                }
                "jobs-updated" => {
                    let jobs: Vec<Job> = serde_json::from_value(payload).unwrap_or_default();
                    for j in &jobs {
                        let was = self.jobs.iter().find(|o| o.id == j.id).map(|o| o.status.clone());
                        if was.as_deref() == Some("running") && j.status != "running" {
                            if j.status == "done" {
                                self.toasts.success(format!("{} — {}", j.title, j.message));
                            } else if j.status == "error" {
                                self.toasts.error(format!("{}: {}", j.title, j.message));
                            }
                        }
                    }
                    self.jobs = jobs;
                }
                _ => {}
            }
        }
        if library {
            self.reload_library(false);
        } else if stats {
            self.reload_library(true);
        }
        if library || stats {
            if self.route == Route::Stats {
                stats_view::load(self);
            }
        }
    }

    fn update_title(&mut self) {
        let title = match self.player.current() {
            Some(q) => {
                let (t, b) = actions::item_title(&self.lib, &q.item);
                if b.is_empty() { format!("{t} · Playr") } else { format!("{t} — {b} · Playr") }
            }
            None => "Playr".into(),
        };
        if title != self.title {
            self.ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    fn schedule_repaint(&self) {
        let visible = !self.ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        let ms = match self.player.status {
            Status::Playing if self.viz_drawn && visible => 33,
            Status::Loading => 120,
            Status::Playing if self.player.buffering() => 120,
            // Progress bar and clock; while minimized only stats bookkeeping needs a tick.
            Status::Playing => {
                if visible {
                    250
                } else {
                    1000
                }
            }
            _ => 0,
        };
        if ms > 0 {
            self.ctx.request_repaint_after(Duration::from_millis(ms));
        }
        if let Some(next) = self.toasts.next_expiry() {
            self.ctx.request_repaint_after(next);
        }
    }
}

impl eframe::App for App {
    fn logic(&mut self, _ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Runs even while minimized, so songs keep advancing and plays keep being counted.
        self.player.tick();
        media_keys::update(self);
        for n in self.player.notices.drain(..) {
            match n {
                crate::player::Notice::Info(m) => self.toasts.info(m),
                crate::player::Notice::Error(m) => self.toasts.error(m),
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        while let Ok(done) = self.tasks_rx.try_recv() {
            done(self);
        }
        self.handle_core_events();
        self.images.begin_frame(&ctx);
        self.viz_drawn = false;
        self.update_title();
        mixes::tick(self);
        keys::handle(self, &ctx);

        if self.prefs.mini {
            mini::show(self, ui);
        } else {
            let (bar, bar_gaps) = playerbar::show(self, ui);
            let mut panels = skin::Frame { bar: Some(bar), bar_gaps, sidebar: Some(sidebar::show(self, ui)), queue: None };
            if self.prefs.queue_open {
                panels.queue = Some(queue::show(self, ui));
            } else {
                // Closed in the middle of moving a song: that's over.
                self.queue_drag = None;
                self.queue_drag_out = false;
            }
            egui::CentralPanel::default()
                .frame(egui::Frame::NONE.fill(theme::bg()))
                .show(ui, |ui| {
                    search::top_bar(self, ui);
                    match self.route.clone() {
                        Route::Songs | Route::Band(_) | Route::Playlist(_) => songs::show(self, ui),
                        Route::Bands => bands::show(self, ui),
                        Route::Stats => stats_view::show(self, ui),
                        Route::Settings => settings_view::show(self, ui),
                        Route::YtPlaylist(id) => ytlist::show(self, ui, id),
                        Route::MyPlaylist(id) => mylist::show(self, ui, id),
                        Route::Mixes => mixes::show(self, ui),
                        Route::Mix(id) => mixes::show_mix(self, ui, &id),
                    }
                });
            skin::decorate(ui, panels);
            search::results_popup(self, &ctx);
            queue::song_drag_ghost(self, &ctx);
        }
        mixes::heard_window(self, &ctx);
        dialogs::show(self, &ctx);
        if self.jobs_open {
            toasts::jobs_window(self, &ctx);
        }
        toasts::show(self, &ctx);

        let actions = std::mem::take(&mut self.actions);
        for a in actions {
            actions::apply(self, a);
        }
        if self.prefs_dirty {
            self.prefs_dirty = false;
            if let Ok(json) = serde_json::to_string(&self.prefs) {
                let core = self.core.clone();
                std::thread::spawn(move || {
                    let _ = db::kv_set(&core.db.lock(), "ui", &json);
                });
            }
        }
        self.schedule_repaint();
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.player.shutdown();
        if let Ok(json) = serde_json::to_string(&self.prefs) {
            let _ = db::kv_set(&self.core.db.lock(), "ui", &json);
        }
    }
}
