// No console window in release builds on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app_state;
mod commands;
mod db;
mod extras;
mod fileops;
mod history;
mod jobs;
mod library;
mod media;
mod naming;
mod settings;
mod stats;
mod tags;
mod tools;
mod util;
mod watcher;
mod youtube;

use app_state::Core;
use std::sync::Arc;
use tauri::Manager;

fn main() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .register_asynchronous_uri_scheme_protocol("media", |ctx, request, responder| {
            let app = ctx.app_handle().clone();
            std::thread::spawn(move || responder.respond(media::handle(&app, request)));
        })
        .setup(|app| {
            let core = Core::init(app.handle().clone())?;
            app.manage(core.clone());
            core.start();
            // The window is created only after the state exists, so the UI can call commands
            // straight away.
            let mut builder = tauri::WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::App("index.html".into()));
            // A separate profile (PLAYR_DATA_DIR) also gets its own WebView storage.
            if let Some(dir) = std::env::var_os("PLAYR_DATA_DIR") {
                builder = builder.data_directory(std::path::PathBuf::from(dir).join("webview"));
            }
            // Debug builds only: expose the WebView to DevTools tooling for automated UI testing.
            #[cfg(all(debug_assertions, windows))]
            if let Ok(port) = std::env::var("PLAYR_CDP_PORT") {
                builder = builder.additional_browser_args(&format!(
                    "--remote-debugging-port={port} --disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection"
                ));
            }
            builder
                .title("Playr")
                .inner_size(1320.0, 840.0)
                .min_inner_size(560.0, 420.0)
                .theme(Some(tauri::Theme::Dark))
                .background_color(tauri::window::Color(11, 13, 18, 255))
                .disable_drag_drop_handler()
                .center()
                .build()?;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::bootstrap,
            commands::get_library,
            commands::rescan,
            commands::pick_folder,
            commands::pick_file,
            commands::add_library_folder,
            commands::remove_library_folder,
            commands::pick_folders,
            commands::add_playlist,
            commands::add_playlist_folders,
            commands::remove_playlist_folder,
            commands::set_playlist_folder_recursive,
            commands::add_subfolder_playlists,
            commands::remove_playlist,
            commands::rename_playlist,
            commands::set_playlist_image,
            commands::waveform,
            commands::cover_suggestions,
            commands::fetch_cover,
            commands::update_settings,
            commands::record_play,
            commands::play_heartbeat,
            commands::set_rating,
            commands::reset_stats,
            commands::get_stats,
            commands::track_details,
            commands::read_tags,
            commands::write_tags,
            commands::image_preview,
            commands::rename_track,
            commands::convert_tracks,
            commands::delete_tracks,
            commands::move_tracks,
            commands::reveal_path,
            commands::open_folder,
            commands::open_url,
            commands::merge_band,
            commands::unmerge_band,
            commands::yt_search,
            commands::yt_prepare,
            commands::yt_download,
            commands::default_download_name,
            commands::list_jobs,
            commands::cancel_job,
            commands::clear_jobs,
            commands::check_tools,
            commands::update_ytdlp,
            commands::folder_options,
        ])
        .build(tauri::generate_context!())
        .expect("error while starting Playr")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                if let Some(core) = app.try_state::<Arc<Core>>() {
                    core.on_exit();
                }
            }
        });
}
