//! Optional music visualizer: a square at the bottom of the sidebar, or a strip in the mini
//! player (toggle with its button or V). Only drawn while open; while playing the app redraws
//! ~30 times a second, paused it sleeps.

use super::skin::{self, Season};
use super::theme;
use super::widgets::icon_button;
use super::App;
use crate::audio::VIZ_LEN;
use egui::{Color32, Pos2, Rect, Response, RichText, Sense, Stroke, Ui, Vec2};
use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use std::sync::Arc;

const MODES: [(&str, &str); 4] = [("bars", "Bars"), ("mirror", "Mirror"), ("wave", "Wave"), ("circle", "Circle")];
const SMOOTHING: f32 = 0.78;
const MIN_DB: f32 = -100.0;
const MAX_DB: f32 = -30.0;

#[derive(Default)]
pub struct Viz {
    fft: Option<Arc<dyn Fft<f32>>>,
    samples: Option<Box<[f32; VIZ_LEN]>>,
    window: Vec<f32>,
    buf: Vec<Complex32>,
    /// Smoothed magnitudes 0..1 per FFT bin.
    spectrum: Vec<f32>,
    peaks: Vec<f32>,
    /// Skins: the little caps above the bars, falling slower than the bars.
    caps: Vec<f32>,
    /// Skins: fireflies, snowflakes or leaves.
    motes: Vec<Mote>,
    rng: u32,
    /// Running bass level, to tell beats from loud passages.
    bass_avg: f32,
    since_beat: f32,
    /// Fractional motes owed by the steady spawn rate.
    owed: f32,
}

struct Mote {
    /// Position in points from the drawing area's top-left.
    pos: Vec2,
    vel: Vec2,
    age: f32,
    life: f32,
    phase: f32,
    color: Color32,
    big: bool,
}

impl Viz {
    fn analyse(&mut self, app_engine: &crate::audio::Engine) -> u32 {
        let samples = self.samples.get_or_insert_with(|| Box::new([0.0; VIZ_LEN]));
        let rate = app_engine.recent_samples(samples);
        let fft = self.fft.get_or_insert_with(|| FftPlanner::new().plan_fft_forward(VIZ_LEN)).clone();
        if self.window.len() != VIZ_LEN {
            self.window = (0..VIZ_LEN).map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / VIZ_LEN as f32).cos()).collect();
            self.spectrum = vec![0.0; VIZ_LEN / 2];
        }
        self.buf.clear();
        self.buf.extend(samples.iter().zip(&self.window).map(|(s, w)| Complex32::new(s * w, 0.0)));
        fft.process(&mut self.buf);
        for (i, s) in self.spectrum.iter_mut().enumerate() {
            let mag = self.buf[i].norm() / VIZ_LEN as f32;
            let smoothed = SMOOTHING * *s + (1.0 - SMOOTHING) * mag;
            *s = smoothed;
        }
        rate
    }

    /// Log-spaced bands (0..1) so bass and treble both get room.
    fn bands(&self, n: usize, rate: u32) -> Vec<f32> {
        let nyquist = rate as f32 / 2.0;
        let (lo, hi) = (30.0f32, 16000.0f32.min(nyquist));
        let len = self.spectrum.len() as f32;
        let db = |m: f32| (((20.0 * m.max(1e-9).log10()) - MIN_DB) / (MAX_DB - MIN_DB)).clamp(0.0, 1.0);
        (0..n)
            .map(|i| {
                let f0 = lo * (hi / lo).powf(i as f32 / n as f32);
                let f1 = lo * (hi / lo).powf((i + 1) as f32 / n as f32);
                let p0 = f0 / nyquist * len;
                let p1 = f1 / nyquist * len;
                let m = if p1 - p0 < 1.0 {
                    let p = (p0 + p1) / 2.0;
                    let k = p.floor() as usize;
                    let t = p - k as f32;
                    let a = self.spectrum.get(k).copied().unwrap_or(0.0);
                    let b = self.spectrum.get(k + 1).copied().unwrap_or(0.0);
                    a * (1.0 - t) + b * t
                } else {
                    (p0.floor() as usize..(p1.ceil() as usize).min(self.spectrum.len())).map(|k| self.spectrum[k]).fold(0.0, f32::max)
                };
                db(m)
            })
            .collect()
    }
}

