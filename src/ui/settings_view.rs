//! Settings: everything is saved as soon as it changes.

use super::actions::{self, Action};
use super::keys;
use super::theme;
use super::widgets::{self, split_row};
use super::{App, Route};
use crate::api;
use crate::settings::{Settings, YoutubeAccount};
use crate::installer::{self, Tool};
use crate::tools::ToolStatus;
use crate::ytweb::{Account, Accounts};
use egui::{Align2, Color32, FontId, Pos2, RichText, Sense, Ui, Vec2};

#[derive(Default)]
pub struct SettingsView {
    tools: Option<Vec<ToolStatus>>,
    checking: bool,
    ytdlp_update: Option<String>,
    /// Installed browsers Playr can borrow a YouTube sign-in from, as (key, name).
    browsers: Vec<(String, String)>,
    sign_in_test: Option<String>,
    /// The sign-in's accounts; None while they're looked up.
    web_accounts: Option<Result<Accounts, String>>,
    account: Option<crate::ytapi::AccountStatus>,
    /// What's being done with the account right now ("Waiting for you in the browser…").
    account_busy: Option<String>,
    account_error: Option<String>,
    client_id: String,
    client_secret: String,
    /// The number of radio slots while it's being typed.
    radio_slots: Option<String>,
}

pub fn opened(app: &mut App) {
    app.settings_view.browsers = crate::youtube::sign_in_browsers();
    check_tools(app);
    app.run(api::yt_account, |app, st| app.settings_view.account = Some(st));
    load_web_accounts(app);
}

fn load_web_accounts(app: &mut App) {
    app.settings_view.web_accounts = None;
    if app.settings.youtube_sign_in.as_deref().is_some_and(|s| !s.trim().is_empty()) {
        app.spawn_core(api::yt_web_accounts, |app, r| app.settings_view.web_accounts = Some(r));
    }
}

/// Saves the sign-in choice, then looks up its accounts.
fn set_sign_in(app: &mut App, choice: Option<String>) {
    app.settings_view.sign_in_test = None;
    app.settings_view.web_accounts = None;
    app.update_settings_then(move |s| s.youtube_sign_in = choice, load_web_accounts);
}

/// A dropdown of the sign-in's accounts. Returns the one picked.
pub(super) fn account_picker(ui: &mut Ui, id: &str, accounts: &Accounts, chosen: Option<&YoutubeAccount>, width: f32) -> Option<Account> {
    let selected = match accounts.active.as_ref().and_then(|k| accounts.list.iter().find(|a| &a.key == k)) {
        Some(a) => a.label(),
        None => chosen.map(|c| format!("{} (not signed in)", c.name)).unwrap_or_default(),
    };
    let mut pick = None;
    egui::ComboBox::from_id_salt(id).selected_text(selected).width(width).show_ui(ui, |ui| {
        for a in &accounts.list {
            let text = if a.has_channel { a.label() } else { format!("{} · no YouTube channel", a.label()) };
            if ui.selectable_label(accounts.active.as_ref() == Some(&a.key), text).clicked() {
                pick = Some(a.clone());
            }
        }
    });
    pick
}

/// Makes Playr use `a` from now on, then runs `then`.
pub(super) fn choose_account(app: &mut App, a: &Account, then: impl FnOnce(&mut App) + Send + 'static) {
    let account = YoutubeAccount { key: a.key.clone(), name: a.label() };
    app.update_settings_then(move |s| s.youtube_account = Some(account), then);
}

fn youtube_web_account(app: &mut App, ui: &mut Ui) {
    let accounts = match &app.settings_view.web_accounts {
        None => {
            ui.spinner();
            ui.label(RichText::new("Looking for accounts…").color(theme::text_3()));
            return;
        }
        Some(Err(e)) => {
            ui.add(egui::Label::new(RichText::new(e.as_str()).size(12.0).color(theme::bad())).wrap());
            if ui.small_button("Try again").clicked() {
                load_web_accounts(app);
            }
            return;
        }
        Some(Ok(accounts)) => accounts.clone(),
    };
    if let Some(a) = account_picker(ui, "youtubeAccount", &accounts, app.settings.youtube_account.as_ref(), 240.0) {
        app.settings_view.sign_in_test = None;
        if let Some(Ok(accounts)) = &mut app.settings_view.web_accounts {
            accounts.active = Some(a.key.clone());
        }
        choose_account(app, &a, |_| {});
    }
}

