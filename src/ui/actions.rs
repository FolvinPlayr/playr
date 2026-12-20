//! Things you can do with songs, bands and playlists. Menus and buttons queue an `Action`;
//! they run after the frame is drawn (so drawing code never has to borrow the whole app).

use super::dialogs::Dialog;
use super::{App, Route};
use crate::api;
use crate::model::Library;
use crate::player::{Context, Ctx, Item};
use egui::Ui;

#[derive(Clone, Debug)]
pub enum Action {
    Go(Route),
    Back,
    /// Play `ids` starting at `start` (shuffle follows the shuffle button).
    PlayFrom { ids: Vec<i64>, start: usize, ctx: Option<Context> },
    PlayIds { ids: Vec<i64>, ctx: Option<Context> },
    ShuffleIds { ids: Vec<i64>, ctx: Option<Context> },
    PlayNext(Vec<Item>),
    Enqueue(Vec<Item>),
    PlayNow(Item),
    Rate { ids: Vec<i64>, rating: Option<f64> },
    ResetStats(Vec<i64>),
    Delete(Vec<i64>),
    EditTags(Vec<i64>),
    FillOnline(Vec<i64>),
    Rename(i64),
    Convert(Vec<i64>),
    Move { ids: Vec<i64>, dest: Option<String>, copy: bool },
    Reveal(String),
    OpenFolder(String),
    Info(i64),
    MergeBand(String),
    MergeInto { from: String, into: String },
    Unmerge(String),
    DismissMerge(String),
    AddLibraryFolder,
    RemoveLibraryFolder(String),
    AddPlaylist,
    AddSubfolderPlaylists,
    AddPlaylistFolders(i64),
    RemovePlaylistFolder { id: i64, path: String },
    SetPlaylistRecursive { id: i64, recursive: bool },
    RenamePlaylist(i64),
    RemovePlaylist(i64),
    ChoosePlaylistImage(i64),
    FindPlaylistImage(i64),
    ClearPlaylistImage(i64),
    Download(crate::player::OnlineItem),
    Rescan,
    /// Play these (local or online) songs; `shuffle` None follows the shuffle button.
    PlayItems { items: Vec<Item>, start: Option<usize>, shuffle: Option<bool>, ctx: Option<Context> },
    YtImport,
    /// Sync an imported playlist with YouTube now; `quiet`: no toast unless it changed.
    YtSync { id: i64, quiet: bool },
    /// Stop keeping a folder playlist's YouTube copy in sync (the copy stays on YouTube).
    YtStopExport(i64),
    YtDownload { label: String, items: Vec<crate::player::OnlineItem> },
    /// Export a folder playlist to the linked YouTube account.
    YtExport(i64),
    YtRename(i64),
    YtRemove(i64),
    YtRemoveItems { id: i64, video_ids: Vec<String> },
    /// Check the songs of a playlist made from Spotify that weren't found for sure.
    SpotifyReview(i64),
    /// Pick other songs for these, in a playlist made from Spotify.
    SpotifyRecheck { id: i64, video_ids: Vec<String> },
    /// Add songs to one of your YouTube playlists, on YouTube too.
    YtAddSongs { id: i64, items: Vec<Item> },
    /// Make a playlist by hand, with these songs (asks for its name).
    MineNew(Vec<Item>),
    MineAdd { id: i64, items: Vec<Item> },
    MineRemoveItems { id: i64, items: Vec<Item> },
    MineRename(i64),
    MineRemove(i64),
    OpenUrl(String),
    /// Mixes n' Radio: new mixes in place of the ones there are.
    MixesRemake,
    /// Look for a mix's new songs again.
    MixFindAgain(String),
    /// A radio slot clicked: play it (or pause it), or ask for its link when it's empty.
    RadioSlot(usize),
    RadioEdit(usize),
    RadioRemove(usize),
    /// A radio slot's own picture: choose one, or go back to the station's.
    RadioArt(usize),
    RadioArtRemove(usize),
    PlayStation(crate::radio::Station),
    /// The radio button: the last radio on, or the radio off (back to the queue from before).
    RadioToggle,
    /// "Identify Song" on the station playing.
    RadioIdentify,
    // Confirmed versions of the destructive actions above.
    ResetStatsNow(Vec<i64>),
    DeleteNow(Vec<i64>),
    RemoveLibraryFolderNow(String),
    RemovePlaylistNow(i64),
    YtRemoveNow(i64),
    MineRemoveNow(i64),
}

/// Title and band of a queue item, for display.
pub fn item_title(lib: &Library, item: &Item) -> (String, String) {
    match item {
        Item::Local { id } => match lib.track(*id) {
            Some(t) => (t.title.clone(), t.band.clone()),
            None => ("Missing song".into(), String::new()),
        },
        Item::Online(o) => (o.title.clone(), o.artist.clone()),
        Item::Station(s) => (s.name.clone(), s.kind_label().to_string()),
    }
}

/// Puts a link on the clipboard and says so.
pub fn copy_link(app: &mut App, ui: &Ui, url: String) {
    ui.ctx().copy_text(url);
    app.toasts.info("Link copied");
}

