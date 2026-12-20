//! The mini player: the playing song, previous / play / next, the seek bar, volume, the radio,
//! and two drop-downs (the queue, with "find in queue", and the visualizer, from the ⋯ menu).
//! The window shrinks to fit and grows downward when a drop-down opens.

use super::actions::{self, plural};
use super::playerbar;
use super::theme;
use super::widgets::{self, icon_button};
use super::App;
use crate::model::norm;
use egui::{FontId, Pos2, Rect, RichText, Sense, Ui, Vec2, ViewportCommand, WindowLevel};

pub const DEFAULT_WIDTH: f32 = 460.0;
const MIN_WIDTH: f32 = 380.0;
const QUEUE_H: f32 = 260.0;
const VIZ_H: f32 = 150.0;
/// The full window's smallest size (also set in main.rs).
pub const FULL_MIN: Vec2 = Vec2::new(560.0, 420.0);
/// No real limit; the viewport commands can't clear one, only raise it.
const NO_MAX: Vec2 = Vec2::splat(16384.0);

#[derive(Default)]
pub struct Mini {
    /// The (height, zoom) the window was last fitted to; None until the first fit.
    fitted: Option<(f32, f32)>,
    /// "Find in queue", while its box is open.
    find: Option<Find>,
}

/// Typing jumps the queue to the first song whose title or band contains the text; nothing
/// is hidden. Enter / Shift+Enter step through the matches, Ctrl+Enter plays the one found.
#[derive(Default)]
struct Find {
    query: String,
    focus: bool,
    /// Queue positions that match, and which of them is shown.
    matches: Vec<usize>,
    at: usize,
    /// (query, queue version) the matches were worked out for.
    key: (String, u64),
}

/// Opens the queue drop-down (if needed) with the find box focused.
pub fn start_find(app: &mut App) {
    if !app.prefs.mini_queue {
        toggle_queue(app);
    }
    app.mini.find.get_or_insert_with(Find::default).focus = true;
}

fn close_find(app: &mut App) {
    app.mini.find = None;
    app.queue_mark = None;
}

/// Brings the shown match into view and outlines it.
fn show_match(app: &mut App) {
    let Some(f) = &app.mini.find else { return };
    let hit = f.matches.get(f.at).copied();
    app.queue_mark = hit.and_then(|i| app.player.shown_queue().get(i)).map(|q| q.qid);
    if hit.is_some() {
        app.queue_reveal = hit;
    }
}

/// Works the matches out again if the text or the queue changed. Returns true if it did.
fn update_matches(app: &mut App) -> bool {
    let version = app.player.queue_version;
    let Some(f) = &mut app.mini.find else { return false };
    let q = norm(f.query.trim());
    if f.key.0 == q && f.key.1 == version {
        return false;
    }
    let lib = &app.lib;
    f.matches = if q.is_empty() {
        Vec::new()
    } else {
        app.player
            .shown_queue()
            .iter()
            .enumerate()
            .filter(|(_, it)| {
                let (title, band) = actions::item_title(lib, &it.item);
                norm(&title).contains(&q) || norm(&band).contains(&q)
            })
            .map(|(i, _)| i)
            .collect()
    };
    f.at = 0;
    f.key = (q, version);
    true
}

/// The mini player's width if Playr was closed in it (so it can open straight into it).
pub fn saved_width(core: &crate::app_state::Core) -> Option<f32> {
    let json = crate::db::kv_get(&core.db.lock(), "ui").ok().flatten()?;
    let prefs: super::UiPrefs = serde_json::from_str(&json).ok()?;
    prefs.mini.then_some(prefs.mini_width.max(MIN_WIDTH))
}

