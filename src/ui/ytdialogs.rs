//! Dialogs for YouTube playlists: importing one, downloading many songs at once, and
//! exporting a folder playlist to your YouTube account.

use super::actions::{self, plural, Action};
use super::dialogs::{buttons, field, Dialog};
use super::images::ImgKey;
use super::theme;
use super::widgets::{self, fmt_time};
use super::{App, Route};
use crate::api::{self, FolderOption};
use crate::player::OnlineItem;
use crate::ytapi::{AccountPlaylist, AccountStatus};
use crate::ytplaylists::{Confidence, ExportMatch, ExportPick};
use egui::{Color32, RichText, Ui, Vec2};

fn find<T>(app: &mut App, pick: impl Fn(&mut Dialog) -> Option<&mut T>) -> Option<&mut T> {
    app.dialogs.stack.iter_mut().find_map(pick)
}

fn open_settings(app: &mut App) {
    app.dialogs.stack.clear();
    app.go(Route::Settings);
}

/// A browser (or cookies.txt) is chosen under Settings → YouTube → Sign-in.
fn signed_in(app: &App) -> bool {
    app.settings.youtube_sign_in.as_deref().is_some_and(|s| !s.trim().is_empty())
}

// ---------------------------------------------------------------------------------------------
// Import

pub struct Import {
    link: String,
    focused: bool,
    /// What's being imported right now.
    busy: Option<String>,
    error: Option<String>,
    account: Option<AccountStatus>,
    mine: Option<Result<Vec<AccountPlaylist>, String>>,
}

fn import_mut(d: &mut Dialog) -> Option<&mut Import> {
    match d {
        Dialog::YtImport(i) => Some(&mut **i),
        _ => None,
    }
}

pub fn open_import(app: &mut App) {
    app.dialogs.push(Dialog::YtImport(Box::new(Import { link: String::new(), focused: false, busy: None, error: None, account: None, mine: None })));
    app.run(api::yt_account, |app, st| {
        // Your playlists come through the browser's sign-in, or the linked account.
        let can_list = st.linked || signed_in(app);
        if let Some(d) = find(app, import_mut) {
            d.account = Some(st);
        }
        if can_list {
            app.spawn_core(api::yt_my_playlists, |app, r| {
                if let Some(d) = find(app, import_mut) {
                    d.mine = Some(r);
                }
            });
        }
    });
}

fn start_import(app: &mut App, d: &mut Import, link: String, what: String) {
    d.busy = Some(what);
    d.error = None;
    app.spawn_core(move |core| api::yt_import(core, link), |app, r| match r {
        Ok(imp) => {
            app.dialogs.stack.retain(|d| !matches!(d, Dialog::YtImport(_)));
            app.toasts.success(if imp.refreshed {
                format!("“{}” was already here — {} from YouTube", imp.name, plural(imp.songs, "new song"))
            } else {
                format!("Imported “{}” — {}", imp.name, plural(imp.songs, "song"))
            });
            app.go(Route::YtPlaylist(imp.id));
        }
        Err(e) => {
            if let Some(d) = find(app, import_mut) {
                d.busy = None;
                d.error = Some(e);
            }
        }
    });
}