pub fn plural(n: usize, word: &str) -> String {
    if n == 1 {
        format!("1 {word}")
    } else {
        format!("{} {word}s", fmt_num(n))
    }
}

pub fn fmt_num(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push('\u{202f}');
        }
        out.push(c);
    }
    out
}

pub fn trash_name() -> &'static str {
    if cfg!(windows) {
        "Recycle Bin"
    } else {
        "Trash"
    }
}

pub fn locals(ids: &[i64]) -> Vec<Item> {
    ids.iter().map(|&id| Item::Local { id }).collect()
}

/// Online songs as queue items: your own file where you have the song, the stream otherwise.
pub fn online_items(lib: &Library, items: &[crate::player::OnlineItem]) -> Vec<Item> {
    items
        .iter()
        .map(|o| match lib.snap.local_copy(o) {
            Some(id) => Item::Local { id },
            None => Item::Online(o.clone()),
        })
        .collect()
}

/// Right-click menu of a playlist imported from YouTube.
pub fn yt_playlist_menu(app: &mut App, ui: &mut Ui, id: i64) {
    let lib = app.lib.clone();
    let Some(pl) = lib.snap.yt_playlist(id) else { return };
    let ctx = Context::new(Ctx::YouTube { id }, pl.name.clone());
    if ui.button("🔀  Shuffle").clicked() {
        app.actions.push(Action::PlayItems { items: online_items(&lib, &pl.items), start: None, shuffle: Some(true), ctx: Some(ctx.clone()) });
        ui.close();
    }
    if ui.button("▶  Play in order").clicked() {
        app.actions.push(Action::PlayItems { items: online_items(&lib, &pl.items), start: None, shuffle: Some(false), ctx: Some(ctx) });
        ui.close();
    }
    if ui.button("＋  Add to queue").clicked() {
        app.actions.push(Action::Enqueue(online_items(&lib, &pl.items)));
        app.toasts.info(format!("Added {} to the queue", plural(pl.items.len(), "song")));
        ui.close();
    }
    ui.separator();
    if ui.button("⟳  Sync now").on_hover_text("It also syncs by itself every 15 minutes, and when you open it").clicked() {
        app.actions.push(Action::YtSync { id, quiet: false });
        ui.close();
    }
    if ui.button("⬇  Download all…").clicked() {
        app.actions.push(Action::YtDownload { label: pl.name.clone(), items: pl.items.clone() });
        ui.close();
    }
    if ui.button("📋  Copy link").clicked() {
        copy_link(app, ui, pl.url());
        ui.close();
    }
    ui.separator();
    let (rename_tip, remove_tip) = match (pl.spotify(), pl.editable) {
        (Some(_), _) => ("Only in Playr", "Only from Playr: it stays on Spotify, and songs you downloaded stay in your folders"),
        (None, true) => ("On YouTube too", "Only from Playr: it stays on YouTube, and songs you downloaded stay in your folders"),
        (None, false) => ("Only in Playr (it's not your playlist on YouTube)", "Only from Playr: it stays on YouTube, and songs you downloaded stay in your folders"),
    };
    if ui.button("✏  Rename playlist…").on_hover_text(rename_tip).clicked() {
        app.actions.push(Action::YtRename(id));
        ui.close();
    }
    if ui
        .button(egui::RichText::new("✕  Remove playlist").color(super::theme::bad()))
        .on_hover_text(remove_tip)
        .clicked()
    {
        app.actions.push(Action::YtRemove(id));
        ui.close();
    }
}

/// Right-click menu of a playlist made by hand.
pub fn mine_menu(app: &mut App, ui: &mut Ui, id: i64) {
    let lib = app.lib.clone();
    let Some(pl) = lib.snap.my_playlist(id) else { return };
    let ctx = Context::new(Ctx::Mine { id }, pl.name.clone());
    let songs = super::mylist::play_items(&lib, &pl.items);
    if !songs.is_empty() {
        if ui.button("🔀  Shuffle").clicked() {
            app.actions.push(Action::PlayItems { items: songs.clone(), start: None, shuffle: Some(true), ctx: Some(ctx.clone()) });
            ui.close();
        }
        if ui.button("▶  Play in order").clicked() {
            app.actions.push(Action::PlayItems { items: songs.clone(), start: None, shuffle: Some(false), ctx: Some(ctx) });
            ui.close();
        }
        if ui.button("＋  Add to queue").clicked() {
            app.toasts.info(format!("Added {} to the queue", plural(songs.len(), "song")));
            app.actions.push(Action::Enqueue(songs));
            ui.close();
        }
        ui.separator();
    }
    let missing = super::mylist::missing_online(&lib, &pl.items);
    if !missing.is_empty() && ui.button(format!("⬇  Download {}…", plural(missing.len(), "song"))).on_hover_text("The online songs you don't have yet").clicked() {
        app.actions.push(Action::YtDownload { label: pl.name.clone(), items: missing });
        ui.close();
    }
    if ui.button("✏  Rename mix…").clicked() {
        app.actions.push(Action::MineRename(id));
        ui.close();
    }
    if ui.button(egui::RichText::new("✕  Remove mix").color(super::theme::bad())).on_hover_text("Your files stay").clicked() {
        app.actions.push(Action::MineRemove(id));
        ui.close();
    }
}