/// Switches between the full window and the mini player.
pub fn toggle(app: &mut App) {
    let ctx = app.ctx.clone();
    let vp = ctx.input(|i| i.viewport().clone());
    if !app.prefs.mini {
        // Remember where the full window was, to put it back there.
        let maximized = vp.maximized == Some(true);
        if !maximized {
            if let (Some(outer), Some(inner)) = (vp.outer_rect, vp.inner_rect) {
                app.prefs.full_window = Some([outer.min.x, outer.min.y, inner.width(), inner.height()]);
            }
        }
        app.prefs.full_maximized = maximized;
        if vp.fullscreen == Some(true) {
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(false));
        }
        if maximized {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(false));
        }
        app.prefs.mini = true;
        app.mini.fitted = None;
        app.queue_scroll = app.prefs.mini_queue;
    } else {
        if let Some(inner) = vp.inner_rect {
            app.prefs.mini_width = inner.width();
        }
        app.prefs.mini = false;
        ctx.send_viewport_cmd(ViewportCommand::WindowLevel(WindowLevel::Normal));
        ctx.send_viewport_cmd(ViewportCommand::MaxInnerSize(NO_MAX));
        ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(FULL_MIN));
        match app.prefs.full_window {
            Some([x, y, w, h]) => {
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(Vec2::new(w, h).max(FULL_MIN)));
                ctx.send_viewport_cmd(ViewportCommand::OuterPosition(Pos2::new(x, y)));
            }
            None => {
                let size = Vec2::new(1280.0, 800.0);
                ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
                if let Some(m) = vp.monitor_size {
                    ctx.send_viewport_cmd(ViewportCommand::OuterPosition(((m - size) / 2.0).max(Vec2::ZERO).to_pos2()));
                }
            }
        }
        if app.prefs.full_maximized {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
        }
        app.queue_scroll = app.prefs.queue_open;
    }
    app.save_prefs();
}

/// Makes the window exactly as tall as the mini player's contents (the width stays the user's).
fn fit_window(app: &mut App, height: f32) {
    let ctx = app.ctx.clone();
    let zoom = ctx.zoom_factor();
    let height = height.ceil();
    if app.mini.fitted == Some((height, zoom)) {
        return;
    }
    let width = match app.mini.fitted {
        Some(_) => ctx.input(|i| i.viewport().inner_rect.map(|r| r.width())).unwrap_or(app.prefs.mini_width),
        None => app.prefs.mini_width,
    }
    .max(MIN_WIDTH);
    ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(Vec2::new(MIN_WIDTH, height)));
    ctx.send_viewport_cmd(ViewportCommand::MaxInnerSize(Vec2::new(NO_MAX.x, height)));
    ctx.send_viewport_cmd(ViewportCommand::InnerSize(Vec2::new(width, height)));
    let level = if app.prefs.mini_on_top { WindowLevel::AlwaysOnTop } else { WindowLevel::Normal };
    ctx.send_viewport_cmd(ViewportCommand::WindowLevel(level));
    app.mini.fitted = Some((height, zoom));
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let margin = (10 + super::skin::pad()) as f32;
    let mut content_h = 0.0;
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(theme::bg_side()).inner_margin(egui::Margin::same(margin as i8)))
        .show(ui, |ui| {
            super::skin::panel_board(ui, egui::Margin::same(margin as i8));
            let top = ui.cursor().top();
            header(app, ui, margin);
            ui.add_space(2.0);
            playerbar::seek_bar(app, ui);
            controls(app, ui);
            if app.prefs.mini_queue {
                ui.add_space(4.0);
                queue(app, ui);
            }
            if app.prefs.viz_open {
                ui.add_space(6.0);
                let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), VIZ_H), Sense::click());
                super::viz::backdrop(ui, rect);
                super::viz::draw(app, ui, rect.shrink(6.0));
                super::viz::clicks(app, resp);
            }
            // The panel fills the window, so measure where the content ended, not the panel.
            content_h = ui.cursor().top() - ui.spacing().item_spacing.y - top;
        });
    fit_window(app, content_h + 2.0 * margin);
}

