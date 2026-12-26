//! Small drawing helpers shared by the views.

use super::images::{ImgKey, Images};
use super::theme;
use super::App;
use egui::{Align2, Color32, CornerRadius, FontId, Pos2, Rect, Response, Sense, Ui, Vec2};

pub fn fmt_time(secs: f64) -> String {
    if !secs.is_finite() || secs < 0.0 {
        return "0:00".into();
    }
    let s = secs.floor() as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// "3 h 12 min", "45 min".
pub fn fmt_long(secs: f64) -> String {
    let m = (secs / 60.0).round() as u64;
    if m >= 60 {
        format!("{} h {} min", m / 60, m % 60)
    } else {
        format!("{m} min")
    }
}

pub fn fmt_date(ts: i64) -> String {
    // Days since epoch → civil date (no time-zone database needed for a date label).
    let local = ts + local_offset();
    let days = local.div_euclid(86_400);
    let (y, m, d) = civil(days);
    format!("{d} {} {y}", ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][(m - 1) as usize])
}

pub fn fmt_ago(ts: i64) -> String {
    let d = crate::util::now() - ts;
    match d {
        i64::MIN..=59 => "just now".into(),
        60..=3599 => format!("{} min ago", d / 60),
        3600..=86_399 => format!("{} h ago", d / 3600),
        86_400..=172_799 => "1 day ago".into(),
        172_800..=604_799 => format!("{} days ago", d / 86_400),
        _ => fmt_date(ts),
    }
}

fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn local_offset() -> i64 {
    // The library stores UTC seconds; stats group by the local day (computed in SQL already).
    0
}

/// Five stars for a rating 1..5 (fractional fill). Returns the star clicked (1..5), if any.
pub fn stars(ui: &mut Ui, rating: f64, size: f32, interactive: bool) -> Option<u8> {
    let w = size * 5.0 + 4.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, size + 2.0), if interactive { Sense::click() } else { Sense::hover() });
    let hover = if interactive { resp.hover_pos().map(|p| (((p.x - rect.left()) / size).floor() as i32 + 1).clamp(1, 5)) } else { None };
    let font = FontId::proportional(size);
    let painter = ui.painter_at(rect);
    for i in 0..5 {
        let x = rect.left() + i as f32 * size;
        let pos = Pos2::new(x + size / 2.0, rect.center().y);
        let filled = match hover {
            Some(h) => (i + 1) as f64 <= h as f64,
            None => rating >= i as f64 + 0.75,
        };
        let half = hover.is_none() && !filled && rating >= i as f64 + 0.25;
        let color = if filled || half { theme::star() } else { Color32::from_rgb(0x3a, 0x40, 0x4d) };
        painter.text(pos, Align2::CENTER_CENTER, if filled { "★" } else if half { "⯪" } else { "★" }, font.clone(), color);
    }
    if interactive && resp.clicked() {
        return hover.map(|h| h as u8);
    }
    None
}

/// A soft gradient square with a note, for songs without artwork.
pub fn placeholder(ui: &Ui, rect: Rect, seed: &str, radius: u8) {
    let hue = (crate::util::hash64(seed.as_bytes()) % 360) as f32 / 360.0;
    let a: Color32 = egui::ecolor::Hsva::new(hue, 0.55, 0.45, 1.0).into();
    let b: Color32 = egui::ecolor::Hsva::new((hue + 0.12) % 1.0, 0.6, 0.28, 1.0).into();
    let painter = ui.painter();
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(rect.left_top(), a);
    mesh.colored_vertex(rect.right_top(), a.lerp_to_gamma(b, 0.5));
    mesh.colored_vertex(rect.right_bottom(), b);
    mesh.colored_vertex(rect.left_bottom(), a.lerp_to_gamma(b, 0.5));
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(0, 2, 3);
    if radius == 0 {
        painter.add(mesh);
    } else {
        // Rounded corners can't be a gradient mesh; a flat blend looks close enough.
        painter.rect_filled(rect, radius, a.lerp_to_gamma(b, 0.5));
    }
    painter.text(rect.center(), Align2::CENTER_CENTER, "♫", FontId::proportional(rect.height() * 0.38), Color32::from_white_alpha(140));
}

