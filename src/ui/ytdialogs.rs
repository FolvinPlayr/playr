//! Dialogs for YouTube playlists: importing one (or a Spotify playlist, rebuilt from YouTube
//! Music), downloading many songs at once, exporting a folder playlist to your YouTube
//! account, and checking songs dropped on one of your playlists that weren't found for sure.

use super::actions::{self, plural, Action};
use super::dialogs::{buttons, field, Dialog};
use super::images::ImgKey;
use super::theme;
use super::widgets::{self, fmt_time};
use super::{App, Route};
use crate::api::{self, FolderOption};
use crate::player::{Item, OnlineItem};
use crate::spotify;
use crate::youtube::SearchResult;
use crate::ytapi::{AccountPlaylist, AccountStatus};
use crate::ytweb::Accounts;
use crate::ytplaylists::{Confidence, ExportPick, SpotifyPick};
use egui::{Color32, RichText, Ui, Vec2};

fn find<T>(app: &mut App, pick: impl Fn(&mut Dialog) -> Option<&mut T>) -> Option<&mut T> {
    app.dialogs.stack.iter_mut().find_map(pick)
}

/// Tells apart dialogs of the same kind, for answers that arrive later.
fn next_token() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn open_settings(app: &mut App) {
    app.dialogs.stack.clear();
    app.go(Route::Settings);
}

/// A browser (or cookies.txt) is chosen under Settings → YouTube → Sign-in.
fn signed_in(app: &App) -> bool {
    app.settings.youtube_sign_in.as_deref().is_some_and(|s| !s.trim().is_empty())
}

// ---------------------------------------------------------------------------------------------
// Import

pub struct Import {
    link: String,
    focused: bool,
    /// What's being imported right now.
    busy: Option<String>,
    error: Option<String>,
    account: Option<AccountStatus>,
    mine: Option<Result<Vec<AccountPlaylist>, String>>,
    /// The browser sign-in's accounts, to switch between.
    web_accounts: Option<Accounts>,
}

fn import_mut(d: &mut Dialog) -> Option<&mut Import> {
    match d {
        Dialog::YtImport(i) => Some(&mut **i),
        _ => None,
    }
}

pub fn open_import(app: &mut App) {
    app.dialogs.push(Dialog::YtImport(Box::new(Import {
        link: String::new(),
        focused: false,
        busy: None,
        error: None,
        account: None,
        mine: None,
        web_accounts: None,
    })));
    app.run(api::yt_account, |app, st| {
        // Your playlists come through the browser's sign-in, or the linked account.
        let linked = st.linked;
        if let Some(d) = find(app, import_mut) {
            d.account = Some(st);
        }
        if linked || signed_in(app) {
            load_mine(app);
        }
        if !linked && signed_in(app) {
            app.spawn_core(api::yt_web_accounts, |app, r| {
                if let Some(d) = find(app, import_mut) {
                    d.web_accounts = r.ok();
                }
            });
        }
    });
}

fn load_mine(app: &mut App) {
    if let Some(d) = find(app, import_mut) {
        d.mine = None;
    }
    app.spawn_core(api::yt_my_playlists, |app, r| {
        if let Some(d) = find(app, import_mut) {
            d.mine = Some(r);
        }
    });
}

fn start_import(app: &mut App, d: &mut Import, link: String, what: String) {
    d.busy = Some(format!("Importing {what}…"));
    d.error = None;
    app.spawn_core(move |core| api::yt_import(core, link), |app, r| match r {
        Ok(imp) => {
            app.dialogs.stack.retain(|d| !matches!(d, Dialog::YtImport(_)));
            app.toasts.success(if imp.refreshed {
                format!("“{}” was already here — {} from YouTube", imp.name, plural(imp.songs, "new song"))
            } else {
                format!("Imported “{}” — {}", imp.name, plural(imp.songs, "song"))
            });
            app.go(Route::YtPlaylist(imp.id));
        }
        Err(e) => {
            if let Some(d) = find(app, import_mut) {
                d.busy = None;
                d.error = Some(e);
            }
        }
    });
}

/// Reads a Spotify playlist's songs, then opens the list of what's found for them on YouTube
/// Music. A playlist imported before syncs instead; true then (this dialog closes).
fn start_spotify(app: &mut App, d: &mut Import) -> bool {
    let link = d.link.trim().to_string();
    let Some(list_id) = spotify::playlist_id(&link) else {
        d.error = Some("That Spotify link isn't a playlist. On Spotify, use Share → Copy link to playlist.".into());
        return false;
    };
    let source = spotify::source_id(&list_id);
    if let Some(p) = app.lib.snap.yt_playlists.iter().find(|p| p.source_id == source) {
        let (id, name) = (p.id, p.name.clone());
        app.toasts.info(format!("“{name}” was already here, so it's synced with Spotify instead"));
        app.go(Route::YtPlaylist(id));
        app.actions.push(Action::YtSync { id, quiet: false });
        return true;
    }
    d.busy = Some("Reading the playlist on Spotify…".into());
    d.error = None;
    app.spawn(move || api::spotify_open(link), |app, r| match r {
        Ok(list) => {
            app.dialogs.stack.retain(|d| !matches!(d, Dialog::YtImport(_)));
            open_spotify(app, SpotifyTarget::New(list));
        }
        Err(e) => {
            if let Some(d) = find(app, import_mut) {
                d.busy = None;
                d.error = Some(e);
            }
        }
    });
    false
}

