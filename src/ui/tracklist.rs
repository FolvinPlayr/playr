//! A fast song table: only visible rows are laid out; multi-select with the mouse (click,
//! Ctrl/Shift-click, press-and-drag up/down) and the keyboard; right-click menu; click stars
//! to rate. Dragging a song sideways picks it (or the selection) up to drop into the queue.

use super::actions::{self, Action};
use super::theme;
use super::widgets::{clipped_text, clipped_text_right, fmt_time};
use super::App;
use crate::player::Context;
use egui::{Align2, Color32, FontId, Key, Pos2, Rect, Sense, Ui, Vec2};
use std::collections::HashSet;

pub const ROW_H: f32 = 26.0;
const NUM_W: f32 = 46.0;
const RATING_W: f32 = 92.0;
const PLAYS_W: f32 = 72.0;
const TIME_W: f32 = 66.0;
const STAR: f32 = 14.0;
/// Width a hidden column shrinks to (just its "+" button).
const COLLAPSED_W: f32 = 22.0;
/// Room for the "−" that hides a column, at the right end of its header.
const MINUS_W: f32 = 16.0;

#[derive(Default)]
pub struct TrackList {
    /// Indices into the library's tracks, in display order.
    pub rows: Vec<usize>,
    pub selected: HashSet<i64>,
    anchor: Option<usize>,
    pub cursor: Option<usize>,
    pub scroll_to: Option<usize>,
    drag_from: Option<usize>,
    drag_base: HashSet<i64>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Col {
    Num,
    Title,
    Band,
    Album,
    Rating,
    Plays,
    Time,
}

impl TrackList {
    pub fn ids(&self, app: &App) -> Vec<i64> {
        let tracks = app.lib.tracks();
        self.rows.iter().filter_map(|&i| tracks.get(i).map(|t| t.id)).collect()
    }

    pub fn selected_ids(&self, app: &App) -> Vec<i64> {
        let tracks = app.lib.tracks();
        self.rows.iter().filter_map(|&i| tracks.get(i)).filter(|t| self.selected.contains(&t.id)).map(|t| t.id).collect()
    }

    fn id_at(&self, app: &App, row: usize) -> Option<i64> {
        self.rows.get(row).and_then(|&i| app.lib.tracks().get(i)).map(|t| t.id)
    }

    pub fn select(&mut self, app: &App, row: usize, ctrl: bool, shift: bool) {
        let Some(id) = self.id_at(app, row) else { return };
        if shift {
            if let Some(a) = self.anchor {
                if !ctrl {
                    self.selected.clear();
                }
                for r in a.min(row)..=a.max(row) {
                    if let Some(id) = self.id_at(app, r) {
                        self.selected.insert(id);
                    }
                }
                self.cursor = Some(row);
                return;
            }
        }
        if ctrl {
            if !self.selected.remove(&id) {
                self.selected.insert(id);
            }
        } else {
            self.selected.clear();
            self.selected.insert(id);
        }
        self.anchor = Some(row);
        self.cursor = Some(row);
    }

    pub fn select_all(&mut self, app: &App) {
        self.selected = self.ids(app).into_iter().collect();
    }

