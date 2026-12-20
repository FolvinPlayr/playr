//! The player bar: now playing, transport buttons, waveform seek bar, volume.

use super::actions::{self, Action};
use super::images::ImgKey;
use super::skin;
use super::theme;
use super::widgets::{self, fmt_time, icon_button};
use super::{App, Route};
use crate::api;
use crate::player::{Item, Repeat, Status, MAX_VOLUME};
use egui::{Color32, FontId, Pos2, Rect, RichText, Sense, Ui, Vec2};

#[derive(Default)]
pub struct Bar {
    /// Loudness outline of the current song: (track id, bars) — None while loading / unavailable.
    wave: Option<(i64, Option<Vec<u8>>)>,
    /// Being dragged: the fraction under the pointer.
    drag: Option<f32>,
    volume_text: Option<String>,
    /// Mouse-wheel movement over the volume control not yet turned into a 5 % step.
    wheel: f32,
}

/// Each wheel notch over the volume control changes it by this much.
const WHEEL_STEP: f32 = 0.05;

/// Returns the bar's area, and the stretches (left, right x) between its three parts that
/// have nothing in their upper half.
pub fn show(app: &mut App, ui: &mut Ui) -> (Rect, [(f32, f32); 2]) {
    let mut gaps = [(0.0, 0.0); 2];
    let pad = skin::pad();
    let margin = egui::Margin::symmetric(12 + pad, 5 + pad);
    let rect = egui::Panel::bottom("player")
        .exact_size(70.0 + 2.0 * pad as f32)
        .frame(egui::Frame::NONE.fill(theme::bg_side()).inner_margin(margin))
        .show(ui, |ui| {
            skin::panel_board(ui, margin);
            let full = ui.available_rect_before_wrap();
            let left_w = (full.width() * 0.27).clamp(if full.width() < 700.0 { 175.0 } else { 200.0 }, 360.0);
            // Narrower windows get a shorter volume slider and no typed percentage; the
            // narrowest only the mute button (scrolling over it still changes the volume).
            let (right_w, vol) = match full.width() {
                w if w >= 900.0 => (340.0, (true, 90.0)),
                w if w >= 700.0 => (262.0, (false, 60.0)),
                _ => (190.0, (false, 0.0)),
            };
            let left = Rect::from_min_size(full.min, Vec2::new(left_w, full.height()));
            let right = Rect::from_min_max(Pos2::new(full.right() - right_w, full.top()), full.max);
            let center = Rect::from_min_max(Pos2::new(left.right() + 12.0, full.top()), Pos2::new(right.left() - 12.0, full.bottom()));
            // The transport buttons are 5 × 34 + 10 wide, centred over the seek bar.
            let mid = center.center().x;
            gaps = [(center.left(), mid - 100.0), (mid + 100.0, center.right())];
            ui.scope_builder(egui::UiBuilder::new().max_rect(left), |ui| now_playing(app, ui));
            ui.scope_builder(egui::UiBuilder::new().max_rect(center), |ui| transport(app, ui));
            ui.scope_builder(egui::UiBuilder::new().max_rect(right).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
                right_side(app, ui, vol)
            });
            if pad == 0 {
                ui.painter().line_segment([full.left_top() - Vec2::new(12.0, 5.0), full.right_top() + Vec2::new(12.0, -5.0)], (1.0, theme::border()));
            }
        })
        .response
        .rect;
    (rect, gaps)
}

fn now_playing(app: &mut App, ui: &mut Ui) {
    let radius = theme::radius();
    let Some(item) = app.player.current().map(|q| q.item.clone()) else {
        ui.horizontal_centered(|ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new("Nothing playing").color(theme::text_2()));
                ui.label(RichText::new("Pick a band and press shuffle").color(theme::text_3()).size(12.0));
            });
        });
        return;
    };
    let (title, band) = now_playing_text(app, &item);
    ui.horizontal_centered(|ui| {
        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(52.0), Sense::click());
        let (key, seed) = current_art(app).unwrap_or_default();
        widgets::image_or_placeholder(ui, &mut app.images, key, rect, &seed, radius.min(5));
        if resp.on_hover_text("Show the playing song").clicked() {
            show_playing(app);
        }
        ui.vertical(|ui| {
            ui.add_space(4.0);
            let w = ui.available_width();
            let (r, title_resp) = ui.allocate_exact_size(Vec2::new(w, 18.0), Sense::click());
            widgets::clipped_text(ui, r, &title, FontId::proportional(14.0), theme::text());
            if title_resp.clicked() {
                show_playing(app);
            }
            ui.horizontal(|ui| song_line(app, ui, &item, &band, true));
        });
    });
}

