//! A fast song table: only visible rows are laid out; multi-select with the mouse (click,
//! Ctrl/Shift-click, press-and-drag up/down) and the keyboard; right-click menu; click stars
//! to rate. Dragging a song sideways picks it (or the selection) up to drop into the queue or
//! onto a playlist in the sidebar. With covers on, each song's cover stands in for its row
//! number (click it to play); the other song lists use the same covers from here.

use super::actions::{self, Action};
use super::images::{ImgKey, Images};
use super::theme;
use super::widgets::{self, clipped_text, clipped_text_right, fmt_time};
use super::App;
use crate::player::{Context, OnlineItem, Status};
use egui::{Align2, Color32, FontId, Key, Pos2, Rect, Sense, Ui, Vec2};
use std::collections::HashSet;

pub const ROW_H: f32 = 26.0;
/// Row height while covers stand in for the row numbers.
const COVER_ROW_H: f32 = 34.0;
const COVER: f32 = 28.0;
const NUM_W: f32 = 46.0;
const RATING_W: f32 = 92.0;
const PLAYS_W: f32 = 72.0;
const TIME_W: f32 = 66.0;
const STAR: f32 = 14.0;
/// Width a hidden column shrinks to (just its "+" button).
const COLLAPSED_W: f32 = 22.0;
/// Room for the "−" that hides a column, at the right end of its header.
const MINUS_W: f32 = 16.0;
/// Narrowest a text column can be dragged to.
const MIN_TEXT_W: f32 = 56.0;

/// The text columns of a list layout and how they share the room the other columns leave,
/// until the user drags the lines between them. YouTube playlists use the "songs" shares too.
pub const SONG_TEXT: (&str, &[(Col, f32)]) = ("songs", &[(Col::Title, 0.44), (Col::Band, 0.30), (Col::Album, 0.26)]);
/// A band's own page has no band column.
const BAND_PAGE_TEXT: (&str, &[(Col, f32)]) = ("band", &[(Col::Title, 0.44), (Col::Album, 0.36)]);

#[derive(Default)]
pub struct TrackList {
    /// Indices into the library's tracks, in display order.
    pub rows: Vec<usize>,
    /// The whole list in display order, ignoring the filter: playing a song queues these, so
    /// filtering to find a song doesn't shrink the queue to the matches.
    pub all: Vec<usize>,
    pub selected: HashSet<i64>,
    anchor: Option<usize>,
    pub cursor: Option<usize>,
    pub scroll_to: Option<usize>,
    drag_from: Option<usize>,
    drag_base: HashSet<i64>,
    place: KeepPlace,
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

    /// What playing from this list queues: the whole list, not just the filter's matches.
    pub fn queue_ids(&self, app: &App) -> Vec<i64> {
        let tracks = app.lib.tracks();
        let all = if self.all.is_empty() { &self.rows } else { &self.all };
        all.iter().filter_map(|&i| tracks.get(i).map(|t| t.id)).collect()
    }