/// Right-click menu for one or more songs.
pub fn track_menu(app: &mut App, ui: &mut Ui, ids: &[i64], list: Option<(&[i64], Context)>) {
    let lib = app.lib.clone();
    let single = if ids.len() == 1 { lib.track(ids[0]) } else { None };
    let n = ids.len();
    let label = |one: &str, many: String| if single.is_some() { one.to_string() } else { many };
    if ui.button(label("▶  Play", format!("▶  Play {n} songs"))).clicked() {
        match (single, &list) {
            (Some(t), Some((all, ctx))) => {
                let start = all.iter().position(|&x| x == t.id).unwrap_or(0);
                app.actions.push(Action::PlayFrom { ids: all.to_vec(), start, ctx: Some(ctx.clone()) });
            }
            _ => app.actions.push(Action::PlayIds { ids: ids.to_vec(), ctx: Some(Context::new(Ctx::Selection, "Selected songs")) }),
        }
        ui.close();
    }
    if single.is_none() && ui.button("🔀  Shuffle these").clicked() {
        app.actions.push(Action::ShuffleIds { ids: ids.to_vec(), ctx: Some(Context::new(Ctx::Selection, "Selected songs")) });
        ui.close();
    }
    if ui.button("⤵  Play next").clicked() {
        app.actions.push(Action::PlayNext(locals(ids)));
        app.toasts.info(match single {
            Some(t) => format!("“{}” plays next", t.title),
            None => format!("{n} songs play next"),
        });
        ui.close();
    }
    if ui.button("＋  Add to queue").clicked() {
        app.actions.push(Action::Enqueue(locals(ids)));
        app.toasts.info(match single {
            Some(t) => format!("Added “{}” to the queue", t.title),
            None => format!("Added {n} songs to the queue"),
        });
        ui.close();
    }
    ui.separator();
    if ui.button(label("✎  Edit tags…", format!("✎  Edit tags of {n} songs…"))).clicked() {
        app.actions.push(Action::EditTags(ids.to_vec()));
        ui.close();
    }
    if ui
        .button(label("🌐  Fill tags online…", format!("🌐  Fill tags of {n} songs online…")))
        .on_hover_text("Look up album, year, track number and genre, and review the changes before saving")
        .clicked()
    {
        app.actions.push(Action::FillOnline(ids.to_vec()));
        ui.close();
    }
    if let Some(t) = single {
        if ui.button("✏  Rename file…").clicked() {
            app.actions.push(Action::Rename(t.id));
            ui.close();
        }
    }
    let convertible: Vec<i64> = ids.iter().copied().filter(|id| lib.track(*id).is_some_and(|t| t.ext != "mp3")).collect();
    let conv_label = if convertible.len() > 1 { format!("⇄  Convert {} to MP3…", convertible.len()) } else { "⇄  Convert to MP3…".into() };
    if ui.add_enabled(!convertible.is_empty(), egui::Button::new(conv_label)).on_disabled_hover_text("Already MP3").clicked() {
        app.actions.push(Action::Convert(convertible));
        ui.close();
    }
    ui.menu_button("★  Rating", |ui| {
        let manual = single.and_then(|t| t.stats.manual_rating);
        ui.horizontal(|ui| {
            for v in 1..=5 {
                let on = manual.is_some_and(|m| m >= v as f64);
                let star = egui::RichText::new(if on { "★" } else { "☆" }).size(18.0).color(super::theme::star());
                if ui.add(egui::Button::new(star).frame(false)).on_hover_text(format!("{v} star{}", if v > 1 { "s" } else { "" })).clicked() {
                    app.actions.push(Action::Rate { ids: ids.to_vec(), rating: Some(v as f64) });
                    ui.close();
                }
            }
        });
        if ui.button("✨  Automatic (learn from my listening)").clicked() {
            app.actions.push(Action::Rate { ids: ids.to_vec(), rating: None });
            ui.close();
        }
    });
    ui.separator();
    ui.menu_button("📁  Move to folder", |ui| folder_submenu(app, ui, ids, false));
    ui.menu_button("📋  Copy to folder", |ui| folder_submenu(app, ui, ids, true));
    if let Some(t) = single {
        if ui.button("📂  Show in folder").clicked() {
            app.actions.push(Action::Reveal(t.path.clone()));
            ui.close();
        }
        if !t.band_key.is_empty() && ui.button(format!("👥  Go to {}", t.band)).clicked() {
            app.actions.push(Action::Go(Route::Band(t.band_key.clone())));
            ui.close();
        }
        if ui.button("ⓘ  Song info & stats").clicked() {
            app.actions.push(Action::Info(t.id));
            ui.close();
        }
    }
    ui.separator();
    if ui.button("↺  Reset listening stats").clicked() {
        app.actions.push(Action::ResetStats(ids.to_vec()));
        ui.close();
    }
    let del = egui::RichText::new(label("🗑  Delete file", format!("🗑  Delete {n} files"))).color(super::theme::bad());
    if ui.button(del).clicked() {
        app.actions.push(Action::Delete(ids.to_vec()));
        ui.close();
    }
}