const SAVE: (&str, &str) = ("⬇", "Save");

/// The line under the playing song's title: its band (click: the band's page), then its stars,
/// or what it is (YouTube Music / LIVE, when `pills`) and what can be done with it: Save, or
/// Identify Song. The band is cut short so the rest always keeps its room.
pub fn song_line(app: &mut App, ui: &mut Ui, item: &Item, band: &str, pills: bool) {
    let gap = ui.spacing().item_spacing.x;
    let (pill, chip) = match item {
        Item::Local { .. } => (None, None),
        Item::Online(_) => (Some("YouTube Music"), Some(SAVE)),
        Item::Station(_) => (Some("LIVE"), Some(super::mixes::IDENTIFY)),
    };
    let chip_w = chip.map_or(0.0, |c| widgets::chip_width(ui, c) + gap);
    // The pill is the first to go when there's no room for it.
    let pill = pill.filter(|p| pills && ui.available_width() - chip_w - widgets::pill_width(ui, p) - gap >= 40.0);
    let after = match item {
        Item::Local { .. } => 11.0 * 5.0 + 4.0 + gap,
        _ => chip_w + pill.map_or(0.0, |p| widgets::pill_width(ui, p) + gap),
    };
    if !band.is_empty() {
        let w = (ui.available_width() - after).max(20.0);
        let resp = ui
            .allocate_ui(Vec2::new(w, 18.0), |ui| {
                ui.add(egui::Label::new(RichText::new(band).color(theme::text_2()).size(12.5)).sense(Sense::click()).truncate())
            })
            .inner;
        let key = crate::naming::band_key(band);
        if matches!(item, Item::Local { .. }) && app.lib.band(&key).is_some() && resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            app.actions.push(Action::Go(Route::Band(key)));
        }
    }
    match item {
        Item::Local { id } => {
            if let Some(t) = app.lib.track(*id) {
                let rating = t.stats.rating;
                if let Some(v) = widgets::stars(ui, rating, 11.0, true) {
                    app.actions.push(Action::Rate { ids: vec![*id], rating: Some(v as f64) });
                }
            }
        }
        Item::Online(o) => {
            if let Some(p) = pill {
                widgets::pill(ui, p, theme::bad()).on_hover_text("Streaming from YouTube Music");
            }
            if widgets::chip(ui, SAVE, "Save this song to a folder", None).clicked() {
                app.actions.push(Action::Download(o.clone()));
            }
        }
        Item::Station(s) => {
            if let Some(p) = pill {
                widgets::pill(ui, p, theme::bad()).on_hover_text(format!("{} — {}", s.kind_label(), s.link));
            }
            super::mixes::identify_chip(app, ui);
        }
    }
}

/// Title and second line of what's playing. A station: the song on air (when it says), and
/// the station's name.
pub fn now_playing_text(app: &App, item: &Item) -> (String, String) {
    match item {
        Item::Station(s) => match app.player.on_air() {
            Some(t) => (t, s.name.clone()),
            None => (s.name.clone(), s.kind_label().to_string()),
        },
        _ => actions::item_title(&app.lib, item),
    }
}

/// Artwork of the playing song: (image, placeholder seed).
pub fn current_art(app: &App) -> Option<(Option<ImgKey>, String)> {
    let item = &app.player.current()?.item;
    Some(match item {
        Item::Local { id } => (
            app.lib.track(*id).filter(|t| t.has_cover).map(|_| ImgKey::Thumb(*id)),
            actions::item_title(&app.lib, item).0,
        ),
        Item::Online(o) => (o.thumbnail.clone().map(ImgKey::Web), o.title.clone()),
        Item::Station(s) => (super::mixes::station_picture(app, s), s.name.clone()),
    })
}