    /// Keyboard navigation (when no text field has focus).
    fn keys(&mut self, app: &mut App, ui: &Ui, visible_rows: usize, ctx: &Context) {
        if ui.ctx().egui_wants_keyboard_input() || app.dialogs.is_open() || self.rows.is_empty() {
            return;
        }
        let (up, down, pgup, pgdn, home, end, enter, shift) = ui.input(|i| {
            (
                i.key_pressed(Key::ArrowUp) && !i.modifiers.ctrl,
                i.key_pressed(Key::ArrowDown) && !i.modifiers.ctrl,
                i.key_pressed(Key::PageUp),
                i.key_pressed(Key::PageDown),
                i.key_pressed(Key::Home),
                i.key_pressed(Key::End),
                i.key_pressed(Key::Enter),
                i.modifiers.shift,
            )
        });
        let n = self.rows.len();
        let cur = self.cursor.unwrap_or(0);
        let page = visible_rows.saturating_sub(1).max(1);
        let target = if up {
            Some(if self.cursor.is_none() { 0 } else { cur.saturating_sub(1) })
        } else if down {
            Some(if self.cursor.is_none() { 0 } else { (cur + 1).min(n - 1) })
        } else if pgup {
            Some(cur.saturating_sub(page))
        } else if pgdn {
            Some((cur + page).min(n - 1))
        } else if home {
            Some(0)
        } else if end {
            Some(n - 1)
        } else {
            None
        };
        if let Some(t) = target {
            self.select(app, t, false, shift);
            self.scroll_to = Some(t);
        }
        if enter {
            if let Some(c) = self.cursor {
                app.actions.push(Action::PlayFrom { ids: self.ids(app), start: c, ctx: Some(ctx.clone()) });
            }
        }
    }
}

impl Col {
    /// Name used to remember hidden columns.
    pub fn key(self) -> &'static str {
        match self {
            Col::Num => "num",
            Col::Title => "title",
            Col::Band => "band",
            Col::Album => "album",
            Col::Rating => "rating",
            Col::Plays => "plays",
            Col::Time => "time",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Col::Num => "#",
            Col::Title => "TITLE",
            Col::Band => "BAND",
            Col::Album => "ALBUM",
            Col::Rating => "RATING",
            Col::Plays => "PLAYS",
            Col::Time => "TIME",
        }
    }

    fn right_aligned(self) -> bool {
        matches!(self, Col::Num | Col::Plays | Col::Time)
    }

    /// Where a cell's text goes: every column but "#" keeps its right end free for the
    /// header's "−", so right-aligned values line up with their name, not under the "−".
    fn text_rect(self, cell: Rect) -> Rect {
        if self.right_aligned() && self != Col::Num {
            cell.with_max_x(cell.right() - MINUS_W)
        } else {
            cell
        }
    }
}

/// Column layout: (column, width, hidden). Hidden columns shrink to a "+" slot and the text
/// columns (title, band, album) share the space that frees up.
fn columns(width: f32, show_band: bool, hidden: &HashSet<String>) -> Vec<(Col, f32, bool)> {
    let is_hidden = |c: Col| hidden.contains(c.key());
    let mut flex_cols = vec![(Col::Title, 0.44)];
    if show_band {
        flex_cols.push((Col::Band, 0.30));
        flex_cols.push((Col::Album, 0.26));
    } else {
        flex_cols.push((Col::Album, 0.36));
    }
    let fixed_cols = [(Col::Rating, RATING_W), (Col::Plays, PLAYS_W), (Col::Time, TIME_W)];
    let used: f32 = NUM_W
        + 12.0
        + fixed_cols.iter().map(|&(c, w)| if is_hidden(c) { COLLAPSED_W } else { w }).sum::<f32>()
        + flex_cols.iter().filter(|(c, _)| is_hidden(*c)).count() as f32 * COLLAPSED_W;
    let weight: f32 = flex_cols.iter().filter(|(c, _)| !is_hidden(*c)).map(|(_, w)| w).sum();
    let flex = (width - used).max(80.0);
    let mut cols = vec![(Col::Num, NUM_W, false)];
    for (c, w) in flex_cols {
        cols.push(if is_hidden(c) { (c, COLLAPSED_W, true) } else { (c, flex * w / weight.max(0.01), false) });
    }
    for (c, w) in fixed_cols {
        cols.push(if is_hidden(c) { (c, COLLAPSED_W, true) } else { (c, w, false) });
    }
    cols
}

fn sort_key(col: Col) -> Option<&'static str> {
    match col {
        Col::Title => Some("title"),
        Col::Band => Some("band"),
        Col::Album => Some("album"),
        Col::Rating => Some("rating"),
        Col::Plays => Some("listens"),
        Col::Time => Some("length"),
        _ => None,
    }
}