    /// Queues the whole list and starts at the song on `row`.
    fn play_from(&self, app: &App, row: usize, ctx: &Context) -> Option<Action> {
        let id = self.id_at(app, row)?;
        let ids = self.queue_ids(app);
        let start = ids.iter().position(|&x| x == id)?;
        Some(Action::PlayFrom { ids, start, ctx: Some(ctx.clone()) })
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
            if let Some(a) = self.cursor.and_then(|c| self.play_from(app, c, ctx)) {
                app.actions.push(a);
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

/// The user's share for a text column of a list layout, or `default`.
pub fn col_weight(prefs: &super::UiPrefs, layout: &str, col: Col, default: f32) -> f32 {
    prefs.col_weights.get(layout).and_then(|m| m.get(col.key())).copied().unwrap_or(default)
}

/// Narrowest a column can be dragged to: rating, plays and time keep room for their name with
/// a sort arrow and the "−" (and the rating column for its five stars).
fn min_width(ui: &Ui, col: Col) -> f32 {
    match col {
        Col::Rating | Col::Plays | Col::Time => {
            let name = ui.painter().layout_no_wrap(format!("{} ▾", col.label()), FontId::proportional(11.0), Color32::WHITE).size().x;
            let fits = name + MINUS_W + 10.0;
            if col == Col::Rating {
                fits.max(5.0 * STAR + 10.0)
            } else {
                fits
            }
        }
        _ => MIN_TEXT_W,
    }
}

/// The width of a column that has one of its own (rating, plays, time): the user's, or
/// `default`, never so narrow that its name doesn't fit.
fn col_width(ui: &Ui, prefs: &super::UiPrefs, col: Col, default: f32) -> f32 {
    prefs.col_widths.get(col.key()).copied().unwrap_or(default).max(min_width(ui, col))
}

/// The time column's width; the YouTube and hand-made playlists' lists share it.
pub fn time_width(ui: &Ui, prefs: &super::UiPrefs) -> f32 {
    col_width(ui, prefs, Col::Time, TIME_W)
}

// ---------------------------------------------------------------------------------------------
// Covers in place of row numbers (every song list: songs, YouTube playlists, custom mixes)

/// Width of the row number's column; the YouTube and hand-made playlists' lists use it too
/// while covers are on, so the covers line up on every page.
pub const COVER_COL_W: f32 = NUM_W;

/// Height of a song row: taller while covers stand in for the row numbers.
pub fn row_height(prefs: &super::UiPrefs) -> f32 {
    if prefs.song_covers {
        COVER_ROW_H
    } else {
        ROW_H
    }
}

/// The covers switch, in the header of the row number column `cell` (where "#" would be), the
/// same on every song list: it's one setting for all of them.
pub fn covers_toggle(app: &mut App, ui: &Ui, cell: Rect) {
    let on = app.prefs.song_covers;
    let rect = Rect::from_center_size(Pos2::new(cell.right() - 4.0 - COVER / 2.0, cell.center().y), Vec2::new(COVER, cell.height() - 4.0));
    let resp = ui
        .interact(rect, ui.scope_id().with("covers-toggle"), Sense::click())
        .on_hover_text(if on { "Covers: ON" } else { "Covers: OFF" })
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    if resp.hovered() && !super::skin::button(ui.painter(), rect, false) {
        ui.painter().rect_filled(rect, 4, theme::hover());
    }
    let color = if on {
        theme::accent(&app.settings.accent).text
    } else if resp.hovered() {
        theme::text_2()
    } else {
        theme::text_3()
    };
    let galley = ui.painter().layout_no_wrap("🖼".into(), FontId::proportional(13.0), color);
    widgets::paint_ink_centered(ui, galley, rect.center(), color);
    if resp.clicked() {
        app.prefs.song_covers = !on;
        app.save_prefs();
        // The list was drawn the old way this frame.
        ui.ctx().request_repaint();
    }
}

/// The cover of one of your files, if it has one.
pub fn file_cover(lib: &crate::model::Library, id: i64) -> Option<ImgKey> {
    lib.track(id).filter(|t| t.has_cover).map(|t| ImgKey::Thumb(t.id))
}

/// An online song's picture: the cover of your file of it (`local`), else its thumbnail.
pub fn online_cover(lib: &crate::model::Library, o: &OnlineItem, local: Option<i64>) -> Option<ImgKey> {
    local.and_then(|id| file_cover(lib, id)).or_else(|| o.thumbnail.clone().or_else(|| o.thumbnail_large.clone()).map(ImgKey::Web))
}

/// Draws a song's cover at the right of the row number's cell and returns where it is. On the
/// row under the pointer it shows what clicking it does (▶ play, or ❚❚ pause the playing song);
/// otherwise the playing song's cover shows whether it plays. `playing`: Some(paused) for the
/// song that's playing.
pub fn row_cover(ui: &Ui, images: &mut Images, cell: Rect, key: Option<ImgKey>, seed: &str, hovered: bool, playing: Option<bool>, accent: Color32) -> Rect {
    let rect = Rect::from_center_size(Pos2::new(cell.right() - 4.0 - COVER / 2.0, cell.center().y), Vec2::splat(COVER));
    widgets::image_or_placeholder(ui, images, key, rect, seed, 4);
    let icon = if hovered {
        let on_cover = ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| rect.contains(p));
        let icon = if playing == Some(false) { "❚❚" } else { "▶" };
        Some((icon, if on_cover { Color32::WHITE } else { Color32::from_white_alpha(190) }))
    } else {
        playing.map(|paused| (if paused { "❚❚" } else { "▶" }, accent))
    };
    if let Some((icon, color)) = icon {
        ui.painter().rect_filled(rect, 4, Color32::from_black_alpha(130));
        let size = if icon == "▶" { 12.0 } else { 10.0 };
        ui.painter().text(rect.center(), Align2::CENTER_CENTER, icon, FontId::proportional(size), color);
    }
    rect
}

/// What clicking a row's cover does, for its tooltip.
pub fn cover_tip(playing: Option<bool>) -> &'static str {
    match playing {
        None => "Play",
        Some(true) => "Resume",
        Some(false) => "Pause",
    }
}

/// Whether the player counts as paused for the covers' ▶ / ❚❚.
pub fn paused(app: &App) -> bool {
    !matches!(app.player.status, Status::Playing | Status::Loading)
}

/// Keeps the same songs in view when the row height changes (covers switched on or off).
#[derive(Default)]
pub struct KeepPlace {
    row_h: f32,
    /// How far the list was scrolled, as of the last frame.
    offset: f32,
}

impl KeepPlace {
    fn changed(&self, row_h: f32) -> bool {
        self.row_h > 0.0 && self.row_h != row_h
    }

