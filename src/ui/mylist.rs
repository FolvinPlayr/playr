//! A playlist made by hand: songs dragged onto it from any list, your files and online songs
//! alike. Its song table (`list`) also shows the Mixes n' Radio mixes and the YouTube
//! playlists: click / Ctrl / Shift to select, double-click to play, drag onto the queue or
//! another playlist, right-click for more; the ⬇ on an online song's row downloads it.

use super::actions::{self, plural, Action};
use super::images::ImgKey;
use super::theme;
use super::tracklist;
use super::widgets::{self, clipped_text, clipped_text_right, fmt_long, fmt_time};
use super::App;
use crate::model::{norm, Library};
use crate::myplaylists::MyPlaylistOut;
use crate::player::{Context, Ctx, Item, OnlineItem};
use egui::{Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Ui, Vec2};
use std::collections::HashSet;

#[derive(Default)]
pub struct MyListView {
    id: Option<i64>,
    pub filter: String,
    pub table: TableState,
}

impl MyListView {
    pub fn open(&mut self, id: i64) {
        if self.id != Some(id) {
            *self = MyListView { id: Some(id), ..Default::default() };
        }
    }
}

/// What a song table remembers between frames.
#[derive(Default)]
pub struct TableState {
    /// Selected songs (`key`).
    selected: HashSet<String>,
    anchor: Option<usize>,
    place: tracklist::KeepPlace,
}

/// Tells songs apart (a playlist has each song once).
fn key(item: &Item) -> String {
    match item {
        Item::Local { id } => format!("t{id}"),
        Item::Online(o) => format!("v{}", o.video_id),
        Item::Station(st) => format!("s{}", st.link),
    }
}

/// What a song's row shows.
pub(super) struct Shown {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: Option<f64>,
    /// Your file it plays from.
    pub local: Option<i64>,
    /// Your file of it can't be found.
    pub missing: bool,
}

fn shown(lib: &Library, pl: &MyPlaylistOut, item: &Item) -> Shown {
    shown_named(lib, &pl.names, item)
}

/// A row for `item`; `names` are the (title, artist) of files that went missing.
pub(super) fn shown_named(lib: &Library, names: &std::collections::HashMap<i64, (String, String)>, item: &Item) -> Shown {
    match item {
        Item::Local { id } => match lib.track(*id) {
            Some(t) => Shown {
                title: t.title.clone(),
                artist: t.band.clone(),
                album: t.album.clone().unwrap_or_default(),
                duration: Some(t.duration).filter(|d| *d > 0.0),
                local: Some(t.id),
                missing: false,
            },
            None => {
                let (title, artist) = names.get(id).cloned().filter(|(t, _)| !t.is_empty()).unwrap_or_else(|| ("Missing song".into(), String::new()));
                Shown { title, artist, album: String::new(), duration: None, local: None, missing: true }
            }
        },
        Item::Online(o) => Shown {
            title: o.title.clone(),
            artist: o.artist.clone(),
            album: o.album.clone().unwrap_or_default(),
            duration: o.duration,
            local: lib.snap.local_copy(o),
            missing: false,
        },
        Item::Station(st) => Shown { title: st.name.clone(), artist: st.kind_label().into(), album: String::new(), duration: None, local: None, missing: false },
    }
}

/// The picture of the song that's playing, if it's one of these: it stands in for the list's
/// own in the page's header, as on the song pages. `shown` are the items' rows.
pub(super) fn playing_art(app: &App, items: &[Item], shown: &[Shown]) -> Option<ImgKey> {
    let playing = &app.player.current()?.item;
    let i = items.iter().zip(shown).position(|(item, s)| is_playing(playing, item, s))?;
    if let Some(t) = shown[i].local.and_then(|id| app.lib.track(id)).filter(|t| t.has_cover) {
        return Some(ImgKey::Cover(t.id));
    }
    match (&items[i], playing) {
        (Item::Online(o), _) | (_, Item::Online(o)) => o.thumbnail_large.clone().or(o.thumbnail.clone()).map(ImgKey::Web),
        _ => None,
    }
}