/// Draws an image into `rect`, or a placeholder until it has loaded.
pub fn image_or_placeholder(ui: &Ui, images: &mut Images, key: Option<ImgKey>, rect: Rect, seed: &str, radius: u8) {
    if let Some(tex) = key.and_then(|k| images.get(&k)) {
        let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
        // Crop to a square.
        let [w, h] = tex.size();
        let uv = if w > h {
            let d = (1.0 - h as f32 / w as f32) / 2.0;
            Rect::from_min_max(Pos2::new(d, 0.0), Pos2::new(1.0 - d, 1.0))
        } else if h > w {
            let d = (1.0 - w as f32 / h as f32) / 2.0;
            Rect::from_min_max(Pos2::new(0.0, d), Pos2::new(1.0, 1.0 - d))
        } else {
            uv
        };
        egui::Image::new((tex.id(), rect.size())).uv(uv).corner_radius(CornerRadius::same(radius)).paint_at(ui, rect);
    } else {
        placeholder(ui, rect, seed, radius);
    }
}

/// A 2×2 mosaic of covers (or one cover, or a placeholder) — band and playlist art.
pub fn mosaic(ui: &Ui, images: &mut Images, covers: &[i64], rect: Rect, seed: &str, radius: u8) {
    match covers.len() {
        0 => placeholder(ui, rect, seed, radius),
        1..=3 => image_or_placeholder(ui, images, Some(ImgKey::Thumb(covers[0])), rect, seed, radius),
        _ => {
            let half = rect.size() / 2.0;
            for (i, id) in covers.iter().take(4).enumerate() {
                let min = rect.min + Vec2::new((i % 2) as f32 * half.x, (i / 2) as f32 * half.y);
                let r = Rect::from_min_size(min, half);
                image_or_placeholder(ui, images, Some(ImgKey::Thumb(*id)), r, seed, 0);
            }
        }
    }
}

/// A filled box around `add`.
pub fn card<R>(ui: &mut Ui, fill: Color32, radius: u8, margin: i8, add: impl FnOnce(&mut Ui) -> R) -> egui::InnerResponse<R> {
    egui::Frame::NONE.fill(fill).corner_radius(radius).inner_margin(margin).show(ui, add)
}

/// A flat icon button (a symbol, with a tooltip).
pub fn icon_button(ui: &mut Ui, icon: &str, tip: &str, size: f32, active: Option<Color32>) -> Response {
    let mut color = active.unwrap_or(theme::text_2());
    if !ui.is_enabled() {
        color = color.gamma_multiply(0.4);
    }
    let galley = ui.painter().layout_no_wrap(icon.to_string(), FontId::proportional(size), color);
    let side = size + 10.0;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(side.max(galley.size().x + 10.0), side), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), tip));
    let resp = if tip.is_empty() { resp } else { resp.on_hover_text(tip) };
    if resp.hovered() {
        ui.painter().rect_filled(rect, 4, theme::hover());
    }
    paint_ink_centered(ui, galley, rect.center(), color);
    resp
}

/// Paints text so its drawn pixels — not its line box — are centred on `center`. Symbols come
/// from different fonts (🔀 and ⏭ don't share a baseline) and digits have no descenders, so
/// centring the line box leaves them visibly high or low.
pub fn paint_ink_centered(ui: &Ui, galley: std::sync::Arc<egui::Galley>, center: Pos2, color: Color32) {
    let ppp = ui.ctx().pixels_per_point();
    let pos = center - galley.mesh_bounds.center().to_vec2();
    let pos = Pos2::new((pos.x * ppp).round() / ppp, (pos.y * ppp).round() / ppp);
    ui.painter().galley(pos, galley, color);
}

