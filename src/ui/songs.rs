//! Song list pages: All songs, a band, a folder playlist.

use super::actions::{self, plural, Action};
use super::images::ImgKey;
use super::theme;
use super::tracklist::{self, TrackList};
use super::widgets::{self, fmt_long};
use super::{App, Route};
use crate::library::TrackOut;
use crate::model::norm;
use crate::player::{Context, Ctx};
use egui::{RichText, Ui, Vec2};
use std::cmp::Ordering;

pub const SORTS: [(&str, &str); 10] = [
    ("band", "Band A–Z"),
    ("title", "Title A–Z"),
    ("album", "Album A–Z"),
    ("rating", "Highest rated"),
    ("listens", "Most played"),
    ("skips", "Most skipped"),
    ("added", "Recently added"),
    ("played", "Recently played"),
    ("length", "Length"),
    ("file", "File name"),
];

#[derive(Default)]
pub struct SongsView {
    route: Option<Route>,
    pub filter: String,
    applied: Option<(usize, String, String, bool)>,
    pub list: TrackList,
    pub focus_filter: bool,
    /// Select and scroll to this song once the list is built ("show the playing song").
    pub pending_reveal: Option<i64>,
}

fn natural(a: &str, b: &str) -> Ordering {
    a.to_lowercase().cmp(&b.to_lowercase())
}

fn album(t: &TrackOut) -> Option<&str> {
    t.album.as_deref().map(str::trim).filter(|s| !s.is_empty())
}

fn cmp(key: &str, a: &TrackOut, b: &TrackOut) -> Ordering {
    let by_band = || (a.band_key.is_empty()).cmp(&b.band_key.is_empty()).then_with(|| natural(&a.band, &b.band));
    let by_title = || natural(&a.title, &b.title);
    match key {
        "title" => by_title().then_with(by_band),
        "album" => natural(album(a).unwrap_or(""), album(b).unwrap_or("")).then_with(by_band).then_with(by_title),
        "rating" => b.stats.rating.total_cmp(&a.stats.rating).then(b.stats.listens.cmp(&a.stats.listens)),
        "listens" => b.stats.listens.cmp(&a.stats.listens).then(b.stats.listen_time.total_cmp(&a.stats.listen_time)),
        "skips" => b.stats.skips.cmp(&a.stats.skips).then(a.stats.rating.total_cmp(&b.stats.rating)),
        "added" => b.added_at.cmp(&a.added_at).then_with(by_band).then_with(by_title),
        "played" => b.stats.last_played.unwrap_or(0).cmp(&a.stats.last_played.unwrap_or(0)),
        "length" => a.duration.total_cmp(&b.duration),
        "file" => natural(&a.file_name, &b.file_name),
        _ => by_band().then_with(by_title),
    }
}

fn kind(route: &Route) -> &'static str {
    match route {
        Route::Band(_) => "band",
        Route::Playlist(_) => "playlist",
        _ => "all",
    }
}

impl SongsView {
    pub fn open(&mut self, route: &Route) {
        if self.route.as_ref() != Some(route) {
            self.route = Some(route.clone());
            self.filter.clear();
            self.list = TrackList::default();
            self.applied = None;
            let reveal = self.pending_reveal.take();
            self.pending_reveal = reveal;
        }
    }

    pub fn library_changed(&mut self) {
        self.applied = None;
    }
}

fn context_for(app: &App, route: &Route) -> Context {
    match route {
        Route::Band(key) => Context::new(Ctx::Band { key: key.clone() }, app.lib.band(key).map(|b| b.name.clone()).unwrap_or("Band".into())),
        Route::Playlist(id) => Context::new(Ctx::Playlist { id: *id }, app.lib.playlist(*id).map(|p| p.name.clone()).unwrap_or("Playlist".into())),
        _ => Context::new(Ctx::All, "All songs"),
    }
}

