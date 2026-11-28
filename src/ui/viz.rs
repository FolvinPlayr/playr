//! Optional music visualizer: a strip above the player bar (toggle with its button or V).
//! Only drawn while open; while playing the app redraws ~30 times a second, paused it sleeps.

use super::theme;
use super::widgets::icon_button;
use super::App;
use crate::audio::VIZ_LEN;
use egui::{Color32, Pos2, Rect, RichText, Stroke, Vec2};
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

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    let accent = theme::accent(&app.settings.accent);
    let resp = egui::Panel::bottom("viz")
        .resizable(true)
        .default_size(app.prefs.viz_height)
        .size_range(50.0..=500.0)
        .frame(egui::Frame::NONE.fill(theme::BG).inner_margin(egui::Margin::symmetric(8, 4)))
        .show(ui, |ui| {
            let rect = ui.available_rect_before_wrap();
            ui.scope_builder(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::right_to_left(egui::Align::Min)), |ui| {
                if icon_button(ui, "✕", "Hide visualizer", 12.0, None).clicked() {
                    app.prefs.viz_open = false;
                    app.save_prefs();
                }
                for (id, label) in MODES.iter().rev() {
                    if ui.selectable_label(app.prefs.viz_mode == *id, RichText::new(*label).size(11.5)).clicked() {
                        app.prefs.viz_mode = id.to_string();
                        app.viz.peaks.clear();
                        app.save_prefs();
                    }
                }
            });
            let painter = ui.painter_at(rect);
            if app.player.current().is_none() {
                painter.text(rect.center(), egui::Align2::CENTER_CENTER, "Play a song to see the visualizer", egui::FontId::proportional(13.0), Color32::from_white_alpha(60));
                return;
            }
            let rate = app.viz.analyse(&app.player.engine);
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
                    let n = 96;
                    let v = app.viz.bands(n, rate);
                    let c = rect.center();
                    let r0 = w.min(h) * 0.22;
                    let len = w.min(h) * 0.26;
                    let lw = ((2.0 * std::f32::consts::PI * r0) / n as f32 - 2.0).max(2.0);
                    for (i, m) in v.iter().enumerate() {
                        let ang = i as f32 / n as f32 * std::f32::consts::TAU - std::f32::consts::FRAC_PI_2;
                        let dir = Vec2::new(ang.cos(), ang.sin());
                        let l = 2.0 + m * len;
                        painter.line_segment([c + dir * r0, c + dir * (r0 + l)], Stroke::new(lw, grad(i as f32 / n as f32)));
                    }
                }
                mode => {
                    let (bar, gap) = (4.0, 2.0);
                    let n = ((w + gap) / (bar + gap)).floor().max(8.0) as usize;
                    let v = app.viz.bands(n, rate);
                    if app.viz.peaks.len() != n {
                        app.viz.peaks = vec![0.0; n];
                    }
                    for i in 0..n {
                        let p = &mut app.viz.peaks[i];
                        *p = v[i].max(*p * 0.9); // quick rise, gentle fall
                        let x = rect.left() + i as f32 * (bar + gap);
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
        });
    let hgt = resp.response.rect.height();
    if (hgt - app.prefs.viz_height).abs() > 1.0 && ui.ctx().input(|i| i.pointer.any_released()) {
        app.prefs.viz_height = hgt;
        app.save_prefs();
    }
}