/// A small rounded label ("LOCAL", "IN LIBRARY", "WEBM").
pub fn pill(ui: &mut Ui, text: &str, color: Color32) -> Response {
    let galley = ui.painter().layout_no_wrap(text.to_string(), FontId::proportional(10.0), color);
    let size = galley.size() + Vec2::new(10.0, 4.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(rect, 8, color.gamma_multiply(0.15));
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, color);
    resp
}

/// Room left and right of a chip's contents, and between its symbol and words.
const CHIP_PAD: f32 = 5.0;
const CHIP_GAP: f32 = 3.0;

/// A small, tight button that sits in a line of text ("⬇ Save" after a song's band):
/// (symbol, words), or just words ("⋮"). With `accent`, tinted in it so it stands out.
pub fn chip(ui: &mut Ui, chip: (&str, &str), tip: &str, accent: Option<theme::Accent>) -> Response {
    let color = accent.map_or(theme::text_2(), |a| a.text);
    let words = egui::RichText::new(chip.1).size(11.0).color(color);
    let mut button = if chip.0.is_empty() {
        egui::Button::new(words).small()
    } else {
        egui::Button::new((egui::RichText::new(chip.0).size(10.0).color(color), words)).gap(CHIP_GAP).small()
    };
    if let Some(a) = accent {
        button = button.fill(a.main.gamma_multiply(0.28));
    }
    ui.scope(|ui| {
        ui.spacing_mut().button_padding.x = CHIP_PAD;
        ui.add(button)
    })
    .inner
    .on_hover_text(tip)
}

/// How wide `chip` makes this button.
pub fn chip_width(ui: &Ui, chip: (&str, &str)) -> f32 {
    let symbol = if chip.0.is_empty() { 0.0 } else { text_width(ui, chip.0, 10.0) + CHIP_GAP };
    symbol + text_width(ui, chip.1, 11.0) + 2.0 * CHIP_PAD
}

/// How wide `pill` makes a label with this text.
pub fn pill_width(ui: &Ui, text: &str) -> f32 {
    text_width(ui, text, 10.0) + 10.0
}

fn text_width(ui: &Ui, text: &str, size: f32) -> f32 {
    ui.painter().layout_no_wrap(text.to_string(), FontId::proportional(size), Color32::WHITE).size().x
}

/// A short upright line between two groups of buttons.
pub fn divider(ui: &mut Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(5.0, 20.0), Sense::hover());
    let x = rect.center().x.round() + 0.5;
    ui.painter().line_segment([Pos2::new(x, rect.top()), Pos2::new(x, rect.bottom())], (1.0, theme::surface_3()));
}

/// A spinner that only animates while visible (it requests its own repaints).
pub fn spinner(ui: &mut Ui, size: f32) {
    ui.add(egui::Spinner::new().size(size));
}

/// One line with things on the right (buttons, numbers) that always keep their room, and
/// things on the left that get what's left over — long text there is cut with "…" instead of
/// pushing the page wider than the window.
pub fn split_row(ui: &mut Ui, left: impl FnOnce(&mut Ui), right: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            right(ui);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                left(ui);
            });
        });
    });
}

/// Focuses a text field with all of its text selected (so typing replaces it).
pub fn focus_select_all(ui: &Ui, resp: &Response, text: &str) {
    resp.request_focus();
    if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), resp.id) {
        let all = egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(text.chars().count()));
        state.cursor.set_char_range(Some(all));
        state.store(ui.ctx(), resp.id);
    }
}

/// Esc in a text field: egui drops focus by itself, so check for "just lost focus via Esc".
pub fn escaped(ui: &Ui, resp: &Response) -> bool {
    resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape))
}

