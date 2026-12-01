//! Little notifications in the corner, and the downloads & tasks window.

use super::actions::Action;
use super::theme;
use super::App;
use crate::api;
use egui::{Color32, RichText};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Info,
    Success,
    Error,
}

struct Toast {
    text: String,
    kind: Kind,
    until: Instant,
}

#[derive(Default)]
pub struct Toasts {
    list: Vec<Toast>,
}

impl Toasts {
    fn push(&mut self, text: String, kind: Kind) {
        let secs = match kind {
            Kind::Error => 7,
            _ => 3,
        };
        // The same message twice in a row just stays longer.
        if let Some(t) = self.list.iter_mut().find(|t| t.text == text) {
            t.until = Instant::now() + Duration::from_secs(secs);
            return;
        }
        self.list.push(Toast { text, kind, until: Instant::now() + Duration::from_secs(secs) });
        if self.list.len() > 5 {
            self.list.remove(0);
        }
    }

    pub fn info(&mut self, text: impl Into<String>) {
        self.push(text.into(), Kind::Info);
    }

    pub fn success(&mut self, text: impl Into<String>) {
        self.push(text.into(), Kind::Success);
    }

    pub fn error(&mut self, text: impl Into<String>) {
        self.push(text.into(), Kind::Error);
    }

    pub fn next_expiry(&self) -> Option<Duration> {
        self.list.iter().map(|t| t.until.saturating_duration_since(Instant::now())).min().map(|d| d + Duration::from_millis(20))
    }
}

pub fn show(app: &mut App, ctx: &egui::Context) {
    let now = Instant::now();
    app.toasts.list.retain(|t| t.until > now);
    if app.toasts.list.is_empty() {
        return;
    }
    let mut dismiss = None;
    egui::Area::new(egui::Id::unique("toasts"))
        .order(egui::Order::Tooltip)
        .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(if app.prefs.mini { -8.0 } else { -16.0 }, if app.prefs.mini { -8.0 } else { -84.0 }))
        .interactable(true)
        .show(ctx, |ui| {
            ui.with_layout(egui::Layout::bottom_up(egui::Align::Max), |ui| {
                for (i, t) in app.toasts.list.iter().enumerate().rev() {
                    let (icon, color) = match t.kind {
                        Kind::Info => ("ⓘ", theme::text_2()),
                        Kind::Success => ("✔", theme::good()),
                        Kind::Error => ("⚠", theme::bad()),
                    };
                    let resp = egui::Frame::NONE
                        .fill(theme::surface_3())
                        .stroke((1.0, Color32::from_rgb(0x30, 0x36, 0x44)))
                        .corner_radius(8)
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .shadow(egui::Shadow { offset: [0, 4], blur: 14, spread: 0, color: Color32::from_black_alpha(110) })
                        .show(ui, |ui| {
                            ui.set_max_width(380.0);
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(icon).color(color));
                                ui.add(egui::Label::new(&t.text).wrap());
                            });
                        })
                        .response
                        .interact(egui::Sense::click());
                    if resp.on_hover_text("Click to dismiss").clicked() {
                        dismiss = Some(i);
                    }
                    ui.add_space(6.0);
                }
            });
        });
    if let Some(i) = dismiss {
        app.toasts.list.remove(i);
    }
}

pub fn jobs_window(app: &mut App, ctx: &egui::Context) {
    let mut open = true;
    egui::Window::new("Downloads & tasks")
        .open(&mut open)
        .default_width(420.0)
        .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-16.0, 48.0))
        .resizable(false)
        .collapsible(false)
        .show(ctx, |ui| {
            if app.jobs.is_empty() {
                ui.label(RichText::new("Downloads and conversions show up here.").color(theme::text_3()));
                return;
            }
            egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                for j in app.jobs.clone().iter().rev() {
                    ui.horizontal(|ui| {
                        let (icon, color) = match j.status.as_str() {
                            "running" => ("⟳", theme::accent(&app.settings.accent).text),
                            "done" => ("✔", theme::good()),
                            "cancelled" => ("✕", theme::text_3()),
                            _ => ("⚠", theme::bad()),
                        };
                        ui.label(RichText::new(icon).color(color));
                        ui.vertical(|ui| {
                            ui.label(RichText::new(&j.title).strong());
                            if !j.message.is_empty() {
                                ui.label(RichText::new(&j.message).size(12.0).color(theme::text_3()));
                            }
                            if j.status == "running" {
                                ui.add(egui::ProgressBar::new(j.progress as f32).desired_height(4.0));
                            }
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if j.status == "running" {
                                if ui.small_button("Cancel").clicked() {
                                    let id = j.id;
                                    app.spawn_core(move |core| api::cancel_job(core, id), |_, _| {});
                                }
                            } else if let Some(p) = &j.result_path {
                                if ui.small_button("Show in folder").clicked() {
                                    app.actions.push(Action::Reveal(p.clone()));
                                }
                            }
                        });
                    });
                    ui.separator();
                }
            });
            if app.jobs.iter().any(|j| j.status != "running") && ui.button("Clear finished").clicked() {
                app.spawn_core(|core| api::clear_jobs(core), |_, _| {});
            }
        });
    if !open {
        app.jobs_open = false;
    }
}