/// Opens the playing song's band (or list) and scrolls to it.
fn show_playing(app: &mut App) {
    let Some(id) = app.player.current_track_id() else { return };
    let Some(t) = app.lib.track(id) else { return };
    let route = match &app.route {
        Route::Songs | Route::Playlist(_) => app.route.clone(),
        _ => Route::Band(t.band_key.clone()),
    };
    app.go(route.clone());
    app.songs.open(&route);
    app.songs.pending_reveal = Some(id);
}

fn transport(app: &mut App, ui: &mut Ui) {
    let accent = theme::accent(&app.settings.accent);
    let p = &app.player;
    let (shuffle, repeat) = (p.shuffle, p.repeat);
    ui.vertical_centered(|ui| {
        // Buttons (34) + gap + waveform (22) fill the bar's 60 px exactly.
        ui.spacing_mut().item_spacing.y = 4.0;
        // A row of the play button's full height from the start: `ui.horizontal` begins short
        // and only grows at the play button, so the buttons before it would sit higher.
        let row = Vec2::new(ui.available_width(), 34.0);
        ui.allocate_ui_with_layout(row, egui::Layout::left_to_right(egui::Align::Center), |ui| {
            let buttons_w = 5.0 * 34.0 + 10.0;
            ui.add_space(((ui.available_width() - buttons_w) / 2.0).max(0.0));
            let on = |b: bool| if b { Some(accent.text) } else { None };
            let tip = if shuffle { "Shuffle is on" } else { "Shuffle is off" };
            if icon_button(ui, "🔀", tip, 15.0, on(shuffle)).clicked() {
                app.player.toggle_shuffle();
            }
            if icon_button(ui, "⏮", "Previous", 16.0, None).clicked() {
                app.player.prev();
            }
            play_button(app, ui);
            if icon_button(ui, "⏭", "Next", 16.0, None).clicked() {
                app.player.next();
            }
            let (icon, tip) = match repeat {
                Repeat::Off => ("🔁", "Repeat is off"),
                Repeat::All => ("🔁", "Repeating the queue"),
                Repeat::One => ("🔂", "Repeating this song"),
            };
            if icon_button(ui, icon, tip, 15.0, on(repeat != Repeat::Off)).clicked() {
                app.player.cycle_repeat();
            }
        });
        seek_bar(app, ui);
    });
}

/// The round play / pause button.
pub fn play_button(app: &mut App, ui: &mut Ui) {
    let status = app.player.status;
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(34.0), Sense::click());
    // The symbol's colour: dark on the light button.
    let ink = match skin::get() {
        Some(sk) => {
            skin::nine(ui.painter(), if resp.hovered() { &sk.slot_hover } else { &sk.slot }, rect, Color32::WHITE);
            theme::surface()
        }
        None => {
            ui.painter().circle_filled(rect.center(), 16.0, if resp.hovered() { Color32::WHITE } else { theme::text() });
            theme::bg()
        }
    };
    if app.player.buffering() {
        // A slow ring instead of a busy spinner: redrawn only at the loading repaint rate.
        let t = ui.input(|i| i.time) as f32;
        let a = t * 4.0;
        let pts: Vec<Pos2> = (0..12).map(|k| {
            let ang = a + k as f32 * 0.35;
            rect.center() + Vec2::new(ang.cos(), ang.sin()) * 8.0
        }).collect();
        ui.painter().add(egui::Shape::line(pts, (2.0, ink)));
    } else {
        let playing = status == Status::Playing;
        let galley = ui.painter().layout_no_wrap((if playing { "⏸" } else { "▶" }).into(), FontId::proportional(16.0), ink);
        // A triangle looks centred when its middle (not its box) is: nudge ▶ right a little.
        widgets::paint_ink_centered(ui, galley, rect.center() + Vec2::new(if playing { 0.0 } else { 1.0 }, 0.0), ink);
    }
    if resp.on_hover_text("Play / pause (Space)").clicked() {
        app.player.toggle();
    }
}

