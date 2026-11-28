//! The band grid: pick a band and shuffle it, or mix several bands together.

use super::actions::{self, plural, Action};
use super::theme;
use super::widgets;
use super::{App, Route};
use crate::model::norm;
use crate::player::{Context, Ctx};
use egui::{Align2, Color32, FontId, RichText, Sense, Ui, Vec2};
use std::collections::BTreeSet;

const SORTS: [(&str, &str); 6] = [
    ("name", "Name A–Z"),
    ("songs", "Most songs"),
    ("listens", "Most played"),
    ("rating", "Highest rated"),
    ("added", "Recently added"),
    ("played", "Recently played"),
];

#[derive(Default)]
pub struct BandsView {
    filter: String,
    mixing: bool,
    picked: BTreeSet<String>,
    show_all_merges: bool,
    pub focus_filter: bool,
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let accent = theme::accent(&app.settings.accent);
    let radius = theme::radius(&app.settings.shape);
    let lib = app.lib.clone();
    egui::Frame::NONE.inner_margin(egui::Margin { left: 18, right: 14, top: 10, bottom: 0 }).show(ui, |ui| {
        ui.label(RichText::new("Bands").size(24.0).strong());
        ui.label(RichText::new("Pick a band to shuffle just their songs — or mix a few bands together.").color(theme::TEXT_3));
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let resp = ui.add(egui::TextEdit::singleline(&mut app.bands_view.filter).hint_text("🔍 Find a band…").desired_width(220.0));
            if app.bands_view.focus_filter {
                app.bands_view.focus_filter = false;
                widgets::focus_select_all(ui, &resp, &app.bands_view.filter);
            }
            if widgets::escaped(ui, &resp) {
                app.bands_view.filter.clear();
            }
            let cur = SORTS.iter().find(|(k, _)| *k == app.prefs.band_sort).map(|(_, l)| *l).unwrap_or("Name A–Z");
            egui::ComboBox::from_id_salt("band-sort").selected_text(cur).show_ui(ui, |ui| {
                for (k, l) in SORTS {
                    if ui.selectable_label(app.prefs.band_sort == k, l).clicked() {
                        app.prefs.band_sort = k.into();
                        app.save_prefs();
                    }
                }
            });
            let mix_label = if app.bands_view.mixing { "✓ Done" } else { "🔀 Mix bands" };
            let mix = if app.bands_view.mixing { egui::Button::new(RichText::new(mix_label).color(Color32::WHITE)).fill(accent.main) } else { egui::Button::new(mix_label) };
            if ui.add(mix).on_hover_text("Pick several bands and shuffle them together").clicked() {
                app.bands_view.mixing = !app.bands_view.mixing;
                app.bands_view.picked.clear();
            }
            ui.add(egui::Slider::new(&mut app.prefs.card_size, 100.0..=260.0).show_value(false)).on_hover_text("Card size");
            let known = lib.bands.iter().filter(|b| !b.unknown).count();
            ui.label(RichText::new(plural(known, "band")).color(theme::TEXT_3).size(12.0));
        });

        merge_suggestions(app, ui);