/// Whether the row `s` of `item` is the song that's playing.
fn is_playing(playing: &Item, item: &Item, s: &Shown) -> bool {
    match (playing, item) {
        (Item::Online(p), Item::Online(o)) => p.video_id == o.video_id,
        (Item::Local { id }, _) => s.local == Some(*id),
        _ => false,
    }
}

/// Whether the song can be played: its file is there, or it streams.
fn playable(lib: &Library, item: &Item) -> bool {
    match item {
        Item::Local { id } => lib.track(*id).is_some(),
        Item::Online(_) => true,
        Item::Station(_) => false,
    }
}

/// The songs as queue items, leaving out missing files: an online song you have plays from
/// your file.
pub fn play_items(lib: &Library, items: &[Item]) -> Vec<Item> {
    items
        .iter()
        .filter(|i| playable(lib, i))
        .map(|i| match i {
            Item::Online(o) => actions::online_items(lib, std::slice::from_ref(o)).remove(0),
            local => local.clone(),
        })
        .collect()
}

/// Online songs you don't have a file of.
pub fn missing_online(lib: &Library, items: &[Item]) -> Vec<OnlineItem> {
    items
        .iter()
        .filter_map(|i| match i {
            Item::Online(o) if lib.snap.local_copy(o).is_none() => Some(o.clone()),
            _ => None,
        })
        .collect()
}

pub fn show(app: &mut App, ui: &mut Ui, id: i64) {
    app.my_view.open(id);
    let lib = app.lib.clone();
    let Some(pl) = lib.snap.my_playlist(id) else {
        ui.add_space(40.0);
        ui.vertical_centered(|ui| ui.label(RichText::new("This mix is gone.").color(theme::text_3())));
        return;
    };
    let shown: Vec<Shown> = pl.items.iter().map(|i| shown(&lib, pl, i)).collect();
    let q = norm(app.my_view.filter.trim());
    let rows: Vec<usize> = (0..pl.items.len())
        .filter(|&i| q.is_empty() || norm(&format!("{} {} {}", shown[i].title, shown[i].artist, shown[i].album)).contains(&q))
        .collect();
    let ctx = Context::new(Ctx::Mine { id }, pl.name.clone());
    egui::Frame::NONE.inner_margin(egui::Margin { left: 18, right: 14, top: 10, bottom: 0 }).show(ui, |ui| {
        header(app, ui, pl, &shown, &ctx);
        ui.add_space(8.0);
        if pl.items.is_empty() {
            ui.add_space(20.0);
            ui.label(
                RichText::new(format!(
                    "No songs yet. Drag songs from any list onto “{}” in the sidebar.",
                    pl.name
                ))
                .color(theme::text_3()),
            );
            return;
        }
        ui.horizontal(|ui| {
            let resp = ui.add(egui::TextEdit::singleline(&mut app.my_view.filter).hint_text("🔍 Filter songs…").desired_width(260.0));
            if widgets::escaped(ui, &resp) {
                app.my_view.filter.clear();
            }
        });
        ui.add_space(4.0);
        if rows.is_empty() {
            ui.add_space(20.0);
            ui.label(RichText::new("No songs match the filter.").color(theme::text_3()));
            return;
        }
        list(app, ui, |app| &mut app.my_view.table, &pl.items, &shown, &rows, &ctx);
    });
}