pub fn seek_bar(app: &mut App, ui: &mut Ui) {
    let accent = theme::accent(&app.settings.accent);
    if app.player.station().is_some() {
        return live_bar(app, ui);
    }
    let pos = app.player.position();
    let dur = app.player.duration().unwrap_or(0.0);
    // Fetch the waveform of a newly playing local song.
    let cur = app.player.current_track_id();
    if let Some(id) = cur {
        if app.bar.wave.as_ref().map(|w| w.0) != Some(id) {
            app.bar.wave = Some((id, None));
            if app.has_ffmpeg {
                app.spawn_core(move |core| api::waveform(core, id).ok(), move |app, bars| {
                    if let Some((wid, slot)) = &mut app.bar.wave {
                        if *wid == id {
                            *slot = bars;
                        }
                    }
                });
            }
        }
    } else {
        app.bar.wave = None;
    }
    ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 22.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        let shown =app.bar.drag.map(|f| f as f64 * dur).unwrap_or(pos);
        time_label(ui, fmt_time(shown));
        let w = (ui.available_width() - 48.0).max(60.0);
        let (hit, resp) = ui.allocate_exact_size(Vec2::new(w, 22.0), Sense::click_and_drag());
        // With a skin the waveform sits inside the pack's slider track.
        let sk = skin::get();
        let rect = match &sk {
            Some(sk) => {
                let lit = ui.rect_contains_pointer(hit) || resp.dragged();
                skin::nine(ui.painter(), if lit { &sk.slider_hover } else { &sk.slider }, hit, Color32::WHITE);
                hit.shrink(2.0 * skin::texel(ui.ctx()))
            }
            None => hit,
        };
        let progress = if dur > 0.0 { (shown / dur).clamp(0.0, 1.0) as f32 } else { 0.0 };
        let hover = resp.hover_pos().map(|p| ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0));
        let painter = ui.painter_at(rect);
        let idle = if sk.is_some() { Color32::from_rgb(0xbe, 0xa9, 0x8e) } else { Color32::from_rgb(222, 226, 234) };
        let bars = app.bar.wave.as_ref().and_then(|w| w.1.as_ref());
        let n = ((rect.width() + 1.0) / 3.0).floor().max(1.0) as usize;
        for i in 0..n {
            let f0 = i as f32 / n as f32;
            let f1 = (i + 1) as f32 / n as f32;
            let level = match bars {
                Some(b) if !b.is_empty() => {
                    let a = (f0 * b.len() as f32) as usize;
                    let e = ((f1 * b.len() as f32) as usize).max(a + 1).min(b.len());
                    b[a..e].iter().copied().max().unwrap_or(0) as f32 / 255.0
                }
                _ => 0.32,
            }
            .max(0.07);
            let h = (level * (rect.height() - 2.0)).max(2.0);
            let x = rect.left() + i as f32 * 3.0;
            let r = Rect::from_min_size(Pos2::new(x, rect.center().y - h / 2.0), Vec2::new(2.0, h));
            let mid = (f0 + f1) / 2.0;
            let color = if mid <= progress {
                accent.main
            } else if hover.is_some_and(|h| mid <= h) {
                accent.main.gamma_multiply(0.5)
            } else if bars.is_some() {
                idle.gamma_multiply(0.67)
            } else {
                idle.gamma_multiply(0.2)
            };
            painter.rect_filled(r, 0, color);
        }
        if dur > 0.0 {
            if let Some(h) = hover {
                resp.clone().on_hover_text_at_pointer(fmt_time(h as f64 * dur));
            }
            if resp.dragged() || resp.drag_started() {
                app.bar.drag = hover.or(resp.interact_pointer_pos().map(|p| ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0)));
            }
            if resp.drag_stopped() {
                if let Some(f) = app.bar.drag.take() {
                    app.player.seek(f as f64 * dur);
                }
            } else if resp.clicked() {
                if let Some(p) = resp.interact_pointer_pos() {
                    let f = ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
                    app.player.seek(f as f64 * dur);
                }
            }
        }
        time_label(ui, if dur > 0.0 { fmt_time(dur) } else { "–:––".into() });
    });
}

