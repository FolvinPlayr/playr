//! Little notifications in the corner, and the downloads & tasks window.

use super::actions::Action;
use super::theme;
use super::App;
use crate::installer::Tool;
use crate::jobs::JobStatus;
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
    let mut install = None;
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
                    let needs = needs_tool(app, t);
                    // The click-to-dismiss area goes under the toast's contents, so its button still works.
                    let resp = ui
                        .scope_builder(egui::UiBuilder::new().sense(egui::Sense::click()), |ui| {
                            egui::Frame::NONE
                                .fill(theme::surface_3())
                                .stroke((1.0, Color32::from_rgb(0x30, 0x36, 0x44)))
                                .corner_radius(8)
                                .inner_margin(egui::Margin::symmetric(12, 8))
                                .shadow(egui::Shadow { offset: [0, 4], blur: 14, spread: 0, color: Color32::from_black_alpha(110) })
                                .show(ui, |ui| {
                                    ui.set_max_width(380.0);
                                    // The stack grows upwards, so the button goes in first to sit under the text.
                                    if let Some(tool) = needs {
                                        if ui.small_button(format!("Install {}…", tool.name())).clicked() {
                                            install = Some(i);
                                        }
                                    }
                                    // Laid out first so the row gets the wrapped text's height (a row growing
                                    // upwards would otherwise get one line's and overlap the button).
                                    let body = egui::TextStyle::Body;
                                    let icon = egui::WidgetText::from(RichText::new(icon).color(color)).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, body.clone());
                                    let wrap = ui.available_width() - icon.size().x - ui.spacing().item_spacing.x;
                                    let text = egui::WidgetText::from(t.text.as_str()).into_galley(ui, Some(egui::TextWrapMode::Wrap), wrap, body);
                                    let row = egui::vec2(ui.available_width(), text.size().y.max(icon.size().y));
                                    ui.allocate_ui_with_layout(row, egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        ui.label(icon);
                                        ui.label(text);
                                    });
                                })
                        })
                        .response;
                    if resp.clicked() {
                        dismiss = Some(i);
                    }
                    ui.add_space(6.0);
                }
            });
        });
    if let Some(i) = install.or(dismiss) {
        let t = app.toasts.list.remove(i);
        if install.is_some() {
            let reason = needs_tool(app, &t).map(|tool| format!("This needs {}.", tool.name()));
            super::install::open(app, reason.as_deref());
        }
    }
}

/// The missing tool an error is about ("yt-dlp was not found…"), when it's still missing.
fn needs_tool(app: &App, t: &Toast) -> Option<Tool> {
    let text = t.text.to_lowercase();
    if t.kind != Kind::Error || text.starts_with("installing ") {
        return None;
    }
    // yt-dlp's own words when Deno is missing: "…a supported JavaScript runtime…".
    if text.contains("javascript runtime") && !super::install::has(app, Tool::Deno) {
        return Some(Tool::Deno);
    }
    if !(text.contains("not found") || text.contains("wasn't found") || text.contains("needs ")) {
        return None;
    }
    Tool::ALL.into_iter().find(|tool| text.contains(tool.name()) && !super::install::has(app, *tool))
}

pub fn jobs_window(app: &mut App, ctx: &egui::Context) {
    let mut open = true;
    let window = egui::Window::new("Downloads & tasks").open(&mut open).default_width(420.0).resizable(false).collapsible(false);
    // Beside its button, at the foot of the sidebar.
    let window = match app.jobs_anchor {
        Some(button) => window.pivot(egui::Align2::LEFT_BOTTOM).fixed_pos(egui::pos2(button.right() + 12.0, button.bottom())),
        None => window.anchor(egui::Align2::RIGHT_TOP, egui::vec2(-16.0, 48.0)),
    };
    window.show(ctx, |ui| {
        // The rows' right-aligned buttons would otherwise stretch the window across the screen.
        ui.set_width(420.0);
        if app.jobs.is_empty() {
            ui.label(RichText::new("Nothing here yet.").color(theme::text_3()));
            return;
        }
        egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
            for j in app.jobs.clone().iter().rev() {
                ui.horizontal(|ui| {
                    let (icon, color) = match j.status {
                        JobStatus::Running => ("⟳", theme::accent(&app.settings.accent).text),
                        JobStatus::Done => ("✔", theme::good()),
                        JobStatus::Cancelled => ("✕", theme::text_3()),
                        JobStatus::Failed => ("⚠", theme::bad()),
                    };
                    ui.label(RichText::new(icon).color(color));
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&j.title).strong());
                        if !j.message.is_empty() {
                            ui.label(RichText::new(&j.message).size(12.0).color(theme::text_3()));
                        }
                        if j.status == JobStatus::Running {
                            ui.add(egui::ProgressBar::new(j.progress as f32).desired_height(4.0));
                        }
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if j.status == JobStatus::Running {
                            if ui.small_button("Cancel").clicked() {
                                app.core.jobs.cancel(j.id);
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
        if app.jobs.iter().any(|j| j.status != JobStatus::Running) && ui.button("Clear finished").clicked() {
            app.core.jobs.clear_finished();
        }
    });
    if !open {
        app.jobs_open = false;
    }
}