pub fn import(app: &mut App, ui: &mut Ui, d: &mut Import, accent: Color32) -> bool {
    let mut close = false;
    ui.set_width(560.0);
    ui.label(RichText::new("Import from YouTube").size(17.0).strong());
    ui.label(
        RichText::new("Its songs stream, and the ones you already have play from your own files. Download any of them, or all, whenever you like.")
            .size(11.5)
            .color(theme::text_3()),
    );
    ui.add_space(8.0);
    ui.label(RichText::new("Playlist link (YouTube or YouTube Music)").size(12.0).color(theme::text_2()));
    let busy = d.busy.is_some();
    let mut go = false;
    ui.horizontal(|ui| {
        let r = ui.add_enabled(!busy, egui::TextEdit::singleline(&mut d.link).hint_text("https://music.youtube.com/playlist?list=…").desired_width(440.0));
        if !d.focused {
            d.focused = true;
            r.request_focus();
        }
        go |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        go |= ui
            .add_enabled(!busy && !d.link.trim().is_empty(), egui::Button::new(RichText::new("Import").color(Color32::WHITE)).fill(accent))
            .clicked();
    });
    ui.label(RichText::new("Spotify links work as well… kind of.").size(11.5).color(theme::text_3())).on_hover_text(
        "Playr reads the song list from Spotify's public page and finds each song on YouTube Music; nothing plays from Spotify. \
         Public playlists only, and only their first 100 songs.",
    );
    if go && !busy && !d.link.trim().is_empty() {
        if spotify::is_link(&d.link) {
            close |= start_spotify(app, d);
        } else if crate::ytplaylists::playlist_id(&d.link).is_none() {
            d.error = Some("That doesn't look like a playlist link — it should have “list=” in it.".into());
        } else {
            let link = d.link.trim().to_string();
            start_import(app, d, link.clone(), link);
        }
    }
    if let Some(what) = &d.busy {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.add(egui::Label::new(RichText::new(what.as_str()).color(theme::text_2())).truncate());
        });
    }
    if let Some(e) = &d.error {
        ui.add(egui::Label::new(RichText::new(e.as_str()).color(theme::bad())).wrap());
    }
    if !busy {
        let find = ui
            .horizontal(|ui| {
                ui.label(RichText::new("No link?").size(12.0).color(theme::text_3()));
                ui.small_button("🔍  Search for playlists").on_hover_text("Opens the Playlists tab of the search bar").clicked()
            })
            .inner;
        if find {
            super::search::find_playlists(app);
            return true;
        }
    }

    ui.add_space(10.0);
    ui.separator();
    // Several Google accounts in the browser: which one's playlists.
    let several = d.web_accounts.as_ref().filter(|a| a.list.len() > 1).cloned();
    ui.horizontal(|ui| {
        ui.label(RichText::new("Your playlists").strong());
        if let Some(accounts) = &several {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(a) = super::settings_view::account_picker(ui, "importAccount", accounts, app.settings.youtube_account.as_ref(), 220.0) {
                    if let Some(w) = &mut d.web_accounts {
                        w.active = Some(a.key.clone());
                    }
                    d.mine = None;
                    super::settings_view::choose_account(app, &a, load_mine);
                }
            });
        }
    });
    let imported: std::collections::HashMap<String, i64> = app.lib.snap.yt_playlists.iter().map(|p| (p.source_id.clone(), p.id)).collect();
    let signed_in = signed_in(app);
    let list = match (&d.account, &d.mine) {
        (None, _) => {
            ui.spinner();
            None
        }
        (Some(st), _) if !st.linked && !signed_in => {
            ui.label(
                RichText::new("Choose the browser you're signed in to YouTube with to pick from your own playlists here — private ones and your Liked music too.")
                    .size(12.0)
                    .color(theme::text_3()),
            );
            if ui.button("Set up in Settings → YouTube").clicked() {
                open_settings(app);
                close = true;
            }
            None
        }
        (Some(_), None) => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Loading your playlists…").color(theme::text_3()));
            });
            None
        }
        (Some(_), Some(Err(e))) => {
            ui.add(egui::Label::new(RichText::new(e.as_str()).color(theme::bad())).wrap());
            None
        }
        (Some(_), Some(Ok(list))) => {
            if list.is_empty() {
                let active = several.as_ref().and_then(|w| w.list.iter().find(|a| w.active.as_ref() == Some(&a.key)));
                let text = match active {
                    Some(a) if !a.has_channel => format!("{} has no YouTube channel, so no playlists. Pick another account above.", a.name),
                    Some(a) => format!("{} has no playlists yet. Your others may be on another account above.", a.name),
                    None => "Your account has no playlists yet.".into(),
                };
                ui.label(RichText::new(text).color(theme::text_3()));
            }
            Some(list.clone())
        }
    };
    if let Some(list) = list {
        egui::ScrollArea::vertical().max_height(300.0).auto_shrink([false, true]).show(ui, |ui| {
            for p in &list {
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(36.0), egui::Sense::hover());
                    widgets::image_or_placeholder(ui, &mut app.images, p.thumbnail.clone().map(ImgKey::Web), r, &p.title, 4);
                    ui.vertical(|ui| {
                        ui.add(egui::Label::new(RichText::new(&p.title).strong()).truncate());
                        let count = p.count.map(|c| plural(c as usize, "song")).unwrap_or_default();
                        let sub = [count, p.privacy.clone()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
                        ui.label(RichText::new(sub).size(11.5).color(theme::text_3()));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let id = if p.id == "LL" { "LM".to_string() } else { p.id.clone() };
                        match imported.get(&id).or(imported.get(&p.id)) {
                            Some(&pl) => {
                                if ui.button("Open").on_hover_text("Already imported").clicked() {
                                    app.go(Route::YtPlaylist(pl));
                                    close = true;
                                }
                            }
                            None => {
                                if ui.add_enabled(!busy, egui::Button::new("Import")).clicked() {
                                    start_import(app, d, p.id.clone(), format!("“{}”", p.title));
                                }
                            }
                        }
                    });
                });
                ui.add_space(2.0);
            }
        });
    }
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Close").clicked() {
                close = true;
            }
        });
    });
    close
}