    /// The list's ScrollArea: it doesn't glide in the frame the rows change height.
    pub fn area(&self, scroll: egui::ScrollArea, row_h: f32) -> egui::ScrollArea {
        scroll.animated(!self.changed(row_h))
    }

    /// Call first thing inside the ScrollArea. When the rows changed height, scrolls so the song
    /// at the top stays there, and has the frame drawn again with the right rows. (The scrolling
    /// is done from inside because the area applies it once it knows the list's new height: an
    /// offset set up front, past the end of the shorter list, springs back.)
    pub fn keep(&mut self, ui: &Ui, row_h: f32) {
        if self.changed(row_h) {
            let target = self.offset / self.row_h * row_h;
            ui.scroll_with_delta(Vec2::new(0.0, self.offset - target));
            ui.ctx().request_discard("rows changed height");
        }
        self.row_h = row_h;
    }

    /// Call after the ScrollArea.
    pub fn update<R>(&mut self, out: &egui::scroll_area::ScrollAreaOutput<R>) {
        self.offset = out.state.clamped_offset().y;
    }
}

/// Column layout: (column, width, hidden). Hidden columns shrink to a "+" slot and the text
/// columns (title, band, album) share the space that frees up.
fn columns(ui: &Ui, width: f32, show_band: bool, prefs: &super::UiPrefs) -> Vec<(Col, f32, bool)> {
    let is_hidden = |c: Col| prefs.hidden_cols.contains(c.key());
    let (layout, text_cols) = if show_band { SONG_TEXT } else { BAND_PAGE_TEXT };
    let share = |c: Col, w: f32| col_weight(prefs, layout, c, w);
    let fixed_cols = [(Col::Rating, RATING_W), (Col::Plays, PLAYS_W), (Col::Time, TIME_W)].map(|(c, w)| (c, col_width(ui, prefs, c, w)));
    let used: f32 = NUM_W
        + 12.0
        + fixed_cols.iter().map(|&(c, w)| if is_hidden(c) { COLLAPSED_W } else { w }).sum::<f32>()
        + text_cols.iter().filter(|(c, _)| is_hidden(*c)).count() as f32 * COLLAPSED_W;
    let weight: f32 = text_cols.iter().filter(|(c, _)| !is_hidden(*c)).map(|&(c, w)| share(c, w)).sum();
    let flex = (width - used).max(80.0);
    let mut cols = vec![(Col::Num, NUM_W, false)];
    for &(c, w) in text_cols {
        cols.push(if is_hidden(c) { (c, COLLAPSED_W, true) } else { (c, flex * share(c, w) / weight.max(0.01), false) });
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

/// A column in a list header that [`column_lines`] can resize.
pub struct HeadCol {
    pub col: Col,
    /// Its share of the room the other columns leave (title, band, album); None for a column
    /// with a width of its own (rating, plays, time).
    pub weight: Option<f32>,
    /// Where it starts and how wide it is, the gap after it included.
    pub left: f32,
    pub width: f32,
}

/// Gives column `i` of `cols` the width `wa` and the next one what's left of their two widths,
/// so the list still fills its width. The other columns keep theirs: the text columns' shares
/// are worked out again from their new widths, and rating, plays and time keep points.
fn resize(app: &mut App, layout: &str, cols: &[HeadCol], i: usize, wa: f32) {
    let (a, b) = (&cols[i], &cols[i + 1]);
    let wb = a.width + b.width - wa;
    let new_width = |c: &HeadCol| {
        if c.col == a.col {
            wa
        } else if c.col == b.col {
            wb
        } else {
            c.width
        }
    };
    let text: Vec<&HeadCol> = cols.iter().filter(|c| c.weight.is_some()).collect();
    let room: f32 = text.iter().map(|c| new_width(c)).sum();
    let sum: f32 = text.iter().filter_map(|c| c.weight).sum();
    if room > 0.0 {
        let shares = app.prefs.col_weights.entry(layout.to_string()).or_default();
        for c in &text {
            shares.insert(c.col.key().to_string(), sum * new_width(c) / room);
        }
    }
    for c in [a, b].into_iter().filter(|c| c.weight.is_none()) {
        app.prefs.col_widths.insert(c.col.key().to_string(), new_width(c));
    }
}

/// Lines between neighbouring columns of a list header (`cols` in order, hidden ones left out).
/// Dragging one trades width between the two columns next to it only, so the list still fills
/// its width; double-clicking puts the columns back. Returns where the line being dragged is,
/// so the caller can draw it down through the rows too.
pub fn column_lines(app: &mut App, ui: &Ui, head: Rect, layout: &str, cols: &[HeadCol]) -> Option<f32> {
    let accent = theme::accent(&app.settings.accent);
    let mut dragged_at = None;
    for (i, pair) in cols.windows(2).enumerate() {
        let (a, b) = (&pair[0], &pair[1]);
        // Halfway through the gap between the two cells.
        let x = a.left + a.width - 4.0;
        let hit = Rect::from_x_y_ranges(x - 4.0..=x + 4.0, head.y_range());
        let resp = ui
            .interact(hit, ui.scope_id().with(("col-line", layout, a.col.key())), Sense::click_and_drag())
            .on_hover_cursor(egui::CursorIcon::ResizeColumn)
            .on_hover_text("Drag to make the columns wider or narrower · double-click to reset");
        let active = resp.hovered() || resp.dragged();
        let color = if active { accent.text } else { theme::text_3().gamma_multiply(0.5) };
        let inset = if active { 3.0 } else { 6.0 };
        ui.painter().vline(x, head.top() + inset..=head.bottom() - inset, (1.0, color));
        if resp.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeColumn);
            dragged_at = Some(x);
            if let Some(p) = resp.interact_pointer_pos() {
                let total = a.width + b.width;
                let (min_a, min_b) = (min_width(ui, a.col).min(total / 2.0), min_width(ui, b.col).min(total / 2.0));
                let wa = (p.x + 4.0 - a.left).clamp(min_a, total - min_b);
                if (wa - a.width).abs() > 0.5 {
                    resize(app, layout, cols, i, wa);
                    // The rows were laid out with the old widths: draw again with the new ones.
                    ui.ctx().request_repaint();
                }
            }
        }
        if resp.drag_stopped() {
            app.save_prefs();
        }
        if resp.double_clicked() {
            let mut reset = app.prefs.col_weights.remove(layout).is_some();
            for c in cols.iter().filter(|c| c.weight.is_none()) {
                reset |= app.prefs.col_widths.remove(c.col.key()).is_some();
            }
            if reset {
                app.save_prefs();
                ui.ctx().request_repaint();
            }
        }
    }
    dragged_at
}

/// Draws the header + rows. Returns a sort key if a column header was clicked.
pub fn show(app: &mut App, ui: &mut Ui, list: &mut TrackList, ctx: &Context, show_band: bool, sort: &(String, bool)) -> Option<String> {
    let accent = theme::accent(&app.settings.accent);
    let mut clicked_sort = None;
    let width = ui.available_width();
    let cols = columns(ui, width, show_band, &app.prefs);
    let covers = app.prefs.song_covers;
    let row_h = row_height(&app.prefs);

    // Header: click a name to sort, "−" to hide the column, "+" to bring it back, drag the
    // lines between the columns to resize them.
    let (head, _) = ui.allocate_exact_size(Vec2::new(width, 24.0), Sense::hover());
    ui.painter().line_segment([head.left_bottom(), head.right_bottom()], (1.0, theme::border()));
    let mut x = head.left() + 6.0;
    let mut toggle: Option<Col> = None;
    let font = FontId::proportional(11.0);
    let (layout, text_defaults) = if show_band { SONG_TEXT } else { BAND_PAGE_TEXT };
    let mut head_cols = Vec::new();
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
        if col == Col::Num {
            // The covers switch stands in for the "#".
            covers_toggle(app, ui, cell);
            continue;
        }
        if let Some(&(_, default)) = text_defaults.iter().find(|(c, _)| *c == col) {
            head_cols.push(HeadCol { col, weight: Some(col_weight(&app.prefs, layout, col, default)), left: cell.left(), width: w });
        } else if col != Col::Num {
            head_cols.push(HeadCol { col, weight: None, left: cell.left(), width: w });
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
    let dragged_line = column_lines(app, ui, head, layout, &head_cols);
    if let Some(col) = toggle {
        let hidden = &mut app.prefs.hidden_cols;
        if !hidden.remove(col.key()) {
            hidden.insert(col.key().to_string());
        }
        app.save_prefs();
    }

    let n = list.rows.len();
    let visible_rows = (ui.available_height() / row_h) as usize;
    list.keys(app, ui, visible_rows, ctx);

    let offset = list.place.offset;
    let mut scroll = list.place.area(egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt("tracklist"), row_h);
    if let Some(t) = list.scroll_to.take() {
        // Keep the target row in view (centre it if it's far away).
        let view_h = ui.available_height();
        let top = t as f32 * row_h;
        if top < offset || top + row_h > offset + view_h {
            scroll = scroll.vertical_scroll_offset((top - view_h / 2.0).max(0.0));
        }
    }
    let playing_id = app.player.current_track_id();
    let pointer = ui.input(|i| i.pointer.interact_pos());
    let primary_down = ui.input(|i| i.pointer.primary_down());
    let mods = ui.input(|i| i.modifiers);
    let lib = app.lib.clone();
    let tracks = lib.tracks();

    // Rows touch (no gap), so a row is exactly row_h tall — drag-select maths relies on it.
    ui.spacing_mut().item_spacing.y = 0.0;
    let out = scroll.show_rows(ui, row_h, n, |ui, range| {
        list.place.keep(ui, row_h);
        let first_top = ui.cursor().top();
        let start = range.start;
        // Press-and-drag selection: extend from where the drag started to the row under the pointer.
        if let (Some(from), Some(p)) = (list.drag_from, pointer) {
            if primary_down {
                let row = start as isize + ((p.y - first_top) / row_h).floor() as isize;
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
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, row_h), Sense::click_and_drag());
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
            let mut cover_rect = Rect::NOTHING;
            let now = playing.then(|| paused(app));
            for &(col, w, hidden) in &cols {
                let r = Rect::from_min_size(Pos2::new(x, rect.top()), Vec2::new(w - 8.0, row_h));
                x += w;
                if hidden {
                    continue;
                }
                let r = col.text_rect(r);
                match col {
                    Col::Num if covers => {
                        let key = t.has_cover.then_some(ImgKey::Thumb(t.id));
                        cover_rect = row_cover(ui, &mut app.images, r, key, &t.band, resp.hovered(), now, accent.text);
                    }
                    Col::Num => {
                        if playing {
                            let icon = if app.player.status == Status::Playing { "▶" } else { "❚❚" };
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
            let on_cover = resp.interact_pointer_pos().is_some_and(|p| cover_rect.contains(p));
            if resp.clicked() && on_cover {
                // The cover plays the song, or pauses / resumes it while it's the one playing. The
                // second click of a double-click is left alone, or it would pause the song again.
                if !resp.double_clicked() {
                    if playing {
                        app.player.toggle();
                    } else if let Some(a) = list.play_from(app, row, ctx) {
                        app.actions.push(a);
                    }
                }
            } else if resp.clicked() {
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
            if resp.double_clicked() && !on_cover {
                if let Some(a) = list.play_from(app, row, ctx) {
                    app.actions.push(a);
                }
            }
            if resp.secondary_clicked() && !selected {
                list.select(app, row, false, false);
            }
            let hover_at = pointer.filter(|_| resp.hovered()).unwrap_or(Pos2::ZERO);
            let resp = if rating_rect.contains(hover_at) {
                resp.on_hover_text(format!("Rating {:.1} — click to set", t.stats.rating))
            } else if cover_rect.contains(hover_at) {
                resp.on_hover_text(cover_tip(now)).on_hover_cursor(egui::CursorIcon::PointingHand)
            } else {
                resp
            };
            resp.context_menu(|ui| {
                ui.set_min_width(220.0);
                let ids = list.selected_ids(app);
                let ids = if ids.is_empty() { vec![t.id] } else { ids };
                let all = list.queue_ids(app);
                actions::track_menu(app, ui, &ids, Some((&all, ctx.clone())));
            });
        }
    });
    list.place.update(&out);
    if let Some(x) = dragged_line {
        ui.painter().vline(x, head.bottom()..=out.inner_rect.bottom(), (1.0, accent.main.gamma_multiply(0.6)));
    }
    clicked_sort
}