fn source(app: &App, route: &Route) -> Vec<usize> {
    let lib = &app.lib;
    match route {
        Route::Band(key) => lib.band(key).map(|b| b.tracks.clone()).unwrap_or_default(),
        Route::Playlist(id) => lib.playlist(*id).map(|p| p.track_ids.iter().filter_map(|id| lib.index_of(*id)).collect()).unwrap_or_default(),
        _ => (0..lib.tracks().len()).collect(),
    }
}

pub fn sort_of(app: &App, route: &Route) -> (String, bool) {
    app.prefs.sorts.get(kind(route)).cloned().unwrap_or_else(|| (if matches!(route, Route::Band(_)) { "title" } else { "band" }.to_string(), false))
}

fn refresh(app: &mut App, route: &Route) {
    let sort = sort_of(app, route);
    let lib_id = std::sync::Arc::as_ptr(&app.lib) as usize;
    let key = (lib_id, app.songs.filter.clone(), sort.0.clone(), sort.1);
    if app.songs.applied.as_ref() == Some(&key) {
        return;
    }
    let mut rows = source(app, route);
    let q = norm(app.songs.filter.trim());
    if !q.is_empty() {
        rows.retain(|&i| app.lib.search.get(i).is_some_and(|s| s.contains(&q)));
    }
    let tracks = app.lib.tracks();
    // Songs without an album stay at the bottom whichever way albums are sorted.
    let blank = |t: &TrackOut| sort.0 == "album" && album(t).is_none();
    rows.sort_by(|&a, &b| {
        let (a, b) = (&tracks[a], &tracks[b]);
        let o = cmp(&sort.0, a, b);
        blank(a).cmp(&blank(b)).then(if sort.1 { o.reverse() } else { o })
    });
    // Keep the selection on songs that are still listed.
    let present: std::collections::HashSet<i64> = rows.iter().map(|&i| tracks[i].id).collect();
    app.songs.list.selected.retain(|id| present.contains(id));
    if app.songs.list.cursor.is_some_and(|c| c >= rows.len()) {
        app.songs.list.cursor = None;
    }
    app.songs.list.rows = rows;
    app.songs.applied = Some(key);
}

fn reveal(app: &mut App) {
    let Some(id) = app.songs.pending_reveal.take() else { return };
    let tracks = app.lib.tracks();
    let row = app.songs.list.rows.iter().position(|&i| tracks[i].id == id);
    if row.is_none() && !app.songs.filter.is_empty() {
        // Hidden by the filter: clear it and try again next frame.
        app.songs.filter.clear();
        app.songs.pending_reveal = Some(id);
        return;
    }
    if let Some(r) = row {
        let mut list = std::mem::take(&mut app.songs.list);
        list.select(app, r, false, false);
        list.scroll_to = Some(r);
        app.songs.list = list;
    }
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let route = app.route.clone();
    app.songs.open(&route);
    refresh(app, &route);
    reveal(app);
    let ctx = context_for(app, &route);
    egui::Frame::NONE.inner_margin(egui::Margin { left: 18, right: 14, top: 10, bottom: 0 }).show(ui, |ui| {
        header(app, ui, &route);
        ui.add_space(8.0);
        toolbar(app, ui, &route);
        ui.add_space(4.0);
        if app.songs.list.rows.is_empty() {
            empty_state(app, ui, &route);
            return;
        }
        let sort = sort_of(app, &route);
        let mut list = std::mem::take(&mut app.songs.list);
        let clicked = tracklist::show(app, ui, &mut list, &ctx, !matches!(route, Route::Band(_)), &sort);
        app.songs.list = list;
        if let Some(key) = clicked {
            let new = if sort.0 == key { (key, !sort.1) } else { (key, false) };
            app.prefs.sorts.insert(kind(&route).into(), new);
            app.save_prefs();
        }
    });
}

