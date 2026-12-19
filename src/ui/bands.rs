//! The band grid: pick a band and shuffle it, or mix several bands together.

use super::actions::{self, plural, Action};
use super::dialogs::Dialog;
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
    /// Band being carried onto another one, to merge it there.
    dragging: Option<String>,
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let accent = theme::accent(&app.settings.accent);
    let radius = theme::radius();
    let lib = app.lib.clone();
    egui::Frame::NONE.inner_margin(egui::Margin { left: 18, right: 14, top: 10, bottom: 0 }).show(ui, |ui| {
        ui.label(RichText::new("Bands").size(24.0).strong());
        ui.label(RichText::new("Pick a band to shuffle just their songs — or mix a few bands together.").color(theme::text_3()));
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
            ui.label(RichText::new(plural(known, "band")).color(theme::text_3()).size(12.0));
        });

        merge_suggestions(app, ui);

        if app.bands_view.mixing {
            ui.add_space(4.0);
            widgets::card(ui, theme::surface_2(), 6, 8, |ui| {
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
                        .color(theme::text_3()),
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
        let dragging = app.bands_view.dragging.clone();
        // The band under the carried one, if any.
        let mut target: Option<usize> = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt("bands").show_rows(ui, cell.y + gap, rows, |ui, range| {
            if dragging.is_some() {
                edge_scroll(ui);
            }
            for r in range {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for &bi in bands.iter().skip(r * per_row).take(per_row) {
                        let b = &lib.bands[bi];
                        let sense = if b.unknown { Sense::click() } else { Sense::click_and_drag() };
                        let (rect, resp) = ui.allocate_exact_size(cell, sense);
                        let art = egui::Rect::from_min_size(rect.min, Vec2::splat(card));
                        let picked = app.bands_view.picked.contains(&b.key);
                        // By pointer position, not resp.hovered(): the shuffle button on top takes the
                        // hover, which would hide the button, which gives the hover back… (blinking).
                        let over = ui.rect_contains_pointer(rect);
                        let carried = dragging.as_deref() == Some(b.key.as_str());
                        // Half the gap counts too, so there's no dead space between cards.
                        let drop_here = dragging.is_some() && !carried && ui.rect_contains_pointer(rect.expand(gap / 2.0));
                        if drop_here {
                            target = Some(bi);
                            ui.painter().rect_filled(rect.expand(5.0), radius + 3, theme::surface());
                            if !b.unknown {
                                ui.painter().rect_stroke(rect.expand(5.0), radius + 3, (2.0, accent.main), egui::StrokeKind::Inside);
                            }
                        } else if (over && dragging.is_none()) || picked {
                            ui.painter().rect_filled(rect.expand(5.0), radius + 3, if picked { accent.main.gamma_multiply(0.25) } else { theme::surface() });
                        }
                        widgets::mosaic(ui, &mut app.images, &b.covers, art, &b.key, radius);
                        if picked {
                            ui.painter().circle_filled(art.right_top() + Vec2::new(-16.0, 16.0), 11.0, accent.main);
                            ui.painter().text(art.right_top() + Vec2::new(-16.0, 16.0), Align2::CENTER_CENTER, "✓", FontId::proportional(13.0), Color32::WHITE);
                        }
                        // Shuffle button on hover.
                        if over && !app.bands_view.mixing && dragging.is_none() {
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
                        widgets::clipped_text(ui, name_rect, &b.name, FontId::proportional(13.5), theme::text());
                        let mut meta = plural(b.tracks.len(), "song");
                        if b.listens > 0 {
                            meta += &format!(" · {} plays", actions::fmt_num(b.listens as usize));
                        }
                        meta += &format!(" · ★ {:.1}", b.rating);
                        let meta_rect = egui::Rect::from_min_size(name_rect.left_bottom(), Vec2::new(card, 16.0));
                        widgets::clipped_text(ui, meta_rect, &meta, FontId::proportional(11.5), theme::text_3());
                        if carried {
                            ui.painter().rect_filled(rect.expand(5.0), radius + 3, theme::bg().gamma_multiply(0.6));
                        }
                        if resp.drag_started() && !b.unknown && !app.bands_view.mixing {
                            app.bands_view.dragging = Some(b.key.clone());
                        }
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
                        // No name tooltip while carrying, or under a dialog: after resting on the drop
                        // target it would pop up on letting go (a new dialog doesn't block the pointer
                        // on its first frame) and then stay over the merge dialog.
                        let resp = if dragging.is_none() && !app.dialogs.is_open() { resp.on_hover_text(&b.name) } else { resp };
                        resp.context_menu(|ui| actions::band_menu(app, ui, &key));
                    }
                });
                ui.add_space(gap - ui.spacing().item_spacing.y);
            }
        });
        if let Some(from) = dragging {
            drop_band(app, ui.ctx(), &lib, &from, target);
        }
    });
}