fn folder_submenu(app: &mut App, ui: &mut Ui, ids: &[i64], copy: bool) {
    let mut seen = std::collections::HashSet::new();
    let lib = app.lib.clone();
    let mut any = false;
    for p in &lib.snap.playlists {
        for f in &p.folders {
            if !seen.insert(f.path.to_lowercase()) {
                continue;
            }
            let name = if p.folders.len() > 1 { format!("{} › {}", p.name, folder_name(&f.path)) } else { p.name.clone() };
            if ui.button(format!("📁  {name}")).on_hover_text(&f.path).clicked() {
                app.actions.push(Action::Move { ids: ids.to_vec(), dest: Some(f.path.clone()), copy });
                ui.close();
            }
            any = true;
        }
    }
    for f in &lib.snap.folders {
        if !seen.insert(f.to_lowercase()) {
            continue;
        }
        if ui.button(format!("♫  {}", folder_name(f))).on_hover_text(f).clicked() {
            app.actions.push(Action::Move { ids: ids.to_vec(), dest: Some(f.clone()), copy });
            ui.close();
        }
        any = true;
    }
    if any {
        ui.separator();
    }
    if ui.button("Choose another folder…").clicked() {
        app.actions.push(Action::Move { ids: ids.to_vec(), dest: None, copy });
        ui.close();
    }
}

pub fn folder_name(path: &str) -> String {
    path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or(path).to_string()
}

pub fn band_menu(app: &mut App, ui: &mut Ui, key: &str) {
    let lib = app.lib.clone();
    let Some(band) = lib.band(key) else { return };
    let ids = lib.band_ids(key);
    let ctx = Context::new(Ctx::Band { key: key.to_string() }, band.name.clone());
    if ui.button(format!("🔀  Shuffle {}", band.name)).clicked() {
        app.actions.push(Action::ShuffleIds { ids: ids.clone(), ctx: Some(ctx.clone()) });
        ui.close();
    }
    if ui.button("▶  Play in order").clicked() {
        app.actions.push(Action::PlayIds { ids: ids.clone(), ctx: Some(ctx) });
        ui.close();
    }
    if ui.button("⤵  Play next").clicked() {
        app.actions.push(Action::PlayNext(locals(&ids)));
        app.toasts.info(format!("{} plays next", band.name));
        ui.close();
    }
    if ui.button("＋  Add to queue").clicked() {
        app.actions.push(Action::Enqueue(locals(&ids)));
        app.toasts.info(format!("Added {} to the queue", plural(ids.len(), "song")));
        ui.close();
    }
    ui.separator();
    if ui.button("👥  Open band page").clicked() {
        app.actions.push(Action::Go(Route::Band(key.to_string())));
        ui.close();
    }
    if !band.unknown && ui.button("⇉  Merge into another band…").clicked() {
        app.actions.push(Action::MergeBand(key.to_string()));
        ui.close();
    }
    if ui.button(format!("✎  Edit tags of all {} songs…", ids.len())).clicked() {
        app.actions.push(Action::EditTags(ids.clone()));
        ui.close();
    }
    if ui.button(format!("🌐  Fill tags of all {} songs online…", ids.len())).clicked() {
        app.actions.push(Action::FillOnline(ids));
        ui.close();
    }
}