pub fn import(app: &mut App, ui: &mut Ui, d: &mut Import, accent: Color32) -> bool {
    ui.set_width(560.0);
    ui.label(RichText::new("Import from YouTube").size(17.0).strong());
    ui.label(
        RichText::new("Its songs stream, and the ones you already have play from your own files. Download any of them, or all, whenever you like.")
            .size(11.5)
            .color(theme::text_3()),
    );
    ui.add_space(8.0);
    ui.label(RichText::new("Playlist link (YouTube or YouTube Music)").size(12.0).color(theme::text_2()));
    let busy = d.busy.is_some();
    let mut go = false;
    ui.horizontal(|ui| {
        let r = ui.add_enabled(!busy, egui::TextEdit::singleline(&mut d.link).hint_text("https://music.youtube.com/playlist?list=…").desired_width(440.0));
        if !d.focused {
            d.focused = true;
            r.request_focus();
        }
        go |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        go |= ui
            .add_enabled(!busy && !d.link.trim().is_empty(), egui::Button::new(RichText::new("Import").color(Color32::WHITE)).fill(accent))
            .clicked();
    });
    if go && !busy && !d.link.trim().is_empty() {
        if crate::ytplaylists::playlist_id(&d.link).is_none() {
            d.error = Some("That doesn't look like a playlist link — it should have “list=” in it.".into());
        } else {
            let link = d.link.trim().to_string();
            start_import(app, d, link.clone(), link);
        }
    }
    if let Some(what) = &d.busy {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.add(egui::Label::new(RichText::new(format!("Importing {what}…")).color(theme::text_2())).truncate());
        });
    }
    if let Some(e) = &d.error {
        ui.add(egui::Label::new(RichText::new(e.as_str()).color(theme::bad())).wrap());
    }
    if !busy {
        let find = ui
            .horizontal(|ui| {
                ui.label(RichText::new("No link?").size(12.0).color(theme::text_3()));
                ui.small_button("🔍  Search for playlists").on_hover_text("Opens the Playlists tab of the search bar").clicked()
            })
            .inner;
        if find {
            super::search::find_playlists(app);
            return true;
        }
    }

    ui.add_space(10.0);
    ui.separator();
    ui.label(RichText::new("Your playlists").strong());
    let imported: std::collections::HashMap<String, i64> = app.lib.snap.yt_playlists.iter().map(|p| (p.source_id.clone(), p.id)).collect();
    let mut close = false;
    let signed_in = signed_in(app);
    let list = match (&d.account, &d.mine) {
        (None, _) => {
            ui.spinner();
            None
        }
        (Some(st), _) if !st.linked && !signed_in => {
            ui.label(
                RichText::new("Choose the browser you're signed in to YouTube with to pick from your own playlists here — private ones and your Liked music too.")
                    .size(12.0)
                    .color(theme::text_3()),
            );
            if ui.button("Set up in Settings → YouTube").clicked() {
                open_settings(app);
                close = true;
            }
            None
        }
        (Some(_), None) => {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Loading your playlists…").color(theme::text_3()));
            });
            None
        }
        (Some(_), Some(Err(e))) => {
            ui.add(egui::Label::new(RichText::new(e.as_str()).color(theme::bad())).wrap());
            None
        }
        (Some(_), Some(Ok(list))) => {
            if list.is_empty() {
                ui.label(RichText::new("Your account has no playlists yet.").color(theme::text_3()));
            }
            Some(list.clone())
        }
    };
    if let Some(list) = list {
        egui::ScrollArea::vertical().max_height(300.0).auto_shrink([false, true]).show(ui, |ui| {
            for p in &list {
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(36.0), egui::Sense::hover());
                    widgets::image_or_placeholder(ui, &mut app.images, p.thumbnail.clone().map(ImgKey::Web), r, &p.title, 4);
                    ui.vertical(|ui| {
                        ui.add(egui::Label::new(RichText::new(&p.title).strong()).truncate());
                        let count = p.count.map(|c| plural(c as usize, "song")).unwrap_or_default();
                        let sub = [count, p.privacy.clone()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
                        ui.label(RichText::new(sub).size(11.5).color(theme::text_3()));
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let id = if p.id == "LL" { "LM".to_string() } else { p.id.clone() };
                        match imported.get(&id).or(imported.get(&p.id)) {
                            Some(&pl) => {
                                if ui.button("Open").on_hover_text("Already imported").clicked() {
                                    app.go(Route::YtPlaylist(pl));
                                    close = true;
                                }
                            }
                            None => {
                                if ui.add_enabled(!busy, egui::Button::new("Import")).clicked() {
                                    start_import(app, d, p.id.clone(), format!("“{}”", p.title));
                                }
                            }
                        }
                    });
                });
                ui.add_space(2.0);
            }
        });
    }
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Close").clicked() {
                close = true;
            }
        });
    });
    close
}

// ---------------------------------------------------------------------------------------------
// Downloading many songs

pub struct DownloadMany {
    label: String,
    /// The songs not in the library yet.
    todo: Vec<OnlineItem>,
    have: usize,
    folder: String,
    sub: bool,
    sub_name: String,
    format: String,
    embed: bool,
    options: Option<Vec<FolderOption>>,
}

pub fn open_download(app: &mut App, label: String, items: Vec<OnlineItem>) {
    if !app.has_ytdlp {
        app.toasts.error("Downloading needs yt-dlp — see Settings → Tools.");
        return;
    }
    let total = items.len();
    let todo: Vec<OnlineItem> = items.into_iter().filter(|i| app.lib.snap.local_copy(i).is_none()).collect();
    if todo.is_empty() {
        app.toasts.info("You already have all of these songs");
        return;
    }
    if todo.len() == 1 {
        app.actions.push(Action::Download(todo.into_iter().next().unwrap()));
        return;
    }
    let folder = app.settings.download_folder.clone().or_else(|| app.settings.library_folders.first().cloned()).unwrap_or_default();
    app.dialogs.push(Dialog::YtDownload(Box::new(DownloadMany {
        have: total - todo.len(),
        todo,
        folder,
        sub: true,
        sub_name: crate::util::sanitize_file_name(&label),
        label,
        format: app.settings.download_format.clone(),
        embed: app.settings.embed_cover,
        options: None,
    })));
    app.run(api::folder_options, |app, opts| {
        if let Some(d) = find(app, |d| match d {
            Dialog::YtDownload(d) => Some(&mut **d),
            _ => None,
        }) {
            d.options = Some(opts);
        }
    });
}