/// Runs an account call, showing `busy` meanwhile and the outcome afterwards.
fn account_call(
    app: &mut App,
    busy: &str,
    call: impl FnOnce(&std::sync::Arc<crate::app_state::Core>) -> Result<crate::ytapi::AccountStatus, String> + Send + 'static,
) {
    app.settings_view.account_busy = Some(busy.to_string());
    app.settings_view.account_error = None;
    app.spawn_core(call, |app, r| {
        app.settings_view.account_busy = None;
        match r {
            Ok(st) => {
                if st.linked && !app.settings_view.account.as_ref().is_some_and(|a| a.linked) {
                    app.toasts.success(format!("Linked to {}", st.channel.clone().unwrap_or_else(|| "your YouTube account".into())));
                }
                app.settings_view.account = Some(st);
            }
            Err(e) => app.settings_view.account_error = Some(e),
        }
    });
}

const SETUP_STEPS: [&str; 5] = [
    "In Google Cloud Console, create a project (any name, e.g. “Playr”).",
    "APIs & Services → Library: find “YouTube Data API v3” and press Enable.",
    "Google Auth Platform (OAuth consent screen): get started as “External”, with your e-mail. Then under Audience press “Publish app” — otherwise Google ends the link every 7 days.",
    "Clients → Create client → type “Desktop app” → Create, then download its JSON file.",
    "Choose that file below and press Link account. Google warns that the app isn't verified (it's your own): Advanced → Go to …",
];

fn youtube_account(app: &mut App, ui: &mut Ui, accent: egui::Color32) {
    let busy = app.settings_view.account_busy.clone();
    match app.settings_view.account.clone() {
        None => {
            ui.spinner();
        }
        Some(st) if st.linked => {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("✔").color(theme::good()));
                ui.label(RichText::new(format!("Linked to {}", st.channel.as_deref().unwrap_or("your YouTube account"))).strong());
                if ui.add_enabled(busy.is_none(), egui::Button::new("Unlink")).clicked() {
                    account_call(app, "Unlinking…", |core| api::yt_unlink(core, false));
                }
            });
        }
        Some(st) if st.has_client => {
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(busy.is_none(), egui::Button::new(RichText::new("Link account").color(egui::Color32::WHITE)).fill(accent)).clicked() {
                    account_call(app, "Waiting for you in the browser…", api::yt_link);
                }
                if ui.add_enabled(busy.is_none(), egui::Button::new("Use another client")).clicked() {
                    account_call(app, "Removing…", |core| api::yt_unlink(core, true));
                }
            });
        }
        Some(_) => {
            for (i, step) in SETUP_STEPS.iter().enumerate() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(format!("{}.", i + 1)).strong());
                    ui.label(RichText::new(*step).size(12.5).color(theme::text_2()));
                });
            }
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                if ui.button("Open Google Cloud Console").clicked() {
                    app.actions.push(Action::OpenUrl("https://console.cloud.google.com/projectcreate".into()));
                }
                if ui.add_enabled(busy.is_none(), egui::Button::new(RichText::new("Choose client file…").color(egui::Color32::WHITE)).fill(accent)).clicked() {
                    app.spawn(|| api::pick_file(Some("Choose the client file you downloaded (client_secret_….json)".into()), false), |app, p| {
                        if let Some(p) = p {
                            account_call(app, "Reading the client file…", move |core| api::yt_set_client_file(core, p));
                        }
                    });
                }
            });
            egui::CollapsingHeader::new(RichText::new("Or paste the client ID and secret").size(12.0)).id_salt("yt-client-manual").show(ui, |ui| {
                let sv = &mut app.settings_view;
                ui.add(egui::TextEdit::singleline(&mut sv.client_id).hint_text("Client ID (….apps.googleusercontent.com)").desired_width(420.0));
                ui.add(egui::TextEdit::singleline(&mut sv.client_secret).hint_text("Client secret").password(true).desired_width(420.0));
                let ready = !sv.client_id.trim().is_empty() && !sv.client_secret.trim().is_empty();
                if ui.add_enabled(ready && busy.is_none(), egui::Button::new("Save")).clicked() {
                    let (id, secret) = (sv.client_id.trim().to_string(), sv.client_secret.trim().to_string());
                    sv.client_secret.clear();
                    account_call(app, "Saving…", move |core| api::yt_set_client(core, id, secret));
                }
            });
        }
    }
    if let Some(b) = &busy {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new(b.as_str()).color(theme::text_2()));
        });
    }
    if let Some(e) = &app.settings_view.account_error {
        ui.add(egui::Label::new(RichText::new(e.as_str()).color(theme::bad())).wrap());
    }
}