/// Cover, title, and band with Save / Identify Song; ⋯ (visualizer, find in queue) and back to
/// the full window. Keep-on-top is a small pin in the corner above them.
fn header(app: &mut App, ui: &mut Ui, margin: f32) {
    let (row, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 44.0), Sense::hover());
    let buttons = ui
        .scope_builder(egui::UiBuilder::new().max_rect(row).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
            let full = icon_button(ui, "🗖", "Back to the full player (Ctrl+M)", 14.0, None);
            if full.clicked() {
                toggle(app);
            }
            pin(app, ui, Pos2::new(full.rect.center().x, row.top() - margin / 2.0 + 2.0));
            more_menu(app, ui);
        })
        .response
        .rect;
    let art = Rect::from_min_size(row.left_top(), Vec2::splat(44.0));
    let text = Rect::from_min_max(Pos2::new(art.right() + 10.0, row.top()), Pos2::new(buttons.left() - 6.0, row.bottom()));
    let radius = theme::radius().min(5);
    let Some(item) = app.player.current().map(|q| q.item.clone()) else {
        widgets::placeholder(ui, art, "", radius);
        widgets::clipped_text(ui, text.with_max_y(row.center().y + 1.0), "Nothing playing", FontId::proportional(14.0), theme::text_2());
        widgets::clipped_text(ui, text.with_min_y(row.center().y + 1.0), "Pick a band and press shuffle", FontId::proportional(12.0), theme::text_3());
        return;
    };
    let (key, seed) = playerbar::current_art(app).unwrap_or_default();
    widgets::image_or_placeholder(ui, &mut app.images, key, art, &seed, radius);
    let (title, band) = playerbar::now_playing_text(app, &item);
    let top = text.with_max_y(row.center().y + 1.0);
    widgets::clipped_text(ui, top, &title, FontId::proportional(14.5), theme::text());
    ui.interact(top, ui.scope_id().with("mini-title"), Sense::hover()).on_hover_text(if band.is_empty() { title } else { format!("{title}\n{band}") });
    let bottom = text.with_min_y(row.center().y + 1.0);
    ui.scope_builder(egui::UiBuilder::new().max_rect(bottom).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
        playerbar::song_line(app, ui, &item, &band, false);
    });
}

/// Keep on top: a small pin in the window's top corner, centred on `center`.
fn pin(app: &mut App, ui: &mut Ui, center: Pos2) {
    let accent = theme::accent(&app.settings.accent);
    let on_top = app.prefs.mini_on_top;
    let rect = Rect::from_center_size(center, Vec2::splat(14.0));
    let resp = ui.interact(rect, ui.scope_id().with("mini-pin"), Sense::click());
    let lit = ui.rect_contains_pointer(rect);
    if lit {
        ui.painter().rect_filled(rect, 3, theme::hover());
    }
    let color = match (on_top, lit) {
        (true, _) => accent.text,
        (false, true) => theme::text_2(),
        (false, false) => theme::text_3(),
    };
    let galley = ui.painter().layout_no_wrap("📌".into(), FontId::proportional(10.0), color);
    widgets::paint_ink_centered(ui, galley, rect.center(), color);
    let tip = if on_top { "Staying on top of other windows" } else { "Keep on top of other windows" };
    if resp.on_hover_text(tip).clicked() {
        app.prefs.mini_on_top = !on_top;
        app.mini.fitted = None;
        app.save_prefs();
    }
}

/// ⋯: the visualizer and "find in queue".
fn more_menu(app: &mut App, ui: &mut Ui) {
    let accent = theme::accent(&app.settings.accent);
    let resp = icon_button(ui, "⋯", "More", 15.0, None);
    egui::Popup::menu(&resp).align(egui::RectAlign::BOTTOM_END).show(|ui| {
        let viz = app.prefs.viz_open;
        let check = RichText::new(if viz { "✔" } else { "" }).color(accent.text);
        if ui.add(egui::Button::new("📶  Visualizer").right_text(check)).clicked() {
            app.prefs.viz_open = !viz;
            app.save_prefs();
        }
        if ui.add(egui::Button::new("🔍  Find in queue").shortcut_text("Ctrl+F")).clicked() {
            start_find(app);
        }
    });
}

