//! Left side: library, folder playlists, custom mixes and YouTube playlists (each can be folded
//! away), settings and downloads. Songs carried from a list drop onto custom mixes and onto your
//! playlists on YouTube.

use super::actions::{self, Action};
use super::images::ImgKey;
use super::theme;
use super::widgets;
use super::{App, Route};
use crate::player::Item;
use egui::{Align2, FontId, Pos2, Rect, RichText, Sense, Ui, Vec2};

/// A section's heading: clicking the name folds the section away, and a "+" in front of the
/// name shows it's folded; clicking either brings it back. While it's open `right` adds things
/// at the right end; folded, `count` says how much is in it. Returns whether the section is open.
fn heading(app: &mut App, ui: &mut Ui, key: &str, label: &str, count: Option<usize>, right: impl FnOnce(&mut App, &mut Ui)) -> bool {
    let open = !app.prefs.folded.contains(key);
    let accent = theme::accent(&app.settings.accent);
    ui.horizontal(|ui| {
        let font = FontId::proportional(10.5);
        let name_w = ui.painter().layout_no_wrap(label.to_string(), font.clone(), theme::text_3()).size().x;
        let plus_w = if open { 0.0 } else { 16.0 };
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(plus_w + name_w, 20.0), Sense::click());
        let color = if resp.hovered() { accent.text } else { theme::text_3() };
        if !open {
            ui.painter().text(Pos2::new(rect.left() + 5.0, rect.center().y), Align2::CENTER_CENTER, "+", FontId::proportional(14.0), color);
        }
        ui.painter().text(Pos2::new(rect.left() + plus_w, rect.center().y), Align2::LEFT_CENTER, label, font, color);
        let toggle = resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| match (open, count) {
            (true, _) => right(app, ui),
            (false, Some(n)) => {
                ui.label(RichText::new(actions::fmt_num(n)).size(11.5).color(theme::text_3()));
            }
            (false, None) => {}
        });
        if toggle {
            if open {
                app.prefs.folded.insert(key.to_string());
            } else {
                app.prefs.folded.remove(key);
            }
            app.save_prefs();
        }
    });
    open
}

fn nav(app: &mut App, ui: &mut Ui, icon: &str, label: &str, count: Option<usize>, route: Route) {
    let accent = theme::accent(&app.settings.accent);
    let active = app.route == route;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::click());
    row_bg(ui, rect, active, resp.hovered());
    let color = if active { theme::text() } else { theme::text_2() };
    let p = ui.painter();
    p.text(rect.left_center() + Vec2::new(10.0, 0.0), egui::Align2::LEFT_CENTER, icon, egui::FontId::proportional(14.0), if active { accent.text } else { theme::text_3() });
    p.text(rect.left_center() + Vec2::new(32.0, 0.0), egui::Align2::LEFT_CENTER, label, egui::FontId::proportional(13.5), color);
    if let Some(c) = count {
        p.text(rect.right_center() - Vec2::new(8.0, 0.0), egui::Align2::RIGHT_CENTER, actions::fmt_num(c), egui::FontId::proportional(11.5), theme::text_3());
    }
    if resp.clicked() {
        app.actions.push(Action::Go(route));
    }
}

/// Downloads & tasks, right of Settings: a tray (unlike the ⬇ of Save), with a count while
/// something runs.
fn jobs_button(app: &mut App, ui: &mut Ui) {
    let accent = theme::accent(&app.settings.accent);
    let running = app.jobs.iter().filter(|j| j.status == crate::jobs::JobStatus::Running).count();
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
    row_bg(ui, rect, app.jobs_open, resp.hovered());
    let color = if running > 0 || app.jobs_open { accent.text } else { theme::text_3() };
    let galley = ui.painter().layout_no_wrap("📥".into(), FontId::proportional(14.0), color);
    widgets::paint_ink_centered(ui, galley, rect.center(), color);
    if running > 0 {
        let c = rect.right_top() + Vec2::new(-6.0, 6.0);
        ui.painter().circle_filled(c, 6.0, accent.main);
        ui.painter().text(c, Align2::CENTER_CENTER, running.min(9).to_string(), FontId::proportional(8.5), egui::Color32::WHITE);
    }
    let tip = match running {
        0 => "Downloads & tasks".to_string(),
        n => format!("Downloads & tasks — {n} running"),
    };
    if resp.on_hover_text(tip).clicked() {
        app.jobs_open = !app.jobs_open;
    }
    app.jobs_anchor = Some(rect);
}

