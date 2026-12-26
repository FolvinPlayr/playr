//! A playlist imported from YouTube. Its songs stream, or play from your own file when you
//! have them. Its song table is the hand-made playlists' (`mylist::list`).

use super::actions::{self, plural, Action};
use super::images::ImgKey;
use super::mylist;
use super::theme;
use super::widgets::{self, fmt_ago, fmt_long};
use super::App;
use crate::model::{norm, Library};
use crate::player::{Context, Ctx, Item};
use egui::{Color32, RichText, Ui};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, Weak};

#[derive(Default)]
pub struct YtListView {
    id: Option<i64>,
    pub filter: String,
    table: mylist::TableState,
    /// Playlists being synced right now.
    pub syncing: HashSet<i64>,
    prepared: Option<Rc<Prepared>>,
}

/// The playlist as the page shows it, worked out again only when the library or the filter
/// changes: with the visualizer on, the page is drawn 30 times a second.
struct Prepared {
    lib: Weak<Library>,
    filter: String,
    items: Vec<Item>,
    shown: Vec<mylist::Shown>,
    /// The songs the filter leaves.
    rows: Vec<usize>,
    /// Songs you have a file of.
    have: usize,
    duration: f64,
}

fn prepared(app: &mut App, lib: &Arc<Library>, pl: &crate::ytplaylists::YtPlaylistOut) -> Rc<Prepared> {
    let filter = &app.yt_view.filter;
    if let Some(p) = app.yt_view.prepared.as_ref().filter(|p| std::ptr::eq(p.lib.as_ptr(), Arc::as_ptr(lib)) && p.filter == *filter) {
        return p.clone();
    }
    let q = norm(filter.trim());
    // As online songs in the song table of the hand-made playlists.
    let items: Vec<Item> = pl.items.iter().cloned().map(Item::Online).collect();
    let shown: Vec<mylist::Shown> = items.iter().map(|i| mylist::shown_named(lib, &HashMap::new(), i)).collect();
    let p = Rc::new(Prepared {
        lib: Arc::downgrade(lib),
        filter: filter.clone(),
        rows: (0..shown.len())
            .filter(|&i| q.is_empty() || norm(&format!("{} {} {}", shown[i].title, shown[i].artist, shown[i].album)).contains(&q))
            .collect(),
        have: shown.iter().filter(|s| s.local.is_some()).count(),
        duration: pl.items.iter().filter_map(|i| i.duration).sum(),
        items,
        shown,
    });
    app.yt_view.prepared = Some(p.clone());
    p
}

/// Opening a playlist syncs it when it's been this long.
const SYNC_ON_OPEN: std::time::Duration = std::time::Duration::from_secs(2 * 60);

impl YtListView {
    pub fn open(&mut self, id: i64) {
        if self.id != Some(id) {
            let syncing = std::mem::take(&mut self.syncing);
            *self = YtListView { id: Some(id), syncing, ..Default::default() };
        }
    }
}

/// Going to a playlist syncs it, unless that was done a moment ago.
pub fn opened(app: &mut App, id: i64) {
    app.yt_view.open(id);
    if crate::ytplaylists::sync_due(id, SYNC_ON_OPEN) {
        app.actions.push(Action::YtSync { id, quiet: true });
    }
}

pub fn show(app: &mut App, ui: &mut Ui, id: i64) {
    app.yt_view.open(id);
    let lib = app.lib.clone();
    let Some(pl) = lib.snap.yt_playlist(id) else {
        ui.add_space(40.0);
        ui.vertical_centered(|ui| ui.label(RichText::new("This playlist is gone.").color(theme::text_3())));
        return;
    };
    let songs = prepared(app, &lib, pl);
    let ctx = Context::new(Ctx::YouTube { id }, pl.name.clone());
    egui::Frame::NONE.inner_margin(egui::Margin { left: 18, right: 14, top: 10, bottom: 0 }).show(ui, |ui| {
        header(app, ui, pl, &songs, &ctx);
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let resp = ui.add(egui::TextEdit::singleline(&mut app.yt_view.filter).hint_text("🔍 Filter songs…").desired_width(260.0));
            if widgets::escaped(ui, &resp) {
                app.yt_view.filter.clear();
            }
        });
        ui.add_space(4.0);
        if songs.rows.is_empty() {
            ui.add_space(20.0);
            ui.label(RichText::new(if pl.items.is_empty() { "No songs in this playlist." } else { "No songs match the filter." }).color(theme::text_3()));
            return;
        }
        mylist::list(app, ui, |app| &mut app.yt_view.table, &songs.items, &songs.shown, &songs.rows, &ctx);
    });
}