/// The radio and the queue drop-down on the left, previous / play / next in the middle, volume
/// on the right.
fn controls(app: &mut App, ui: &mut Ui) {
    let accent = theme::accent(&app.settings.accent);
    let (row, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 36.0), Sense::hover());
    ui.scope_builder(egui::UiBuilder::new().max_rect(row).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        super::mixes::radio_button(app, ui);
        let open = app.prefs.mini_queue;
        let arrow = if open { "⏶" } else { "⏷" };
        let text = RichText::new(format!("☰  Queue  {arrow}")).size(12.5).color(if open { accent.text } else { theme::text_2() });
        let n = app.player.shown_queue().len();
        let upcoming = app.player.shown_index().map(|i| n.saturating_sub(i + 1)).unwrap_or(n);
        if ui.add(egui::Button::new(text).selected(open)).on_hover_text(format!("{} up next (Ctrl+Q)", plural(upcoming, "song"))).clicked() {
            toggle_queue(app);
        }
    });
    let buttons_w = 3.0 * 34.0 + 2.0 * ui.spacing().item_spacing.x;
    let center = Rect::from_center_size(row.center(), Vec2::new(buttons_w, row.height()));
    ui.scope_builder(egui::UiBuilder::new().max_rect(center).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
        if icon_button(ui, "⏮", "Previous", 16.0, None).clicked() {
            app.player.prev();
        }
        playerbar::play_button(app, ui);
        if icon_button(ui, "⏭", "Next", 16.0, None).clicked() {
            app.player.next();
        }
    });
    ui.scope_builder(egui::UiBuilder::new().max_rect(row).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
        let slider_w = ((row.right() - center.right()) - 50.0).clamp(40.0, 90.0);
        playerbar::volume(app, ui, false, slider_w);
    });
}

pub fn toggle_queue(app: &mut App) {
    app.prefs.mini_queue = !app.prefs.mini_queue;
    app.queue_scroll = app.prefs.mini_queue;
    app.save_prefs();
}

/// The queue drop-down: where it's playing from, Clear, and the songs.
fn queue(app: &mut App, ui: &mut Ui) {
    let w = ui.available_width();
    ui.allocate_ui(Vec2::new(w, QUEUE_H), |ui| {
        ui.set_min_size(Vec2::new(w, QUEUE_H));
        if app.mini.find.is_some() {
            find_row(app, ui);
        } else {
            let from = app.player.shown_context().map(|c| format!("Playing from {}", c.label)).unwrap_or_else(|| "Queue".into());
            widgets::split_row(
                ui,
                |ui| {
                    ui.label(RichText::new(from).size(12.0).color(theme::text_3()));
                },
                |ui| {
                    let upcoming = app.player.shown_index().map(|i| app.player.shown_queue().len().saturating_sub(i + 1)).unwrap_or(0);
                    if upcoming > 0 && ui.small_button("Clear").on_hover_text("Remove the songs after the current one").clicked() {
                        app.player.clear_upcoming();
                    }
                    if icon_button(ui, "🔍", "Find in queue (Ctrl+F)", 12.0, None).clicked() {
                        start_find(app);
                    }
                },
            );
        }
        super::queue::list(app, ui);
    });
}

/// The find box over the queue: the text, "2 / 5", and ✕ to close it.
fn find_row(app: &mut App, ui: &mut Ui) {
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if icon_button(ui, "✕", "Close (Esc)", 11.0, None).clicked() {
                close_find(app);
                return;
            }
            let Some(f) = &app.mini.find else { return };
            if !f.query.trim().is_empty() {
                let (text, color) = match f.matches.len() {
                    0 => ("no match".to_string(), theme::bad()),
                    n => (format!("{} / {n}", f.at + 1), theme::text_3()),
                };
                ui.label(RichText::new(text).size(11.5).color(color));
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let Some(f) = &mut app.mini.find else { return };
                let resp = ui.add(egui::TextEdit::singleline(&mut f.query).id_salt("mini-find").hint_text("🔍 Find in queue…").desired_width(ui.available_width()));
                if std::mem::take(&mut f.focus) {
                    let query = f.query.clone();
                    widgets::focus_select_all(ui, &resp, &query);
                }
                if widgets::escaped(ui, &resp) {
                    close_find(app);
                    return;
                }
                if resp.changed() && update_matches(app) {
                    show_match(app);
                }
                // Enter: next match, Shift+Enter: previous, Ctrl+Enter: play it.
                // (egui takes the focus away on Enter, so give it back.)
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    let mods = ui.input(|i| i.modifiers);
                    update_matches(app);
                    let Some(f) = &mut app.mini.find else { return };
                    let n = f.matches.len();
                    if n > 0 {
                        if mods.ctrl {
                            let i = f.matches[f.at];
                            app.player.jump(i);
                        } else {
                            f.at = if mods.shift { (f.at + n - 1) % n } else { (f.at + 1) % n };
                        }
                        show_match(app);
                    }
                    resp.request_focus();
                }
            });
        });
    });
}