        if app.bands_view.mixing {
            ui.add_space(4.0);
            egui::Frame::NONE.fill(theme::SURFACE_2).corner_radius(6).inner_margin(8).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let picked: Vec<String> = app.bands_view.picked.iter().cloned().collect();
                    let songs: usize = picked.iter().filter_map(|k| lib.band(k)).map(|b| b.tracks.len()).sum();
                    if picked.is_empty() {
                        ui.label("Click bands to add them to your mix");
                    } else {
                        ui.label(RichText::new(format!("{} · {}", plural(picked.len(), "band"), plural(songs, "song"))).strong());
                    }
                    if ui.add_enabled(!picked.is_empty(), egui::Button::new(RichText::new("🔀 Shuffle mix").color(Color32::WHITE)).fill(accent.main)).clicked() {
                        let ids: Vec<i64> = picked.iter().flat_map(|k| lib.band_ids(k)).collect();
                        let names: Vec<String> = picked.iter().filter_map(|k| lib.band(k)).map(|b| b.name.clone()).collect();
                        let label = if names.len() > 3 { format!("{} + {} more", names[..2].join(", "), names.len() - 2) } else { names.join(" + ") };
                        app.actions.push(Action::ShuffleIds { ids, ctx: Some(Context::new(Ctx::Mix { keys: picked.clone() }, label)) });
                        app.bands_view.mixing = false;
                        app.bands_view.picked.clear();
                    }
                    if !picked.is_empty() && ui.button("Clear").clicked() {
                        app.bands_view.picked.clear();
                    }
                });
            });
        }
        ui.add_space(8.0);

        let q = norm(app.bands_view.filter.trim());
        let mut bands: Vec<usize> = (0..lib.bands.len()).filter(|&i| q.is_empty() || norm(&lib.bands[i].name).contains(&q)).collect();
        let by_name = |a: &crate::model::Band, b: &crate::model::Band| a.unknown.cmp(&b.unknown).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        bands.sort_by(|&x, &y| {
            let (a, b) = (&lib.bands[x], &lib.bands[y]);
            match app.prefs.band_sort.as_str() {
                "songs" => b.tracks.len().cmp(&a.tracks.len()),
                "listens" => b.listens.cmp(&a.listens).then(b.plays.cmp(&a.plays)),
                "rating" => b.rating.total_cmp(&a.rating),
                "added" => b.added_at.cmp(&a.added_at),
                "played" => b.last_played.cmp(&a.last_played),
                _ => by_name(a, b),
            }
        });
        if bands.is_empty() {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(if lib.bands.is_empty() { "No bands yet" } else { "No band matches" }).size(16.0));
                ui.label(
                    RichText::new(if lib.bands.is_empty() { "Bands come from file names like “ALESTORM chomp chomp.mp3”." } else { "Try a different spelling." })
                        .color(theme::TEXT_3),
                );
            });
            return;
        }

        let card = app.prefs.card_size.clamp(100.0, 260.0);
        let gap = 14.0;
        let cell = Vec2::new(card, card + 44.0);
        let width = ui.available_width() - 8.0;
        let per_row = ((width + gap) / (cell.x + gap)).floor().max(1.0) as usize;
        let rows = bands.len().div_ceil(per_row);
        egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt("bands").show_rows(ui, cell.y + gap, rows, |ui, range| {
            for r in range {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for &bi in bands.iter().skip(r * per_row).take(per_row) {
                        let b = &lib.bands[bi];
                        let (rect, resp) = ui.allocate_exact_size(cell, Sense::click());
                        let art = egui::Rect::from_min_size(rect.min, Vec2::splat(card));
                        let picked = app.bands_view.picked.contains(&b.key);
                        // By pointer position, not resp.hovered(): the shuffle button on top takes the
                        // hover, which would hide the button, which gives the hover back… (blinking).
                        let over = ui.rect_contains_pointer(rect);
                        if over || picked {
                            ui.painter().rect_filled(rect.expand(5.0), radius + 3, if picked { accent.main.gamma_multiply(0.25) } else { theme::SURFACE });
                        }
                        widgets::mosaic(ui, &mut app.images, &b.covers, art, &b.key, radius);
                        if picked {
                            ui.painter().circle_filled(art.right_top() + Vec2::new(-16.0, 16.0), 11.0, accent.main);
                            ui.painter().text(art.right_top() + Vec2::new(-16.0, 16.0), Align2::CENTER_CENTER, "✓", FontId::proportional(13.0), Color32::WHITE);
                        }
                        // Shuffle button on hover.
                        if over && !app.bands_view.mixing {
                            let c = art.right_bottom() + Vec2::new(-24.0, -24.0);
                            let fab = egui::Rect::from_center_size(c, Vec2::splat(36.0));
                            let fab_resp = ui.interact(fab, ui.scope_id().with(("fab", &b.key)), Sense::click());
                            ui.painter().circle_filled(c, 18.0, if fab_resp.hovered() { accent.second } else { accent.main });
                            ui.painter().text(c, Align2::CENTER_CENTER, "🔀", FontId::proportional(15.0), Color32::WHITE);
                            if fab_resp.on_hover_text(format!("Shuffle {}", b.name)).clicked() {
                                app.actions.push(Action::ShuffleIds { ids: lib.band_ids(&b.key), ctx: Some(Context::new(Ctx::Band { key: b.key.clone() }, b.name.clone())) });
                                continue;
                            }
                        }
                        let name_rect = egui::Rect::from_min_size(art.left_bottom() + Vec2::new(0.0, 6.0), Vec2::new(card, 18.0));
                        widgets::clipped_text(ui, name_rect, &b.name, FontId::proportional(13.5), theme::TEXT);
                        let mut meta = plural(b.tracks.len(), "song");
                        if b.listens > 0 {
                            meta += &format!(" · {} plays", actions::fmt_num(b.listens as usize));
                        }
                        meta += &format!(" · ★ {:.1}", b.rating);
                        let meta_rect = egui::Rect::from_min_size(name_rect.left_bottom(), Vec2::new(card, 16.0));
                        widgets::clipped_text(ui, meta_rect, &meta, FontId::proportional(11.5), theme::TEXT_3);
                        if resp.clicked() {
                            if app.bands_view.mixing {
                                if !app.bands_view.picked.remove(&b.key) {
                                    app.bands_view.picked.insert(b.key.clone());
                                }
                            } else {
                                app.actions.push(Action::Go(Route::Band(b.key.clone())));
                            }
                        }
                        let key = b.key.clone();
                        resp.on_hover_text(&b.name).context_menu(|ui| actions::band_menu(app, ui, &key));
                    }
                });
                ui.add_space(gap - ui.spacing().item_spacing.y);
            }
        });
    });
}