// ---------------------------------------------------------------------------------------------
// Downloading many songs

pub struct DownloadMany {
    label: String,
    /// The songs not in the library yet.
    todo: Vec<OnlineItem>,
    have: usize,
    folder: String,
    sub: bool,
    sub_name: String,
    format: String,
    embed: bool,
    options: Option<Vec<FolderOption>>,
}

pub fn open_download(app: &mut App, label: String, items: Vec<OnlineItem>) {
    if !app.has_ytdlp {
        app.toasts.error("Downloading needs yt-dlp — see Settings → Tools.");
        return;
    }
    let total = items.len();
    let todo: Vec<OnlineItem> = items.into_iter().filter(|i| app.lib.snap.local_copy(i).is_none()).collect();
    if todo.is_empty() {
        app.toasts.info("You already have all of these songs");
        return;
    }
    if todo.len() == 1 {
        app.actions.push(Action::Download(todo.into_iter().next().unwrap()));
        return;
    }
    let folder = app.settings.download_folder.clone().or_else(|| app.settings.library_folders.first().cloned()).unwrap_or_default();
    app.dialogs.push(Dialog::YtDownload(Box::new(DownloadMany {
        have: total - todo.len(),
        todo,
        folder,
        sub: true,
        sub_name: crate::util::sanitize_file_name(&label),
        label,
        format: app.settings.download_format.clone(),
        embed: app.settings.embed_cover,
        options: None,
    })));
    app.run(api::folder_options, |app, opts| {
        if let Some(d) = find(app, |d| match d {
            Dialog::YtDownload(d) => Some(&mut **d),
            _ => None,
        }) {
            d.options = Some(opts);
        }
    });
}