/// The visualizer as a square at the bottom of the sidebar, under its own heading.
pub fn sidebar_block(app: &mut App, ui: &mut Ui) {
    // Laid out bottom-up: the square first, then its heading above it.
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(w), Sense::click());
    backdrop(ui, rect);
    draw(app, ui, rect.shrink(6.0));
    clicks(app, resp);
    ui.horizontal(|ui| {
        ui.label(RichText::new("VISUALIZER").size(10.5).color(theme::text_3()).strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if icon_button(ui, "✕", "Hide visualizer (V)", 11.0, None).clicked() {
                app.prefs.viz_open = false;
                app.save_prefs();
            }
            mode_menu(app, ui);
        });
    });
}

/// The visualizer's background: dark, or the skin's sunken wooden frame.
pub fn backdrop(ui: &Ui, rect: Rect) {
    if !skin::button(ui.painter(), rect, false) {
        ui.painter().rect_filled(rect, 6, theme::bg());
    }
}

/// Click the visualizer for the next style, right-click to pick one.
pub fn clicks(app: &mut App, resp: Response) {
    if resp.clicked() {
        let i = MODES.iter().position(|(id, _)| *id == app.prefs.viz_mode).map_or(0, |i| (i + 1) % MODES.len());
        set_mode(app, MODES[i].0);
    }
    resp.on_hover_text("Click for the next style").context_menu(|ui| {
        for (id, label) in MODES {
            if ui.selectable_label(app.prefs.viz_mode == id, label).clicked() {
                set_mode(app, id);
                ui.close();
            }
        }
    });
}

fn mode_menu(app: &mut App, ui: &mut Ui) {
    let label = MODES.iter().find(|(id, _)| *id == app.prefs.viz_mode).map_or("Bars", |m| m.1);
    ui.menu_button(RichText::new(format!("{label} ⏷")).size(11.0).color(theme::text_2()), |ui| {
        for (id, label) in MODES {
            if ui.selectable_label(app.prefs.viz_mode == id, label).clicked() {
                set_mode(app, id);
                ui.close();
            }
        }
    });
}

fn set_mode(app: &mut App, id: &str) {
    app.prefs.viz_mode = id.to_string();
    app.viz.peaks.clear();
    app.viz.caps.clear();
    app.save_prefs();
}

/// Draws the chosen style into `rect`.
pub fn draw(app: &mut App, ui: &Ui, rect: Rect) {
    let accent = theme::accent(&app.settings.accent);
    let painter = ui.painter_at(rect);
    if app.player.current().is_none() {
        painter.text(rect.center(), egui::Align2::CENTER_CENTER, "Play a song", egui::FontId::proportional(12.5), Color32::from_white_alpha(60));
        return;
    }
    let rate = app.viz.analyse(&app.player.engine);
    if let Some(sk) = skin::get() {
        draw_pixel(app, ui, rect, sk.season, rate);
        return;
    }
    let grad = |t: f32| accent.main.lerp_to_gamma(accent.second, t.clamp(0.0, 1.0));
    let (w, h) = (rect.width(), rect.height());
    match app.prefs.viz_mode.as_str() {
        "wave" => {
            let s = app.viz.samples.as_ref().unwrap();
            let step = (VIZ_LEN as f32 / w).max(1.0) as usize;
            let pts: Vec<Pos2> = (0..VIZ_LEN)
                .step_by(step)
                .enumerate()
                .map(|(k, i)| Pos2::new(rect.left() + k as f32 * step as f32 * w / VIZ_LEN as f32, rect.center().y - s[i].clamp(-1.0, 1.0) * h * 0.48))
                .collect();
            painter.add(egui::Shape::line(pts, Stroke::new(2.0, accent.main)));
        }
        "circle" => {
            // Bass at the top, treble at the bottom, the same on both sides, around the cover.
            let half = 40;
            let v = app.viz.bands(half, rate);
            if app.viz.peaks.len() != half {
                app.viz.peaks = vec![0.0; half];
            }
            for (p, m) in app.viz.peaks.iter_mut().zip(&v) {
                *p = m.max(*p * 0.88);
            }
            let c = rect.center();
            let size = w.min(h);
            let r0 = size * 0.3;
            let len = size * 0.19;
            let n = half * 2;
            let lw = (std::f32::consts::TAU * r0 / n as f32 * 0.6).clamp(2.0, 6.0);
            if let Some((key, seed)) = super::playerbar::current_art(app) {
                let art = Rect::from_center_size(c, Vec2::splat(2.0 * (r0 - 4.0)));
                super::widgets::image_or_placeholder(ui, &mut app.images, key, art, &seed, (r0 - 4.0).min(255.0) as u8);
            }
            painter.circle_stroke(c, r0 - 2.0, Stroke::new(1.5, accent.main.gamma_multiply(0.6)));
            for i in 0..n {
                let k = if i < half { i } else { n - 1 - i };
                let m = app.viz.peaks[k];
                let ang = (i as f32 + 0.5) / n as f32 * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
                let dir = Vec2::new(ang.cos(), ang.sin());
                let a = c + dir * (r0 + 3.0);
                let b = a + dir * (2.0 + m * len);
                painter.line_segment([a, b], Stroke::new(lw, grad(k as f32 / half as f32)));
            }
        }
        mode => {
            let (bar, gap) = (4.0, 2.0);
            let n = ((w + gap) / (bar + gap)).floor().max(8.0) as usize;
            let x0 = rect.left() + (w - (n as f32 * (bar + gap) - gap)) / 2.0;
            let v = app.viz.bands(n, rate);
            if app.viz.peaks.len() != n {
                app.viz.peaks = vec![0.0; n];
            }
            for i in 0..n {
                let p = &mut app.viz.peaks[i];
                *p = v[i].max(*p * 0.9); // quick rise, gentle fall
                let x = x0 + i as f32 * (bar + gap);
                let color = grad(i as f32 / n as f32);
                let r = if mode == "mirror" {
                    let bh = (*p * (h - 8.0)).max(2.0);
                    Rect::from_min_size(Pos2::new(x, rect.center().y - bh / 2.0), Vec2::new(bar, bh))
                } else {
                    let bh = (*p * (h - 6.0)).max(2.0);
                    Rect::from_min_size(Pos2::new(x, rect.bottom() - bh), Vec2::new(bar, bh))
                };
                painter.rect_filled(r, 1, color);
            }
        }
    }
}

