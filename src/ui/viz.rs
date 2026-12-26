//! Optional music visualizer: in the empty space right of a list page's header, or a strip in
//! the mini player (toggle with its button or V). Only drawn while open and on screen; while
//! it's drawn and music plays the app redraws ~30 times a second, otherwise it sleeps.
//!
//! This listens to the music and draws the Wave; the other styles are in `vizgl`.

use super::theme;
use super::vizgl::{self, Moment, Place};
use super::widgets::icon_button;
use super::App;
use crate::audio::VIZ_LEN;
use crate::player::Status;
use eframe::egui_glow;
use egui::{Color32, Painter, Pos2, Rect, Response, Sense, Stroke, Ui, Vec2};
use parking_lot::Mutex;
use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};
use std::sync::Arc;

/// Id, name, and how it's drawn (None: the plain line).
const STYLES: [(&str, &str, Option<vizgl::Style>); 4] = [
    ("ink", "Ink", Some(vizgl::Style::Ink)),
    ("neon", "Neon", Some(vizgl::Style::Neon)),
    ("patchwork", "Patchwork", Some(vizgl::Style::Patchwork)),
    ("wave", "Wave", None),
];

/// The style with this id; the first one for ids that are gone.
fn style_index(id: &str) -> usize {
    STYLES.iter().position(|(i, ..)| *i == id).unwrap_or(0)
}

/// Where bass, middle and treble are, in Hz.
const PARTS: [(f32, f32); 3] = [(30.0, 220.0), (220.0, 2600.0), (2600.0, 12000.0)];

/// All visualizers on a page share this, so they show the same moment.
#[derive(Default)]
pub struct Viz {
    fft: Option<Arc<dyn Fft<f32>>>,
    samples: Option<Box<[f32; VIZ_LEN]>>,
    window: Vec<f32>,
    buf: Vec<Complex32>,
    /// The pass and time of the last step, and the sound's sample rate then.
    stepped: Option<(u64, f64)>,
    stepped_rate: u32,
    /// How strong each of the `PARTS` is now and usually.
    now: [f32; 3],
    usual: [f32; 3],
    /// Usual energy of the deepest bass, to tell beats from loud passages.
    bass_avg: f32,
    since_beat: f32,
    beats: u32,
    /// Jumps to 1 on a beat, then fades.
    pulse: f32,
    /// Seconds of music shown so far: stands still while paused.
    clock: f64,
    engine: Arc<Mutex<vizgl::Engine>>,
}

impl Viz {
    /// Listens to the last moment of music: the strength of each of the `PARTS`, and the energy
    /// of the deepest bass.
    fn analyse(&mut self) -> Option<([f32; 3], f32)> {
        let (samples, rate) = (self.samples.as_ref()?, self.stepped_rate.max(1));
        let fft = self.fft.get_or_insert_with(|| FftPlanner::new().plan_fft_forward(VIZ_LEN)).clone();
        if self.window.len() != VIZ_LEN {
            self.window = (0..VIZ_LEN).map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / VIZ_LEN as f32).cos()).collect();
        }
        self.buf.clear();
        self.buf.extend(samples.iter().zip(&self.window).map(|(s, w)| Complex32::new(s * w, 0.0)));
        fft.process(&mut self.buf);
        let energy = |lo: f32, hi: f32| {
            let bin = |hz: f32| ((hz * VIZ_LEN as f32 / rate as f32) as usize).clamp(1, VIZ_LEN / 2);
            self.buf[bin(lo)..bin(hi).max(bin(lo) + 1)].iter().map(|b| b.norm_sqr()).sum::<f32>()
        };
        Some((PARTS.map(|(lo, hi)| energy(lo, hi).sqrt()), energy(30.0, 150.0)))
    }

    /// Moves everything on to the music of this frame; once per frame is enough.
    fn step(&mut self, engine: &crate::audio::Engine, playing: bool, pass: u64, now: f64) {
        let dt = match self.stepped {
            Some((p, _)) if p == pass => return,
            Some((_, t)) => ((now - t) as f32).clamp(0.0, 0.1),
            None => 1.0 / 30.0,
        };
        self.stepped = Some((pass, now));
        let samples = self.samples.get_or_insert_with(|| Box::new([0.0; VIZ_LEN]));
        self.stepped_rate = engine.recent_samples(samples);
        if !playing {
            return;
        }
        let Some((parts, bass)) = self.analyse() else { return };
        // Moves a share of the way that depends on the time passed, not on the frame rate.
        let ease = |v: &mut f32, to: f32, per_s: f32| *v += (to - *v) * (1.0 - (-per_s * dt).exp());
        for (i, p) in parts.into_iter().enumerate() {
            let speed = if p > self.now[i] { 30.0 } else { 9.0 };
            ease(&mut self.now[i], p, speed);
            if self.usual[i] == 0.0 {
                self.usual[i] = p;
            }
            ease(&mut self.usual[i], p, 0.25);
        }
        self.clock += dt as f64;
        self.pulse *= (-5.0 * dt).exp();
        self.since_beat += dt;
        let above = if self.since_beat > 1.5 { 1.15 } else { 1.45 };
        if self.since_beat > 0.27 && bass > 0.5 && bass > self.bass_avg * above {
            self.since_beat = 0.0;
            self.pulse = 1.0;
            self.beats = self.beats.wrapping_add(1);
        }
        ease(&mut self.bass_avg, bass, 1.6);
    }

    fn moment(&self) -> Moment {
        let loud = |i: usize| if self.usual[i] > 1e-4 { (self.now[i] / self.usual[i]).min(2.5) } else { 0.0 };
        Moment {
            step: (self.clock * vizgl::RATE as f64) as u64,
            beats: self.beats,
            pulse: self.pulse,
            loud: [loud(0), loud(1), loud(2)],
        }
    }

    /// Gives back what's held on the graphics card.
    pub fn free(&self, gl: &eframe::glow::Context) {
        self.engine.lock().free(gl);
    }
}