/// Background of a nav item or playlist row: picked, hovered or neither.
fn row_bg(ui: &Ui, rect: egui::Rect, active: bool, hovered: bool) {
    if active {
        ui.painter().rect_filled(rect, 5, theme::surface_3());
    } else if hovered {
        ui.painter().rect_filled(rect, 5, theme::hover());
    }
}

/// Whether songs are being carried: from a song list, or a song taken out of the queue.
fn carrying(app: &App) -> bool {
    // A radio station can't go on a playlist.
    let station = app.queue_drag.and_then(|i| app.player.shown_queue().get(i)).is_some_and(|q| q.item.is_station());
    app.song_drag.is_some() || (app.queue_drag.is_some() && app.queue_drag_out && !station)
}

/// The carried songs, let go on a playlist. A song from the queue stays in the queue too.
fn take_carried(app: &mut App) -> Option<Vec<Item>> {
    if let Some(items) = app.song_drag.take() {
        return Some(items);
    }
    let i = app.queue_drag.take()?;
    app.player.shown_queue().get(i).map(|q| vec![q.item.clone()])
}

/// While songs are carried over this row: outlines it when it takes them (`ok`), and tells the
/// carried label what letting go does. True when they're let go here.
fn drop_target(app: &mut App, ui: &Ui, rect: Rect, ok: bool, what: String) -> bool {
    if !carrying(app) || !ui.rect_contains_pointer(rect) {
        return false;
    }
    if ok {
        ui.painter().rect_stroke(rect.shrink(1.0), 5, (2.0, theme::accent(&app.settings.accent).main), egui::StrokeKind::Inside);
    }
    app.song_drop = Some((what, ok));
    ok && ui.input(|i| i.pointer.any_released())
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let lib = app.lib.clone();
    let radius = theme::radius();
    egui::Panel::left("sidebar")
        .resizable(true)
        .default_size(app.prefs.sidebar_width)
        .size_range(170.0..=380.0)
        .frame(egui::Frame::NONE.fill(theme::bg_side()).inner_margin(10))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("♫").size(20.0).color(theme::accent(&app.settings.accent).main));
                ui.label(RichText::new("Playr").size(17.0).strong());
            });
            ui.add_space(10.0);
            // Open sections get some room after them; folded ones sit right on top of each other.
            if heading(app, ui, "library", "LIBRARY", None, |_, _| {}) {
                ui.add_space(2.0);
                nav(app, ui, "♪", "All songs", Some(lib.tracks().len()), Route::Songs);
                nav(app, ui, "👥", "Bands", Some(lib.bands.iter().filter(|b| !b.unknown).count()), Route::Bands);
                nav(app, ui, "📻", "Mixes n' Radio", None, Route::Mixes);
                nav(app, ui, "📊", "Stats", None, Route::Stats);
                ui.add_space(12.0);
            }
            let folders_open = heading(app, ui, "folders", "FOLDER PLAYLISTS", Some(lib.snap.playlists.len()), |app, ui| {
                let add = widgets::icon_button(ui, "＋", "", 13.0, None);
                add.clone().on_hover_text("Add a folder playlist");
                if add.clicked() {
                    app.actions.push(Action::AddPlaylist);
                }
                add.context_menu(|ui| {
                    if ui.button("New playlist from folders…").clicked() {
                        app.actions.push(Action::AddPlaylist);
                        ui.close();
                    }
                    if ui.button("Make every sub-folder a playlist…").clicked() {
                        app.actions.push(Action::AddSubfolderPlaylists);
                        ui.close();
                    }
                });
            });
            if folders_open {
                ui.add_space(2.0);
            }
            // Settings at the bottom.
            let list_h = (ui.available_height() - 40.0).max(40.0);
            egui::ScrollArea::vertical().id_salt("playlists").max_height(list_h).auto_shrink([false, true]).show(ui, |ui| {
                if folders_open {
                    if lib.snap.playlists.is_empty() {
                        ui.add_space(4.0);
                        if ui.button("📁 Add folder").clicked() {
                            app.actions.push(Action::AddPlaylist);
                        }
                    }
                    for p in &lib.snap.playlists {
                        let active = app.route == Route::Playlist(p.id);
                        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::click());
                        row_bg(ui, rect, active, resp.hovered());
                        let art = egui::Rect::from_min_size(rect.left_top() + Vec2::new(4.0, 3.0), Vec2::splat(28.0));
                        match p.image {
                            Some(stamp) => widgets::image_or_placeholder(ui, &mut app.images, Some(ImgKey::Playlist(p.id, stamp)), art, &p.name, radius.min(4)),
                            None => {
                                let covers = lib.playlist_covers(p);
                                widgets::mosaic(ui, &mut app.images, &covers[..covers.len().min(1)], art, &p.name, radius.min(4));
                            }
                        }
                        let text = egui::Rect::from_min_max(rect.left_top() + Vec2::new(38.0, 0.0), rect.right_bottom() - Vec2::new(4.0, 0.0));
                        let color = if !p.exists { theme::warn() } else if active { theme::text() } else { theme::text_2() };
                        widgets::clipped_text(ui, egui::Rect::from_min_max(text.min, text.max - Vec2::new(30.0, 0.0)), &p.name, egui::FontId::proportional(13.0), color);
                        widgets::clipped_text_right(ui, text, &actions::fmt_num(p.track_ids.len()), egui::FontId::proportional(11.0), theme::text_3());
                        if resp.clicked() {
                            app.actions.push(Action::Go(Route::Playlist(p.id)));
                        }
                        drop_target(app, ui, rect, false, "A folder playlist shows what's in its folders".into());
                        let id = p.id;
                        resp.on_hover_text(p.folders.iter().map(|f| f.path.as_str()).collect::<Vec<_>>().join("\n"))
                            .context_menu(|ui| actions::playlist_menu(app, ui, id));
                    }
                    ui.add_space(12.0);
                }
                let count = Some(lib.snap.my_playlists.len());
                let open = heading(app, ui, "mine", "CUSTOM MIXES", count, |app, ui| {
                    if widgets::icon_button(ui, "＋", "Make a mix, then drag songs onto it", 13.0, None).clicked() {
                        app.actions.push(Action::MineNew(Vec::new()));
                    }
                });
                if open {
                    ui.add_space(2.0);
                    if lib.snap.my_playlists.is_empty() && !carrying(app) {
                        if ui.button("＋ New mix").clicked() {
                            app.actions.push(Action::MineNew(Vec::new()));
                        }
                    }
                    for p in &lib.snap.my_playlists {
                        let active = app.route == Route::MyPlaylist(p.id);
                        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::click());
                        row_bg(ui, rect, active, resp.hovered());
                        let art = egui::Rect::from_min_size(rect.left_top() + Vec2::new(4.0, 3.0), Vec2::splat(28.0));
                        super::mylist::art(app, ui, p, art, radius.min(4));
                        let text = egui::Rect::from_min_max(rect.left_top() + Vec2::new(38.0, 0.0), rect.right_bottom() - Vec2::new(4.0, 0.0));
                        let color = if active { theme::text() } else { theme::text_2() };
                        widgets::clipped_text(ui, egui::Rect::from_min_max(text.min, text.max - Vec2::new(30.0, 0.0)), &p.name, egui::FontId::proportional(13.0), color);
                        widgets::clipped_text_right(ui, text, &actions::fmt_num(p.items.len()), egui::FontId::proportional(11.0), theme::text_3());
                        if resp.clicked() {
                            app.actions.push(Action::Go(Route::MyPlaylist(p.id)));
                        }
                        if drop_target(app, ui, rect, true, format!("Add to “{}”", p.name)) {
                            if let Some(items) = take_carried(app) {
                                app.actions.push(Action::MineAdd { id: p.id, items });
                            }
                        }
                        let id = p.id;
                        resp.context_menu(|ui| actions::mine_menu(app, ui, id));
                    }
                    // While songs are carried: one more row, to make a playlist out of them.
                    if carrying(app) {
                        let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::hover());
                        ui.painter().rect_stroke(rect.shrink(1.0), 5, (1.0, theme::border()), egui::StrokeKind::Inside);
                        ui.painter().text(rect.left_center() + Vec2::new(12.0, 0.0), Align2::LEFT_CENTER, "＋  New mix", FontId::proportional(13.0), theme::text_3());
                        if drop_target(app, ui, rect, true, "Make a new mix with them".into()) {
                            if let Some(items) = take_carried(app) {
                                app.actions.push(Action::MineNew(items));
                            }
                        }
                    }
                    ui.add_space(12.0);
                }
                let count = Some(lib.snap.yt_playlists.len());
                let open = heading(app, ui, "youtube", "YOUTUBE PLAYLISTS", count, |app, ui| {
                    if widgets::icon_button(ui, "＋", "Import a playlist from YouTube", 13.0, None).clicked() {
                        app.actions.push(Action::YtImport);
                    }
                });
                if open {
                    ui.add_space(2.0);
                    if lib.snap.yt_playlists.is_empty() {
                        if ui.button("▶ Import from YouTube").clicked() {
                            app.actions.push(Action::YtImport);
                        }
                    }
                    for p in &lib.snap.yt_playlists {
                        let active = app.route == Route::YtPlaylist(p.id);
                        let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::click());
                        row_bg(ui, rect, active, resp.hovered());
                        let art = egui::Rect::from_min_size(rect.left_top() + Vec2::new(4.0, 3.0), Vec2::splat(28.0));
                        let thumb = p.items.first().and_then(|i| i.thumbnail.clone()).map(ImgKey::Web);
                        widgets::image_or_placeholder(ui, &mut app.images, thumb, art, &p.name, radius.min(4));
                        let text = egui::Rect::from_min_max(rect.left_top() + Vec2::new(38.0, 0.0), rect.right_bottom() - Vec2::new(4.0, 0.0));
                        let color = if active { theme::text() } else { theme::text_2() };
                        widgets::clipped_text(ui, egui::Rect::from_min_max(text.min, text.max - Vec2::new(30.0, 0.0)), &p.name, egui::FontId::proportional(13.0), color);
                        if app.yt_adding.contains_key(&p.id) {
                            let spot = egui::Rect::from_center_size(text.right_center() - Vec2::new(8.0, 0.0), Vec2::splat(12.0));
                            ui.put(spot, egui::Spinner::new().size(12.0)).on_hover_text("Adding songs on YouTube…");
                        } else {
                            widgets::clipped_text_right(ui, text, &actions::fmt_num(p.items.len()), egui::FontId::proportional(11.0), theme::text_3());
                        }
                        if resp.clicked() {
                            app.actions.push(Action::Go(Route::YtPlaylist(p.id)));
                        }
                        let yours = p.editable && p.spotify().is_none();
                        let what = if !yours {
                            let whose = if p.spotify().is_some() { "It follows the playlist on Spotify" } else { "It isn't your playlist on YouTube" };
                            format!("{whose}, so Playr can't add songs to it")
                        } else if crate::ytplaylists::is_liked(&p.source_id) {
                            "Like them on YouTube".to_string()
                        } else {
                            format!("Add to “{}” on YouTube", p.name)
                        };
                        if drop_target(app, ui, rect, yours, what) {
                            if let Some(items) = take_carried(app) {
                                app.actions.push(Action::YtAddSongs { id: p.id, items });
                            }
                        }
                        let id = p.id;
                        resp.context_menu(|ui| actions::yt_playlist_menu(app, ui, id));
                    }
                }
                // Carrying songs near the top or bottom edge scrolls to the playlists out of view.
                let view = ui.clip_rect();
                if let Some(p) = ui.input(|i| i.pointer.interact_pos()).filter(|p| carrying(app) && view.contains(*p)) {
                    super::queue::edge_scroll(ui, view, p);
                }
            });
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
                if app.scanning {
                    ui.horizontal(|ui| {
                        widgets::spinner(ui, 12.0);
                        let text = match app.scan_progress {
                            Some((d, t)) if t > 0 => format!("Reading tags {d}/{t}"),
                            _ => "Scanning…".into(),
                        };
                        ui.label(RichText::new(text).size(11.5).color(theme::text_3()));
                    });
                }
                ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 28.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let w = ui.available_width() - 30.0;
                    ui.allocate_ui(Vec2::new(w, 28.0), |ui| nav(app, ui, "⚙", "Settings", None, Route::Settings));
                    jobs_button(app, ui);
                });
            });
        });
}