pub fn download(app: &mut App, ui: &mut Ui, d: &mut DownloadMany, accent: Color32) -> bool {
    ui.set_width(500.0);
    let n = d.todo.len();
    ui.label(RichText::new(format!("Download {}", plural(n, "song"))).size(17.0).strong());
    let mut sub = format!("From “{}”.", d.label);
    if d.have > 0 {
        sub += &format!(" You already have {} — {} skipped.", plural(d.have, "song"), if d.have == 1 { "it's" } else { "they're" });
    }
    ui.label(RichText::new(sub).size(12.0).color(theme::text_3()));
    ui.add_space(6.0);
    ui.label(RichText::new("Save to folder").size(12.0).color(theme::text_2()));
    ui.horizontal(|ui| {
        egui::ComboBox::from_id_salt("dlmany-folder").selected_text(actions::folder_name(&d.folder)).width(360.0).show_ui(ui, |ui| match &d.options {
            None => {
                ui.spinner();
            }
            Some(opts) => {
                for o in opts {
                    ui.selectable_value(&mut d.folder, o.path.clone(), &o.label).on_hover_text(&o.path);
                }
            }
        });
        if ui.button("Browse…").clicked() {
            if let Some(p) = api::pick_folder(Some("Save to folder".into()), Some(d.folder.clone())) {
                d.folder = p;
            }
        }
    });
    ui.horizontal(|ui| {
        ui.checkbox(&mut d.sub, "In a new folder named");
        ui.add_enabled(d.sub, egui::TextEdit::singleline(&mut d.sub_name).desired_width(240.0));
    });
    ui.horizontal(|ui| {
        ui.selectable_value(&mut d.format, "mp3".to_string(), "MP3");
        ui.selectable_value(&mut d.format, "original".to_string(), "Original quality (no re-encode)");
    });
    ui.checkbox(&mut d.embed, "Embed cover art");
    ui.label(
        RichText::new("Songs download one at a time with a short pause between them, so YouTube doesn't get suspicious. Keep listening meanwhile — the progress is under Downloads.")
            .size(11.5)
            .color(theme::text_3()),
    );
    if d.folder.is_empty() {
        ui.colored_label(theme::warn(), "Add a music folder first (Settings → Music folders).");
    }
    let needs_ffmpeg = d.format == "mp3" && !app.has_ffmpeg;
    if needs_ffmpeg {
        ui.colored_label(theme::warn(), "MP3 needs ffmpeg — pick “Original” or install ffmpeg.");
    }
    let sub_ok = !d.sub || !crate::util::sanitize_file_name(&d.sub_name).is_empty();
    let (ok, cancel) = buttons(ui, &format!("Download {}", plural(n, "song")), false, !d.folder.is_empty() && !needs_ffmpeg && sub_ok, accent);
    if ok {
        let folder = if d.sub {
            crate::util::path_str(&std::path::Path::new(&d.folder).join(crate::util::sanitize_file_name(&d.sub_name)))
        } else {
            d.folder.clone()
        };
        let (label, items, format, embed) = (d.label.clone(), d.todo.clone(), d.format.clone(), d.embed);
        app.run(move |core| api::yt_download_many(core, label, items, folder, format, embed), move |app, _| {
            app.toasts.info(format!("Downloading {} in the background…", plural(n, "song")));
        });
        return true;
    }
    cancel
}

// ---------------------------------------------------------------------------------------------
// Export

pub struct Export {
    token: u64,
    playlist: i64,
    name: String,
    privacy: String,
    /// Exporting is possible: with the browser's sign-in or the linked account. None while
    /// checking the account.
    ready: Option<bool>,
    /// Through the linked account's official API, which has a daily quota.
    api: bool,
    /// The YouTube playlist an earlier export made: (id, title).
    existing: Option<(String, String)>,
    /// None while loading.
    rows: Option<Vec<ExportRow>>,
}

struct ExportRow {
    track_id: i64,
    name: String,
    state: MatchState,
    include: bool,
    choice: usize,
}

enum MatchState {
    Waiting,
    Searching,
    Found(ExportMatch),
    Failed(String),
}