/// Draws the header + rows. Returns a sort key if a column header was clicked.
pub fn show(app: &mut App, ui: &mut Ui, list: &mut TrackList, ctx: &Context, show_band: bool, sort: &(String, bool)) -> Option<String> {
    let accent = theme::accent(&app.settings.accent);
    let mut clicked_sort = None;
    let width = ui.available_width();
    let cols = columns(width, show_band, &app.prefs.hidden_cols);

    // Header: click a name to sort, "−" to hide the column, "+" to bring it back.
    let (head, _) = ui.allocate_exact_size(Vec2::new(width, 24.0), Sense::hover());
    ui.painter().line_segment([head.left_bottom(), head.right_bottom()], (1.0, theme::border()));
    let mut x = head.left() + 6.0;
    let mut toggle: Option<Col> = None;
    let font = FontId::proportional(11.0);
    for &(col, w, hidden) in &cols {
        let cell = Rect::from_min_size(Pos2::new(x, head.top()), Vec2::new(w - 8.0, head.height()));
        x += w;
        let name = col.label().to_lowercase();
        let name = format!("{}{}", name[..1].to_uppercase(), &name[1..]);
        if hidden {
            let b = Rect::from_center_size(Pos2::new(cell.left() + 7.0, cell.center().y), Vec2::splat(16.0));
            let resp = ui.interact(b, ui.scope_id().with(("show-col", col.key())), Sense::click());
            let color = if resp.hovered() { accent.text } else { theme::text_3() };
            ui.painter().text(b.center(), Align2::CENTER_CENTER, "+", FontId::proportional(14.0), color);
            if resp.on_hover_text(format!("Show {name}")).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                toggle = Some(col);
            }
            continue;
        }
        let key = sort_key(col);
        let active = key.is_some_and(|k| k == sort.0);
        let text = if active { format!("{} {}", col.label(), if sort.1 { "▾" } else { "▴" }) } else { col.label().to_string() };
        let color = if active { accent.text } else { theme::text_3() };
        // The "−" always sits at the right end of the column.
        let mut label_rect = col.text_rect(cell);
        if col != Col::Num {
            if !col.right_aligned() {
                label_rect.max.x -= MINUS_W;
            }
            let minus = Rect::from_center_size(Pos2::new(cell.right() - 7.0, cell.center().y), Vec2::splat(16.0));
            let resp = ui.interact(minus, ui.scope_id().with(("hide-col", col.key())), Sense::click());
            let color = if resp.hovered() { accent.text } else { theme::text_3().gamma_multiply(0.7) };
            ui.painter().text(minus.center(), Align2::CENTER_CENTER, "−", FontId::proportional(14.0), color);
            if resp.on_hover_text(format!("Hide {name} to save space")).on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                toggle = Some(col);
            }
        }
        if col.right_aligned() {
            clipped_text_right(ui, label_rect, &text, font.clone(), color);
        } else {
            clipped_text(ui, label_rect, &text, font.clone(), color);
        }
        if let Some(k) = key {
            let resp = ui.interact(label_rect, ui.scope_id().with(("sort", k)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            if resp.clicked() {
                clicked_sort = Some(k.to_string());
            }
        }
    }
    if let Some(col) = toggle {
        let hidden = &mut app.prefs.hidden_cols;
        if !hidden.remove(col.key()) {
            hidden.insert(col.key().to_string());
        }
        app.save_prefs();
    }

    let n = list.rows.len();
    let visible_rows = (ui.available_height() / ROW_H) as usize;
    list.keys(app, ui, visible_rows, ctx);

    let mut scroll = egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt("tracklist");
    if let Some(t) = list.scroll_to.take() {
        // Keep the target row in view (centre it if it's far away).
        let state = egui::scroll_area::State::load(ui.ctx(), ui.scope_id().with("tracklist"));
        let offset = state.map(|s| s.unclamped_offset().y).unwrap_or(0.0);
        let view_h = ui.available_height();
        let top = t as f32 * ROW_H;
        if top < offset || top + ROW_H > offset + view_h {
            scroll = scroll.vertical_scroll_offset((top - view_h / 2.0).max(0.0));
        }
    }
    let playing_id = app.player.current_track_id();
    let pointer = ui.input(|i| i.pointer.interact_pos());
    let primary_down = ui.input(|i| i.pointer.primary_down());
    let mods = ui.input(|i| i.modifiers);
    let lib = app.lib.clone();
    let tracks = lib.tracks();

    // Rows touch (no gap), so a row is exactly ROW_H tall — drag-select maths relies on it.
    ui.spacing_mut().item_spacing.y = 0.0;
    scroll.show_rows(ui, ROW_H, n, |ui, range| {
        let first_top = ui.cursor().top();
        let start = range.start;
        // Press-and-drag selection: extend from where the drag started to the row under the pointer.
        if let (Some(from), Some(p)) = (list.drag_from, pointer) {
            if primary_down {
                let row = start as isize + ((p.y - first_top) / ROW_H).floor() as isize;
                let row = row.clamp(0, n as isize - 1) as usize;
                list.selected = list.drag_base.clone();
                for r in from.min(row)..=from.max(row) {
                    if let Some(id) = list.id_at(app, r) {
                        list.selected.insert(id);
                    }
                }
                list.cursor = Some(row);
                let clip = ui.clip_rect();
                if !clip.x_range().contains(p.x) {
                    // Dragged out of the list (towards the queue): carry what's selected.
                    app.song_drag = Some(actions::locals(&list.selected_ids(app)));
                    list.drag_from = None;
                } else if p.y < clip.top() + 20.0 {
                    // Scroll when dragging past the edges.
                    ui.scroll_with_delta(Vec2::new(0.0, 8.0));
                } else if p.y > clip.bottom() - 20.0 {
                    ui.scroll_with_delta(Vec2::new(0.0, -8.0));
                }
            } else {
                list.drag_from = None;
            }
        }
        for row in range {
            let Some(t) = list.rows.get(row).and_then(|&i| tracks.get(i)) else { continue };
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, ROW_H), Sense::click_and_drag());
            let selected = list.selected.contains(&t.id);
            let playing = playing_id == Some(t.id);
            let painter = ui.painter();
            if selected {
                painter.rect_filled(rect, 3, accent.main.gamma_multiply(0.28));
            } else if resp.hovered() {
                painter.rect_filled(rect, 3, theme::hover());
            } else if row % 2 == 1 {
                painter.rect_filled(rect, 0, Color32::from_white_alpha(3));
            }
            if list.cursor == Some(row) && ui.memory(|m| m.focused().is_none()) {
                painter.rect_stroke(rect.shrink(0.5), 3, (1.0, accent.main.gamma_multiply(0.5)), egui::StrokeKind::Inside);
            }
            let title_color = if playing { accent.text } else { theme::text() };
            let font = FontId::proportional(13.0);
            let small = FontId::proportional(12.5);
            let mut x = rect.left() + 6.0;
            let mut rating_rect = Rect::NOTHING;
            for &(col, w, hidden) in &cols {
                let r = Rect::from_min_size(Pos2::new(x, rect.top()), Vec2::new(w - 8.0, ROW_H));
                x += w;
                if hidden {
                    continue;
                }
                let r = col.text_rect(r);
                match col {
                    Col::Num => {
                        if playing {
                            let icon = if app.player.status == crate::player::Status::Playing { "▶" } else { "❚❚" };
                            ui.painter().text(r.right_center(), Align2::RIGHT_CENTER, icon, FontId::proportional(11.0), accent.text);
                        } else {
                            clipped_text_right(ui, r, &(row + 1).to_string(), small.clone(), theme::text_3());
                        }
                    }
                    Col::Title => {
                        let mut title = t.title.clone();
                        if !matches!(t.ext.as_str(), "mp3") {
                            title = format!("{title}  ·  {}", t.ext.to_uppercase());
                        }
                        clipped_text(ui, r, &title, font.clone(), title_color)
                    }
                    Col::Band => clipped_text(ui, r, &t.band, small.clone(), theme::text_2()),
                    Col::Album => clipped_text(ui, r, t.album.as_deref().unwrap_or(""), small.clone(), theme::text_3()),
                    Col::Rating => {
                        rating_rect = r;
                        let hover_star = pointer
                            .filter(|p| r.contains(*p) && resp.hovered())
                            .map(|p| (((p.x - r.left()) / STAR).floor() as i32 + 1).clamp(1, 5));
                        for s in 0..5 {
                            let filled = match hover_star {
                                Some(h) => s < h,
                                None => t.stats.rating >= s as f64 + 0.75,
                            };
                            let half = hover_star.is_none() && !filled && t.stats.rating >= s as f64 + 0.25;
                            let c = if filled {
                                theme::star()
                            } else if half {
                                theme::star().gamma_multiply(0.55)
                            } else {
                                Color32::from_rgb(0x34, 0x3a, 0x46)
                            };
                            let pos = Pos2::new(r.left() + s as f32 * STAR + STAR / 2.0, r.center().y);
                            ui.painter().text(pos, Align2::CENTER_CENTER, "★", FontId::proportional(12.0), c);
                        }
                    }
                    Col::Plays => {
                        let s = if t.stats.listens > 0 { t.stats.listens.to_string() } else { "–".into() };
                        clipped_text_right(ui, r, &s, small.clone(), theme::text_3())
                    }
                    Col::Time => clipped_text_right(ui, r, &fmt_time(t.duration), small.clone(), theme::text_3()),
                }
            }

            if resp.drag_started() && !mods.shift {
                // Sideways = pick songs up for the queue; up/down = select a range.
                let sideways = match (ui.input(|i| i.pointer.press_origin()), pointer) {
                    (Some(o), Some(p)) => (p.x - o.x).abs() > (p.y - o.y).abs(),
                    _ => false,
                };
                if sideways {
                    if !selected {
                        list.select(app, row, mods.ctrl, false);
                    }
                    app.song_drag = Some(actions::locals(&list.selected_ids(app)));
                } else {
                    list.drag_from = Some(row);
                    list.drag_base = if mods.ctrl { list.selected.clone() } else { HashSet::new() };
                }
            }
            if resp.clicked() {
                let star = resp
                    .interact_pointer_pos()
                    .filter(|p| rating_rect.contains(*p) && p.x < rating_rect.left() + STAR * 5.0)
                    .map(|p| (((p.x - rating_rect.left()) / STAR).floor() as i32 + 1).clamp(1, 5));
                if let Some(s) = star {
                    let ids = if selected && list.selected.len() > 1 { list.selected_ids(app) } else { vec![t.id] };
                    app.actions.push(Action::Rate { ids, rating: Some(s as f64) });
                } else {
                    list.select(app, row, mods.ctrl, mods.shift);
                }
            }
            if resp.double_clicked() {
                app.actions.push(Action::PlayFrom { ids: list.ids(app), start: row, ctx: Some(ctx.clone()) });
            }
            if resp.secondary_clicked() && !selected {
                list.select(app, row, false, false);
            }
            let tip_needed = resp.hovered() && rating_rect.contains(pointer.unwrap_or(Pos2::ZERO));
            let resp = if tip_needed {
                resp.on_hover_text(format!("Rating {:.1} — click to set", t.stats.rating))
            } else {
                resp
            };
            resp.context_menu(|ui| {
                ui.set_min_width(220.0);
                let ids = list.selected_ids(app);
                let ids = if ids.is_empty() { vec![t.id] } else { ids };
                let all = list.ids(app);
                actions::track_menu(app, ui, &ids, Some((&all, ctx.clone())));
            });
        }
    });
    clicked_sort
}