fn header(app: &mut App, ui: &mut Ui, pl: &MyPlaylistOut, shown: &[Shown], ctx: &Context) {
    let accent = theme::accent(&app.settings.accent);
    let lib = app.lib.clone();
    let duration: f64 = shown.iter().filter_map(|s| s.duration).sum();
    let streamed = missing_online(&lib, &pl.items);
    let playing = playing_art(app, &pl.items, shown);
    let picture = |app: &mut App, ui: &mut Ui, rect: Rect, _: egui::Response| match playing {
        Some(key) => widgets::playing_picture(app, ui, key, rect, &pl.name, theme::radius()),
        None => art(app, ui, pl, rect, theme::radius()),
    };
    widgets::page_header(app, ui, picture, |app, ui| {
        // In a row like the other pages' kickers, so the header is as tall as theirs.
        ui.horizontal(|ui| ui.label(RichText::new("CUSTOM MIX").size(10.5).color(theme::text_3()).strong()));
        ui.label(RichText::new(&pl.name).size(24.0).strong());
        let mut line = format!("{}  ·  {}", plural(pl.items.len(), "song"), fmt_long(duration));
        if !streamed.is_empty() {
            line += &format!("  ·  {} from YouTube", streamed.len());
        }
        ui.label(RichText::new(line).color(theme::text_2()));
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            let enabled = pl.items.iter().any(|i| playable(&lib, i));
            if ui.add_enabled(enabled, egui::Button::new(RichText::new("🔀  Shuffle").color(Color32::WHITE).strong()).fill(accent.main)).clicked() {
                app.actions.push(Action::PlayItems { items: play_items(&lib, &pl.items), start: None, shuffle: Some(true), ctx: Some(ctx.clone()) });
            }
            if ui.add_enabled(enabled, egui::Button::new("▶  Play")).clicked() {
                app.actions.push(Action::PlayItems { items: play_items(&lib, &pl.items), start: None, shuffle: Some(false), ctx: Some(ctx.clone()) });
            }
            if !streamed.is_empty() && ui.button(format!("⬇  {} missing", streamed.len())).on_hover_text("Download the online songs you don't have yet").clicked() {
                app.actions.push(Action::YtDownload { label: pl.name.clone(), items: streamed.clone() });
            }
            let id = pl.id;
            ui.menu_button("⋯", |ui| actions::mine_menu(app, ui, id));
        });
    });
}

/// The playlist's picture: covers of its songs, or an online song's thumbnail.
pub fn art(app: &mut App, ui: &Ui, pl: &MyPlaylistOut, rect: Rect, radius: u8) {
    let lib = app.lib.clone();
    let covers: Vec<i64> = pl
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Local { id } => lib.track(*id).filter(|t| t.has_cover).map(|t| t.id),
            Item::Online(o) => lib.snap.local_copy(o).and_then(|id| lib.track(id)).filter(|t| t.has_cover).map(|t| t.id),
            Item::Station(_) => None,
        })
        .take(4)
        .collect();
    if covers.is_empty() {
        let thumb = pl.items.iter().find_map(|i| match i {
            Item::Online(o) => o.thumbnail_large.clone().or(o.thumbnail.clone()),
            Item::Local { .. } | Item::Station(_) => None,
        });
        widgets::image_or_placeholder(ui, &mut app.images, thumb.map(ImgKey::Web), rect, &pl.name, radius);
    } else {
        widgets::mosaic(ui, &mut app.images, &covers, rect, &pl.name, radius);
    }
}