fn stats_line(app: &App, rows: &[usize]) -> String {
    let tracks = app.lib.tracks();
    let duration: f64 = rows.iter().map(|&i| tracks[i].duration).sum();
    let listens: u32 = rows.iter().map(|&i| tracks[i].stats.listens).sum();
    let mut s = format!("{}  ·  {}", plural(rows.len(), "song"), fmt_long(duration));
    if listens > 0 {
        s += &format!("  ·  {}", plural(listens as usize, "play"));
    }
    s
}

fn header(app: &mut App, ui: &mut Ui, route: &Route) {
    let accent = theme::accent(&app.settings.accent);
    let radius = theme::radius();
    let all = source(app, route);
    let art = 84.0;
    // While a song from this list is playing, its cover stands in for the list's picture (only
    // on screen — the playlist's own picture isn't changed, and comes back afterwards).
    let playing_cover = app
        .player
        .current_track_id()
        .and_then(|id| app.lib.track(id))
        .filter(|t| t.has_cover && all.iter().any(|&i| app.lib.tracks()[i].id == t.id))
        .map(|t| t.id);
    let own_art = playing_cover.is_none();
    ui.horizontal(|ui| {
        let (rect, art_resp) = ui.allocate_exact_size(Vec2::splat(art), egui::Sense::click());
        let (kicker, title) = match route {
            Route::Band(key) => {
                let band = app.lib.band(key);
                let covers = band.map(|b| b.covers.clone()).unwrap_or_default();
                if own_art {
                    widgets::mosaic(ui, &mut app.images, &covers, rect, key, radius);
                }
                match band {
                    Some(b) if b.unknown => ("NO BAND IN THE FILE NAME".to_string(), b.name.clone()),
                    Some(b) => ("BAND".to_string(), b.name.clone()),
                    None => ("BAND".to_string(), "Band not found".to_string()),
                }
            }
            Route::Playlist(id) => match app.lib.playlist(*id).cloned() {
                Some(p) => {
                    let key = p.image.map(|stamp| ImgKey::Playlist(p.id, stamp));
                    if !own_art {
                        // The song's cover is drawn below instead.
                    } else if key.is_some() {
                        widgets::image_or_placeholder(ui, &mut app.images, key, rect, &p.name, radius);
                    } else {
                        let covers = app.lib.playlist_covers(&p);
                        widgets::mosaic(ui, &mut app.images, &covers, rect, &p.name, radius);
                    }
                    let kicker = if p.folders.len() > 1 { format!("PLAYLIST · {} FOLDERS", p.folders.len()) } else { "FOLDER PLAYLIST".into() };
                    (kicker, p.name.clone())
                }
                None => ("PLAYLIST".into(), "Playlist not found".into()),
            },
            _ => {
                if own_art {
                    widgets::placeholder(ui, rect, "all songs", radius);
                }
                ("LIBRARY".into(), "All songs".into())
            }
        };
        let art_resp = match playing_cover {
            Some(id) => {
                widgets::image_or_placeholder(ui, &mut app.images, Some(ImgKey::Cover(id)), rect, &title, radius);
                art_resp.on_hover_text("Showing the cover of the song that's playing")
            }
            None => art_resp,
        };
        if let Route::Playlist(id) = route {
            let id = *id;
            art_resp.on_hover_text("Right-click to change the playlist picture").context_menu(|ui| {
                if ui.button("🖼  Choose picture…").clicked() {
                    app.actions.push(Action::ChoosePlaylistImage(id));
                    ui.close();
                }
                if ui.button("🔍  Find a picture online…").clicked() {
                    app.actions.push(Action::FindPlaylistImage(id));
                    ui.close();
                }
                if ui.button("↺  Use song covers again").clicked() {
                    app.actions.push(Action::ClearPlaylistImage(id));
                    ui.close();
                }
            });
        }
        ui.add_space(6.0);
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(kicker).size(10.5).color(theme::text_3()).strong());
                if matches!(route, Route::Playlist(_)) {
                    widgets::pill(ui, "LOCAL", theme::good()).on_hover_text("Songs from folders on this PC — updates by itself when files are added or deleted");
                }
            });
            ui.label(RichText::new(title).size(24.0).strong());
            ui.horizontal(|ui| {
                ui.label(RichText::new(stats_line(app, &all)).color(theme::text_2()));
                if let Route::Band(key) = route {
                    if let Some(b) = app.lib.band(key) {
                        let avg = b.rating;
                        ui.label(RichText::new("·").color(theme::text_3()));
                        widgets::stars(ui, avg, 12.0, false);
                        ui.label(RichText::new(format!("avg {avg:.1}")).color(theme::text_3()).size(12.0));
                    }
                }
            });
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                let enabled = !all.is_empty();
                if ui.add_enabled(enabled, egui::Button::new(RichText::new("🔀  Shuffle").color(egui::Color32::WHITE).strong()).fill(accent.main)).clicked() {
                    let ids: Vec<i64> = all.iter().map(|&i| app.lib.tracks()[i].id).collect();
                    let ctx = context_for(app, route);
                    app.actions.push(Action::ShuffleIds { ids, ctx: Some(ctx) });
                }
                if ui.add_enabled(enabled, egui::Button::new("▶  Play")).clicked() {
                    let ids = app.songs.list.ids(app);
                    let ctx = context_for(app, route);
                    app.actions.push(Action::PlayIds { ids, ctx: Some(ctx) });
                }
                match route {
                    Route::Band(key) if app.lib.band(key).is_some_and(|b| !b.unknown) => {
                        let key = key.clone();
                        ui.menu_button("⋯", |ui| actions::band_menu(app, ui, &key));
                    }
                    Route::Playlist(id) if app.lib.playlist(*id).is_some() => {
                        let id = *id;
                        ui.menu_button("⋯", |ui| actions::playlist_menu(app, ui, id));
                    }
                    _ => {}
                }
            });
        });
    });
    // Extras under the header.
    match route {
        Route::Band(key) => {
            if app.lib.band(key).is_some_and(|b| b.unknown) {
                ui.add_space(4.0);
                ui.label(
                    RichText::new("These file names don't start with a band in capitals. Rename them like “BAND NAME song name” or set their Artist tag, and they move to their band.")
                        .color(theme::text_3())
                        .size(12.0),
                );
            } else if let Some((from, into)) =
                app.lib.merge_suggestions(&app.prefs.dismissed_merges).into_iter().find(|(f, i)| f == key || i == key)
            {
                merge_notice(app, ui, &from, &into);
            }
        }
        Route::Playlist(id) => {
            if let Some(p) = app.lib.playlist(*id).cloned() {
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    for f in &p.folders {
                        let name = actions::folder_name(&f.path);
                        let color = if f.exists { theme::text_2() } else { theme::bad() };
                        let tip = format!(
                            "{}\n{} songs{}{}",
                            f.path,
                            f.songs,
                            if f.recursive { " (with sub-folders)" } else { "" },
                            if f.exists { "" } else { "\nThis folder can’t be found" }
                        );
                        let resp = ui.add(egui::Button::new(RichText::new(format!("📁 {name}")).color(color).size(12.0)).small()).on_hover_text(tip);
                        if resp.clicked() {
                            app.actions.push(Action::OpenFolder(f.path.clone()));
                        }
                        if p.folders.len() > 1 {
                            let path = f.path.clone();
                            resp.context_menu(|ui| {
                                if ui.button("✕  Remove this folder from the playlist").clicked() {
                                    app.actions.push(Action::RemovePlaylistFolder { id: p.id, path: path.clone() });
                                    ui.close();
                                }
                            });
                        }
                    }
                    if ui.add(egui::Button::new(RichText::new("+ Add folder").size(12.0)).small()).clicked() {
                        app.actions.push(Action::AddPlaylistFolders(p.id));
                    }
                });
                if !p.exists {
                    ui.colored_label(theme::warn(), "⚠ A folder of this playlist can't be found. Was it moved or renamed?");
                }
            }
        }
        _ => {}
    }
}