fn merge_suggestions(app: &mut App, ui: &mut Ui) {
    let list = app.lib.merge_suggestions(&app.prefs.dismissed_merges);
    if list.is_empty() {
        return;
    }
    ui.add_space(6.0);
    egui::Frame::NONE.fill(theme::SURFACE).corner_radius(6).inner_margin(10).show(ui, |ui| {
        ui.label(RichText::new(format!("✨ {} that look like typos", plural(list.len(), "band name"))).strong());
        ui.label(
            RichText::new("Merging shows the songs under one band. Your files are not renamed, and you can undo it in Settings.")
                .color(theme::TEXT_3)
                .size(12.0),
        );
        let shown = if app.bands_view.show_all_merges { list.len() } else { list.len().min(3) };
        for (from, into) in list.iter().take(shown) {
            let (Some(f), Some(i)) = (app.lib.band(from), app.lib.band(into)) else { continue };
            ui.horizontal(|ui| {
                ui.label(RichText::new(&f.name).strong());
                ui.label(RichText::new(format!("({}) looks like", plural(f.tracks.len(), "song"))).color(theme::TEXT_3));
                ui.label(RichText::new(&i.name).strong());
                ui.label(RichText::new(format!("({})", plural(i.tracks.len(), "song"))).color(theme::TEXT_3));
                if ui.small_button("Merge").clicked() {
                    app.actions.push(Action::MergeInto { from: from.clone(), into: into.clone() });
                }
                if ui.small_button("Not the same").clicked() {
                    app.actions.push(Action::DismissMerge(format!("{from}>{into}")));
                }
            });
        }
        if list.len() > 3 {
            let label = if app.bands_view.show_all_merges { "Show fewer".to_string() } else { format!("Show all {}", list.len()) };
            if ui.small_button(label).clicked() {
                app.bands_view.show_all_merges = !app.bands_view.show_all_merges;
            }
        }
    });
}