pub fn download(app: &mut App, ui: &mut Ui, d: &mut DownloadMany, accent: Color32) -> bool {
    ui.set_width(500.0);
    let n = d.todo.len();
    ui.label(RichText::new(format!("Download {}", plural(n, "song"))).size(17.0).strong());
    let mut sub = format!("From “{}”.", d.label);
    if d.have > 0 {
        sub += &format!(" You already have {} — {} skipped.", plural(d.have, "song"), if d.have == 1 { "it's" } else { "they're" });
    }
    ui.label(RichText::new(sub).size(12.0).color(theme::text_3()));
    ui.add_space(6.0);
    ui.label(RichText::new("Save to folder").size(12.0).color(theme::text_2()));
    ui.horizontal(|ui| {
        egui::ComboBox::from_id_salt("dlmany-folder").selected_text(actions::folder_name(&d.folder)).width(360.0).show_ui(ui, |ui| match &d.options {
            None => {
                ui.spinner();
            }
            Some(opts) => {
                for o in opts {
                    ui.selectable_value(&mut d.folder, o.path.clone(), &o.label).on_hover_text(&o.path);
                }
            }
        });
        if ui.button("Browse…").clicked() {
            if let Some(p) = api::pick_folder(Some("Save to folder".into()), Some(d.folder.clone())) {
                d.folder = p;
            }
        }
    });
    ui.horizontal(|ui| {
        ui.checkbox(&mut d.sub, "In a new folder named");
        ui.add_enabled(d.sub, egui::TextEdit::singleline(&mut d.sub_name).desired_width(240.0));
    });
    ui.horizontal(|ui| {
        ui.selectable_value(&mut d.format, "mp3".to_string(), "MP3");
        ui.selectable_value(&mut d.format, "original".to_string(), "Original quality (no re-encode)");
    });
    ui.checkbox(&mut d.embed, "Embed cover art");
    ui.label(
        RichText::new("Songs download one at a time with a short pause between them, so YouTube doesn't get suspicious. Keep listening meanwhile — the progress is under Downloads.")
            .size(11.5)
            .color(theme::text_3()),
    );
    if d.folder.is_empty() {
        ui.colored_label(theme::warn(), "Add a music folder first (Settings → Music folders).");
    }
    let needs_ffmpeg = d.format == "mp3" && !app.has_ffmpeg;
    if needs_ffmpeg {
        ui.colored_label(theme::warn(), "MP3 needs ffmpeg — pick “Original” or install ffmpeg.");
    }
    let sub_ok = !d.sub || !crate::util::sanitize_file_name(&d.sub_name).is_empty();
    let (ok, cancel) = buttons(ui, &format!("Download {}", plural(n, "song")), false, !d.folder.is_empty() && !needs_ffmpeg && sub_ok, accent);
    if ok {
        let folder = if d.sub {
            crate::util::path_str(&std::path::Path::new(&d.folder).join(crate::util::sanitize_file_name(&d.sub_name)))
        } else {
            d.folder.clone()
        };
        let (label, items, format, embed) = (d.label.clone(), d.todo.clone(), d.format.clone(), d.embed);
        app.run(move |core| api::yt_download_many(core, label, items, folder, format, embed), move |app, _| {
            app.toasts.info(format!("Downloading {} in the background…", plural(n, "song")));
        });
        return true;
    }
    cancel
}

// ---------------------------------------------------------------------------------------------
// Export

pub struct Export {
    token: u64,
    playlist: i64,
    name: String,
    privacy: String,
    /// Exporting is possible: with the browser's sign-in or the linked account. None while
    /// checking the account.
    ready: Option<bool>,
    /// Through the linked account's official API, which has a daily quota.
    api: bool,
    /// The YouTube playlist an earlier export made: (id, title).
    existing: Option<(String, String)>,
    /// None while loading.
    rows: Option<Vec<ExportRow>>,
}

struct ExportRow {
    track_id: i64,
    m: MatchRow,
}

fn export_mut(token: u64) -> impl Fn(&mut Dialog) -> Option<&mut Export> {
    move |d| match d {
        Dialog::YtExport(e) if e.token == token => Some(&mut **e),
        _ => None,
    }
}

pub fn open_export(app: &mut App, playlist: i64) {
    let token = next_token();
    let Some(pl) = app.lib.playlist(playlist).cloned() else { return };
    app.dialogs.push(Dialog::YtExport(Box::new(Export {
        token,
        playlist,
        name: pl.name.clone(),
        privacy: "private".into(),
        ready: None,
        api: false,
        existing: None,
        rows: None,
    })));
    app.run(api::yt_account, move |app, st| {
        let ready = st.linked || signed_in(app);
        if let Some(e) = find(app, export_mut(token)) {
            e.ready = Some(ready);
            e.api = st.linked;
        }
        if !ready {
            return;
        }
        app.run(move |core| api::yt_export_state(core, playlist), move |app, state| {
            let lib = app.lib.clone();
            let Some(pl) = lib.playlist(playlist) else { return };
            let rows = pl
                .track_ids
                .iter()
                .filter(|id| !state.decided.contains(id))
                .filter_map(|&id| lib.track(id))
                .map(|t| ExportRow {
                    track_id: t.id,
                    m: MatchRow::new(if t.band.is_empty() { t.title.clone() } else { format!("{} — {}", t.band, t.title) }),
                })
                .collect();
            if let Some(e) = find(app, export_mut(token)) {
                e.existing = state.yt_playlist_id.zip(state.title);
                e.rows = Some(rows);
            }
            export_next(app, token);
        });
    });
}

/// Finds the next song on YouTube Music. One at a time (searches are spaced out anyway);
/// closing the dialog ends the chain.
fn export_next(app: &mut App, token: u64) {
    let Some(e) = find(app, export_mut(token)) else { return };
    let Some(row) = e.rows.iter_mut().flatten().find(|r| matches!(r.m.state, MatchState::Waiting)) else { return };
    row.m.state = MatchState::Searching;
    let id = row.track_id;
    app.spawn_core(move |core| api::yt_export_match(core, id), move |app, r| {
        let Some(e) = find(app, export_mut(token)) else { return };
        if let Some(row) = e.rows.iter_mut().flatten().find(|r| r.track_id == id) {
            row.m.found(r.map(|m| (m.candidates, m.confidence)));
        }
        export_next(app, token);
    });
}

// ---------------------------------------------------------------------------------------------
// Songs found on YouTube Music, for exporting and for importing from Spotify