/// Low, middle and top colour of the blocks, per season.
fn season_ramp(season: Season) -> [Color32; 3] {
    let c = |v: u32| Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8);
    match season {
        Season::Bog => [c(0x2d5a34), c(0x6ec173), c(0xcff6d0)],
        Season::Winter => [c(0x35536e), c(0x90b8d9), c(0xf4f8fb)],
        Season::Fall => [c(0x7d2a1c), c(0xd0782f), c(0xfbdca7)],
    }
}

impl Viz {
    fn rand(&mut self) -> f32 {
        // xorshift: plenty for scattering motes.
        let mut x = if self.rng == 0 { 0x9e37_79b9 } else { self.rng };
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        (x >> 8) as f32 / (1u32 << 24) as f32
    }

    fn spawn(&mut self, season: Season, size: Vec2, loud: f32, beat: bool) {
        let (x, phase) = (self.rand() * size.x, self.rand() * std::f32::consts::TAU);
        let r = self.rand();
        let mote = match season {
            // Fireflies drift up from the lower half and blink out.
            Season::Bog => Mote {
                pos: Vec2::new(x, size.y * (0.55 + 0.4 * self.rand())),
                vel: Vec2::new(0.0, -(8.0 + 14.0 * r)),
                age: 0.0,
                life: 2.5 + 2.0 * self.rand(),
                phase,
                color: Color32::from_rgb(0xe6, 0xf5, 0x8a),
                big: beat && r > 0.5,
            },
            // Snow falls from the top, faster when the music is loud.
            Season::Winter => Mote {
                pos: Vec2::new(x, -2.0),
                vel: Vec2::new(0.0, 10.0 + 18.0 * r + 30.0 * loud),
                age: 0.0,
                life: 30.0,
                phase,
                color: Color32::from_rgba_unmultiplied(0xf4, 0xf8, 0xfb, 150 + (r * 105.0) as u8),
                big: r > 0.8,
            },
            // Leaves tumble down, swaying.
            Season::Fall => {
                let leaf = [0xedbd6a, 0xd0782f, 0xa8401f, 0x7d2a1c][(r * 4.0) as usize % 4];
                Mote {
                    pos: Vec2::new(x, -4.0),
                    vel: Vec2::new(0.0, 14.0 + 16.0 * self.rand()),
                    age: 0.0,
                    life: 30.0,
                    phase,
                    color: Color32::from_rgb((leaf >> 16) as u8, (leaf >> 8) as u8, leaf as u8),
                    big: true,
                }
            }
        };
        if self.motes.len() < 90 {
            self.motes.push(mote);
        }
    }
}

