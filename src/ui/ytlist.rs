//! A playlist imported from YouTube. Its songs stream, or play from your own file when you
//! have them. Click / Ctrl / Shift to select, double-click to play, drag onto the queue,
//! right-click for more; the ⬇ on a row downloads that song.

use super::actions::{self, plural, Action};
use super::images::ImgKey;
use super::theme;
use super::widgets::{self, clipped_text, clipped_text_right, fmt_ago, fmt_long, fmt_time};
use super::App;
use crate::model::norm;
use crate::player::{Context, Ctx, Item, OnlineItem};
use egui::{Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Ui, Vec2};
use std::collections::HashSet;

const ROW_H: f32 = 26.0;

#[derive(Default)]
pub struct YtListView {
    id: Option<i64>,
    pub filter: String,
    /// Selected songs (video ids).
    selected: HashSet<String>,
    anchor: Option<usize>,
    /// Playlists being synced right now.
    pub syncing: HashSet<i64>,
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
    let q = norm(app.yt_view.filter.trim());
    let rows: Vec<usize> = (0..pl.items.len())
        .filter(|&i| q.is_empty() || norm(&format!("{} {} {}", pl.items[i].title, pl.items[i].artist, pl.items[i].album.as_deref().unwrap_or(""))).contains(&q))
        .collect();
    let ctx = Context::new(Ctx::YouTube { id }, pl.name.clone());
    egui::Frame::NONE.inner_margin(egui::Margin { left: 18, right: 14, top: 10, bottom: 0 }).show(ui, |ui| {
        header(app, ui, pl, &ctx);
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let resp = ui.add(egui::TextEdit::singleline(&mut app.yt_view.filter).hint_text("🔍 Filter songs…").desired_width(260.0));
            if widgets::escaped(ui, &resp) {
                app.yt_view.filter.clear();
            }
            let how = if pl.editable { "it's yours: taking songs out here takes them out on YouTube too" } else { "it follows the playlist on YouTube" };
            ui.label(RichText::new(format!("Drag songs onto the queue · ✔ = you have it, it plays from your file · {how}")).size(11.5).color(theme::text_3()));
        });
        ui.add_space(4.0);
        if rows.is_empty() {
            ui.add_space(20.0);
            ui.label(RichText::new(if pl.items.is_empty() { "No songs in this playlist." } else { "No songs match the filter." }).color(theme::text_3()));
            return;
        }
        list(app, ui, &pl.items, &rows, &ctx);
    });
}

fn header(app: &mut App, ui: &mut Ui, pl: &crate::ytplaylists::YtPlaylistOut, ctx: &Context) {
    let accent = theme::accent(&app.settings.accent);
    let lib = app.lib.clone();
    let have = pl.items.iter().filter(|i| lib.snap.local_copy(i).is_some()).count();
    let duration: f64 = pl.items.iter().filter_map(|i| i.duration).sum();
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(84.0), Sense::hover());
        let art = pl.items.first().and_then(|i| i.thumbnail_large.clone().or(i.thumbnail.clone())).map(ImgKey::Web);
        widgets::image_or_placeholder(ui, &mut app.images, art, rect, &pl.name, theme::radius());
        ui.add_space(6.0);
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("YOUTUBE PLAYLIST").size(10.5).color(theme::text_3()).strong());
                widgets::pill(ui, "CLOUD", accent.text).on_hover_text("Songs you don't have play from YouTube");
            });
            ui.label(RichText::new(&pl.name).size(24.0).strong());
            let mut line = format!("{}  ·  {}", plural(pl.items.len(), "song"), fmt_long(duration));
            if have > 0 {
                line += &format!("  ·  {have} in your library");
            }
            let syncing = app.yt_view.syncing.contains(&pl.id);
            ui.horizontal(|ui| {
                ui.label(RichText::new(line).color(theme::text_2()));
                if syncing {
                    widgets::spinner(ui, 12.0);
                    ui.label(RichText::new("syncing…").color(theme::text_3()));
                } else {
                    ui.label(RichText::new(format!("·  synced {}", fmt_ago(pl.refreshed_at)).trim_start_matches("·  ").to_string()).color(theme::text_3()))
                        .on_hover_text("Kept in sync with YouTube: every 15 minutes, and when you open it");
                }
            });
            if let Some(err) = &pl.sync_error {
                ui.add(egui::Label::new(RichText::new(format!("⚠ Couldn't sync: {err}")).size(12.0).color(theme::warn())).wrap());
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
                    && ui.button(format!("⬇  Download {}", if have == 0 { "all".to_string() } else { format!("{missing} missing") })).on_hover_text("Save the songs you don't have yet").clicked()
                {
                    app.actions.push(Action::YtDownload { label: pl.name.clone(), items: pl.items.clone() });
                }
                if ui.add_enabled(!syncing, egui::Button::new("⟳  Sync now")).on_hover_text("It also syncs by itself every 15 minutes").clicked() {
                    app.actions.push(Action::YtSync { id: pl.id, quiet: false });
                }
                let id = pl.id;
                ui.menu_button("⋯", |ui| actions::yt_playlist_menu(app, ui, id));
            });
        });
    });
}