/// The song table. `table`: where its state is kept. `ctx` tells what the songs are: a
/// hand-made playlist's menu can take songs out of it, a YouTube playlist's too when it's yours
/// (or made from Spotify); a mix on the Mixes n' Radio page is only shown.
///
/// Returns whether it's scrolled to its last rows (a mix goes on then).
pub(super) fn list(
    app: &mut App,
    ui: &mut Ui,
    table: fn(&mut App) -> &mut TableState,
    items: &[Item],
    shown: &[Shown],
    rows: &[usize],
    ctx: &Context,
) -> bool {
    let accent = theme::accent(&app.settings.accent);
    let lib = app.lib.clone();
    let width = ui.available_width();
    // Columns: number, title, artist, album, status (☁ / ⬇ / ✔ / ⚠), time. Title, artist and
    // album share the rest the way the user set them in the song list (artist = its band
    // column), and time is as wide as the song list's. With covers on, they stand in for the
    // numbers.
    let covers = app.prefs.song_covers;
    let row_h = tracklist::row_height(&app.prefs);
    let num_w = if covers { tracklist::COVER_COL_W } else { 40.0 };
    let status_w = 28.0;
    let time_w = tracklist::time_width(ui, &app.prefs);
    let flex = (width - num_w - status_w - time_w - 12.0).max(120.0);
    let (layout, text_defaults) = tracklist::SONG_TEXT;
    let shares: Vec<f32> = text_defaults.iter().map(|&(c, w)| tracklist::col_weight(&app.prefs, layout, c, w)).collect();
    let sum: f32 = shares.iter().sum::<f32>().max(0.01);
    let cols = [num_w, flex * shares[0] / sum, flex * shares[1] / sum, flex * shares[2] / sum, status_w, time_w];

    let (head, _) = ui.allocate_exact_size(Vec2::new(width, 24.0), Sense::hover());
    ui.painter().line_segment([head.left_bottom(), head.right_bottom()], (1.0, theme::border()));
    let mut x = head.left() + 6.0;
    let mut head_cols = Vec::new();
    for (i, label) in ["", "Title", "Artist", "Album", "", "Time"].iter().enumerate() {
        let cell = Rect::from_min_size(Pos2::new(x, head.top()), Vec2::new(cols[i] - 8.0, head.height()));
        x += cols[i];
        let font = FontId::proportional(11.0);
        if i == 0 {
            // The covers switch stands in for the "#".
            tracklist::covers_toggle(app, ui, cell);
        } else if i == 5 {
            clipped_text_right(ui, cell, label, font, theme::text_3());
        } else {
            clipped_text(ui, cell, label, font, theme::text_3());
        }
        if (1..=3).contains(&i) {
            head_cols.push(tracklist::HeadCol { col: text_defaults[i - 1].0, weight: Some(shares[i - 1]), left: cell.left(), width: cols[i] });
        } else if i == 5 {
            // The line after the album trades width with the time column (the status column
            // between them stays as it is).
            head_cols.push(tracklist::HeadCol { col: tracklist::Col::Time, weight: None, left: cell.left(), width: cols[i] });
        }
    }
    let dragged_line = tracklist::column_lines(app, ui, head, layout, &head_cols);

    // Songs of a YouTube playlist all stream from there: no ☁ on every row.
    let mark_streamed = !matches!(ctx.kind, Ctx::YouTube { .. });
    let playing = app.player.current().map(|q| q.item.clone());
    let paused = tracklist::paused(app);
    let mods = ui.input(|i| i.modifiers);
    // Taken out while drawing (the rows need the rest of the app too), put back after.
    let mut view = std::mem::take(table(app));
    let mut play_from: Option<usize> = None;
    let mut toggle = false;
    let mut download: Option<OnlineItem> = None;
    let mut drag: Option<Vec<Item>> = None;
    let mut menu_actions: Vec<Action> = Vec::new();
    let mut toast: Option<String> = None;

    ui.spacing_mut().item_spacing.y = 0.0;
    // Each list scrolls on its own.
    let scroll = view.place.area(egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt(("song-table", format!("{:?}", ctx.kind))), row_h);
    let out = scroll.show_rows(ui, row_h, rows.len(), |ui, range| {
        view.place.keep(ui, row_h);
        for row in range {
            let item = &items[rows[row]];
            let s = &shown[rows[row]];
            let k = key(item);
            let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, row_h), Sense::click_and_drag());
            let is_playing = playing.as_ref().is_some_and(|p| is_playing(p, item, s));
            let selected = view.selected.contains(&k);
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
                let r = Rect::from_min_size(Pos2::new(x, rect.top()), Vec2::new(cols[i] - 8.0, row_h));
                x += cols[i];
                r
            };
            let (c_num, c_title, c_artist, c_album, c_status, c_time) = (cell(0), cell(1), cell(2), cell(3), cell(4), cell(5));
            let now = is_playing.then_some(paused);
            let mut cover_rect = Rect::NOTHING;
            if covers {
                let key = match item {
                    Item::Online(o) => tracklist::online_cover(&lib, o, s.local),
                    Item::Local { .. } => s.local.and_then(|id| tracklist::file_cover(&lib, id)),
                    Item::Station(st) => st.image.clone().map(ImgKey::Web),
                };
                cover_rect = tracklist::row_cover(ui, &mut app.images, c_num, key, &s.artist, resp.hovered() && !s.missing, now, accent.text);
            } else if is_playing {
                let icon = if app.player.status == crate::player::Status::Playing { "▶" } else { "❚❚" };
                ui.painter().text(c_num.right_center(), Align2::RIGHT_CENTER, icon, FontId::proportional(11.0), accent.text);
            } else {
                clipped_text_right(ui, c_num, &(rows[row] + 1).to_string(), small.clone(), theme::text_3());
            }
            let title_color = if is_playing {
                accent.text
            } else if s.missing {
                theme::text_3()
            } else {
                theme::text()
            };
            clipped_text(ui, c_title, &s.title, FontId::proportional(13.0), title_color);
            clipped_text(ui, c_artist, &s.artist, small.clone(), theme::text_2());
            clipped_text(ui, c_album, &s.album, small.clone(), theme::text_3());
            clipped_text_right(ui, c_time, &s.duration.map(fmt_time).unwrap_or_default(), small.clone(), theme::text_3());
            let mut on_button = false;
            if s.missing {
                let r = ui.interact(c_status, ui.scope_id().with(("missing", row)), Sense::hover());
                ui.painter().text(c_status.center(), Align2::CENTER_CENTER, "⚠", FontId::proportional(12.0), theme::warn());
                r.on_hover_text("Its file can't be found (a drive unplugged?)");
            } else if let Item::Online(o) = item {
                if s.local.is_some() {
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
                        download = Some(o.clone());
                    }
                } else if mark_streamed {
                    ui.painter().text(c_status.center(), Align2::CENTER_CENTER, "☁", FontId::proportional(12.0), theme::text_3());
                }
            }

            // A missing file's cover does nothing (there's nothing to play).
            let on_cover = !s.missing && resp.interact_pointer_pos().is_some_and(|p| cover_rect.contains(p));
            if resp.clicked() && on_cover {
                // The cover plays the song, or pauses / resumes it while it's the one playing.
                // The second click of a double-click is left alone, or it would pause it again.
                if !resp.double_clicked() {
                    if is_playing {
                        toggle = true;
                    } else {
                        play_from = Some(rows[row]);
                    }
                }
            } else if resp.clicked() && !on_button {
                if mods.shift {
                    if let Some(a) = view.anchor {
                        if !mods.command {
                            view.selected.clear();
                        }
                        for r in a.min(row)..=a.max(row) {
                            view.selected.insert(key(&items[rows[r]]));
                        }
                    }
                } else if mods.command {
                    if !view.selected.remove(&k) {
                        view.selected.insert(k.clone());
                    }
                    view.anchor = Some(row);
                } else {
                    view.selected.clear();
                    view.selected.insert(k.clone());
                    view.anchor = Some(row);
                }
            }
            if resp.double_clicked() && !on_button && !on_cover && !s.missing {
                play_from = Some(rows[row]);
            }
            if resp.drag_started() {
                if !selected {
                    view.selected.clear();
                    view.selected.insert(k.clone());
                    view.anchor = Some(row);
                }
                let chosen: Vec<Item> = rows.iter().map(|&i| &items[i]).filter(|i| view.selected.contains(&key(i))).cloned().collect();
                drag = Some(play_items(&lib, &chosen));
            }
            if resp.secondary_clicked() && !selected {
                view.selected.clear();
                view.selected.insert(k.clone());
                view.anchor = Some(row);
            }
            let over_cover = !s.missing && resp.hovered() && ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| cover_rect.contains(p));
            let resp = if over_cover { resp.on_hover_text(tracklist::cover_tip(now)).on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp };
            resp.context_menu(|ui| {
                let chosen: Vec<Item> = rows.iter().map(|&i| &items[i]).filter(|i| view.selected.contains(&key(i))).cloned().collect();
                let chosen = if chosen.is_empty() { vec![item.clone()] } else { chosen };
                let n = chosen.len();
                let one = n == 1;
                let songs = play_items(&lib, &chosen);
                if !songs.is_empty() {
                    if ui.button(if one { "▶  Play".to_string() } else { format!("▶  Play {n} songs") }).clicked() {
                        if one {
                            play_from = Some(rows[row]);
                        } else {
                            menu_actions.push(Action::PlayItems { items: songs.clone(), start: None, shuffle: Some(false), ctx: Some(Context::new(Ctx::Selection, "Selected songs")) });
                        }
                        ui.close();
                    }
                    if ui.button("⤵  Play next").clicked() {
                        menu_actions.push(Action::PlayNext(songs.clone()));
                        toast = Some(if one { format!("“{}” plays next", s.title) } else { format!("{n} songs play next") });
                        ui.close();
                    }
                    if ui.button("＋  Add to queue").clicked() {
                        menu_actions.push(Action::Enqueue(songs.clone()));
                        toast = Some(if one { format!("Added “{}” to the queue", s.title) } else { format!("Added {n} songs to the queue") });
                        ui.close();
                    }
                    ui.separator();
                }
                let missing = missing_online(&lib, &chosen);
                if !missing.is_empty() {
                    let label = if missing.len() == 1 { "⬇  Download…".to_string() } else { format!("⬇  Download {} songs…", missing.len()) };
                    if ui.button(label).clicked() {
                        menu_actions.push(Action::YtDownload { label: ctx.label.clone(), items: missing });
                        ui.close();
                    }
                }
                let video_ids: Vec<String> = chosen
                    .iter()
                    .filter_map(|i| match i {
                        Item::Online(o) => Some(o.video_id.clone()),
                        Item::Local { .. } | Item::Station(_) => None,
                    })
                    .collect();
                let links = video_ids.len();
                if links > 0 && ui.button(if links == 1 { "📋  Copy link".to_string() } else { format!("📋  Copy {links} links") }).clicked() {
                    let urls: Vec<String> = video_ids.iter().map(|v| format!("https://music.youtube.com/watch?v={v}")).collect();
                    ui.ctx().copy_text(urls.join("\n"));
                    toast = Some(if links == 1 { "Link copied".to_string() } else { format!("{links} links copied") });
                    ui.close();
                }
                let remove = |ui: &mut Ui, hover: &str, what: &str| {
                    let label = if one { format!("✕  Remove from this {what}") } else { format!("✕  Remove these from this {what}") };
                    ui.button(RichText::new(label).color(theme::bad())).on_hover_text(hover).clicked()
                };
                match ctx.kind {
                    Ctx::Mine { id } => {
                        if remove(ui, "Your files stay", "mix") {
                            menu_actions.push(Action::MineRemoveItems { id, items: chosen.clone() });
                            ui.close();
                        }
                    }
                    Ctx::YouTube { id } => {
                        let Some(pl) = lib.snap.yt_playlist(id) else { return };
                        if pl.spotify().is_some() {
                            if ui.button(if one { "⚠  Wrong song? Pick another…" } else { "⚠  Wrong songs? Pick others…" }).clicked() {
                                menu_actions.push(Action::SpotifyRecheck { id, video_ids: video_ids.clone() });
                                ui.close();
                            }
                            if remove(ui, "Only in Playr; syncing won't bring it back", "playlist") {
                                menu_actions.push(Action::YtRemoveItems { id, video_ids });
                                ui.close();
                            }
                        } else if pl.editable && remove(ui, "On YouTube too (your downloaded files stay)", "playlist") {
                            menu_actions.push(Action::YtRemoveItems { id, video_ids });
                            ui.close();
                        }
                    }
                    _ => {}
                }
            });
        }
    });
    view.place.update(&out);
    *table(app) = view;
    let at_end = out.state.clamped_offset().y + out.inner_rect.height() > out.content_size.y - 8.0 * row_h;
    if let Some(x) = dragged_line {
        ui.painter().vline(x, head.bottom()..=out.inner_rect.bottom(), (1.0, accent.main.gamma_multiply(0.6)));
    }
    if toggle {
        app.player.toggle();
    }
    if let Some(at) = play_from {
        let start = items[..at].iter().filter(|i| playable(&lib, i)).count();
        app.actions.push(Action::PlayItems { items: play_items(&lib, items), start: Some(start), shuffle: None, ctx: Some(ctx.clone()) });
    }
    if let Some(item) = download {
        app.actions.push(Action::Download(item));
    }
    if let Some(songs) = drag.filter(|s| !s.is_empty()) {
        app.song_drag = Some(songs);
    }
    app.actions.extend(menu_actions);
    if let Some(t) = toast {
        app.toasts.info(t);
    }
    at_end
}