fn export_mut(token: u64) -> impl Fn(&mut Dialog) -> Option<&mut Export> {
    move |d| match d {
        Dialog::YtExport(e) if e.token == token => Some(&mut **e),
        _ => None,
    }
}

pub fn open_export(app: &mut App, playlist: i64) {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let token = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let Some(pl) = app.lib.playlist(playlist).cloned() else { return };
    app.dialogs.push(Dialog::YtExport(Box::new(Export {
        token,
        playlist,
        name: pl.name.clone(),
        privacy: "private".into(),
        ready: None,
        api: false,
        existing: None,
        rows: None,
    })));
    app.run(api::yt_account, move |app, st| {
        let ready = st.linked || signed_in(app);
        if let Some(e) = find(app, export_mut(token)) {
            e.ready = Some(ready);
            e.api = st.linked;
        }
        if !ready {
            return;
        }
        app.run(move |core| api::yt_export_state(core, playlist), move |app, state| {
            let lib = app.lib.clone();
            let Some(pl) = lib.playlist(playlist) else { return };
            let rows = pl
                .track_ids
                .iter()
                .filter(|id| !state.decided.contains(id))
                .filter_map(|&id| lib.track(id))
                .map(|t| ExportRow {
                    track_id: t.id,
                    name: if t.band.is_empty() { t.title.clone() } else { format!("{} — {}", t.band, t.title) },
                    state: MatchState::Waiting,
                    include: false,
                    choice: 0,
                })
                .collect();
            if let Some(e) = find(app, export_mut(token)) {
                e.existing = state.yt_playlist_id.zip(state.title);
                e.rows = Some(rows);
            }
            export_next(app, token);
        });
    });
}

/// Finds the next song on YouTube Music. One at a time (searches are spaced out anyway);
/// closing the dialog ends the chain.
fn export_next(app: &mut App, token: u64) {
    let Some(e) = find(app, export_mut(token)) else { return };
    let Some(row) = e.rows.iter_mut().flatten().find(|r| matches!(r.state, MatchState::Waiting)) else { return };
    row.state = MatchState::Searching;
    let id = row.track_id;
    app.spawn_core(move |core| api::yt_export_match(core, id), move |app, r| {
        let Some(e) = find(app, export_mut(token)) else { return };
        if let Some(row) = e.rows.iter_mut().flatten().find(|r| r.track_id == id) {
            row.state = match r {
                Ok(m) => {
                    row.include = matches!(m.confidence, Confidence::Known | Confidence::Good);
                    MatchState::Found(m)
                }
                Err(e) => MatchState::Failed(e),
            };
        }
        export_next(app, token);
    });
}

fn candidate_text(r: &crate::youtube::SearchResult) -> String {
    let mut s = if r.artist.is_empty() { r.title.clone() } else { format!("{} — {}", r.title, r.artist) };
    if let Some(d) = r.duration {
        s += &format!("  ·  {}", fmt_time(d));
    }
    s
}

