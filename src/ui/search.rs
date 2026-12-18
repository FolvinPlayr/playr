//! Top bar (back, YouTube Music search, downloads) and the search results popup.

use super::actions::{copy_link, plural, Action};
use super::images::ImgKey;
use super::theme;
use super::widgets::{self, icon_button};
use super::{App, Route};
use crate::api;
use crate::player::{Item, OnlineItem};
use crate::youtube::{PlaylistResult, SearchResult};
use crate::ytplaylists;
use egui::{FontId, Pos2, Rect, RichText, Sense, Vec2};
use std::collections::HashSet;
use std::time::{Duration, Instant};

#[derive(Default, Clone, Copy, PartialEq)]
enum Tab {
    #[default]
    Songs,
    Videos,
    Playlists,
}

#[derive(Default)]
pub struct Search {
    pub query: String,
    sent: String,
    typed_at: Option<Instant>,
    results: Vec<SearchResult>,
    playlists: Vec<PlaylistResult>,
    loading: bool,
    error: Option<String>,
    pub open: bool,
    pub focus: bool,
    seq: u64,
    tab: Tab,
    selected: usize,
    field: Option<Rect>,
    prepared: HashSet<String>,
    hover: Option<(String, Instant)>,
    /// Playlists being imported (their YouTube IDs).
    importing: HashSet<String>,
}

impl Search {
    fn count(&self) -> usize {
        if self.tab == Tab::Playlists {
            self.playlists.len()
        } else {
            self.results.len()
        }
    }
}

fn online(r: &SearchResult) -> OnlineItem {
    OnlineItem {
        video_id: r.video_id.clone(),
        title: r.title.clone(),
        artist: r.artist.clone(),
        album: r.album.clone(),
        duration: r.duration,
        thumbnail: r.thumbnail.clone(),
        thumbnail_large: r.thumbnail_large.clone().or(r.thumbnail.clone()),
    }
}

fn run_search(app: &mut App) {
    let q = app.search.query.trim().to_string();
    if q.is_empty() {
        app.search.results.clear();
        return;
    }
    app.search.sent = q.clone();
    app.search.seq += 1;
    let seq = app.search.seq;
    app.search.loading = true;
    app.search.error = None;
    if app.search.tab == Tab::Playlists {
        app.spawn(move || api::yt_search_playlists(q), move |app, r| {
            if seq != app.search.seq {
                return;
            }
            app.search.loading = false;
            app.search.selected = 0;
            app.search.results.clear();
            match r {
                Ok(list) => app.search.playlists = list,
                Err(e) => {
                    app.search.playlists.clear();
                    app.search.error = Some(e);
                }
            }
        });
        return;
    }
    let kind = if app.search.tab == Tab::Videos { "video" } else { "song" };
    app.spawn_core(move |core| api::yt_search(core, q, Some(kind.to_string())), move |app, r| {
        if seq != app.search.seq {
            return;
        }
        app.search.loading = false;
        app.search.selected = 0;
        app.search.playlists.clear();
        match r {
            Ok(list) => app.search.results = list,
            Err(e) => {
                app.search.results.clear();
                app.search.error = Some(e);
            }
        }
    });
}

/// Shows the Playlists tab and puts the cursor in the search field.
pub fn find_playlists(app: &mut App) {
    let switched = app.search.tab != Tab::Playlists;
    app.search.tab = Tab::Playlists;
    app.search.focus = true;
    app.search.open = !app.search.query.trim().is_empty();
    if switched && app.search.open {
        run_search(app);
    }
}

fn imported(app: &App, list_id: &str) -> Option<i64> {
    app.lib.snap.yt_playlists.iter().find(|p| p.source_id == list_id).map(|p| p.id)
}

/// The playlist's own page in Playr: opens it when it's imported already, imports it otherwise.
fn pick_playlist(app: &mut App, p: &PlaylistResult) {
    if let Some(id) = imported(app, &p.list_id) {
        app.search.open = false;
        app.go(Route::YtPlaylist(id));
        return;
    }
    if !app.search.importing.insert(p.list_id.clone()) {
        return;
    }
    let (list_id, title) = (p.list_id.clone(), p.title.clone());
    let link = list_id.clone();
    app.spawn_core(move |core| api::yt_import(core, link), move |app, r| {
        app.search.importing.remove(&list_id);
        match r {
            Ok(imp) => {
                app.toasts.success(if imp.refreshed {
                    format!("“{}” was already here — {} from YouTube", imp.name, plural(imp.songs, "new song"))
                } else {
                    format!("Imported “{}” — {}", imp.name, plural(imp.songs, "song"))
                });
                // Still looking at the results and not waiting on another one: go there.
                if app.search.open && app.search.importing.is_empty() {
                    app.search.open = false;
                    app.go(Route::YtPlaylist(imp.id));
                }
            }
            Err(e) => app.toasts.error(format!("Couldn't import “{title}”: {e}")),
        }
    });
}

