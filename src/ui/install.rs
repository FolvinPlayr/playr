//! Installing yt-dlp and Deno for the user: the dialog that asks first and explains, and what
//! its buttons start. Offered from Settings → Tools and wherever a feature finds a tool missing.

use super::dialogs::{self, Dialog};
use super::settings_view;
use super::theme;
use super::App;
use crate::api;
use crate::installer::{self, SystemManager, SystemPlan, Tool};
use egui::{Color32, RichText, Ui};

pub struct InstallTools {
    /// Why it's asked now ("Downloading needs yt-dlp."), when a feature asked.
    reason: Option<String>,
    /// The missing tools, and whether each is ticked.
    tools: Vec<(Tool, bool)>,
    /// The system's package manager, offered as an optional extra.
    system: Option<SystemManager>,
}

pub fn has(app: &App, tool: Tool) -> bool {
    match tool {
        Tool::YtDlp => app.has_ytdlp,
        Tool::Deno => app.has_deno,
    }
}

/// Opens the dialog for the tools Playr couldn't find; `reason` says what needs them right now.
pub fn open(app: &mut App, reason: Option<&str>) {
    let missing: Vec<Tool> = Tool::ALL.into_iter().filter(|t| !has(app, *t)).collect();
    if missing.is_empty() || app.dialogs.stack.iter().any(|d| matches!(d, Dialog::InstallTools(_))) {
        return;
    }
    let tools: Vec<Tool> = missing.iter().copied().filter(|t| !installer::busy(*t)).collect();
    if tools.is_empty() {
        app.toasts.info(format!("{} is being installed", installer::names(&missing)));
        app.jobs_open = true;
        return;
    }
    app.dialogs.push(Dialog::InstallTools(Box::new(InstallTools {
        reason: reason.map(str::to_string),
        tools: tools.into_iter().map(|t| (t, t.source().is_some())).collect(),
        system: installer::system_manager(),
    })));
}

/// Downloads `tools` into Playr's own folder, with progress in Downloads & tasks.
pub fn start(app: &mut App, tools: Vec<Tool>) {
    app.jobs_open = true;
    app.run(move |core| api::install_tools(core, tools), |app, ()| settings_view::check_tools(app));
}

fn start_system(app: &mut App, plan: SystemPlan) {
    app.jobs_open = true;
    app.run(move |core| api::install_tools_system(core, plan), |app, ()| settings_view::check_tools(app));
}

/// What removing Playr's copy of `tool` means, for the confirmation.
pub fn removal_note(app: &App, tool: Tool) -> String {
    let tools = app.core.tools.read();
    let path = match tool {
        Tool::YtDlp => &tools.ytdlp,
        Tool::Deno => &tools.deno,
    };
    if path.as_ref().is_some_and(|p| p.parent() != Some(tools.own_dir.as_path())) {
        return format!("It's deleted from Playr's tools folder. Playr keeps using the other {} it found.", tool.name());
    }
    let stops = match tool {
        Tool::YtDlp => "YouTube Music search, streaming and downloads stop working",
        Tool::Deno => "YouTube may hide some songs and formats from yt-dlp",
    };
    format!("It's deleted from Playr's tools folder. {stops} until it's installed again.")
}

/// Draws the dialog; true when it should close.
pub fn show(app: &mut App, ui: &mut Ui, d: &mut InstallTools, accent: Color32) -> bool {
    ui.set_width(480.0);
    let all: Vec<Tool> = d.tools.iter().map(|(t, _)| *t).collect();
    ui.label(RichText::new(format!("Install {}?", installer::names(&all))).size(17.0).strong());
    if let Some(r) = &d.reason {
        ui.label(RichText::new(r.as_str()).color(theme::text_2()));
    }
    ui.add_space(8.0);
    for (tool, on) in &mut d.tools {
        let src = tool.source();
        ui.horizontal(|ui| {
            ui.add_enabled(src.is_some(), egui::Checkbox::new(on, RichText::new(tool.name()).strong()));
            if let Some(s) = src {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(format!("about {} MB", s.size_mb)).size(12.0).color(theme::text_3()));
                });
            }
        });
        ui.indent(("install-tool", tool.name()), |ui| {
            ui.add(egui::Label::new(tool.why()).wrap());
            let from = match src {
                Some(s) => RichText::new(format!("From {} ({})", s.from, s.site)).color(theme::text_3()),
                None => RichText::new("Playr can't download it for this kind of computer.").color(theme::warn()),
            };
            ui.add(egui::Label::new(from.size(12.0)).wrap());
        });
        ui.add_space(6.0);
    }
    let note = "Free and open source. Kept in Playr's own folder; remove any time in Settings → Tools.";
    ui.add(egui::Label::new(RichText::new(note).size(12.0).color(theme::text_3())).wrap());

    let ticked: Vec<Tool> = d.tools.iter().filter(|(_, on)| *on).map(|(t, _)| *t).collect();
    let mut close = false;
    if let Some(m) = &d.system {
        ui.add_space(6.0);
        egui::CollapsingHeader::new(RichText::new(format!("Optional: install with {} instead", m.name)).size(12.5).color(theme::text_2()))
            .id_salt("install-with-system")
            .show(ui, |ui| {
                let plan = m.plan(if ticked.is_empty() { &all } else { &ticked });
                let (them, packages) = if plan.tools.len() == 1 { ("it", "package") } else { ("them", "packages") };
                let note = if m.name == "winget" {
                    format!("Installs {them} for your Windows user and adds {them} to the PATH.")
                } else {
                    format!(
                        "Installs your distribution's {packages} system-wide; asks for your password. \
                         A distribution's yt-dlp can be outdated."
                    )
                };
                ui.add(egui::Label::new(RichText::new(note).size(12.0).color(theme::text_3())).wrap());
                for line in &plan.shown {
                    ui.add(egui::Label::new(RichText::new(line.as_str()).monospace().size(11.5)).wrap());
                }
                if !plan.missing.is_empty() {
                    let names = installer::names(&plan.missing);
                    let text = format!("{} doesn't have {names}: “Install” below puts it in Playr's own folder.", m.name);
                    ui.add(egui::Label::new(RichText::new(text).size(12.0).color(theme::text_3())).wrap());
                }
                if plan.shown.is_empty() {
                    // Nothing this package manager can install.
                } else if !plan.can_run() {
                    ui.add(egui::Label::new(RichText::new("Run it in a terminal: Playr can't ask for your system password (pkexec is missing).").size(12.0).color(theme::text_3())).wrap());
                }
                ui.horizontal(|ui| {
                    if plan.can_run() && ui.add_enabled(plan.tools.iter().any(|t| ticked.contains(t)), egui::Button::new("Run it")).clicked() {
                        start_system(app, plan.clone());
                        close = true;
                    }
                    if !plan.shown.is_empty() && ui.button("Copy").clicked() {
                        ui.ctx().copy_text(plan.shown.join("\n"));
                        app.toasts.info("Copied");
                    }
                });
            });
    }

    let (ok, cancel) = dialogs::buttons_named(ui, "Install", "Not now", false, !ticked.is_empty(), accent);
    if ok {
        start(app, ticked);
    }
    ok || cancel || close
}