pub fn export(app: &mut App, ui: &mut Ui, d: &mut Export, accent: Color32) -> bool {
    ui.set_width(680.0);
    let title = match &d.existing {
        Some((_, t)) => format!("Add new songs to “{t}” on YouTube"),
        None => format!("Export “{}” to YouTube", app.lib.playlist(d.playlist).map(|p| p.name.as_str()).unwrap_or("playlist")),
    };
    ui.label(RichText::new(title).size(17.0).strong());
    let mut close = false;
    match d.ready {
        None => {
            ui.spinner();
            return ui.button("Cancel").clicked();
        }
        Some(false) => {
            ui.label("Exporting uses your YouTube sign-in: choose the browser you're signed in to YouTube with, and Playr creates the playlist on that account.");
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(RichText::new("Set up in Settings").color(Color32::WHITE)).fill(accent)).clicked() {
                    open_settings(app);
                    close = true;
                }
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            });
            return close;
        }
        Some(true) => {}
    }
    let Some(rows) = &mut d.rows else {
        ui.spinner();
        return ui.button("Cancel").clicked();
    };
    if rows.is_empty() {
        ui.label("Every song in this playlist is on YouTube already (or you chose to leave it out).");
        if let Some((yt, _)) = &d.existing {
            if ui.button("📋  Copy link").clicked() {
                actions::copy_link(app, ui, crate::ytplaylists::playlist_url(yt));
            }
        }
        ui.add_space(6.0);
        return ui.button("Close").clicked();
    }
    match &d.existing {
        Some(_) => {
            ui.label(RichText::new(format!("{} not on it yet.", plural(rows.len(), "song"))).color(theme::text_2()));
        }
        None => {
            field(ui, "Name on YouTube", &mut d.name, "", 460.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Who can see it:").size(12.0).color(theme::text_2()));
                ui.selectable_value(&mut d.privacy, "private".to_string(), "Only you");
                ui.selectable_value(&mut d.privacy, "unlisted".to_string(), "Anyone with the link");
                ui.selectable_value(&mut d.privacy, "public".to_string(), "Public");
            });
        }
    }
    ui.add_space(4.0);
    let n = rows.len();
    let done = rows.iter().filter(|r| matches!(r.state, MatchState::Found(_) | MatchState::Failed(_))).count();
    if done < n {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new(format!("Finding song {} of {n} on YouTube Music…", done + 1)).color(theme::text_2()));
        });
    } else {
        ui.label(RichText::new("Tick the songs to add, and check the ones marked ⚠ — the list shows what was found on YouTube Music.").size(11.5).color(theme::text_3()));
    }
    egui::ScrollArea::vertical().max_height(380.0).auto_shrink([false, true]).show(ui, |ui| {
        for row in rows.iter_mut() {
            ui.horizontal(|ui| {
                let found = matches!(&row.state, MatchState::Found(m) if !m.candidates.is_empty());
                ui.add_enabled(found, egui::Checkbox::without_text(&mut row.include));
                ui.allocate_ui_with_layout(Vec2::new(230.0, 18.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.set_min_width(230.0);
                    ui.add(egui::Label::new(RichText::new(&row.name).strong()).truncate()).on_hover_text(&row.name);
                });
                match &row.state {
                    MatchState::Waiting => {}
                    MatchState::Searching => {
                        ui.spinner();
                    }
                    MatchState::Failed(e) => {
                        ui.add(egui::Label::new(RichText::new(e.as_str()).size(11.5).color(theme::bad())).truncate());
                    }
                    MatchState::Found(m) if m.candidates.is_empty() => {
                        ui.label(RichText::new("✕ Not found on YouTube Music").size(11.5).color(theme::text_3()));
                    }
                    MatchState::Found(m) => {
                        let (badge, color, tip) = match m.confidence {
                            Confidence::Known => ("✔", theme::good(), "You downloaded this very video"),
                            Confidence::Good => ("✔", theme::good(), "Same artist, title and length"),
                            _ => ("⚠", theme::warn(), "Not quite the same — check it"),
                        };
                        ui.label(RichText::new(badge).color(color)).on_hover_text(tip);
                        let selected = m.candidates.get(row.choice).map(candidate_text).unwrap_or_default();
                        egui::ComboBox::from_id_salt(("export-pick", row.track_id)).selected_text(selected).width(330.0).show_ui(ui, |ui| {
                            for (i, c) in m.candidates.iter().enumerate() {
                                if ui.selectable_label(row.choice == i, candidate_text(c)).clicked() {
                                    row.choice = i;
                                    row.include = true;
                                }
                            }
                        });
                    }
                }
            });
        }
    });
    let picked = rows.iter().filter(|r| r.include).count();
    ui.add_space(4.0);
    let note = if d.api {
        "Adding uses your Google project's daily YouTube quota: about 200 songs a day; if it runs out, the rest go up tomorrow. \
         Songs you leave unticked aren't asked about again. After this the playlist stays in sync: songs added to the folder go up \
         by themselves when they're found for sure, and songs gone from it come off."
    } else {
        "Songs you leave unticked aren't asked about again. After this the playlist stays in sync: songs added to the folder go up \
         by themselves when they're found for sure, and songs gone from it come off."
    };
    ui.label(RichText::new(note).size(11.5).color(theme::text_3()));
    let ready = done == n && picked > 0 && (d.existing.is_some() || !d.name.trim().is_empty());
    let (ok, cancel) = buttons(ui, &format!("Add {} to YouTube", plural(picked, "song")), false, ready, accent);
    if ok {
        let picks: Vec<ExportPick> = rows
            .iter()
            .filter_map(|r| match &r.state {
                MatchState::Found(m) if !m.candidates.is_empty() => Some(ExportPick {
                    track_id: r.track_id,
                    video_id: r.include.then(|| m.candidates.get(r.choice).map(|c| c.video_id.clone())).flatten(),
                }),
                // Not found: asked about again next time.
                _ => None,
            })
            .collect();
        let (playlist, name, privacy) = (d.playlist, d.name.trim().to_string(), d.privacy.clone());
        app.run(move |core| api::yt_export(core, playlist, name, privacy, picks), |app, _| {
            app.toasts.info("Adding the songs on YouTube in the background — the progress is under Downloads");
        });
        return true;
    }
    cancel || close
}