pub(super) fn check_tools(app: &mut App) {
    app.settings_view.checking = true;
    app.run(api::check_tools, |app, tools| {
        app.has_ytdlp = tools.iter().any(|t| t.name == "yt-dlp" && t.path.is_some());
        app.has_deno = tools.iter().any(|t| t.name == "deno" && t.path.is_some());
        app.settings_view.tools = Some(tools);
        app.settings_view.checking = false;
    });
}

fn section(ui: &mut Ui, title: &str, sub: &str, add: impl FnOnce(&mut Ui)) {
    widgets::card(ui, theme::surface(), 8, 14, |ui| {
        ui.set_width(ui.available_width());
        ui.label(RichText::new(title).size(15.0).strong());
        if !sub.is_empty() {
            ui.label(RichText::new(sub).size(12.0).color(theme::text_3()));
        }
        ui.add_space(8.0);
        add(ui);
    });
    ui.add_space(12.0);
}

/// A section with a long list that can be folded away: clicking its title row flips it, and a
/// triangle before the title points right (folded) or down (open). Folded, `count` sits at the
/// row's right end. These start folded; `UiPrefs.settings_open` keeps the ones opened.
fn folding_section(app: &mut App, ui: &mut Ui, key: &str, title: &str, sub: &str, count: Option<String>, add: impl FnOnce(&mut App, &mut Ui)) {
    let open = app.prefs.settings_open.contains(key);
    let accent = theme::accent(&app.settings.accent);
    widgets::card(ui, theme::surface(), 8, 14, |ui| {
        ui.set_width(ui.available_width());
        let (row, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 20.0), Sense::click());
        let lit = resp.hovered();
        let p = ui.painter();
        let c = Pos2::new(row.left() + 5.0, row.center().y);
        let points = if open {
            vec![c + Vec2::new(-5.0, -2.5), c + Vec2::new(5.0, -2.5), c + Vec2::new(0.0, 3.5)]
        } else {
            vec![c + Vec2::new(-2.5, -5.0), c + Vec2::new(3.5, 0.0), c + Vec2::new(-2.5, 5.0)]
        };
        p.add(egui::Shape::convex_polygon(points, if lit { accent.text } else { theme::text_2() }, egui::Stroke::NONE));
        let color = if lit { accent.text } else { ui.visuals().strong_text_color() };
        p.text(Pos2::new(row.left() + 17.0, row.center().y), Align2::LEFT_CENTER, title, FontId::proportional(15.0), color);
        if let Some(n) = count.filter(|_| !open) {
            p.text(row.right_center(), Align2::RIGHT_CENTER, n, FontId::proportional(12.0), theme::text_3());
        }
        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            if open {
                app.prefs.settings_open.remove(key);
                // A shortcut waiting for its new keys would keep every shortcut off.
                *keys::CAPTURE.lock() = None;
            } else {
                app.prefs.settings_open.insert(key.to_string());
            }
            app.save_prefs();
        }
        if open {
            if !sub.is_empty() {
                ui.label(RichText::new(sub).size(12.0).color(theme::text_3()));
            }
            ui.add_space(8.0);
            add(app, ui);
        }
    });
    ui.add_space(12.0);
}