pub fn top_bar(app: &mut App, ui: &mut egui::Ui) {
    // YouTube playlists were switched off in Settings while their tab was showing.
    if app.search.tab == Tab::Playlists && !app.settings.youtube_playlists {
        app.search.tab = Tab::Songs;
        run_search(app);
    }
    egui::Frame::NONE.inner_margin(egui::Margin { left: 12, right: 12, top: 8, bottom: 2 }).show(ui, |ui| {
        ui.horizontal(|ui| {
            let back = ui.add_enabled_ui(app.can_go_back(), |ui| icon_button(ui, "←", "Back (Alt+←)", 16.0, None)).inner;
            if back.clicked() {
                app.actions.push(Action::Back);
            }
            let resp = ui.add(
                egui::TextEdit::singleline(&mut app.search.query)
                    .hint_text("🔍  Search YouTube Music  (Ctrl+K)")
                    .desired_width((ui.available_width() - 60.0).clamp(200.0, 520.0)),
            );
            app.search.field = Some(resp.rect);
            if app.search.focus {
                app.search.focus = false;
                widgets::focus_select_all(ui, &resp, &app.search.query);
            }
            if widgets::escaped(ui, &resp) {
                app.search.open = false;
            }
            if resp.changed() {
                app.search.typed_at = Some(Instant::now());
                app.search.open = !app.search.query.trim().is_empty();
            }
            if resp.gained_focus() && !app.search.query.trim().is_empty() {
                app.search.open = true;
            }
            if resp.has_focus() {
                let (esc, up, down) = ui.input(|i| (i.key_pressed(egui::Key::Escape), i.key_pressed(egui::Key::ArrowUp), i.key_pressed(egui::Key::ArrowDown)));
                if down && app.search.count() > 0 {
                    app.search.selected = (app.search.selected + 1).min(app.search.count() - 1);
                }
                if up {
                    app.search.selected = app.search.selected.saturating_sub(1);
                }
                let _ = esc;
            }
            // Enter is handled after the field loses focus (egui moves focus on Enter).
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                let shift = ui.input(|i| i.modifiers.shift);
                if app.search.query.trim() != app.search.sent || app.search.count() == 0 {
                    run_search(app);
                    app.search.open = true;
                    resp.request_focus();
                } else if app.search.tab == Tab::Playlists {
                    if let Some(p) = app.search.playlists.get(app.search.selected).cloned() {
                        pick_playlist(app, &p);
                        resp.request_focus();
                    }
                } else if let Some(r) = app.search.results.get(app.search.selected).cloned() {
                    let item = online(&r);
                    if shift {
                        app.actions.push(Action::Enqueue(vec![Item::Online(item)]));
                        app.toasts.info(format!("Added “{}” to the queue", r.title));
                        resp.request_focus();
                    } else {
                        app.actions.push(Action::PlayNow(Item::Online(item)));
                        app.search.open = false;
                    }
                }
            }
            if let Some(t) = app.search.typed_at {
                let wait = Duration::from_millis(450);
                if t.elapsed() >= wait {
                    app.search.typed_at = None;
                    if app.search.query.trim() != app.search.sent {
                        run_search(app);
                    }
                } else {
                    ui.ctx().request_repaint_after(wait - t.elapsed());
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let running = app.jobs.iter().filter(|j| j.status == "running").count();
                if !app.jobs.is_empty() {
                    let label = if running > 0 { format!("⬇ {running}") } else { "⬇".into() };
                    let accent = theme::accent(&app.settings.accent);
                    let color = if running > 0 { Some(accent.text) } else { None };
                    if icon_button(ui, &label, "Downloads & tasks", 14.0, color).clicked() {
                        app.jobs_open = !app.jobs_open;
                    }
                }
            });
        });
    });
}