/// In place of the seek bar while a station plays: how long it's been on, and LIVE.
fn live_bar(app: &mut App, ui: &mut Ui) {
    let accent = theme::accent(&app.settings.accent);
    let pos = app.player.position();
    ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 22.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        time_label(ui, fmt_time(pos));
        let w = (ui.available_width() - 48.0).max(60.0);
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 22.0), Sense::hover());
        let y = rect.center().y;
        let playing = app.player.status == Status::Playing && !app.player.buffering();
        let line = if playing { accent.main } else { accent.main.gamma_multiply(0.35) };
        ui.painter().line_segment([Pos2::new(rect.left(), y), Pos2::new(rect.right(), y)], (2.0, line));
        let galley = ui.painter().layout_no_wrap("● LIVE".into(), FontId::proportional(10.5), if playing { theme::bad() } else { theme::text_3() });
        let pill = Rect::from_center_size(rect.center(), galley.size() + Vec2::new(14.0, 4.0));
        ui.painter().rect_filled(pill, 8, theme::bg_side());
        ui.painter().galley(pill.center() - galley.size() / 2.0, galley, theme::text_3());
        resp.on_hover_text("A live station: it can't be skipped back or ahead");
        time_label(ui, "–:––".into());
    });
}

/// A position / length next to the waveform, its digits centred on the waveform's middle.
fn time_label(ui: &mut Ui, text: String) {
    let galley = ui.painter().layout_no_wrap(text, FontId::monospace(11.5), theme::text_3());
    let (rect, _) = ui.allocate_exact_size(Vec2::new(galley.size().x, 22.0), Sense::hover());
    widgets::paint_ink_centered(ui, galley, rect.center(), theme::text_3());
}

/// Always the same buttons, in groups: radio │ visualizer, queue, mini player │ volume (laid
/// out right to left). `vol`: the volume's typed % box and slider width (see `volume`).
fn right_side(app: &mut App, ui: &mut Ui, vol: (bool, f32)) {
    let accent = theme::accent(&app.settings.accent);
    volume(app, ui, vol.0, vol.1);
    widgets::divider(ui);
    if icon_button(ui, "🗗", "Mini player (Ctrl+M)", 14.0, None).clicked() {
        super::mini::toggle(app);
    }
    let q_on = app.prefs.queue_open;
    let q_resp = icon_button(ui, "☰", "Queue (Ctrl+Q)", 15.0, if q_on { Some(accent.text) } else { None });
    if q_resp.clicked() {
        app.prefs.queue_open = !q_on;
        app.save_prefs();
    }
    // Songs dragged from a song list and dropped here go to the end of the queue.
    if app.song_drag.is_some() && ui.rect_contains_pointer(q_resp.rect) {
        ui.painter().rect_stroke(q_resp.rect.expand(2.0), 5, (2.0, accent.main), egui::StrokeKind::Inside);
        if ui.input(|i| i.pointer.any_released()) {
            if let Some(items) = app.song_drag.take() {
                app.actions.push(Action::Enqueue(items));
            }
        }
    }
    viz_button(app, ui);
    widgets::divider(ui);
    super::mixes::radio_button(app, ui);
}

fn viz_button(app: &mut App, ui: &mut Ui) {
    let accent = theme::accent(&app.settings.accent);
    let v_on = app.prefs.viz_open;
    if icon_button(ui, "📶", "Visualizer (V)", 14.0, if v_on { Some(accent.text) } else { None }).clicked() {
        app.prefs.viz_open = !v_on;
        app.save_prefs();
    }
}