struct MatchRow {
    name: String,
    state: MatchState,
    include: bool,
    choice: usize,
}

enum MatchState {
    Waiting,
    Searching,
    /// Best first.
    Found(Vec<SearchResult>, Confidence),
    Failed(String),
}

impl MatchRow {
    fn new(name: String) -> MatchRow {
        MatchRow { name, state: MatchState::Waiting, include: false, choice: 0 }
    }

    /// The search came back: songs found for sure are ticked.
    fn found(&mut self, r: Result<(Vec<SearchResult>, Confidence), String>) {
        self.state = match r {
            Ok((candidates, confidence)) => {
                self.include = !candidates.is_empty() && matches!(confidence, Confidence::Known | Confidence::Good);
                MatchState::Found(candidates, confidence)
            }
            Err(e) => MatchState::Failed(e),
        };
    }

    fn done(&self) -> bool {
        matches!(self.state, MatchState::Found(..) | MatchState::Failed(_))
    }
}

fn candidate_text(r: &SearchResult) -> String {
    let mut s = if r.artist.is_empty() { r.title.clone() } else { format!("{} — {}", r.title, r.artist) };
    if let Some(d) = r.duration {
        s += &format!("  ·  {}", fmt_time(d));
    }
    s
}

/// "Finding song 3 of 50…" while searching, then how to go through the list.
fn match_progress(ui: &mut Ui, done: usize, n: usize, then: &str) {
    if done < n {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new(format!("Finding song {} of {n} on YouTube Music…", done + 1)).color(theme::text_2()));
        });
    } else {
        ui.label(RichText::new(then).size(11.5).color(theme::text_3()));
    }
}

/// One song: tick it, and pick from what was found.
fn match_row(ui: &mut Ui, salt: impl std::hash::Hash + std::fmt::Debug, m: &mut MatchRow) {
    ui.horizontal(|ui| {
        let found = matches!(&m.state, MatchState::Found(c, _) if !c.is_empty());
        ui.add_enabled(found, egui::Checkbox::without_text(&mut m.include));
        ui.allocate_ui_with_layout(Vec2::new(230.0, 18.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
            ui.set_min_width(230.0);
            ui.add(egui::Label::new(RichText::new(&m.name).strong()).truncate()).on_hover_text(&m.name);
        });
        match &m.state {
            MatchState::Waiting => {}
            MatchState::Searching => {
                ui.spinner();
            }
            MatchState::Failed(e) => {
                ui.add(egui::Label::new(RichText::new(e.as_str()).size(11.5).color(theme::bad())).truncate());
            }
            MatchState::Found(c, _) if c.is_empty() => {
                ui.label(RichText::new("✕ Not found on YouTube Music").size(11.5).color(theme::text_3()));
            }
            MatchState::Found(c, confidence) => {
                let (badge, color, tip) = match confidence {
                    Confidence::Known => ("✔", theme::good(), "You downloaded this very video"),
                    Confidence::Good => ("✔", theme::good(), "Same artist, title and length"),
                    _ => ("⚠", theme::warn(), "Not quite the same — check it"),
                };
                ui.label(RichText::new(badge).color(color)).on_hover_text(tip);
                let selected = c.get(m.choice).map(candidate_text).unwrap_or_default();
                egui::ComboBox::from_id_salt(salt).selected_text(selected).width(330.0).show_ui(ui, |ui| {
                    for (i, cand) in c.iter().enumerate() {
                        if ui.selectable_label(m.choice == i, candidate_text(cand)).clicked() {
                            m.choice = i;
                            m.include = true;
                        }
                    }
                });
            }
        }
    });
}