fn row(ui: &mut Ui, label: &str, hint: &str, add: impl FnOnce(&mut Ui)) {
    let text = |ui: &mut Ui| {
        ui.label(label);
        if !hint.is_empty() {
            ui.label(RichText::new(hint).size(11.5).color(theme::text_3()));
        }
    };
    if ui.available_width() < 560.0 {
        // Narrow window: the control goes under its label.
        text(ui);
        ui.horizontal_wrapped(add);
    } else {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.set_width((ui.available_width() * 0.5).min(380.0));
                text(ui);
            });
            ui.horizontal_wrapped(add);
        });
    }
    ui.add_space(6.0);
}

/// A dropdown of `options` (value, label); `set` saves the value picked.
fn choice(app: &mut App, ui: &mut Ui, id: &str, current: &str, options: &[(&str, &str)], set: fn(&mut Settings, String)) {
    let label = options.iter().find(|(v, _)| *v == current).map(|(_, l)| *l).unwrap_or(current);
    egui::ComboBox::from_id_salt(id).selected_text(label).width(240.0).show_ui(ui, |ui| {
        for (v, l) in options {
            if ui.selectable_label(current == *v, *l).clicked() {
                let v = v.to_string();
                app.update_settings(move |s| set(s, v));
            }
        }
    });
}

fn youtube_sign_in(app: &mut App, ui: &mut Ui, current: Option<&str>) {
    let selected = current.map_or("Off".to_string(), crate::youtube::sign_in_name);
    let mut pick = None;
    egui::ComboBox::from_id_salt("youtubeSignIn").selected_text(selected).width(240.0).show_ui(ui, |ui| {
        if ui.selectable_label(current.is_none(), "Off").clicked() {
            pick = Some(None);
        }
        for (key, name) in &app.settings_view.browsers {
            if ui.selectable_label(current == Some(key.as_str()), name).clicked() {
                pick = Some(Some(key.clone()));
            }
        }
        if ui.selectable_label(false, "cookies.txt file…").on_hover_text("Cookies exported from a browser with a cookies.txt extension").clicked() {
            app.spawn(|| api::pick_file(Some("Choose a cookies.txt file".into()), false), |app, p| {
                if let Some(p) = p {
                    set_sign_in(app, Some(p));
                }
            });
        }
    });
    if let Some(choice) = pick {
        set_sign_in(app, choice);
    }
    if let Some(choice) = current {
        if app.has_ytdlp && ui.button("Test").clicked() {
            app.settings_view.sign_in_test = Some("Testing…".into());
            let choice = choice.to_string();
            app.spawn_core(move |core| api::test_youtube_sign_in(core, choice), |app, r| {
                app.settings_view.sign_in_test = Some(r.unwrap_or_else(|e| e));
            });
        }
    }
}

/// The number of radio slots, typed in: used on Enter or when the box is left (Esc keeps the
/// old number).
fn radio_slots(app: &mut App, ui: &mut Ui) {
    let current = super::mixes::slot_count(app);
    let mut text = app.settings_view.radio_slots.take().unwrap_or_else(|| current.to_string());
    let resp = ui.add(egui::TextEdit::singleline(&mut text).id_salt("radio-slots").desired_width(44.0).char_limit(3));
    text.retain(|c| c.is_ascii_digit());
    if resp.lost_focus() {
        let n = text.parse::<usize>().ok().map(|n| n.clamp(1, crate::radio::MAX_SLOTS));
        if let Some(n) = n.filter(|n| *n != current && !ui.input(|i| i.key_pressed(egui::Key::Escape))) {
            app.settings.radio_slots = n;
            app.update_settings(move |s| s.radio_slots = n);
        }
    } else if resp.has_focus() {
        app.settings_view.radio_slots = Some(text);
    }
}