/// The visualizer in the room right of a list page's header. Hovering it shows a ✕ to hide it.
pub fn header_block(app: &mut App, ui: &mut Ui, rect: Rect) {
    let resp = ui.interact(rect, ui.scope_id().with("header-viz"), Sense::click());
    ui.painter().rect_filled(rect, 6, theme::bg_side());
    draw(app, ui, rect, Place::Main);
    clicks(app, resp);
    if ui.rect_contains_pointer(rect) {
        // In a child of its own, so the page's layout doesn't move.
        let spot = Rect::from_min_size(rect.right_top() + Vec2::new(-26.0, 4.0), Vec2::splat(22.0));
        let mut corner = ui.new_child(egui::UiBuilder::new().max_rect(spot));
        if icon_button(&mut corner, "✕", "Hide visualizer (V)", 11.0, None).clicked() {
            app.prefs.viz_open = false;
            app.save_prefs();
        }
    }
}

/// Click the visualizer for the next style, right-click to pick one.
pub fn clicks(app: &mut App, resp: Response) {
    let current = style_index(&app.prefs.viz_mode);
    let mut pick = None;
    if resp.clicked() {
        pick = Some((current + 1) % STYLES.len());
    }
    resp.on_hover_text("Click for the next style, right-click to pick one").context_menu(|ui| {
        for (i, (_, name, _)) in STYLES.iter().enumerate() {
            if ui.selectable_label(i == current, *name).clicked() {
                pick = Some(i);
                ui.close();
            }
        }
    });
    if let Some(i) = pick {
        app.prefs.viz_mode = STYLES[i].0.to_string();
        app.save_prefs();
    }
}

/// Draws the chosen style into `rect`.
pub fn draw(app: &mut App, ui: &Ui, rect: Rect, place: Place) {
    app.viz_drawn = true;
    let painter = ui.painter_at(rect);
    if app.player.current().is_none() {
        painter.text(rect.center(), egui::Align2::CENTER_CENTER, "Play a song", egui::FontId::proportional(12.5), Color32::from_white_alpha(60));
        return;
    }
    let playing = app.player.status == Status::Playing && !app.player.buffering();
    app.viz.step(&app.player.engine, playing, ui.ctx().cumulative_pass_nr(), ui.input(|i| i.time));
    match STYLES[style_index(&app.prefs.viz_mode)].2 {
        Some(style) if !app.viz.engine.lock().failed => {
            let (engine, now) = (app.viz.engine.clone(), app.viz.moment());
            let paint = move |info: egui::PaintCallbackInfo, p: &egui_glow::Painter| {
                engine.lock().paint(p.gl(), place, style, now, info.viewport.size());
            };
            painter.add(egui::PaintCallback { rect, callback: Arc::new(egui_glow::CallbackFn::new(paint)) });
        }
        _ => wave(&app.viz, &painter, rect.shrink(6.0), theme::accent(&app.settings.accent).main),
    }
}

/// The sound itself, as a line.
fn wave(viz: &Viz, painter: &Painter, rect: Rect, color: Color32) {
    let Some(s) = viz.samples.as_ref() else { return };
    let (w, h) = (rect.width(), rect.height());
    let step = (VIZ_LEN as f32 / w).max(1.0) as usize;
    let pts: Vec<Pos2> = (0..VIZ_LEN)
        .step_by(step)
        .map(|i| Pos2::new(rect.left() + i as f32 * w / VIZ_LEN as f32, rect.center().y - s[i].clamp(-1.0, 1.0) * h * 0.48))
        .collect();
    painter.add(egui::Shape::line(pts, Stroke::new(2.0, color)));
}