/// While a band is carried: a label follows the pointer, saying what letting go would do. Letting
/// go on another band asks before merging; anywhere else (or Esc) puts it back.
fn drop_band(app: &mut App, ctx: &egui::Context, lib: &crate::model::Library, from: &str, target: Option<usize>) {
    let target = target.map(|bi| &lib.bands[bi]);
    let (down, released, esc) = ctx.input(|i| (i.pointer.primary_down(), i.pointer.primary_released(), i.key_pressed(egui::Key::Escape)));
    let Some(f) = lib.band(from).filter(|_| down && !esc) else {
        app.bands_view.dragging = None;
        if let Some(t) = target.filter(|t| released && !esc && !t.unknown && lib.band(from).is_some()) {
            app.dialogs.push(Dialog::MergeConfirm { from: from.to_string(), into: t.key.clone() });
        }
        return;
    };
    let Some(p) = ctx.input(|i| i.pointer.interact_pos()) else { return };
    let refused = target.is_some_and(|t| t.unknown);
    let sub = match target {
        Some(t) if t.unknown => "Songs without a band can't take in another band".to_string(),
        Some(t) => format!("Merge into {}", t.name),
        None => "Drop it on another band to merge them".to_string(),
    };
    ctx.set_cursor_icon(if refused { egui::CursorIcon::NotAllowed } else { egui::CursorIcon::Grabbing });
    egui::Area::new(egui::Id::unique("band-drag-ghost"))
        .order(egui::Order::Tooltip)
        .fixed_pos(p + Vec2::new(12.0, -14.0))
        .interactable(false)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).fill(theme::surface_3()).inner_margin(egui::Margin::symmetric(8, 6)).show(ui, |ui| {
                ui.set_max_width(280.0);
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::hover());
                    widgets::mosaic(ui, &mut app.images, &f.covers, r, &f.key, 4);
                    ui.vertical(|ui| {
                        ui.add(egui::Label::new(RichText::new(&f.name).strong()).truncate());
                        let color = if refused { theme::warn() } else { theme::text_3() };
                        ui.add(egui::Label::new(RichText::new(sub).size(11.5).color(color)).truncate());
                    });
                });
            });
        });
}

/// Holding a carried band near the top or bottom edge of the grid scrolls it, faster the closer.
fn edge_scroll(ui: &Ui) {
    let Some(p) = ui.ctx().pointer_hover_pos() else { return };
    let view = ui.clip_rect();
    if !view.x_range().contains(p.x) {
        return;
    }
    let zone = 48.0;
    let push = if p.y < view.top() + zone {
        (view.top() + zone - p.y) / zone
    } else if p.y > view.bottom() - zone {
        -(p.y - view.bottom() + zone) / zone
    } else {
        return;
    };
    let dt = ui.input(|i| i.stable_dt).min(0.05);
    ui.scroll_with_delta_animation(Vec2::new(0.0, push.clamp(-1.0, 1.0) * 900.0 * dt), egui::style::ScrollAnimation::none());
    ui.ctx().request_repaint();
}

fn merge_suggestions(app: &mut App, ui: &mut Ui) {
    let list = app.lib.merge_suggestions(&app.prefs.dismissed_merges);
    if list.is_empty() {
        return;
    }
    ui.add_space(6.0);
    widgets::card(ui, theme::surface(), 6, 10, |ui| {
        ui.label(RichText::new(format!("✨ {} that look like typos", plural(list.len(), "band name"))).strong());
        ui.label(
            RichText::new("Merging shows the songs under one band. Your files are not renamed, and you can undo it in Settings.")
                .color(theme::text_3())
                .size(12.0),
        );
        let shown = if app.bands_view.show_all_merges { list.len() } else { list.len().min(3) };
        for (from, into) in list.iter().take(shown) {
            let (Some(f), Some(i)) = (app.lib.band(from), app.lib.band(into)) else { continue };
            ui.horizontal(|ui| {
                ui.label(RichText::new(&f.name).strong());
                ui.label(RichText::new(format!("({}) looks like", plural(f.tracks.len(), "song"))).color(theme::text_3()));
                ui.label(RichText::new(&i.name).strong());
                ui.label(RichText::new(format!("({})", plural(i.tracks.len(), "song"))).color(theme::text_3()));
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