/// A switch showing `value`; `flip` turns the setting over (the one saved, so two quick clicks
/// flip it twice).
fn toggle(app: &mut App, ui: &mut Ui, value: bool, flip: fn(&mut Settings)) {
    if ui.checkbox(&mut value.clone(), "").changed() {
        app.update_settings(flip);
    }
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let accent = theme::accent(&app.settings.accent);
    let s = app.settings.clone();
    egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt("settings").show(ui, |ui| {
        egui::Frame::NONE.inner_margin(egui::Margin { left: 18, right: 18, top: 10, bottom: 18 }).show(ui, |ui| {
            ui.label(RichText::new("Settings").size(24.0).strong());
            ui.add_space(12.0);

            section(ui, "Music folders", "", |ui| {
                if s.library_folders.is_empty() {
                    ui.label(RichText::new("No folders yet.").color(theme::text_3()));
                }
                for f in &s.library_folders {
                    split_row(
                        ui,
                        |ui| {
                            ui.label(format!("📁 {f}")).on_hover_text(f);
                        },
                        |ui| {
                            if ui.small_button("Remove").clicked() {
                                app.actions.push(Action::RemoveLibraryFolder(f.clone()));
                            }
                            if ui.small_button("Open").clicked() {
                                app.actions.push(Action::OpenFolder(f.clone()));
                            }
                        },
                    );
                }
                ui.horizontal_wrapped(|ui| {
                    if ui.add(egui::Button::new(RichText::new("＋ Add music folder").color(Color32::WHITE)).fill(accent.main)).clicked() {
                        app.actions.push(Action::AddLibraryFolder);
                    }
                    if ui.button("⟳ Rescan now").clicked() {
                        app.actions.push(Action::Rescan);
                    }
                    if app.scanning {
                        ui.spinner();
                    }
                });
            });

            section(ui, "Folder playlists", "", |ui| {
                let lib = app.lib.clone();
                if lib.snap.playlists.is_empty() {
                    ui.label(RichText::new("No folder playlists yet.").color(theme::text_3()));
                }
                for p in &lib.snap.playlists {
                    split_row(
                        ui,
                        |ui| {
                            ui.label(RichText::new(&p.name).strong());
                            let n = format!("{} · {}", actions::plural(p.track_ids.len(), "song"), actions::plural(p.folders.len(), "folder"));
                            ui.label(RichText::new(n).color(theme::text_3()).size(12.0));
                        },
                        |ui| {
                            if ui.small_button("Remove").clicked() {
                                app.actions.push(Action::RemovePlaylist(p.id));
                            }
                            if ui.small_button("Open").clicked() {
                                app.actions.push(Action::Go(Route::Playlist(p.id)));
                            }
                        },
                    );
                }
                ui.horizontal_wrapped(|ui| {
                    if ui.button("New playlist from folders…").clicked() {
                        app.actions.push(Action::AddPlaylist);
                    }
                    if ui.button("Make every sub-folder a playlist…").clicked() {
                        app.actions.push(Action::AddSubfolderPlaylists);
                    }
                });
            });

            section(ui, "File names", "", |ui| {
                row(ui, "Prefer the Artist tag", "Over the band in the file name.", |ui| {
                    toggle(app, ui, s.prefer_tag_artist, |s| s.prefer_tag_artist = !s.prefer_tag_artist)
                });
                row(ui, "Name style", "For downloads and renaming from tags.", |ui| {
                    choice(app, ui, "name-style", &s.name_style, &[
                        ("band_title", "BAND song name (ALESTORM drink)"),
                        ("band_dash_title", "Band - Song (Alestorm - Drink)"),
                        ("title", "Song name only"),
                    ], |s, v| s.name_style = v)
                });
            });

            section(ui, "Shuffle & ratings", "", |ui| {
                row(ui, "Smart shuffle", "Favours higher-rated songs.", |ui| {
                    toggle(app, ui, s.smart_shuffle, |s| s.smart_shuffle = !s.smart_shuffle)
                });
                ui.label(
                    RichText::new("Songs start at 3★. Hearing 80% or more raises the rating, skipping lowers it.")
                        .size(12.0)
                        .color(theme::text_3()),
                );
            });

            section(ui, "Mixes n' Radio", "", |ui| {
                let hint = format!("1 to {}", crate::radio::MAX_SLOTS);
                row(ui, "Radio slots", &hint, |ui| radio_slots(app, ui));
                let hidden = super::mixes::hidden_radios(app);
                if hidden > 0 {
                    let text = format!("{} hidden", actions::plural(hidden, "radio"));
                    ui.label(RichText::new(text).size(12.0).color(theme::text_3()));
                }
            });

            section(ui, "Appearance", "", |ui| {
                row(ui, "Accent colour", "", |ui| {
                    let mut picked = None;
                    for (id, label) in theme::ACCENTS {
                        let (r, resp) = ui.allocate_exact_size(egui::vec2(24.0, 24.0), egui::Sense::click());
                        ui.painter().circle_filled(r.center(), 10.0, theme::accent(id).main);
                        if s.accent == id {
                            ui.painter().circle_stroke(r.center(), 12.0, (2.0, theme::text()));
                            picked = Some(label);
                        }
                        if resp.on_hover_text(label).clicked() {
                            app.update_settings(move |s| s.accent = id.to_string());
                        }
                    }
                    if let Some(label) = picked {
                        ui.label(RichText::new(label).color(theme::text_3()));
                    }
                });
                row(ui, "Interface size", "Ctrl + / Ctrl − / Ctrl 0", |ui| {
                    let mut z = (s.ui_zoom * 100.0).round() as f32;
                    let r = ui.add(egui::Slider::new(&mut z, 60.0..=200.0).step_by(5.0).suffix("%"));
                    if r.drag_stopped() || (r.changed() && !r.dragged()) {
                        app.update_settings(move |s| s.ui_zoom = (z / 100.0) as f64);
                    }
                });
            });

            section(ui, "Downloads & converting", "", |ui| {
                row(ui, "Download format", "", |ui| {
                    choice(app, ui, "dl-format", &s.download_format, &[("mp3", "MP3"), ("original", "Original quality (no re-encode)")], |s, v| s.download_format = v)
                });
                row(ui, "MP3 quality", "", |ui| {
                    choice(app, ui, "mp3-q", &s.mp3_quality, &[
                        ("v0", "Best (VBR ~245 kbps)"),
                        ("320", "320 kbps"),
                        ("256", "256 kbps"),
                        ("192", "192 kbps"),
                        ("128", "128 kbps"),
                    ], |s, v| s.mp3_quality = v)
                });
                row(ui, "Embed cover art", "", |ui| {
                    toggle(app, ui, s.embed_cover, |s| s.embed_cover = !s.embed_cover)
                });
                row(ui, "Delete the original after converting", &format!("Moves it to the {}.", actions::trash_name()), |ui| {
                    toggle(app, ui, s.delete_original_after_convert, |s| s.delete_original_after_convert = !s.delete_original_after_convert)
                });
            });

            section(ui, "Tools", "Needed for YouTube Music.", |ui| {
                match &app.settings_view.tools.clone() {
                    None => {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Checking…");
                        });
                    }
                    Some(tools) => {
                        for t in tools {
                            let Some(tool) = Tool::from_name(&t.name) else { continue };
                            // Whether the user picked its location, and how to set that.
                            type SetPath = fn(&mut Settings, Option<String>);
                            let (custom, set): (bool, SetPath) = match tool {
                                Tool::YtDlp => (s.ytdlp_path.is_some(), |s, p| s.ytdlp_path = p),
                                Tool::Deno => (s.deno_path.is_some(), |s, p| s.deno_path = p),
                            };
                            let busy = installer::busy(tool);
                            let mut install = false;
                            split_row(
                                ui,
                                |ui| {
                                    ui.label(RichText::new(&t.name).strong());
                                    if busy {
                                        widgets::spinner(ui, 12.0);
                                        ui.label(RichText::new("Installing…").color(theme::text_2()));
                                        return;
                                    }
                                    match &t.path {
                                        Some(p) => {
                                            ui.label(RichText::new("✔").color(theme::good()));
                                            ui.label(RichText::new(t.version.clone().unwrap_or_default()).color(theme::text_2()));
                                            if t.own {
                                                ui.label(RichText::new("Installed by Playr").size(11.5).color(accent.text));
                                            }
                                            ui.label(RichText::new(p).color(theme::text_3()).size(11.5)).on_hover_text(p);
                                        }
                                        None => {
                                            ui.label(RichText::new("Not found.").color(theme::warn()));
                                            let fill = egui::Button::new(RichText::new("Install…").color(Color32::WHITE)).fill(accent.main).small();
                                            install = ui.add(fill).clicked();
                                        }
                                    }
                                },
                                |ui| {
                                    if busy {
                                        return;
                                    }
                                    if custom && ui.small_button("Find automatically").clicked() {
                                        app.update_settings_then(move |s| set(s, None), check_tools);
                                    }
                                    if ui.small_button("Locate…").clicked() {
                                        app.spawn(|| api::pick_file(Some("Locate the program".into()), false), move |app, p| {
                                            if let Some(p) = p {
                                                app.update_settings_then(move |s| set(s, Some(p)), check_tools);
                                            }
                                        });
                                    }
                                    if t.own {
                                        if ui.small_button("Remove").clicked() {
                                            app.actions.push(Action::RemoveTool(tool));
                                        }
                                        if tool != Tool::YtDlp && ui.small_button("Reinstall / update").clicked() {
                                            super::install::start(app, vec![tool]);
                                        }
                                    }
                                },
                            );
                            if install {
                                super::install::open(app, None);
                            }
                            if t.own_unused && !busy {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(format!("Playr's own copy of {} is unused.", t.name))
                                            .size(11.5)
                                            .color(theme::text_3()),
                                    );
                                    if ui.small_button("Remove it").clicked() {
                                        app.actions.push(Action::RemoveTool(tool));
                                    }
                                });
                            }
                        }
                    }
                }
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Re-check").clicked() {
                        check_tools(app);
                    }
                    if app.has_ytdlp && ui.button("Update yt-dlp").on_hover_text("Usually fixes YouTube when it stops playing").clicked() {
                        app.settings_view.ytdlp_update = Some("Updating…".into());
                        app.run(api::update_ytdlp, |app, out| app.settings_view.ytdlp_update = Some(out));
                    }
                });
                if let Some(out) = &app.settings_view.ytdlp_update {
                    ui.add(egui::Label::new(RichText::new(out).monospace().size(11.5).color(theme::text_3())).wrap());
                }
            });

            section(ui, "YouTube", "", |ui| {
                row(
                    ui,
                    "Sign-in",
                    "Uses this browser's YouTube login for your playlists and exports, and for playback only if YouTube asks for it.",
                    |ui| youtube_sign_in(app, ui, s.youtube_sign_in.as_deref()),
                );
                if let Some(out) = &app.settings_view.sign_in_test {
                    ui.add(egui::Label::new(RichText::new(out).size(12.0).color(theme::text_2())).wrap());
                }
                if s.youtube_sign_in.as_deref().is_some_and(|c| !c.trim().is_empty()) {
                    row(ui, "Account", "", |ui| youtube_web_account(app, ui));
                }
                ui.add_space(6.0);
                let official = |app: &mut App, ui: &mut Ui| {
                    ui.label(
                        RichText::new(
                            "For browsers Playr can't read (Chrome, Edge and Brave on Windows). \
                             Needs a free Google Cloud project of your own; exports are limited to about 200 songs a day.",
                        )
                        .size(11.5)
                        .color(theme::text_3()),
                    );
                    ui.add_space(6.0);
                    youtube_account(app, ui, accent.main);
                };
                let linked = app.settings_view.account.as_ref().is_some_and(|a| a.linked);
                if linked {
                    ui.separator();
                    ui.add_space(6.0);
                    ui.label("Official API");
                    official(app, ui);
                } else {
                    egui::CollapsingHeader::new(RichText::new("Or use YouTube's official API instead").size(12.0))
                        .id_salt("yt-official-api")
                        .show(ui, |ui| official(app, ui));
                }
            });

            let merged = (!app.lib.snap.aliases.is_empty()).then(|| actions::fmt_num(app.lib.snap.aliases.len()));
            folding_section(app, ui, "merged", "Merged bands", "", merged, |app, ui| {
                let aliases = app.lib.snap.aliases.clone();
                if aliases.is_empty() {
                    ui.label(RichText::new("None yet.").color(theme::text_3()));
                }
                for a in aliases {
                    split_row(
                        ui,
                        |ui| {
                            ui.label(RichText::new(&a.alias_key).color(theme::text_2()));
                            ui.label("→");
                            ui.label(RichText::new(&a.target_name).strong());
                        },
                        |ui| {
                            if ui.small_button("Undo").clicked() {
                                app.actions.push(Action::Unmerge(a.alias_key.clone()));
                            }
                        },
                    );
                }
            });

            let changed = (!app.settings.keybinds.is_empty()).then(|| format!("{} changed", app.settings.keybinds.len()));
            folding_section(app, ui, "shortcuts", "Keyboard shortcuts", "Click to change, right-click to remove.", changed, shortcuts);

            ui.label(RichText::new(format!("Playr {} · data in {}", env!("CARGO_PKG_VERSION"), crate::util::path_str(&app.core.data_dir))).size(11.5).color(theme::text_3()));
        });
    });
}