fn list(app: &mut App, ui: &mut Ui, items: &[OnlineItem], rows: &[usize], ctx: &Context) {
    let accent = theme::accent(&app.settings.accent);
    let lib = app.lib.clone();
    let width = ui.available_width();
    // Columns: number, title, artist, album, status (✔ / ⬇), time.
    let num_w = 40.0;
    let status_w = 28.0;
    let time_w = 60.0;
    let flex = (width - num_w - status_w - time_w - 12.0).max(120.0);
    let cols = [num_w, flex * 0.42, flex * 0.3, flex * 0.28, status_w, time_w];

    let (head, _) = ui.allocate_exact_size(Vec2::new(width, 24.0), Sense::hover());
    ui.painter().line_segment([head.left_bottom(), head.right_bottom()], (1.0, theme::border()));
    let mut x = head.left() + 6.0;
    for (i, label) in ["#", "Title", "Artist", "Album", "", "Time"].iter().enumerate() {
        let cell = Rect::from_min_size(Pos2::new(x, head.top()), Vec2::new(cols[i] - 8.0, head.height()));
        x += cols[i];
        let font = FontId::proportional(11.0);
        if i == 0 || i == 5 {
            clipped_text_right(ui, cell, label, font, theme::text_3());
        } else {
            clipped_text(ui, cell, label, font, theme::text_3());
        }
    }

    let playing = app.player.current().map(|q| q.item.clone());
    let mods = ui.input(|i| i.modifiers);
    let view = &mut app.yt_view;
    let mut play_from: Option<usize> = None;
    let mut download: Option<OnlineItem> = None;
    let mut drag: Option<Vec<OnlineItem>> = None;
    let mut menu_actions: Vec<Action> = Vec::new();
    let mut toast: Option<String> = None;

    ui.spacing_mut().item_spacing.y = 0.0;
    egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt("ytlist").show_rows(ui, ROW_H, rows.len(), |ui, range| {
        for row in range {
            let item = &items[rows[row]];
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, ROW_H), Sense::click_and_drag());
            let local = lib.snap.local_copy(item);
            let is_playing = match &playing {
                Some(Item::Online(o)) => o.video_id == item.video_id,
                Some(Item::Local { id }) => local == Some(*id),
                None => false,
            };
            let selected = view.selected.contains(&item.video_id);
            let painter = ui.painter();
            if selected {
                painter.rect_filled(rect, 3, accent.main.gamma_multiply(0.28));
            } else if resp.hovered() {
                painter.rect_filled(rect, 3, theme::hover());
            } else if row % 2 == 1 {
                painter.rect_filled(rect, 0, Color32::from_white_alpha(3));
            }
            let small = FontId::proportional(12.5);
            let mut x = rect.left() + 6.0;
            let mut cell = |i: usize| {
                let r = Rect::from_min_size(Pos2::new(x, rect.top()), Vec2::new(cols[i] - 8.0, ROW_H));
                x += cols[i];
                r
            };
            let (c_num, c_title, c_artist, c_album, c_status, c_time) = (cell(0), cell(1), cell(2), cell(3), cell(4), cell(5));
            if is_playing {
                let icon = if app.player.status == crate::player::Status::Playing { "▶" } else { "❚❚" };
                ui.painter().text(c_num.right_center(), Align2::RIGHT_CENTER, icon, FontId::proportional(11.0), accent.text);
            } else {
                clipped_text_right(ui, c_num, &(rows[row] + 1).to_string(), small.clone(), theme::text_3());
            }
            let title_color = if is_playing { accent.text } else { theme::text() };
            clipped_text(ui, c_title, &item.title, FontId::proportional(13.0), title_color);
            clipped_text(ui, c_artist, &item.artist, small.clone(), theme::text_2());
            clipped_text(ui, c_album, item.album.as_deref().unwrap_or(""), small.clone(), theme::text_3());
            clipped_text_right(ui, c_time, &item.duration.map(fmt_time).unwrap_or_default(), small.clone(), theme::text_3());
            let mut on_button = false;
            if local.is_some() {
                let r = ui.interact(c_status, ui.scope_id().with(("have", row)), Sense::hover());
                ui.painter().text(c_status.center(), Align2::CENTER_CENTER, "✔", FontId::proportional(12.0), theme::good());
                r.on_hover_text("You have this song — it plays from your file");
            } else if ui.rect_contains_pointer(rect) {
                // The download button only shows on the row under the pointer.
                let b = ui.interact(c_status, ui.scope_id().with(("dl", row)), Sense::click());
                on_button = b.hovered();
                let color = if b.hovered() { accent.text } else { theme::text_2() };
                ui.painter().text(c_status.center(), Align2::CENTER_CENTER, "⬇", FontId::proportional(13.0), color);
                if b.on_hover_text("Download this song").clicked() {
                    download = Some(item.clone());
                }
            }

            if resp.clicked() && !on_button {
                if mods.shift {
                    if let Some(a) = view.anchor {
                        if !mods.command {
                            view.selected.clear();
                        }
                        for r in a.min(row)..=a.max(row) {
                            view.selected.insert(items[rows[r]].video_id.clone());
                        }
                    }
                } else if mods.command {
                    if !view.selected.remove(&item.video_id) {
                        view.selected.insert(item.video_id.clone());
                    }
                    view.anchor = Some(row);
                } else {
                    view.selected.clear();
                    view.selected.insert(item.video_id.clone());
                    view.anchor = Some(row);
                }
            }
            if resp.double_clicked() && !on_button {
                play_from = Some(rows[row]);
            }
            if resp.drag_started() {
                if !selected {
                    view.selected.clear();
                    view.selected.insert(item.video_id.clone());
                    view.anchor = Some(row);
                }
                drag = Some(rows.iter().map(|&i| &items[i]).filter(|i| view.selected.contains(&i.video_id)).cloned().collect());
            }
            if resp.secondary_clicked() && !selected {
                view.selected.clear();
                view.selected.insert(item.video_id.clone());
                view.anchor = Some(row);
            }
            resp.context_menu(|ui| {
                let chosen: Vec<OnlineItem> = rows.iter().map(|&i| &items[i]).filter(|i| view.selected.contains(&i.video_id)).cloned().collect();
                let chosen = if chosen.is_empty() { vec![item.clone()] } else { chosen };
                let n = chosen.len();
                let one = n == 1;
                if ui.button(if one { "▶  Play".to_string() } else { format!("▶  Play {n} songs") }).clicked() {
                    if one {
                        play_from = Some(rows[row]);
                    } else {
                        menu_actions.push(Action::PlayItems { items: actions::online_items(&lib, &chosen), start: None, shuffle: Some(false), ctx: Some(Context::new(Ctx::Selection, "Selected songs")) });
                    }
                    ui.close();
                }
                if ui.button("⤵  Play next").clicked() {
                    menu_actions.push(Action::PlayNext(actions::online_items(&lib, &chosen)));
                    toast = Some(if one { format!("“{}” plays next", chosen[0].title) } else { format!("{n} songs play next") });
                    ui.close();
                }
                if ui.button("＋  Add to queue").clicked() {
                    menu_actions.push(Action::Enqueue(actions::online_items(&lib, &chosen)));
                    toast = Some(if one { format!("Added “{}” to the queue", chosen[0].title) } else { format!("Added {n} songs to the queue") });
                    ui.close();
                }
                ui.separator();
                let missing: Vec<OnlineItem> = chosen.iter().filter(|i| lib.snap.local_copy(i).is_none()).cloned().collect();
                if !missing.is_empty() {
                    let label = if missing.len() == 1 { "⬇  Download…".to_string() } else { format!("⬇  Download {} songs…", missing.len()) };
                    if ui.button(label).clicked() {
                        menu_actions.push(Action::YtDownload { label: ctx.label.clone(), items: missing });
                        ui.close();
                    }
                }
                if ui.button(if one { "📋  Copy link".to_string() } else { format!("📋  Copy {n} links") }).clicked() {
                    let links: Vec<String> = chosen.iter().map(|i| format!("https://music.youtube.com/watch?v={}", i.video_id)).collect();
                    ui.ctx().copy_text(links.join("\n"));
                    toast = Some(if one { "Link copied".to_string() } else { format!("{n} links copied") });
                    ui.close();
                }
                let editable = matches!(ctx.kind, Ctx::YouTube { id } if lib.snap.yt_playlist(id).is_some_and(|p| p.editable));
                if let (Ctx::YouTube { id }, true) = (&ctx.kind, editable) {
                    let id = *id;
                    if ui
                        .button(RichText::new(if one { "✕  Remove from this playlist" } else { "✕  Remove these from this playlist" }).color(theme::bad()))
                        .on_hover_text("On YouTube too (your downloaded files stay)")
                        .clicked()
                    {
                        menu_actions.push(Action::YtRemoveItems { id, video_ids: chosen.iter().map(|i| i.video_id.clone()).collect() });
                        ui.close();
                    }
                }
            });
        }
    });
    if let Some(start) = play_from {
        app.actions.push(Action::PlayItems { items: actions::online_items(&lib, items), start: Some(start), shuffle: None, ctx: Some(ctx.clone()) });
    }
    if let Some(item) = download {
        app.actions.push(Action::Download(item));
    }
    if let Some(songs) = drag.filter(|s| !s.is_empty()) {
        app.song_drag = Some(actions::online_items(&lib, &songs));
    }
    app.actions.extend(menu_actions);
    if let Some(t) = toast {
        app.toasts.info(t);
    }
}
