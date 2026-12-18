//! Left side: library, folder playlists and YouTube playlists (each can be folded away), settings.

use super::actions::{self, Action};
use super::images::ImgKey;
use super::skin;
use super::theme;
use super::widgets;
use super::{App, Route};
use egui::{Align2, FontId, Pos2, RichText, Sense, Ui, Vec2};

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
        let toggle = resp.on_hover_text(if open { "Click to hide" } else { "Click to show" }).on_hover_cursor(egui::CursorIcon::PointingHand).clicked();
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

/// Background of a nav item or playlist row: picked, hovered or neither.
fn row_bg(ui: &Ui, rect: egui::Rect, active: bool, hovered: bool) {
    if (active || hovered) && skin::button(ui.painter(), rect, active) {
        return;
    }
    if active {
        ui.painter().rect_filled(rect, 5, theme::surface_3());
    } else if hovered {
        ui.painter().rect_filled(rect, 5, theme::hover());
    }
}

/// Returns the panel's area.
pub fn show(app: &mut App, ui: &mut Ui) -> egui::Rect {
    let lib = app.lib.clone();
    let radius = theme::radius();
    let margin = egui::Margin::same(10 + skin::pad());
    egui::Panel::left("sidebar")
        .resizable(true)
        .default_size(app.prefs.sidebar_width)
        .size_range(170.0..=380.0)
        .frame(egui::Frame::NONE.fill(theme::bg_side()).inner_margin(margin))
        .show(ui, |ui| {
            skin::panel_board(ui, margin);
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
            // Settings at the bottom, and the visualizer (a square as wide as the sidebar) above it.
            let viz_h = if app.prefs.viz_open { ui.available_width() + 34.0 } else { 0.0 };
            let bottom_h = 40.0 + viz_h;
            let list_h = (ui.available_height() - bottom_h).max(40.0);
            egui::ScrollArea::vertical().id_salt("playlists").max_height(list_h).auto_shrink([false, true]).show(ui, |ui| {
                if folders_open {
                    if lib.snap.playlists.is_empty() {
                        ui.add_space(4.0);
                        ui.label(RichText::new("Turn any folder into a playlist that updates itself.").color(theme::text_3()).size(12.0));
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
                        let id = p.id;
                        resp.on_hover_text(p.folders.iter().map(|f| f.path.as_str()).collect::<Vec<_>>().join("\n"))
                            .context_menu(|ui| actions::playlist_menu(app, ui, id));
                    }
                    ui.add_space(12.0);
                }
                if app.settings.youtube_playlists {
                    let count = Some(lib.snap.yt_playlists.len());
                    let open = heading(app, ui, "youtube", "YOUTUBE PLAYLISTS", count, |app, ui| {
                        if widgets::icon_button(ui, "＋", "Import a playlist from YouTube", 13.0, None).clicked() {
                            app.actions.push(Action::YtImport);
                        }
                    });
                    if open {
                        ui.add_space(2.0);
                        if lib.snap.yt_playlists.is_empty() {
                            ui.label(RichText::new("Stream a YouTube playlist here; songs you have play from your files.").color(theme::text_3()).size(12.0));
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
                            widgets::clipped_text_right(ui, text, &actions::fmt_num(p.items.len()), egui::FontId::proportional(11.0), theme::text_3());
                            if resp.clicked() {
                                app.actions.push(Action::Go(Route::YtPlaylist(p.id)));
                            }
                            let id = p.id;
                            resp.on_hover_text("From YouTube — songs you have play from your files").context_menu(|ui| actions::yt_playlist_menu(app, ui, id));
                        }
                    }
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
                nav(app, ui, "⚙", "Settings", None, Route::Settings);
                if app.prefs.viz_open {
                    ui.add_space(6.0);
                    super::viz::sidebar_block(app, ui);
                }
            });
        })
        .response
        .rect
}