fn shortcuts(app: &mut App, ui: &mut Ui) {
    let capture = keys::CAPTURE.lock().clone();
    // Record the next key press for the shortcut being changed.
    if let Some((id, idx)) = &capture {
        let pressed = ui.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Key { key, pressed: true, modifiers, .. } => Some((*key, *modifiers)),
                _ => None,
            })
        });
        if let Some((key, mods)) = pressed {
            *keys::CAPTURE.lock() = None;
            if key != egui::Key::Escape {
                if let Some(combo) = keys::combo_of(mods, key) {
                    let mut list = keys::bindings(app, id);
                    match idx {
                        Some(i) if *i < list.len() => list[*i] = combo,
                        _ => list.push(combo),
                    }
                    let id = id.clone();
                    app.update_settings(move |s| {
                        s.keybinds.insert(id, list);
                    });
                }
            }
        }
    }
    // Plain rows rather than a Grid: a Grid remembers its column widths, so it wouldn't shrink
    // with the window.
    let label_w = (ui.available_width() * 0.4).clamp(140.0, 260.0);
    {
        for (id, label, _) in keys::ACTIONS {
            ui.horizontal_wrapped(|ui| {
                ui.add_sized([label_w, 20.0], egui::Label::new(*label).truncate());
                let list = keys::bindings(app, id);
                for (i, combo) in list.iter().enumerate() {
                    let listening = capture.as_ref().is_some_and(|(cid, ci)| cid == id && *ci == Some(i));
                    let text = if listening { "Press keys…".to_string() } else { keys::pretty(combo) };
                    let resp = ui.add(egui::Button::new(RichText::new(text).monospace().size(12.0)).small());
                    if resp.clicked() {
                        *keys::CAPTURE.lock() = Some((id.to_string(), Some(i)));
                    }
                    let id_s = id.to_string();
                    resp.context_menu(|ui| {
                        if ui.button("Remove this shortcut").clicked() {
                            let mut l = keys::bindings(app, &id_s);
                            l.remove(i);
                            let id = id_s.clone();
                            app.update_settings(move |s| {
                                s.keybinds.insert(id, l);
                            });
                            ui.close();
                        }
                    });
                }
                let adding = capture.as_ref().is_some_and(|(cid, ci)| cid == id && ci.is_none());
                if ui.small_button(if adding { "Press keys…" } else { "+" }).on_hover_text("Add another shortcut").clicked() {
                    *keys::CAPTURE.lock() = Some((id.to_string(), None));
                }
                if app.settings.keybinds.contains_key(*id) && ui.small_button("↺").on_hover_text("Back to default").clicked() {
                    let id = id.to_string();
                    app.update_settings(move |s| {
                        s.keybinds.remove(&id);
                    });
                }
            });
        }
    }
    if !app.settings.keybinds.is_empty() && ui.button("Reset all to defaults").clicked() {
        app.update_settings(|s| s.keybinds.clear());
        app.toasts.success("Shortcuts reset");
    }
}
