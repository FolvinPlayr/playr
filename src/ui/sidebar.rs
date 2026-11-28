//! Left side: library sections, folder playlists, settings.

use super::actions::{self, Action};
use super::images::ImgKey;
use super::theme;
use super::widgets;
use super::{App, Route};
use egui::{RichText, Sense, Ui, Vec2};

fn nav(app: &mut App, ui: &mut Ui, icon: &str, label: &str, count: Option<usize>, route: Route) {
    let accent = theme::accent(&app.settings.accent);
    let active = app.route == route;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::click());
    if active {
        ui.painter().rect_filled(rect, 5, theme::SURFACE_3);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 5, theme::HOVER);
    }
    let color = if active { theme::TEXT } else { theme::TEXT_2 };
    let p = ui.painter();
    p.text(rect.left_center() + Vec2::new(10.0, 0.0), egui::Align2::LEFT_CENTER, icon, egui::FontId::proportional(14.0), if active { accent.text } else { theme::TEXT_3 });
    p.text(rect.left_center() + Vec2::new(32.0, 0.0), egui::Align2::LEFT_CENTER, label, egui::FontId::proportional(13.5), color);
    if let Some(c) = count {
        p.text(rect.right_center() - Vec2::new(8.0, 0.0), egui::Align2::RIGHT_CENTER, actions::fmt_num(c), egui::FontId::proportional(11.5), theme::TEXT_3);
    }
    if resp.clicked() {
        app.actions.push(Action::Go(route));
    }
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let lib = app.lib.clone();
    let radius = theme::radius(&app.settings.shape);
    egui::Panel::left("sidebar")
        .resizable(true)
        .default_size(app.prefs.sidebar_width)
        .size_range(170.0..=380.0)
        .frame(egui::Frame::NONE.fill(theme::BG_SIDE).inner_margin(egui::Margin::symmetric(10, 10)))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("♫").size(20.0).color(theme::accent(&app.settings.accent).main));
                ui.label(RichText::new("Playr").size(17.0).strong());
            });
            ui.add_space(10.0);
            ui.label(RichText::new("LIBRARY").size(10.5).color(theme::TEXT_3).strong());
            ui.add_space(2.0);
            nav(app, ui, "♪", "All songs", Some(lib.tracks().len()), Route::Songs);
            nav(app, ui, "👥", "Bands", Some(lib.bands.iter().filter(|b| !b.unknown).count()), Route::Bands);
            nav(app, ui, "📊", "Stats", None, Route::Stats);
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("FOLDER PLAYLISTS").size(10.5).color(theme::TEXT_3).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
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
            });
            ui.add_space(2.0);
            // Settings at the bottom, and the visualizer (a square as wide as the sidebar) above it.
            let viz_h = if app.prefs.viz_open { ui.available_width() + 34.0 } else { 0.0 };
            let bottom_h = 40.0 + viz_h;
            let list_h = (ui.available_height() - bottom_h).max(40.0);
            egui::ScrollArea::vertical().id_salt("playlists").max_height(list_h).auto_shrink([false, true]).show(ui, |ui| {
                if lib.snap.playlists.is_empty() {
                    ui.add_space(4.0);
                    ui.label(RichText::new("Turn any folder into a playlist that updates itself.").color(theme::TEXT_3).size(12.0));
                    if ui.button("📁 Add folder").clicked() {
                        app.actions.push(Action::AddPlaylist);
                    }
                }
                for p in &lib.snap.playlists {
                    let active = app.route == Route::Playlist(p.id);
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::click());
                    if active {
                        ui.painter().rect_filled(rect, 5, theme::SURFACE_3);
                    } else if resp.hovered() {
                        ui.painter().rect_filled(rect, 5, theme::HOVER);
                    }
                    let art = egui::Rect::from_min_size(rect.left_top() + Vec2::new(4.0, 3.0), Vec2::splat(28.0));
                    match p.image {
                        Some(stamp) => widgets::image_or_placeholder(ui, &mut app.images, Some(ImgKey::Playlist(p.id, stamp)), art, &p.name, radius.min(4)),
                        None => {
                            let covers = lib.playlist_covers(p);
                            widgets::mosaic(ui, &mut app.images, &covers[..covers.len().min(1)], art, &p.name, radius.min(4));
                        }
                    }
                    let text = egui::Rect::from_min_max(rect.left_top() + Vec2::new(38.0, 0.0), rect.right_bottom() - Vec2::new(4.0, 0.0));
                    let color = if !p.exists { theme::WARN } else if active { theme::TEXT } else { theme::TEXT_2 };
                    widgets::clipped_text(ui, egui::Rect::from_min_max(text.min, text.max - Vec2::new(30.0, 0.0)), &p.name, egui::FontId::proportional(13.0), color);
                    widgets::clipped_text_right(ui, text, &actions::fmt_num(p.track_ids.len()), egui::FontId::proportional(11.0), theme::TEXT_3);
                    if resp.clicked() {
                        app.actions.push(Action::Go(Route::Playlist(p.id)));
                    }
                    let id = p.id;
                    resp.on_hover_text(p.folders.iter().map(|f| f.path.as_str()).collect::<Vec<_>>().join("\n"))
                        .context_menu(|ui| actions::playlist_menu(app, ui, id));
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
                        ui.label(RichText::new(text).size(11.5).color(theme::TEXT_3));
                    });
                }
                nav(app, ui, "⚙", "Settings", None, Route::Settings);
                if app.prefs.viz_open {
                    ui.add_space(6.0);
                    super::viz::sidebar_block(app, ui);
                }
            });
        });
}