pub fn export(app: &mut App, ui: &mut Ui, d: &mut Export, accent: Color32) -> bool {
    ui.set_width(680.0);
    let title = match &d.existing {
        Some((_, t)) => format!("Add new songs to “{t}” on YouTube"),
        None => format!("Export “{}” to YouTube", app.lib.playlist(d.playlist).map(|p| p.name.as_str()).unwrap_or("playlist")),
    };
    ui.label(RichText::new(title).size(17.0).strong());
    let mut close = false;
    match d.ready {
        None => {
            ui.spinner();
            return ui.button("Cancel").clicked();
        }
        Some(false) => {
            ui.label("Exporting uses your YouTube sign-in: choose the browser you're signed in to YouTube with, and Playr creates the playlist on that account.");
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(RichText::new("Set up in Settings").color(Color32::WHITE)).fill(accent)).clicked() {
                    open_settings(app);
                    close = true;
                }
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            });
            return close;
        }
        Some(true) => {}
    }
    let Some(rows) = &mut d.rows else {
        ui.spinner();
        return ui.button("Cancel").clicked();
    };
    if rows.is_empty() {
        ui.label("Every song in this playlist is on YouTube already (or you chose to leave it out).");
        if let Some((yt, _)) = &d.existing {
            if ui.button("📋  Copy link").clicked() {
                actions::copy_link(app, ui, crate::ytplaylists::playlist_url(yt));
            }
        }
        ui.add_space(6.0);
        return ui.button("Close").clicked();
    }
    match &d.existing {
        Some(_) => {
            ui.label(RichText::new(format!("{} not on it yet.", plural(rows.len(), "song"))).color(theme::text_2()));
        }
        None => {
            field(ui, "Name on YouTube", &mut d.name, "", 460.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Who can see it:").size(12.0).color(theme::text_2()));
                ui.selectable_value(&mut d.privacy, "private".to_string(), "Only you");
                ui.selectable_value(&mut d.privacy, "unlisted".to_string(), "Anyone with the link");
                ui.selectable_value(&mut d.privacy, "public".to_string(), "Public");
            });
        }
    }
    ui.add_space(4.0);
    let n = rows.len();
    let done = rows.iter().filter(|r| r.m.done()).count();
    match_progress(ui, done, n, "Tick the songs to add, and check the ones marked ⚠ — the list shows what was found on YouTube Music.");
    egui::ScrollArea::vertical().max_height(380.0).auto_shrink([false, true]).show(ui, |ui| {
        for row in rows.iter_mut() {
            match_row(ui, ("export-pick", row.track_id), &mut row.m);
        }
    });
    let picked = rows.iter().filter(|r| r.m.include).count();
    ui.add_space(4.0);
    let note = if d.api {
        "Adding uses your Google project's daily YouTube quota: about 200 songs a day; if it runs out, the rest go up tomorrow. \
         Songs you leave unticked aren't asked about again. After this the playlist stays in sync: songs added to the folder go up \
         by themselves when they're found for sure, and songs gone from it come off."
    } else {
        "Songs you leave unticked aren't asked about again. After this the playlist stays in sync: songs added to the folder go up \
         by themselves when they're found for sure, and songs gone from it come off."
    };
    ui.label(RichText::new(note).size(11.5).color(theme::text_3()));
    let ready = done == n && picked > 0 && (d.existing.is_some() || !d.name.trim().is_empty());
    let (ok, cancel) = buttons(ui, &format!("Add {} to YouTube", plural(picked, "song")), false, ready, accent);
    if ok {
        let picks: Vec<ExportPick> = rows
            .iter()
            .filter_map(|r| match &r.m.state {
                MatchState::Found(c, _) if !c.is_empty() => Some(ExportPick {
                    track_id: r.track_id,
                    video_id: r.m.include.then(|| c.get(r.m.choice).map(|c| c.video_id.clone())).flatten(),
                }),
                // Not found: asked about again next time.
                _ => None,
            })
            .collect();
        let (playlist, name, privacy) = (d.playlist, d.name.trim().to_string(), d.privacy.clone());
        app.run(move |core| api::yt_export(core, playlist, name, privacy, picks), |app, _| {
            app.toasts.info("Adding the songs on YouTube in the background — the progress is under Downloads");
        });
        return true;
    }
    cancel || close
}

// ---------------------------------------------------------------------------------------------
// From Spotify

pub enum SpotifyTarget {
    /// Read from Spotify, not imported yet.
    New(spotify::Playlist),
    /// Imported already: its songs that wait to be checked.
    Existing(i64),
}

pub struct SpotifyImport {
    token: u64,
    target: SpotifyTarget,
    /// None while loading.
    rows: Option<Vec<SpotifyRow>>,
    /// Importing right now.
    busy: bool,
}

struct SpotifyRow {
    track: spotify::Track,
    m: MatchRow,
}

fn spotify_rows(tracks: &[spotify::Track]) -> Vec<SpotifyRow> {
    tracks.iter().map(|t| SpotifyRow { track: t.clone(), m: MatchRow::new(t.label()) }).collect()
}

fn spotify_mut(token: u64) -> impl Fn(&mut Dialog) -> Option<&mut SpotifyImport> {
    move |d| match d {
        Dialog::SpotifyImport(s) if s.token == token => Some(&mut **s),
        _ => None,
    }
}

/// Finds a Spotify playlist's songs on YouTube Music for you to check: a new one, or the songs
/// of an imported one that wait to be checked.
pub fn open_spotify(app: &mut App, target: SpotifyTarget) {
    let token = next_token();
    let (rows, existing) = match &target {
        SpotifyTarget::New(list) => (Some(spotify_rows(&list.tracks)), None),
        SpotifyTarget::Existing(id) => (None, Some(*id)),
    };
    app.dialogs.push(Dialog::SpotifyImport(Box::new(SpotifyImport { token, target, rows, busy: false })));
    match existing {
        None => spotify_next(app, token),
        Some(id) => app.run(move |core| api::spotify_waiting(core, id), move |app, tracks| {
            if let Some(d) = find(app, spotify_mut(token)) {
                d.rows = Some(spotify_rows(&tracks));
            }
            spotify_next(app, token);
        }),
    }
}