/// Text clipped to `rect` with an ellipsis.
pub fn clipped_text(ui: &Ui, rect: Rect, text: &str, font: FontId, color: Color32) {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width().max(1.0));
    let galley = ui.painter().layout_job(job);
    let y = rect.center().y - galley.size().y / 2.0;
    ui.painter().with_clip_rect(rect).galley(Pos2::new(rect.left(), y), galley, color);
}

/// Same, right-aligned.
pub fn clipped_text_right(ui: &Ui, rect: Rect, text: &str, font: FontId, color: Color32) {
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, color);
    let pos = Pos2::new(rect.right() - galley.size().x, rect.center().y - galley.size().y / 2.0);
    ui.painter().with_clip_rect(rect).galley(pos, galley, color);
}

/// A list page's header: the picture on the left, as tall as the text beside it (so its bottom
/// lines up with the buttons), the text, and the visualizer, while it's on, in the room on the
/// right. `art` draws the picture into the square it's given; `text` lays out the kicker,
/// title, numbers and buttons from the top down.
pub fn page_header(app: &mut App, ui: &mut Ui, art: impl FnOnce(&mut App, &mut Ui, Rect, Response), text: impl FnOnce(&mut App, &mut Ui)) {
    let id = ui.scope_id().with("page-header");
    // The text's height (from the last frame) sets the picture's size.
    let h: f32 = ui.data(|d| d.get_temp(id)).unwrap_or(112.0);
    let side = h.clamp(84.0, 160.0);
    let area = ui.available_rect_before_wrap();
    let top = area.left_top();
    let pic = Rect::from_min_size(Pos2::new(top.x, top.y + (h - side).max(0.0)), Vec2::splat(side));
    let resp = ui.interact(pic, id.with("art"), Sense::click());
    art(app, ui, pic, resp);
    // Long names wrap early enough to leave the visualizer its room (when there is enough).
    let left = pic.right() + GAP;
    let mut right = area.right();
    if app.prefs.viz_open && right - VIZ_MIN_W - 2.0 * GAP >= left + 300.0 {
        right -= VIZ_MIN_W + 2.0 * GAP;
    }
    let room = Rect::from_min_max(Pos2::new(left, top.y), Pos2::new(right, area.bottom()));
    let mut col = ui.new_child(egui::UiBuilder::new().id_salt("page-header-text").max_rect(room).layout(egui::Layout::top_down(egui::Align::Min)));
    text(app, &mut col);
    let used = col.min_rect();
    if (used.height() - h).abs() > 0.5 {
        ui.data_mut(|d| d.insert_temp(id, used.height()));
        ui.ctx().request_discard("page header height");
    }
    let bottom = used.bottom().max(pic.bottom());
    ui.advance_cursor_after_rect(Rect::from_min_max(top, Pos2::new(area.right(), bottom)));
    header_viz(app, ui, used.right(), Rect::from_min_max(pic.left_top(), Pos2::new(area.right(), bottom)));
}

/// The playing song's picture in the place of its list's own (`page_header`'s `art`).
pub fn playing_picture(app: &mut App, ui: &Ui, key: ImgKey, rect: Rect, seed: &str, radius: u8) {
    image_or_placeholder(ui, &mut app.images, Some(key), rect, seed, radius);
}

/// Room between a page header's picture, text and visualizer (twice this before the last).
const GAP: f32 = 20.0;
/// The visualizer isn't shown in less room than this.
const VIZ_MIN_W: f32 = 140.0;

/// The visualizer, while it's on, in a page's `header`: as far right as it goes, as tall as the
/// header, and as wide as the text (which ends at `text_right`) leaves room for.
pub fn header_viz(app: &mut App, ui: &mut Ui, text_right: f32, header: Rect) {
    let left = (text_right + 2.0 * GAP).max(header.right() - 620.0);
    if app.prefs.viz_open && header.right() - left >= VIZ_MIN_W {
        super::viz::header_block(app, ui, Rect::from_min_max(Pos2::new(left, header.top()), header.max));
    }
}