pub fn playlist_menu(app: &mut App, ui: &mut Ui, id: i64) {
    let lib = app.lib.clone();
    let Some(pl) = lib.playlist(id) else { return };
    let ctx = Context::new(Ctx::Playlist { id }, pl.name.clone());
    if ui.button("🔀  Shuffle").clicked() {
        app.actions.push(Action::ShuffleIds { ids: pl.track_ids.clone(), ctx: Some(ctx.clone()) });
        ui.close();
    }
    if ui.button("▶  Play in order").clicked() {
        app.actions.push(Action::PlayIds { ids: pl.track_ids.clone(), ctx: Some(ctx) });
        ui.close();
    }
    if ui.button("＋  Add to queue").clicked() {
        app.actions.push(Action::Enqueue(locals(&pl.track_ids)));
        app.toasts.info(format!("Added {} to the queue", plural(pl.track_ids.len(), "song")));
        ui.close();
    }
    ui.separator();
    if ui.button("📁  Add folders to this playlist…").clicked() {
        app.actions.push(Action::AddPlaylistFolders(id));
        ui.close();
    }
    if pl.folders.len() == 1 {
        if ui.button("📂  Open folder").clicked() {
            app.actions.push(Action::OpenFolder(pl.path.clone()));
            ui.close();
        }
    } else {
        ui.menu_button("📂  Open folder", |ui| {
            for f in &pl.folders {
                if ui.button(folder_name(&f.path)).on_hover_text(&f.path).clicked() {
                    app.actions.push(Action::OpenFolder(f.path.clone()));
                    ui.close();
                }
            }
        });
        ui.menu_button("✕  Remove a folder", |ui| {
            for f in &pl.folders {
                if ui.button(folder_name(&f.path)).on_hover_text(&f.path).clicked() {
                    app.actions.push(Action::RemovePlaylistFolder { id, path: f.path.clone() });
                    ui.close();
                }
            }
        });
    }
    let all_rec = pl.folders.iter().all(|f| f.recursive);
    if ui.button(if all_rec { "Ignore sub-folders" } else { "Include sub-folders" }).clicked() {
        app.actions.push(Action::SetPlaylistRecursive { id, recursive: !all_rec });
        ui.close();
    }
    ui.separator();
    if ui.button("🖼  Choose picture…").clicked() {
        app.actions.push(Action::ChoosePlaylistImage(id));
        ui.close();
    }
    if ui.button("🔍  Find a picture online…").clicked() {
        app.actions.push(Action::FindPlaylistImage(id));
        ui.close();
    }
    if pl.image.is_some() && ui.button("↺  Use song covers again").clicked() {
        app.actions.push(Action::ClearPlaylistImage(id));
        ui.close();
    }
    if ui.button("✏  Rename playlist…").clicked() {
        app.actions.push(Action::RenamePlaylist(id));
        ui.close();
    }
    ui.separator();
    match lib.snap.yt_exports.get(&id) {
        Some(e) => {
            ui.label(egui::RichText::new("⟳  Kept in sync with YouTube").size(12.0).color(super::theme::text_3()))
                .on_hover_text("Songs added to the folder go up by themselves when they're found for sure; songs gone from it come off");
            if let Some(note) = &e.note {
                ui.add(egui::Label::new(egui::RichText::new(format!("⚠ {note}")).size(11.5).color(super::theme::warn())).wrap());
            }
            if e.pending > 0
                && ui
                    .button(format!("▲  Songs not on YouTube yet ({})…", e.pending))
                    .on_hover_text("The ones that weren't found for sure: check them and add them")
                    .clicked()
            {
                app.actions.push(Action::YtExport(id));
                ui.close();
            }
            if ui.button("📋  Copy YouTube link").on_hover_text("The playlist on YouTube it's kept in sync with").clicked() {
                copy_link(app, ui, crate::ytplaylists::playlist_url(&e.yt_playlist_id));
                ui.close();
            }
            if ui.button("Stop syncing to YouTube").on_hover_text("The playlist stays on YouTube as it is").clicked() {
                app.actions.push(Action::YtStopExport(id));
                ui.close();
            }
        }
        None => {
            if ui.button("▲  Export to YouTube…").on_hover_text("Make a playlist of these songs on your YouTube account").clicked() {
                app.actions.push(Action::YtExport(id));
                ui.close();
            }
        }
    }
    ui.separator();
    if ui
        .button(egui::RichText::new("✕  Remove playlist").color(super::theme::bad()))
        .on_hover_text("The folders and their files are not touched")
        .clicked()
    {
        app.actions.push(Action::RemovePlaylist(id));
        ui.close();
    }
}

fn report(app: &mut App, r: crate::fileops::BatchResult, verb: &str) {
    if r.done > 0 {
        app.toasts.success(format!("{verb} {}", plural(r.done as usize, "song")));
    }
    if let Some(first) = r.errors.first() {
        let more = if r.errors.len() > 1 { " …" } else { "" };
        app.toasts.error(format!("{} failed — {first}{more}", r.errors.len()));
    }
}