/// Finds the next song on YouTube Music. One at a time (searches are spaced out anyway);
/// closing the dialog ends the chain.
fn spotify_next(app: &mut App, token: u64) {
    let Some(d) = find(app, spotify_mut(token)) else { return };
    let Some(row) = d.rows.iter_mut().flatten().find(|r| matches!(r.m.state, MatchState::Waiting)) else { return };
    row.m.state = MatchState::Searching;
    let track = row.track.clone();
    let uri = track.uri.clone();
    app.spawn(move || api::spotify_match(track), move |app, r| {
        let Some(d) = find(app, spotify_mut(token)) else { return };
        // YouTube is turning Playr away: searching on would only make that worse. The songs
        // left wait to be checked later.
        if let Err(e) = &r {
            if crate::youtube::is_bot_check(e) {
                for row in d.rows.iter_mut().flatten().filter(|r| !r.m.done()) {
                    row.m.state = MatchState::Failed(e.clone());
                }
                return;
            }
        }
        if let Some(row) = d.rows.iter_mut().flatten().find(|row| row.track.uri == uri && matches!(row.m.state, MatchState::Searching)) {
            row.m.found(r);
        }
        spotify_next(app, token);
    });
}

pub fn spotify(app: &mut App, ui: &mut Ui, d: &mut SpotifyImport, accent: Color32) -> bool {
    ui.set_width(680.0);
    let token = d.token;
    let title = match &d.target {
        SpotifyTarget::New(list) => format!("Import “{}” from Spotify", if list.name.is_empty() { "playlist" } else { list.name.as_str() }),
        SpotifyTarget::Existing(id) => {
            format!("Songs from Spotify for “{}”", app.lib.snap.yt_playlist(*id).map(|p| p.name.as_str()).unwrap_or("playlist"))
        }
    };
    ui.label(RichText::new(title).size(17.0).strong());
    let Some(rows) = &mut d.rows else {
        ui.spinner();
        return ui.button("Cancel").clicked();
    };
    if rows.is_empty() {
        ui.label("No songs wait to be checked any more.");
        ui.add_space(6.0);
        return ui.button("Close").clicked();
    }
    let n = rows.len();
    let intro = match &d.target {
        SpotifyTarget::New(_) => format!("{}. Each one is looked for on YouTube Music; nothing plays from Spotify.", plural(n, "song")),
        SpotifyTarget::Existing(_) => format!("{} from Spotify weren't found for sure on YouTube Music.", plural(n, "song")),
    };
    ui.label(RichText::new(intro).color(theme::text_2()));
    if matches!(&d.target, SpotifyTarget::New(list) if list.cut) {
        ui.colored_label(theme::warn(), "Spotify only shows the first 100 songs of a playlist, so any after that can't come along.");
    }
    ui.add_space(4.0);
    let done = rows.iter().filter(|r| r.m.done()).count();
    match_progress(ui, done, n, "Tick the songs to keep, and check the ones marked ⚠ — the list shows what was found on YouTube Music.");
    egui::ScrollArea::vertical().max_height(380.0).auto_shrink([false, true]).show(ui, |ui| {
        for (i, row) in rows.iter_mut().enumerate() {
            match_row(ui, ("spotify-pick", token, i), &mut row.m);
        }
    });
    let picked = rows.iter().filter(|r| r.m.include).count();
    ui.add_space(4.0);
    ui.label(
        RichText::new(
            "After this it follows the playlist on Spotify: new songs there come in by themselves when they're found for sure, \
             and the others wait for you to check them. Songs you leave unticked aren't asked about again.",
        )
        .size(11.5)
        .color(theme::text_3()),
    );
    let existing = match &d.target {
        SpotifyTarget::Existing(id) => Some(*id),
        SpotifyTarget::New(_) => None,
    };
    let label = match existing {
        None => format!("Import {}", plural(picked, "song")),
        Some(_) if picked == 0 => "Leave them out".to_string(),
        Some(_) => format!("Add {}", plural(picked, "song")),
    };
    let ready = done == n && !d.busy && (picked > 0 || existing.is_some());
    let (ok, cancel) = buttons(ui, &label, false, ready, accent);
    if ok {
        let picks: Vec<SpotifyPick> = rows
            .iter()
            .filter_map(|r| match &r.m.state {
                MatchState::Found(c, _) => Some(SpotifyPick {
                    uri: r.track.uri.clone(),
                    item: if r.m.include { c.get(r.m.choice).cloned().map(crate::ytplaylists::online_item) } else { None },
                }),
                // The search failed: it waits to be checked.
                _ => None,
            })
            .collect();
        match &d.target {
            SpotifyTarget::New(list) => {
                d.busy = true;
                let list = list.clone();
                app.spawn_core(move |core| api::spotify_import(core, list, picks), move |app, r| match r {
                    Ok(imp) => {
                        app.dialogs.stack.retain(|d| !matches!(d, Dialog::SpotifyImport(s) if s.token == token));
                        app.toasts.success(format!("Imported “{}” from Spotify — {}", imp.name, plural(imp.songs, "song")));
                        app.go(Route::YtPlaylist(imp.id));
                    }
                    Err(e) => {
                        if let Some(d) = find(app, spotify_mut(token)) {
                            d.busy = false;
                        }
                        app.toasts.error(e);
                    }
                });
            }
            SpotifyTarget::Existing(id) => {
                let id = *id;
                app.run(move |core| api::spotify_decide(core, id, picks), move |app, _| {
                    if picked > 0 {
                        app.toasts.success(format!("Added {} to the playlist", plural(picked, "song")));
                    }
                });
                return true;
            }
        }
    }
    cancel && !d.busy
}

