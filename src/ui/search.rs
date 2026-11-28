//! Top bar (back, YouTube Music search, downloads) and the search results popup.

use super::actions::Action;
use super::images::ImgKey;
use super::theme;
use super::widgets::{self, icon_button};
use super::App;
use crate::api;
use crate::model::norm;
use crate::player::{Item, OnlineItem};
use crate::youtube::SearchResult;
use egui::{FontId, Pos2, Rect, RichText, Sense, Vec2};
use std::collections::HashSet;
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct Search {
    pub query: String,
    sent: String,
    typed_at: Option<Instant>,
    results: Vec<SearchResult>,
    loading: bool,
    error: Option<String>,
    pub open: bool,
    pub focus: bool,
    seq: u64,
    videos: bool,
    selected: usize,
    field: Option<Rect>,
    prepared: HashSet<String>,
    hover: Option<(String, Instant)>,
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
    let kind = if app.search.videos { "video" } else { "song" };
    app.spawn_core(move |core| api::yt_search(core, q, Some(kind.to_string())), move |app, r| {
        if seq != app.search.seq {
            return;
        }
        app.search.loading = false;
        app.search.selected = 0;
        match r {
            Ok(list) => app.search.results = list,
            Err(e) => {
                app.search.results.clear();
                app.search.error = Some(e);
            }
        }
    });
}

pub fn top_bar(app: &mut App, ui: &mut egui::Ui) {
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
                if down && !app.search.results.is_empty() {
                    app.search.selected = (app.search.selected + 1).min(app.search.results.len() - 1);
                }
                if up {
                    app.search.selected = app.search.selected.saturating_sub(1);
                }
                let _ = esc;
            }
            // Enter is handled after the field loses focus (egui moves focus on Enter).
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                let shift = ui.input(|i| i.modifiers.shift);
                if app.search.query.trim() != app.search.sent || app.search.results.is_empty() {
                    run_search(app);
                    app.search.open = true;
                    resp.request_focus();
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
                    ui.label(RichText::new("YOUTUBE MUSIC").size(10.5).color(theme::TEXT_3).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let before = app.search.videos;
                        ui.selectable_value(&mut app.search.videos, true, "Videos");
                        ui.selectable_value(&mut app.search.videos, false, "Songs");
                        if before != app.search.videos {
                            run_search(app);
                        }
                    });
                });
                if !app.has_ytdlp {
                    ui.label(RichText::new("YouTube Music needs yt-dlp. Install it (or set its location in Settings).").color(theme::WARN));
                    return;
                }
                if app.search.loading {
                    ui.horizontal(|ui| {
                        widgets::spinner(ui, 14.0);
                        ui.label(RichText::new("Searching…").color(theme::TEXT_3));
                    });
                }
                if let Some(e) = &app.search.error {
                    ui.colored_label(theme::BAD, e);
                }
                if !app.search.loading && app.search.results.is_empty() && app.search.error.is_none() && !app.search.sent.is_empty() {
                    ui.label(RichText::new("Nothing found.").color(theme::TEXT_3));
                }
                let in_library: HashSet<String> = lib.tracks().iter().map(|t| norm(&format!("{} {}", t.band, t.title))).collect();
                let results = app.search.results.clone();
                let list_h = (results.len() as f32 * 48.0).min(460.0);
                egui::ScrollArea::vertical().min_scrolled_height(list_h).max_height(list_h).show(ui, |ui| {
                    for (i, r) in results.iter().enumerate() {
                        let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 48.0), Sense::click());
                        if i == app.search.selected || resp.hovered() {
                            ui.painter().rect_filled(rect, 5, if i == app.search.selected { theme::SURFACE_3 } else { theme::HOVER });
                        }
                        let art = Rect::from_min_size(rect.min + Vec2::new(4.0, 4.0), Vec2::splat(40.0));
                        widgets::image_or_placeholder(ui, &mut app.images, r.thumbnail.clone().map(ImgKey::Web), art, &r.title, 4);
                        let x = art.right() + 10.0;
                        let tr = Rect::from_min_max(Pos2::new(x, rect.top() + 5.0), Pos2::new(rect.right() - 110.0, rect.top() + 24.0));
                        widgets::clipped_text(ui, tr, &r.title, FontId::proportional(13.5), theme::TEXT);
                        let sub = match (&r.album, &r.extra) {
                            (Some(a), _) => format!("{} · {a}", r.artist),
                            (None, Some(e)) => format!("{} · {e}", r.artist),
                            _ => r.artist.clone(),
                        };
                        let sr = Rect::from_min_max(Pos2::new(x, rect.top() + 24.0), Pos2::new(rect.right() - 110.0, rect.bottom() - 4.0));
                        widgets::clipped_text(ui, sr, &sub, FontId::proportional(12.0), theme::TEXT_3);
                        let dr = Rect::from_min_max(Pos2::new(rect.right() - 106.0, rect.top()), Pos2::new(rect.right() - 8.0, rect.bottom()));
                        widgets::clipped_text_right(ui, dr, r.duration_text.as_deref().unwrap_or(""), FontId::proportional(12.0), theme::TEXT_3);
                        if in_library.contains(&norm(&format!("{} {}", r.artist, r.title))) {
                            let pr = Rect::from_min_size(Pos2::new(rect.right() - 106.0, rect.top() + 6.0), Vec2::new(60.0, 14.0));
                            ui.painter().rect_filled(pr, 6, theme::GOOD.gamma_multiply(0.15));
                            ui.painter().text(pr.center(), egui::Align2::CENTER_CENTER, "IN LIBRARY", FontId::proportional(9.0), theme::GOOD);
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