pub fn apply(app: &mut App, action: Action) {
    match action {
        Action::Go(r) => app.go(r),
        Action::Back => app.back(),
        Action::PlayFrom { ids, start, ctx } => {
            let shuffle = app.player.shuffle;
            app.player.play_ids(&ids, Some(start), shuffle, ctx);
        }
        Action::PlayIds { ids, ctx } => app.player.play_ids(&ids, None, false, ctx),
        Action::ShuffleIds { ids, ctx } => app.player.play_ids(&ids, None, true, ctx),
        Action::PlayNext(items) => app.player.play_next(items),
        Action::Enqueue(items) => app.player.enqueue(items),
        Action::PlayNow(item) => app.player.play_now(item),
        Action::Rate { ids, rating } => app.run(
            move |core| api::set_rating(core, ids, rating),
            move |app, _| {
                app.toasts.success(match rating {
                    Some(r) => format!("Rated {r}★ — your listening keeps fine-tuning it"),
                    None => "Back to automatic rating".into(),
                })
            },
        ),
        Action::ResetStats(ids) => {
            let what = match (ids.len(), app.lib.track(ids[0])) {
                (1, Some(t)) => format!("“{}”", t.title),
                (n, _) => plural(n, "song"),
            };
            app.dialogs.push(Dialog::confirm(
                "Reset listening stats?",
                format!("This forgets the play history and rating of {what}."),
                "Reset",
                true,
                Action::ResetStatsNow(ids),
            ));
        }
        Action::Delete(ids) => {
            let n = ids.len();
            let msg = match (n, app.lib.track(ids[0])) {
                (1, Some(t)) => format!("“{}” will be moved to the {}.", t.file_name, trash_name()),
                _ => format!("{n} files will be moved to the {}. Their stats are kept in case you restore them.", trash_name()),
            };
            let title = if n == 1 { "Delete this song?".to_string() } else { format!("Delete {n} songs?") };
            app.dialogs.push(Dialog::confirm(title, msg, format!("Move to {}", trash_name()), true, Action::DeleteNow(ids)));
        }
        Action::EditTags(ids) => super::dialogs::open_tags(app, ids),
        Action::FillOnline(ids) => super::dialogs::open_fill_online(app, ids),
        Action::Rename(id) => {
            if let Some(t) = app.lib.track(id) {
                let stem = crate::library::file_stem(&t.file_name).to_string();
                app.dialogs.push(Dialog::prompt(
                    "Rename file",
                    "File name",
                    stem,
                    format!(".{}", t.ext),
                    "Name files like “BAND NAME song name” and Playr groups them by band.",
                    "Rename",
                    super::dialogs::PromptKind::RenameTrack(id),
                ));
            }
        }
        Action::Convert(ids) => app.dialogs.push(Dialog::convert(ids, &app.settings)),
        Action::Move { ids, dest, copy } => match dest {
            Some(dest) => app.run(
                move |core| api::move_tracks(core, ids, dest, copy),
                move |app, r| report(app, r, if copy { "Copied" } else { "Moved" }),
            ),
            None => super::dialogs::open_folder_picker(app, ids, copy),
        },
        Action::Reveal(path) => app.run(move |_| api::reveal_path(path), |_, _| {}),
        Action::OpenFolder(path) => app.run(move |_| api::open_folder(path), |_, _| {}),
        Action::Info(id) => super::dialogs::open_info(app, id),
        Action::MergeBand(key) => app.dialogs.push(Dialog::merge(key)),        Action::MergeInto { from, into } => {
            let from_name = app.lib.band(&from).map(|b| b.name.clone()).unwrap_or_default();
            let into_name = app.lib.band(&into).map(|b| b.name.clone()).unwrap_or(into.clone());
            let was_viewing = app.route == Route::Band(from.clone());
            app.run(
                move |core| api::merge_band(core, from, into_name.clone()).map(|_| into_name),
                move |app, into_name| {
                    app.toasts.success(format!("“{from_name}” is now part of “{into_name}”"));
                    if was_viewing {
                        app.go(Route::Band(crate::naming::band_key(&into_name)));
                    }
                },
            );
        }
        Action::Unmerge(alias) => app.run(move |core| api::unmerge_band(core, alias), |_, _| {}),
        Action::DismissMerge(id) => {
            app.prefs.dismissed_merges.insert(id);
            app.save_prefs();
        }
        Action::AddLibraryFolder => app.spawn(
            || api::pick_folder(Some("Choose a music folder".into()), None),
            |app, path| {
                if let Some(path) = path {
                    app.run(move |core| api::add_library_folder(core, path), |app, s| {
                        app.set_settings(s);
                        app.toasts.success("Folder added — scanning your music…");
                    });
                }
            },
        ),
        Action::RemoveLibraryFolder(path) => app.dialogs.push(Dialog::confirm(
            "Remove this folder?",
            format!("“{path}” is no longer scanned. The files stay on your disk."),
            "Remove from library",
            true,
            Action::RemoveLibraryFolderNow(path),
        )),
        Action::AddPlaylist => app.spawn(
            || api::pick_folders(Some("Choose one or more folders for the playlist (Ctrl-click to pick several)".into())),
            |app, paths| {
                if paths.is_empty() {
                    return;
                }
                if paths.len() > 1 {
                    let name = folder_name(&paths[0]);
                    app.dialogs.push(Dialog::prompt(
                        "Name the playlist",
                        "Playlist name",
                        name,
                        String::new(),
                        &format!("It combines {} folders and updates by itself when files change.", paths.len()),
                        "Create",
                        super::dialogs::PromptKind::NewPlaylist(paths),
                    ));
                } else {
                    create_playlist(app, paths, None);
                }
            },
        ),
        Action::AddSubfolderPlaylists => app.spawn(
            || api::pick_folder(Some("Choose a folder — each sub-folder becomes a playlist".into()), None),
            |app, parent| {
                if let Some(parent) = parent {
                    app.run(move |core| api::add_subfolder_playlists(core, parent), |app, n| {
                        if n > 0 {
                            app.toasts.success(format!("Added {}", plural(n as usize, "playlist")));
                        } else {
                            app.toasts.info("No new sub-folders with songs found");
                        }
                    });
                }
            },
        ),
        Action::AddPlaylistFolders(id) => {
            let name = app.lib.playlist(id).map(|p| p.name.clone()).unwrap_or_default();
            app.spawn(
                move || api::pick_folders(Some(format!("Add folders to “{name}” (you can pick several)"))),
                move |app, paths| {
                    if paths.is_empty() {
                        return;
                    }
                    let n = paths.len();
                    app.run(move |core| api::add_playlist_folders(core, id, paths), move |app, _| {
                        app.toasts.success(format!("Added {}", plural(n, "folder")));
                    });
                },
            );
        }
        Action::RemovePlaylistFolder { id, path } => app.run(move |core| api::remove_playlist_folder(core, id, path), |_, _| {}),
        Action::SetPlaylistRecursive { id, recursive } => {
            let folders: Vec<String> = app.lib.playlist(id).map(|p| p.folders.iter().map(|f| f.path.clone()).collect()).unwrap_or_default();
            app.run(
                move |core| {
                    for f in folders {
                        api::set_playlist_folder_recursive(core, id, f, recursive)?;
                    }
                    Ok(())
                },
                |_, _| {},
            );
        }
        Action::RenamePlaylist(id) => {
            if let Some(p) = app.lib.playlist(id) {
                app.dialogs.push(Dialog::prompt(
                    "Rename playlist",
                    "Name",
                    p.name.clone(),
                    String::new(),
                    "Only the name in Playr changes — the folders keep their names.",
                    "Rename",
                    super::dialogs::PromptKind::RenamePlaylist(id),
                ));
            }
        }
        Action::RemovePlaylist(id) => {
            let name = app.lib.playlist(id).map(|p| p.name.clone()).unwrap_or_default();
            app.dialogs.push(Dialog::confirm(
                format!("Remove “{name}”?"),
                "The playlist disappears from Playr. Its folders and songs stay on your disk.".to_string(),
                "Remove playlist",
                true,
                Action::RemovePlaylistNow(id),
            ));
        }
        Action::ChoosePlaylistImage(id) => app.spawn(
            || api::pick_file(Some("Choose a picture for the playlist".into()), true),
            move |app, path| {
                if let Some(path) = path {
                    app.run(move |core| api::set_playlist_image(core, id, Some(path)), |_, _| {});
                }
            },
        ),
        Action::FindPlaylistImage(id) => {
            let name = app.lib.playlist(id).map(|p| p.name.clone()).unwrap_or_default();
            app.dialogs.push(Dialog::cover_picker(name, String::new(), super::dialogs::CoverTarget::Playlist(id)));
        }
        Action::ClearPlaylistImage(id) => app.run(move |core| api::set_playlist_image(core, id, None), |_, _| {}),
        Action::Download(item) => super::dialogs::open_download(app, item),
        Action::Rescan => app.run(|core| api::rescan(core), |app, r| {
            app.toasts.success(format!("Scan finished — {} songs ({} new, {} removed)", r.total, r.added, r.removed));
        }),
        Action::ResetStatsNow(ids) => app.run(move |core| api::reset_stats(core, ids), |app, _| app.toasts.success("Stats reset")),
        Action::DeleteNow(ids) => app.run(move |core| api::delete_tracks(core, ids), |app, r| report(app, r, "Deleted")),
        Action::RemoveLibraryFolderNow(path) => app.run(move |core| api::remove_library_folder(core, path), |app, s| app.set_settings(s)),
        Action::RemovePlaylistNow(id) => app.run(move |core| api::remove_playlist(core, id), move |app, _| {
            if app.route == Route::Playlist(id) {
                app.go(Route::Songs);
            }
        }),
        Action::PlayItems { items, start, shuffle, ctx } => {
            let shuffle = shuffle.unwrap_or(app.player.shuffle);
            app.player.play_items(items, start, shuffle, ctx, true);
        }
        Action::YtImport => super::ytdialogs::open_import(app),
        Action::YtSync { id, quiet } => {
            if !app.yt_view.syncing.insert(id) {
                return;
            }
            let from = if app.lib.snap.yt_playlist(id).is_some_and(|p| p.spotify().is_some()) { "Spotify" } else { "YouTube" };
            app.spawn_core(move |core| api::yt_sync(core, id), move |app, r| {
                app.yt_view.syncing.remove(&id);
                match r {
                    Ok(s) if s.added + s.removed == 0 && s.renamed.is_none() => {
                        if !quiet {
                            app.toasts.success(format!("Already in sync with {from}"));
                        }
                    }
                    Ok(s) => {
                        let mut parts = Vec::new();
                        if s.added > 0 {
                            parts.push(format!("{} added", plural(s.added, "song")));
                        }
                        if s.removed > 0 {
                            parts.push(format!("{} removed", plural(s.removed, "song")));
                        }
                        if let Some(name) = s.renamed {
                            parts.push(format!("renamed to “{name}”"));
                        }
                        app.toasts.success(format!("Synced with {from}: {}", parts.join(", ")));
                    }
                    // Shown on the playlist's page.
                    Err(e) if quiet => eprintln!("sync failed: {e}"),
                    Err(e) => app.toasts.error(e),
                }
            });
        }
        Action::YtStopExport(id) => app.run(move |core| api::yt_stop_export(core, id), |app, _| {
            app.toasts.info("No longer kept in sync; the playlist stays on YouTube")
        }),
        Action::YtDownload { label, items } => super::ytdialogs::open_download(app, label, items),
        Action::YtExport(id) => super::ytdialogs::open_export(app, id),
        Action::YtRename(id) => {
            if let Some(p) = app.lib.snap.yt_playlist(id) {
                app.dialogs.push(Dialog::prompt("Rename playlist", "Name", p.name.clone(), String::new(), "", "Rename", super::dialogs::PromptKind::RenameYt(id)));
            }
        }
        Action::YtRemove(id) => {
            let pl = app.lib.snap.yt_playlist(id);
            let name = pl.map(|p| p.name.clone()).unwrap_or_default();
            let from = if pl.is_some_and(|p| p.spotify().is_some()) { "Spotify" } else { "YouTube" };
            app.dialogs.push(Dialog::confirm(
                format!("Remove “{name}”?"),
                format!("It's only removed from Playr: the playlist stays on {from}, and songs you downloaded stay in your folders."),
                "Remove",
                true,
                Action::YtRemoveNow(id),
            ));
        }
        Action::YtRemoveNow(id) => app.run(move |core| api::yt_remove(core, id), move |app, _| {
            if app.route == Route::YtPlaylist(id) {
                app.go(Route::Bands);
            }
        }),
        Action::YtRemoveItems { id, video_ids } => {
            let n = video_ids.len();
            let where_too = if app.lib.snap.yt_playlist(id).is_some_and(|p| p.spotify().is_some()) { "" } else { ", on YouTube too" };
            app.run(move |core| api::yt_remove_items(core, id, video_ids), move |app, _| {
                app.toasts.info(format!("Took {} out of the playlist{where_too}", plural(n, "song")))
            })
        }
        Action::SpotifyReview(id) => super::ytdialogs::open_spotify(app, super::ytdialogs::SpotifyTarget::Existing(id)),
        Action::SpotifyRecheck { id, video_ids } => app.run(move |core| api::spotify_recheck(core, id, video_ids), move |app, _| {
            super::ytdialogs::open_spotify(app, super::ytdialogs::SpotifyTarget::Existing(id))
        }),
        Action::YtAddSongs { id, items } => super::ytdialogs::add_songs(app, id, items),
        Action::MineNew(items) => {
            let n = app.lib.snap.my_playlists.len();
            let name = if n == 0 { "New mix".to_string() } else { format!("New mix {}", n + 1) };
            app.dialogs.push(Dialog::prompt("New mix", "Name", name, String::new(), "", "Create", super::dialogs::PromptKind::NewMine(items)));
        }
        Action::MineAdd { id, items } => {
            let name = app.lib.snap.my_playlist(id).map(|p| p.name.clone()).unwrap_or_default();
            app.run(move |core| api::mine_add(core, id, items), move |app, r| match (r.added, r.already) {
                (0, _) => app.toasts.info(format!("Already in “{name}”")),
                (n, 0) => app.toasts.success(format!("Added {} to “{name}”", plural(n, "song"))),
                (n, had) => app.toasts.success(format!("Added {} to “{name}” ({had} were in it already)", plural(n, "song"))),
            });
        }
        Action::MineRemoveItems { id, items } => {
            let n = items.len();
            app.run(move |core| api::mine_remove_items(core, id, items), move |app, _| {
                app.toasts.info(format!("Took {} out of the mix", plural(n, "song")))
            })
        }
        Action::MineRename(id) => {
            if let Some(p) = app.lib.snap.my_playlist(id) {
                app.dialogs.push(Dialog::prompt("Rename mix", "Name", p.name.clone(), String::new(), "", "Rename", super::dialogs::PromptKind::RenameMine(id)));
            }
        }
        Action::MineRemove(id) => {
            let name = app.lib.snap.my_playlist(id).map(|p| p.name.clone()).unwrap_or_default();
            app.dialogs.push(Dialog::confirm(
                format!("Remove “{name}”?"),
                "The mix disappears from Playr. The songs themselves stay in your library.".to_string(),
                "Remove mix",
                true,
                Action::MineRemoveNow(id),
            ));
        }
        Action::MineRemoveNow(id) => app.run(move |core| api::mine_remove(core, id), move |app, _| {
            if app.route == Route::MyPlaylist(id) {
                app.go(Route::Bands);
            }
        }),
        Action::OpenUrl(url) => app.run(move |_| api::open_url(url), |_, _| {}),
        Action::MixesRemake => super::mixes::remake(app),
        Action::MixFindAgain(id) => super::mixes::find_again(app, &id),
        Action::RadioSlot(slot) => super::mixes::slot_clicked(app, slot),
        Action::RadioEdit(slot) => super::mixes::edit_slot(app, slot),
        Action::RadioRemove(slot) => super::mixes::remove_slot(app, slot),
        Action::RadioArt(slot) => super::mixes::choose_art(app, slot),
        Action::RadioArtRemove(slot) => super::mixes::remove_art(app, slot),
        Action::PlayStation(st) => super::mixes::play_station(app, st),
        Action::RadioToggle => super::mixes::toggle_radio(app),
        Action::RadioIdentify => super::mixes::identify(app),
    }
}

pub fn create_playlist(app: &mut App, paths: Vec<String>, name: Option<String>) {
    app.run(move |core| api::add_playlist(core, paths, true, name), |app, id| {
        app.toasts.success("Folder playlist added — it updates by itself when files change");
        app.go(Route::Playlist(id));
    });
}