/// The pixel-art visualizer of the Bog skins: chunky blocks in the season's colours, plus
/// fireflies (Bog), snow (Winter) or falling leaves (Fall) that follow the beat.
fn draw_pixel(app: &mut App, ui: &Ui, rect: Rect, season: Season, rate: u32) {
    let t = skin::texel(ui.ctx());
    let ppp = ui.ctx().pixels_per_point();
    let rect = Rect::from_min_max(
        Pos2::new((rect.min.x * ppp).ceil() / ppp, (rect.min.y * ppp).ceil() / ppp),
        Pos2::new((rect.max.x * ppp).floor() / ppp, (rect.max.y * ppp).floor() / ppp),
    );
    let painter = ui.painter_at(rect);
    let [lo, mid, hi] = season_ramp(season);
    let ramp = |f: f32| {
        let f = f.clamp(0.0, 1.0);
        if f < 0.5 {
            lo.lerp_to_gamma(mid, f * 2.0)
        } else {
            mid.lerp_to_gamma(hi, f * 2.0 - 1.0)
        }
    };
    // Snap to the texel grid, counted from the area's corner.
    let gx = |x: f32| rect.left() + ((x - rect.left()) / t).floor() * t;
    let gy = |y: f32| rect.top() + ((y - rect.top()) / t).floor() * t;
    let block = |x: f32, y: f32, w: f32, h: f32, c: Color32| {
        painter.rect_filled(Rect::from_min_size(Pos2::new(gx(x), gy(y)), Vec2::new(w, h)), 0, c);
    };
    let (w, h) = (rect.width(), rect.height());
    let dt = ui.input(|i| i.stable_dt).clamp(0.0, 0.1);

    match app.prefs.viz_mode.as_str() {
        "wave" => {
            // One texel-wide column per step, joined into a stepped line.
            let s = app.viz.samples.as_ref().unwrap();
            let cols = (w / t).floor().max(2.0) as usize;
            let mut prev: Option<f32> = None;
            for col in 0..cols {
                let v = s[col * VIZ_LEN / cols].clamp(-1.0, 1.0);
                let y = gy(rect.center().y - v * h * 0.45);
                let (a, b) = match prev {
                    Some(p) => (p.min(y), p.max(y)),
                    None => (y, y),
                };
                block(rect.left() + col as f32 * t, a, t, b - a + t, ramp(0.35 + v.abs() * 1.3));
                prev = Some(y);
            }
        }
        "circle" => {
            // Rays of blocks around the cover, which gets a black pixel frame.
            let half = 32;
            let v = app.viz.bands(half, rate);
            if app.viz.peaks.len() != half {
                app.viz.peaks = vec![0.0; half];
            }
            for (p, m) in app.viz.peaks.iter_mut().zip(&v) {
                *p = m.max(*p * 0.88);
            }
            let c = rect.center();
            let size = w.min(h);
            let r0 = (size * 0.27 / t).round() * t;
            if let Some((key, seed)) = super::playerbar::current_art(app) {
                let side = (r0 * 1.44 / t).round() * t;
                let art = Rect::from_min_size(Pos2::new(gx(c.x - side / 2.0), gy(c.y - side / 2.0)), Vec2::splat(side));
                super::widgets::image_or_placeholder(ui, &mut app.images, key, art, &seed, 0);
                painter.rect_stroke(art, 0, Stroke::new(t, Color32::BLACK), egui::StrokeKind::Outside);
            }
            let steps = ((size * 0.5 - r0) / (2.0 * t)).floor().max(1.0) as usize;
            let n = half * 2;
            for i in 0..n {
                let k = if i < half { i } else { n - 1 - i };
                let lit = (app.viz.peaks[k] * steps as f32).round().max(1.0) as usize;
                let ang = (i as f32 + 0.5) / n as f32 * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
                let dir = Vec2::new(ang.cos(), ang.sin());
                for j in 0..lit.min(steps) {
                    let p = c + dir * (r0 + t + j as f32 * 2.0 * t);
                    block(p.x - t / 2.0, p.y - t / 2.0, t, t, ramp(j as f32 / steps as f32));
                }
            }
        }
        mode => {
            // Bars of stacked blocks, with a cap that hangs on and falls slowly.
            let (bar, gap) = (2.0 * t, t);
            let n = ((w + gap) / (bar + gap)).floor().max(4.0) as usize;
            let x0 = rect.left() + ((w - (n as f32 * (bar + gap) - gap)) / 2.0 / t).floor() * t;
            let mirror = mode == "mirror";
            let (cell, step) = (2.0 * t, 3.0 * t);
            let rows = ((if mirror { h / 2.0 } else { h }) / step).floor().max(2.0) as usize;
            let v = app.viz.bands(n, rate);
            if app.viz.peaks.len() != n || app.viz.caps.len() != n {
                app.viz.peaks = vec![0.0; n];
                app.viz.caps = vec![0.0; n];
            }
            for i in 0..n {
                let p = v[i].max(app.viz.peaks[i] * 0.9);
                app.viz.peaks[i] = p;
                let cap = &mut app.viz.caps[i];
                *cap = p.max(*cap - 0.5 * dt);
                let x = x0 + i as f32 * (bar + gap);
                let lit = (p * rows as f32).round().max(1.0) as usize;
                for r in 0..lit.min(rows) {
                    let col = ramp(r as f32 / rows as f32);
                    if mirror {
                        block(x, rect.center().y - (r as f32 + 1.0) * step + t, bar, cell, col);
                        block(x, rect.center().y + r as f32 * step, bar, cell, col);
                    } else {
                        block(x, rect.bottom() - (r as f32 + 1.0) * step + t, bar, cell, col);
                    }
                }
                let cr = (*cap * rows as f32).round() as usize;
                if !mirror && cr >= lit && cr < rows {
                    block(x, rect.bottom() - (cr as f32 + 1.0) * step + 2.0 * t, bar, t, hi);
                }
            }
        }
    }

    // Motes: a steady trickle, and a burst on each beat.
    let v = app.viz.bands(16, rate);
    let bass = v[..4].iter().sum::<f32>() / 4.0;
    let loud = v.iter().sum::<f32>() / v.len() as f32;
    let viz = &mut app.viz;
    viz.since_beat += dt;
    let beat = bass > 0.3 && bass > viz.bass_avg * 1.2 && viz.since_beat > 0.25;
    viz.bass_avg = viz.bass_avg * 0.92 + bass * 0.08;
    if beat {
        viz.since_beat = 0.0;
    }
    let (per_second, burst) = match season {
        Season::Bog => (0.6 + 2.0 * loud, 3),
        Season::Winter => (4.0 + 26.0 * loud, 6),
        Season::Fall => (0.4 + 1.5 * loud, 3),
    };
    viz.owed += per_second * dt * (w / 120.0);
    let mut count = viz.owed.floor() as usize;
    viz.owed -= count as f32;
    if beat {
        count += burst;
    }
    for _ in 0..count {
        viz.spawn(season, Vec2::new(w, h), loud, beat);
    }
    viz.motes.retain_mut(|m| {
        m.age += dt;
        let sway = match season {
            Season::Bog => (m.age * 2.0 + m.phase).sin() * 6.0,
            Season::Winter => (m.age * 1.3 + m.phase).sin() * 8.0,
            Season::Fall => (m.age * 2.6 + m.phase).cos() * 22.0,
        };
        m.pos += (m.vel + Vec2::new(sway, 0.0)) * dt;
        m.age < m.life && m.pos.y < h + 4.0 && m.pos.y > -6.0
    });
    for m in &viz.motes {
        let (x, y) = (rect.left() + m.pos.x, rect.top() + m.pos.y);
        match season {
            Season::Bog => {
                // Blink, and fade in and out.
                let life = (m.age / 0.4).min(1.0).min((m.life - m.age) / 0.6).max(0.0);
                let glow = (0.55 + 0.45 * (m.age * 5.0 + m.phase).sin()) * life;
                if m.big {
                    block(x - t, y - t, 3.0 * t, 3.0 * t, m.color.gamma_multiply(glow * 0.25));
                }
                block(x, y, t, t, m.color.gamma_multiply(glow));
            }
            Season::Winter => {
                if m.big {
                    // A little plus-shaped flake.
                    block(x - t, y, 3.0 * t, t, m.color);
                    block(x, y - t, t, 3.0 * t, m.color);
                } else {
                    block(x, y, t, t, m.color);
                }
            }
            Season::Fall => {
                // A small leaf whose dark side flips as it sways.
                let flip = (m.age * 2.6 + m.phase).sin() > 0.0;
                block(x, y, 2.0 * t, t, m.color);
                block(if flip { x + t } else { x }, y + t, t, t, m.color);
                block(if flip { x } else { x + t }, y + t, t, t, m.color.gamma_multiply(0.6));
            }
        }
    }
}