pub fn results_popup(app: &mut App, ctx: &egui::Context) {
    if !app.search.open || app.search.query.trim().is_empty() {
        return;
    }
    let Some(field) = app.search.field else { return };
    let width = field.width().max(460.0);
    let lib = app.lib.clone();
    let area = egui::Area::new(egui::Id::unique("yt-results"))
        .order(egui::Order::Foreground)
        .fixed_pos(field.left_bottom() + Vec2::new(0.0, 4.0))
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).inner_margin(6).show(ui, |ui| {
                ui.set_width(width);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("YOUTUBE MUSIC").size(10.5).color(theme::text_3()).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let before = app.search.tab;
                        if app.settings.youtube_playlists {
                            ui.selectable_value(&mut app.search.tab, Tab::Playlists, "Playlists")
                                .on_hover_text("Playlists people made on YouTube — click one to import it");
                        }
                        ui.selectable_value(&mut app.search.tab, Tab::Videos, "Videos");
                        ui.selectable_value(&mut app.search.tab, Tab::Songs, "Songs");
                        if before != app.search.tab {
                            run_search(app);
                        }
                    });
                });
                if !app.has_ytdlp {
                    ui.label(RichText::new("YouTube Music needs yt-dlp. Install it (or set its location in Settings).").color(theme::warn()));
                    return;
                }
                if app.search.loading {
                    ui.horizontal(|ui| {
                        widgets::spinner(ui, 14.0);
                        ui.label(RichText::new("Searching…").color(theme::text_3()));
                    });
                }
                if let Some(e) = &app.search.error {
                    ui.colored_label(theme::bad(), e);
                }
                if !app.search.loading && app.search.count() == 0 && app.search.error.is_none() && !app.search.sent.is_empty() {
                    ui.label(RichText::new("Nothing found.").color(theme::text_3()));
                }
                if app.search.tab == Tab::Playlists {
                    playlist_rows(app, ui, width);
                    return;
                }
                let results = app.search.results.clone();
                let list_h = (results.len() as f32 * 48.0).min(460.0);
                egui::ScrollArea::vertical().min_scrolled_height(list_h).max_height(list_h).show(ui, |ui| {
                    for (i, r) in results.iter().enumerate() {
                        let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 48.0), Sense::click());
                        if i == app.search.selected || resp.hovered() {
                            ui.painter().rect_filled(rect, 5, if i == app.search.selected { theme::surface_3() } else { theme::hover() });
                        }
                        let art = Rect::from_min_size(rect.min + Vec2::new(4.0, 4.0), Vec2::splat(40.0));
                        widgets::image_or_placeholder(ui, &mut app.images, r.thumbnail.clone().map(ImgKey::Web), art, &r.title, 4);
                        let x = art.right() + 10.0;
                        let tr = Rect::from_min_max(Pos2::new(x, rect.top() + 5.0), Pos2::new(rect.right() - 110.0, rect.top() + 24.0));
                        widgets::clipped_text(ui, tr, &r.title, FontId::proportional(13.5), theme::text());
                        let sub = match (&r.album, &r.extra) {
                            (Some(a), _) => format!("{} · {a}", r.artist),
                            (None, Some(e)) => format!("{} · {e}", r.artist),
                            _ => r.artist.clone(),
                        };
                        let sr = Rect::from_min_max(Pos2::new(x, rect.top() + 24.0), Pos2::new(rect.right() - 110.0, rect.bottom() - 4.0));
                        widgets::clipped_text(ui, sr, &sub, FontId::proportional(12.0), theme::text_3());
                        let dr = Rect::from_min_max(Pos2::new(rect.right() - 106.0, rect.top()), Pos2::new(rect.right() - 8.0, rect.bottom()));
                        widgets::clipped_text_right(ui, dr, r.duration_text.as_deref().unwrap_or(""), FontId::proportional(12.0), theme::text_3());
                        if lib.has_song(&r.artist, &r.title) {
                            let pr = Rect::from_min_size(Pos2::new(rect.right() - 106.0, rect.top() + 6.0), Vec2::new(60.0, 14.0));
                            ui.painter().rect_filled(pr, 6, theme::good().gamma_multiply(0.15));
                            ui.painter().text(pr.center(), egui::Align2::CENTER_CENTER, "IN LIBRARY", FontId::proportional(9.0), theme::good());
                        }
                        // Start resolving the stream when the pointer rests on a result.
                        if resp.hovered() {
                            match &app.search.hover {
                                Some((id, at)) if id == &r.video_id => {
                                    if at.elapsed() > Duration::from_millis(350) && app.search.prepared.insert(r.video_id.clone()) {
                                        let vid = r.video_id.clone();
                                        app.spawn_core(move |core| api::yt_prepare(core, vid).ok(), |_, _| {});
                                    } else if !app.search.prepared.contains(&r.video_id) {
                                        ui.ctx().request_repaint_after(Duration::from_millis(360));
                                    }
                                }
                                _ => app.search.hover = Some((r.video_id.clone(), Instant::now())),
                            }
                        }
                        if resp.clicked() {
                            app.actions.push(Action::PlayNow(Item::Online(online(r))));
                            app.search.open = false;
                        }
                        let r2 = r.clone();
                        resp.on_hover_text("Click to play · Shift+Enter adds to the queue").context_menu(|ui| {
                            if ui.button("▶  Play now").clicked() {
                                app.actions.push(Action::PlayNow(Item::Online(online(&r2))));
                                app.search.open = false;
                                ui.close();
                            }
                            if ui.button("＋  Add to queue").clicked() {
                                app.actions.push(Action::Enqueue(vec![Item::Online(online(&r2))]));
                                app.toasts.info(format!("Added “{}” to the queue", r2.title));
                                ui.close();
                            }
                            if ui.button("⬇  Download…").clicked() {
                                app.actions.push(Action::Download(online(&r2)));
                                ui.close();
                            }
                        });
                    }
                });
            });
        });
    // Close when clicking elsewhere.
    let clicked_outside = ctx.input(|i| i.pointer.any_pressed())
        && ctx.input(|i| i.pointer.interact_pos()).is_some_and(|p| !area.response.rect.contains(p) && !field.contains(p));
    if clicked_outside && !area.response.context_menu_opened() && !ctx.any_popup_open() {
        app.search.open = false;
    }
}