// ---------------------------------------------------------------------------------------------
// Songs dropped on one of your playlists

/// Adds dropped songs to one of your YouTube playlists in the background. Online songs and
/// files known to be a YouTube Music song go up right away; your other songs are looked for
/// there first, and the ones not found for sure open a dialog to check them.
pub fn add_songs(app: &mut App, id: i64, items: Vec<Item>) {
    let name = app.lib.snap.yt_playlist(id).map(|p| p.name.clone()).unwrap_or_default();
    // Finding many songs takes a while (the searches are spaced out); a few, the spinner on the
    // playlist's row says enough.
    let own = items.iter().filter(|i| matches!(i, Item::Local { .. })).count();
    if own >= 5 && signed_in(app) {
        app.toasts.info(format!("Finding {own} of your songs on YouTube Music to add them to “{name}”…"));
    }
    *app.yt_adding.entry(id).or_default() += 1;
    app.spawn_core(move |core| api::yt_add_songs(core, id, items), move |app, r| {
        if let Some(n) = app.yt_adding.get_mut(&id) {
            *n -= 1;
            if *n == 0 {
                app.yt_adding.remove(&id);
            }
        }
        let r = match r {
            Ok(r) => r,
            Err(e) => return app.toasts.error(e),
        };
        match (r.added, r.already) {
            (0, 0) => {}
            (0, _) => {
                if r.unsure.is_empty() && r.error.is_none() {
                    app.toasts.info(format!("Already on “{name}”"));
                }
            }
            (n, 0) => app.toasts.success(format!("Added {} to “{name}” on YouTube", plural(n, "song"))),
            (n, had) => app.toasts.success(format!("Added {} to “{name}” on YouTube ({had} were on it already)", plural(n, "song"))),
        }
        if let Some(e) = r.error {
            app.toasts.error(format!("YouTube didn't take every song: {e}"));
        }
        if r.unsure.is_empty() {
            return;
        }
        let lib = app.lib.clone();
        let rows = r
            .unsure
            .into_iter()
            .map(|(track_id, found)| {
                let name = lib.track(track_id).map(|t| if t.band.is_empty() { t.title.clone() } else { format!("{} — {}", t.band, t.title) }).unwrap_or_default();
                let mut m = MatchRow::new(name);
                m.found(found);
                AddRow { track_id, m }
            })
            .collect();
        app.dialogs.push(Dialog::YtAddSongs(Box::new(AddSongs { token: next_token(), playlist: id, rows })));
    });
}

pub struct AddSongs {
    token: u64,
    playlist: i64,
    rows: Vec<AddRow>,
}

struct AddRow {
    track_id: i64,
    m: MatchRow,
}

pub fn add_songs_dialog(app: &mut App, ui: &mut Ui, d: &mut AddSongs, accent: Color32) -> bool {
    ui.set_width(680.0);
    let name = app.lib.snap.yt_playlist(d.playlist).map(|p| p.name.clone()).unwrap_or_else(|| "the playlist".into());
    ui.label(RichText::new(format!("Which songs go on “{name}”?")).size(17.0).strong());
    let n = d.rows.len();
    let what = if n == 1 { "One of your songs wasn't".to_string() } else { format!("{n} of your songs weren't") };
    ui.label(RichText::new(format!("{what} found for sure on YouTube Music. Tick the ones to add, and check what was found for them.")).color(theme::text_2()));
    ui.add_space(4.0);
    egui::ScrollArea::vertical().max_height(380.0).auto_shrink([false, true]).show(ui, |ui| {
        for row in d.rows.iter_mut() {
            match_row(ui, ("add-pick", d.token, row.track_id), &mut row.m);
        }
    });
    let picked: Vec<Item> = d
        .rows
        .iter()
        .filter(|r| r.m.include)
        .filter_map(|r| match &r.m.state {
            MatchState::Found(c, _) => c.get(r.m.choice).cloned().map(|c| Item::Online(crate::ytplaylists::online_item(c))),
            _ => None,
        })
        .collect();
    ui.add_space(4.0);
    let (ok, cancel) = buttons(ui, &format!("Add {}", plural(picked.len(), "song")), false, !picked.is_empty(), accent);
    if ok {
        add_songs(app, d.playlist, picked);
        return true;
    }
    cancel
}