fn header(app: &mut App, ui: &mut Ui, pl: &crate::ytplaylists::YtPlaylistOut, songs: &Prepared, ctx: &Context) {
    let accent = theme::accent(&app.settings.accent);
    let lib = app.lib.clone();
    let have = songs.have;
    let playing = mylist::playing_art(app, &songs.items, &songs.shown);
    let picture = |app: &mut App, ui: &mut Ui, rect: egui::Rect, _: egui::Response| match playing {
        Some(key) => widgets::playing_picture(app, ui, key, rect, &pl.name, theme::radius()),
        None => {
            let art = pl.items.first().and_then(|i| i.thumbnail_large.clone().or(i.thumbnail.clone())).map(ImgKey::Web);
            widgets::image_or_placeholder(ui, &mut app.images, art, rect, &pl.name, theme::radius());
        }
    };
    let syncing = app.yt_view.syncing.contains(&pl.id);
    // Kept narrow, so the visualizer fits beside it: syncing sits by the kicker.
    widgets::page_header(app, ui, picture, |app, ui| {
        let from = if pl.spotify().is_some() { "Spotify" } else { "YouTube" };
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{} PLAYLIST", from.to_uppercase())).size(10.5).color(theme::text_3()).strong());
            widgets::pill(ui, "CLOUD", accent.text).on_hover_text("Songs you don't have play from YouTube");
            if syncing {
                widgets::spinner(ui, 12.0);
                ui.label(RichText::new("syncing…").size(11.5).color(theme::text_3()));
            } else {
                ui.label(RichText::new(format!("synced {}", fmt_ago(pl.refreshed_at))).size(11.5).color(theme::text_3()))
                    .on_hover_text("Syncs by itself every 15 minutes");
                if widgets::chip(ui, ("⟳", "Sync"), "Sync now", None).clicked() {
                    app.actions.push(Action::YtSync { id: pl.id, quiet: false });
                }
            }
        });
        ui.label(RichText::new(&pl.name).size(24.0).strong());
        let mut line = format!("{}  ·  {}", plural(pl.items.len(), "song"), fmt_long(songs.duration));
        if have > 0 {
            line += &format!("  ·  {have} in your library");
        }
        ui.label(RichText::new(line).color(theme::text_2()));
        if let Some(err) = &pl.sync_error {
            ui.add(egui::Label::new(RichText::new(format!("⚠ Couldn't sync: {err}")).size(12.0).color(theme::warn())).wrap());
        }
        if pl.waiting > 0 {
            let id = pl.id;
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("⚠ {} not found for sure", plural(pl.waiting, "song"))).size(12.0).color(theme::warn()));
                if ui.small_button("Check them").clicked() {
                    app.actions.push(Action::SpotifyReview(id));
                }
            });
        }
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            let enabled = !pl.items.is_empty();
            if ui.add_enabled(enabled, egui::Button::new(RichText::new("🔀  Shuffle").color(Color32::WHITE).strong()).fill(accent.main)).clicked() {
                app.actions.push(Action::PlayItems { items: actions::online_items(&lib, &pl.items), start: None, shuffle: Some(true), ctx: Some(ctx.clone()) });
            }
            if ui.add_enabled(enabled, egui::Button::new("▶  Play")).clicked() {
                app.actions.push(Action::PlayItems { items: actions::online_items(&lib, &pl.items), start: None, shuffle: Some(false), ctx: Some(ctx.clone()) });
            }
            let missing = pl.items.len() - have;
            if missing > 0
                && ui.button(if have == 0 { "⬇  Download all".to_string() } else { format!("⬇  {missing} missing") }).on_hover_text("Download the songs you don't have yet").clicked()
            {
                app.actions.push(Action::YtDownload { label: pl.name.clone(), items: pl.items.clone() });
            }
            let id = pl.id;
            ui.menu_button("⋯", |ui| actions::yt_playlist_menu(app, ui, id));
        });
    });
}