pub fn merge_notice(app: &mut App, ui: &mut Ui, from: &str, into: &str) {
    let (Some(f), Some(i)) = (app.lib.band(from), app.lib.band(into)) else { return };
    let text = format!("“{}” ({}) looks like a typo of “{}”.", f.name, plural(f.tracks.len(), "song"), i.name);
    ui.add_space(6.0);
    widgets::card(ui, theme::surface_2(), 6, 8, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("⇉").color(theme::accent(&app.settings.accent).text));
            ui.label(text);
            if ui.small_button("Merge").clicked() {
                app.actions.push(Action::MergeInto { from: from.to_string(), into: into.to_string() });
            }
            if ui.small_button("Not the same").clicked() {
                app.actions.push(Action::DismissMerge(format!("{from}>{into}")));
            }
        });
    });
}

fn toolbar(app: &mut App, ui: &mut Ui, route: &Route) {
    ui.horizontal(|ui| {
        let resp = ui.add(
            egui::TextEdit::singleline(&mut app.songs.filter)
                .hint_text("🔍 Filter songs…  (Ctrl+F)")
                .desired_width(260.0),
        );
        if app.songs.focus_filter {
            app.songs.focus_filter = false;
            widgets::focus_select_all(ui, &resp, &app.songs.filter);
        }
        if widgets::escaped(ui, &resp) {
            app.songs.filter.clear();
        }
        if resp.has_focus() && ui.input(|i| i.key_pressed(egui::Key::ArrowDown)) {
            resp.surrender_focus();
            if !app.songs.list.rows.is_empty() {
                let mut list = std::mem::take(&mut app.songs.list);
                list.select(app, 0, false, false);
                app.songs.list = list;
            }
        }
        let sort = sort_of(app, route);
        let label = SORTS.iter().find(|(k, _)| *k == sort.0).map(|(_, l)| *l).unwrap_or("Band A–Z");
        egui::ComboBox::from_id_salt("sort")
            .selected_text(format!("{label}{}", if sort.1 { " ↓" } else { "" }))
            .show_ui(ui, |ui| {
                for (k, l) in SORTS {
                    if ui.selectable_label(sort.0 == k, l).clicked() {
                        let new = if sort.0 == k { (k.to_string(), !sort.1) } else { (k.to_string(), false) };
                        app.prefs.sorts.insert(kind(route).into(), new);
                        app.save_prefs();
                    }
                }
            });
        let all = source(app, route).len();
        let shown = app.songs.list.rows.len();
        let sel = app.songs.list.selected.len();
        let mut count = if !app.songs.filter.trim().is_empty() { format!("{} of {}", actions::fmt_num(shown), plural(all, "song")) } else { plural(all, "song") };
        if sel > 1 {
            count += &format!("  ·  {sel} selected");
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(count).color(theme::text_3()).size(12.0));
        });
    });
}

fn empty_state(app: &mut App, ui: &mut Ui, route: &Route) {
    ui.add_space(60.0);
    ui.vertical_centered(|ui| {
        let total = source(app, route).len();
        if total > 0 {
            ui.label(RichText::new(format!("No songs match “{}”", app.songs.filter.trim())).size(16.0));
            ui.label(RichText::new("Try another word — title, band, album and file name are searched.").color(theme::text_3()));
        } else if let Route::Playlist(id) = route {
            ui.label(RichText::new("This folder has no songs yet").size(16.0));
            ui.label(RichText::new("Put music files into the folder and they show up here automatically.").color(theme::text_3()));
            if let Some(p) = app.lib.playlist(*id) {
                if ui.button("📂 Open folder").clicked() {
                    app.actions.push(Action::OpenFolder(p.path.clone()));
                }
            }
        } else if app.scanning {
            widgets::spinner(ui, 22.0);
            ui.label(RichText::new("Scanning your music…").size(16.0));
        } else {
            ui.label(RichText::new("No songs here").size(16.0));
            if ui.button("⚙ Open settings").clicked() {
                app.actions.push(Action::Go(Route::Settings));
            }
        }
    });
}