fn playlist_rows(app: &mut App, ui: &mut egui::Ui, width: f32) {
    let list = app.search.playlists.clone();
    let accent = theme::accent(&app.settings.accent);
    let list_h = (list.len() as f32 * 48.0).min(460.0);
    egui::ScrollArea::vertical().id_salt("yt-playlists").min_scrolled_height(list_h).max_height(list_h).show(ui, |ui| {
        for (i, p) in list.iter().enumerate() {
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 48.0), Sense::click());
            let selected = i == app.search.selected;
            if selected || resp.hovered() {
                ui.painter().rect_filled(rect, 5, if selected { theme::surface_3() } else { theme::hover() });
            }
            let art = Rect::from_min_size(rect.min + Vec2::new(4.0, 4.0), Vec2::splat(40.0));
            widgets::image_or_placeholder(ui, &mut app.images, p.thumbnail.clone().map(ImgKey::Web), art, &p.title, 4);
            let x = art.right() + 10.0;
            let tr = Rect::from_min_max(Pos2::new(x, rect.top() + 5.0), Pos2::new(rect.right() - 110.0, rect.top() + 24.0));
            widgets::clipped_text(ui, tr, &p.title, FontId::proportional(13.5), theme::text());
            let sub = [p.author.as_str(), p.extra.as_deref().unwrap_or("")].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
            let sr = Rect::from_min_max(Pos2::new(x, rect.top() + 24.0), Pos2::new(rect.right() - 110.0, rect.bottom() - 4.0));
            widgets::clipped_text(ui, sr, &sub, FontId::proportional(12.0), theme::text_3());
            let done = imported(app, &p.list_id);
            let busy = app.search.importing.contains(&p.list_id);
            let right = Rect::from_min_max(Pos2::new(rect.right() - 106.0, rect.top()), Pos2::new(rect.right() - 8.0, rect.bottom()));
            if busy {
                let spin = Rect::from_center_size(Pos2::new(right.right() - 7.0, right.center().y), Vec2::splat(14.0));
                egui::Spinner::new().size(14.0).paint_at(ui, spin);
                let text = Rect::from_min_max(right.min, Pos2::new(spin.left() - 6.0, right.bottom()));
                widgets::clipped_text_right(ui, text, "Importing…", FontId::proportional(12.0), theme::text_3());
            } else if done.is_some() {
                let pr = Rect::from_min_size(Pos2::new(right.right() - 60.0, right.center().y - 7.0), Vec2::new(60.0, 14.0));
                ui.painter().rect_filled(pr, 6, theme::good().gamma_multiply(0.15));
                ui.painter().text(pr.center(), egui::Align2::CENTER_CENTER, "IMPORTED", FontId::proportional(9.0), theme::good());
            } else if selected || resp.hovered() {
                widgets::clipped_text_right(ui, right, "⬇ Import", FontId::proportional(12.5), accent.text);
            }
            if resp.clicked() && !busy {
                pick_playlist(app, p);
            }
            let hint = match (done, busy) {
                (_, true) => "Importing…",
                (Some(_), _) => "Already imported — click to open it",
                _ => "Click to import · right-click for more",
            };
            let p2 = p.clone();
            resp.on_hover_text(hint).context_menu(|ui| {
                let label = if done.is_some() { "▶  Open in Playr" } else { "⬇  Import" };
                if ui.add_enabled(!busy, egui::Button::new(label)).clicked() {
                    pick_playlist(app, &p2);
                    ui.close();
                }
                if ui.button("📋  Copy link").clicked() {
                    copy_link(app, ui, ytplaylists::playlist_url(&p2.list_id));
                    ui.close();
                }
            });
        }
    });
}