/// Volume, laid out right to left: the typed % box (if `with_text`), the slider (unless
/// `slider_w` is 0), the mute button. Scrolling over any of them changes the volume.
pub fn volume(app: &mut App, ui: &mut Ui, with_text: bool, slider_w: f32) {
    let vol = app.player.volume;
    let muted = app.player.muted;
    let mut area = Rect::NOTHING;
    if with_text {
        let text = app.bar.volume_text.get_or_insert_with(|| format!("{}%", (vol * 100.0).round()));
        let resp = ui.add(egui::TextEdit::singleline(text).desired_width(40.0).font(FontId::proportional(11.5)).align(egui::Align2::RIGHT_CENTER));
        let resp = resp.on_hover_text("Volume in percent — type a value from 0% to 300%");
        if resp.lost_focus() {
            if let Ok(v) = text.trim().trim_end_matches('%').trim().parse::<f32>() {
                app.player.set_volume(v / 100.0);
            }
            app.bar.volume_text = None;
        } else if !resp.has_focus() {
            app.bar.volume_text = None;
        }
        area = resp.rect;
    }
    let mut v = if muted { 0.0 } else { vol };
    let mut tip = (if muted { "Unmute (M)" } else { "Mute (M)" }).to_string();
    if slider_w > 0.0 {
        let r = match skin::get() {
            Some(sk) => skinned_slider(ui, &sk, &mut v, MAX_VOLUME, slider_w),
            None => {
                let slider = egui::Slider::new(&mut v, 0.0..=MAX_VOLUME).show_value(false).trailing_fill(true);
                // Natural height (interact_size): squeezing it shorter pushes it down out of line.
                ui.scope(|ui| {
                    ui.spacing_mut().slider_width = slider_w;
                    ui.add(slider)
                })
                .inner
            }
        };
        let r = if with_text { r } else { r.on_hover_text(format!("Volume {}%", (vol * 100.0).round())) };
        if r.changed() {
            app.player.set_volume(v);
        }
        area = area.union(r.rect);
    } else {
        tip = format!("Volume {}% (scroll to change)\n{tip}", (vol * 100.0).round());
    }
    let icon = if muted || vol == 0.0 { "🔇" } else if vol < 0.5 { "🔉" } else { "🔊" };
    let mute = icon_button(ui, icon, &tip, 15.0, if vol > 1.0 && !muted { Some(theme::warn()) } else { None });
    if mute.clicked() {
        app.player.toggle_mute();
    }
    let area = area.union(mute.rect);
    if ui.rect_contains_pointer(area) {
        let notches: f32 = ui.input(|i| {
            i.events
                .iter()
                .map(|e| match e {
                    egui::Event::MouseWheel { unit, delta, .. } => match unit {
                        egui::MouseWheelUnit::Line => delta.y,
                        egui::MouseWheelUnit::Point => delta.y / 50.0,
                        egui::MouseWheelUnit::Page => delta.y * 4.0,
                    },
                    _ => 0.0,
                })
                .sum()
        });
        if notches != 0.0 {
            app.bar.wheel += notches;
            let steps = app.bar.wheel.trunc();
            if steps != 0.0 {
                app.bar.wheel -= steps;
                let base = if app.player.muted { 0.0 } else { app.player.volume };
                // Snap to the 5 % grid so scrolling lands on round numbers.
                let next = ((base / WHEEL_STEP).round() + steps) * WHEEL_STEP;
                app.player.set_volume(next);
                app.bar.volume_text = None;
            }
        }
    } else {
        app.bar.wheel = 0.0;
    }
}

/// The pack's slider: a track with a level bar inside and a handle to drag.
fn skinned_slider(ui: &mut Ui, sk: &skin::Skin, v: &mut f32, max: f32, w: f32) -> egui::Response {
    let t = skin::texel(ui.ctx());
    let (rect, mut resp) = ui.allocate_exact_size(Vec2::new(w, ui.spacing().interact_size.y), Sense::click_and_drag());
    let lit = ui.rect_contains_pointer(rect) || resp.dragged();
    let track = Rect::from_center_size(rect.center(), Vec2::new(w, 9.0 * t));
    let bar = track.shrink(2.0 * t);
    if resp.dragged() || resp.clicked() {
        if let Some(p) = resp.interact_pointer_pos() {
            let f = ((p.x - bar.left()) / bar.width()).clamp(0.0, 1.0);
            let nv = f * max;
            if nv != *v {
                *v = nv;
                resp.mark_changed();
            }
        }
    }
    let f = (*v / max).clamp(0.0, 1.0);
    let painter = ui.painter();
    skin::nine(painter, if lit { &sk.slider_hover } else { &sk.slider }, track, Color32::WHITE);
    skin::nine(painter, &sk.bar_bg, bar, Color32::WHITE);
    let fill = Rect::from_min_max(bar.min, Pos2::new(bar.left() + bar.width() * f, bar.bottom()));
    skin::nine(&painter.with_clip_rect(fill.intersect(painter.clip_rect())), &sk.bar_fill, bar, Color32::WHITE);
    let hx = bar.left() + bar.width() * f;
    let handle = Rect::from_center_size(Pos2::new(hx, rect.center().y), Vec2::new(4.0 * t, rect.height()));
    skin::nine(painter, if lit { &sk.handle_hover } else { &sk.handle }, handle, Color32::WHITE);
    resp
}
