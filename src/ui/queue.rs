//! The play queue panel (right side): reorder by dragging, remove, jump.

use super::actions::{self, plural};
use super::theme;
use super::widgets::{self, fmt_time};
use super::App;
use crate::player::{Item, Status};
use egui::{Align2, FontId, Pos2, Rect, RichText, Sense, Vec2};

const ROW: f32 = 40.0;

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let accent = theme::accent(&app.settings.accent);
    egui::Panel::right("queue")
        .resizable(true)
        .default_size(app.prefs.queue_width)
        .size_range(240.0..=520.0)
        .frame(egui::Frame::NONE.fill(theme::BG_SIDE).inner_margin(egui::Margin::symmetric(10, 10)))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Queue").size(16.0).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::icon_button(ui, "✕", "Close queue", 13.0, None).clicked() {
                        app.prefs.queue_open = false;
                        app.save_prefs();
                    }
                    let upcoming = app.player.index.map(|i| app.player.queue.len().saturating_sub(i + 1)).unwrap_or(0);
                    if upcoming > 0 && ui.small_button("Clear").on_hover_text("Remove the songs after the current one").clicked() {
                        app.player.clear_upcoming();
                    }
                });
            });
            if let Some(c) = &app.player.context {
                ui.label(RichText::new(format!("Playing from {}", c.label)).color(theme::TEXT_3).size(12.0));
            }
            let n = app.player.queue.len();
            if n == 0 {
                ui.add_space(30.0);
                ui.vertical_centered(|ui| ui.label(RichText::new("Nothing playing yet.").color(theme::TEXT_3)));
                return;
            }
            let upcoming = app.player.index.map(|i| n.saturating_sub(i + 1)).unwrap_or(n);
            ui.label(RichText::new(format!("{} up next", plural(upcoming, "song"))).color(theme::TEXT_3).size(12.0));
            ui.add_space(4.0);
            let current = app.player.index;
            let lib = app.lib.clone();
            let mut remove = None;
            let mut jump = None;
            let mut moved: Option<(usize, usize)> = None;
            let scroll_to_current = app.queue_scroll;
            app.queue_scroll = false;
            let pointer = ui.input(|i| i.pointer.interact_pos());
            let mut area = egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt("queue-list");
            if scroll_to_current {
                if let Some(c) = current {
                    area = area.vertical_scroll_offset((c as f32 * ROW - 40.0).max(0.0));
                }
            }
            // Rows touch (no gap), so a row is exactly ROW tall — the drop maths relies on it.
            ui.spacing_mut().item_spacing.y = 0.0;
            let released = ui.input(|i| i.pointer.any_released());
            let mut drop_at: Option<usize> = None;
            let mut list_rect = Rect::NOTHING;
            area.show_rows(ui, ROW, n, |ui, range| {
                let top = ui.cursor().top() - range.start as f32 * ROW;
                list_rect = ui.clip_rect();
                // Where the dragged song would land: the gap nearest the pointer.
                let target = |p: Pos2| (((p.y - top) / ROW).round().max(0.0) as usize).min(n);
                if let (Some(_), Some(p)) = (app.queue_drag, pointer) {
                    let to = target(p);
                    let y = top + to as f32 * ROW;
                    let clip = ui.clip_rect();
                    ui.painter().with_clip_rect(clip).hline(clip.left() + 2.0..=clip.right() - 2.0, y, (3.0, accent.main));
                    ui.painter().with_clip_rect(clip).circle_filled(Pos2::new(clip.left() + 4.0, y), 4.0, accent.main);
                    if released {
                        drop_at = Some(to);
                    }
                }
                for i in range {
                    let q = &app.player.queue[i];
                    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW), Sense::click_and_drag());
                    let is_cur = Some(i) == current;
                    let past = current.is_some_and(|c| i < c);
                    if is_cur {
                        ui.painter().rect_filled(rect, 5, accent.main.gamma_multiply(0.22));
                    } else if resp.hovered() {
                        ui.painter().rect_filled(rect, 5, theme::HOVER);
                    }
                    let (title, band) = actions::item_title(&lib, &q.item);
                    let (key, dur) = match &q.item {
                        Item::Local { id } => (
                            lib.track(*id).filter(|t| t.has_cover).map(|_| super::images::ImgKey::Thumb(*id)),
                            lib.track(*id).map(|t| t.duration).unwrap_or(0.0),
                        ),
                        Item::Online(o) => (o.thumbnail.clone().map(super::images::ImgKey::Web), o.duration.unwrap_or(0.0)),
                    };
                    let art = Rect::from_min_size(rect.left_top() + Vec2::new(4.0, 4.0), Vec2::splat(32.0));
                    widgets::image_or_placeholder(ui, &mut app.images, key, art, &title, 3);
                    let text_x = art.right() + 8.0;
                    let right = rect.right() - 6.0;
                    let tcol = if is_cur { accent.text } else if past { theme::TEXT_3 } else { theme::TEXT };
                    widgets::clipped_text(ui, Rect::from_min_max(Pos2::new(text_x, rect.top() + 3.0), Pos2::new(right - 44.0, rect.top() + 21.0)), &title, FontId::proportional(13.0), tcol);
                    widgets::clipped_text(ui, Rect::from_min_max(Pos2::new(text_x, rect.top() + 20.0), Pos2::new(right - 44.0, rect.bottom() - 3.0)), &band, FontId::proportional(11.5), theme::TEXT_3);
                    if is_cur {
                        let icon = if app.player.status == Status::Playing { "▶" } else { "❚❚" };
                        ui.painter().text(Pos2::new(right, rect.center().y), Align2::RIGHT_CENTER, icon, FontId::proportional(12.0), accent.text);
                    } else if resp.hovered() {
                        let x = Rect::from_center_size(Pos2::new(right - 8.0, rect.center().y), Vec2::splat(20.0));
                        let xr = ui.interact(x, ui.scope_id().with(("rm", q.qid)), Sense::click());
                        ui.painter().text(x.center(), Align2::CENTER_CENTER, "✕", FontId::proportional(12.0), if xr.hovered() { theme::TEXT } else { theme::TEXT_3 });
                        if xr.on_hover_text("Remove from queue").clicked() {
                            remove = Some(i);
                        }
                    } else {
                        ui.painter().text(Pos2::new(right, rect.center().y), Align2::RIGHT_CENTER, fmt_time(dur), FontId::proportional(11.0), theme::TEXT_3);
                    }
                    if resp.double_clicked() {
                        jump = Some(i);
                    }
                    if resp.drag_started() {
                        app.queue_drag = Some(i);
                    }
                    if app.queue_drag == Some(i) {
                        // The song being moved stays dimmed in its old place.
                        ui.painter().rect_filled(rect, 5, theme::BG_SIDE.gamma_multiply(0.7));
                    }
                    let resp = if app.queue_drag.is_some() { resp.on_hover_cursor(egui::CursorIcon::Grabbing) } else { resp };
                    resp.on_hover_text("Double-click to play · drag to reorder").context_menu(|ui| {
                        if ui.button("▶  Play now").clicked() {
                            jump = Some(i);
                            ui.close();
                        }
                        if ui.button("✕  Remove from queue").clicked() {
                            remove = Some(i);
                            ui.close();
                        }
                    });
                }
            });
            // Finish a drag: move the song to where it was dropped.
            if let Some(from) = app.queue_drag {
                if let Some(to) = drop_at {
                    let to = if to > from { to - 1 } else { to };
                    moved = Some((from, to));
                    app.queue_drag = None;
                } else if released || !ui.input(|i| i.pointer.primary_down()) {
                    app.queue_drag = None;
                } else if let Some(p) = pointer {
                    // A copy of the song follows the pointer…
                    if let Some(q) = app.player.queue.get(from) {
                        let (title, band) = actions::item_title(&lib, &q.item);
                        egui::Area::new(egui::Id::unique("queue-drag-ghost"))
                            .order(egui::Order::Tooltip)
                            .fixed_pos(p + Vec2::new(12.0, -14.0))
                            .interactable(false)
                            .show(ui.ctx(), |ui| {
                                egui::Frame::popup(ui.style()).fill(theme::SURFACE_3).inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| {
                                    ui.set_max_width(260.0);
                                    ui.add(egui::Label::new(RichText::new(title).strong()).truncate());
                                    ui.add(egui::Label::new(RichText::new(band).size(11.5).color(theme::TEXT_3)).truncate());
                                });
                            });
                    }
                    // …and the list scrolls when it's dragged near the top or bottom edge.
                    let edge = 36.0;
                    let speed = if p.y < list_rect.top() + edge {
                        (list_rect.top() + edge - p.y).min(edge) / 3.0
                    } else if p.y > list_rect.bottom() - edge {
                        -(p.y - (list_rect.bottom() - edge)).min(edge) / 3.0
                    } else {
                        0.0
                    };
                    if speed != 0.0 {
                        ui.scroll_with_delta(Vec2::new(0.0, speed));
                        ui.ctx().request_repaint();
                    }
                }
            }
            if let Some(i) = jump {
                app.player.jump(i);
            }
            if let Some(i) = remove {
                app.player.remove_at(i);
            }
            if let Some((from, to)) = moved {
                app.player.move_item(from, to);
            }
        });
}
