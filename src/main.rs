// No console window in release builds on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod api;
mod app_state;
mod audio;
mod convert;
mod covers;
mod db;
mod events;
mod extras;
mod fileops;
mod history;
mod installer;
mod jobs;
mod library;
mod lookup;
mod lyrics;
mod mixes;
mod model;
mod myplaylists;
mod naming;
mod net;
mod player;
mod radio;
mod settings;
mod shazam;
mod spotify;
mod stats;
mod tags;
mod tools;
mod ui;
mod util;
mod videoframe;
mod watcher;
mod youtube;
mod ytapi;
mod ytplaylists;
mod ytweb;

use app_state::Core;

fn main() {
    let core = match Core::init() {
        Ok(c) => c,
        Err(e) => {
            rfd::MessageDialog::new()
                .set_title("Playr")
                .set_description(format!("Playr couldn't start: {e:#}"))
                .set_level(rfd::MessageLevel::Error)
                .show();
            return;
        }
    };
    core.start();

    let icon = image::load_from_memory(include_bytes!("../assets/icons/128x128.png"))
        .ok()
        .map(|img| {
            let img = img.to_rgba8();
            let (w, h) = img.dimensions();
            egui::IconData { rgba: img.into_raw(), width: w, height: h }
        });
    let mini_width = ui::mini::saved_width(&core);
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Playr")
        .with_inner_size(match mini_width {
            Some(w) => [w, 140.0],
            None => [1280.0, 800.0],
        })
        .with_min_inner_size(if mini_width.is_some() { [300.0, 100.0] } else { ui::mini::FULL_MIN.into() })
        .with_app_id("playr");
    if let Some(icon) = icon {
        viewport = viewport.with_icon(std::sync::Arc::new(icon));
    }
    let options = eframe::NativeOptions {
        viewport,
        centered: true,
        ..Default::default()
    };
    let exit_core = core.clone();
    let result = eframe::run_native("Playr", options, Box::new(move |cc| Ok(Box::new(ui::App::new(cc, core)))));
    exit_core.on_exit();
    if let Err(e) = result {
        eprintln!("Playr stopped: {e}");
    }
}
