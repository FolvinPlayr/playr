//! The Mixes n' Radio page: four genre mixes, four band mixes and the radio slots (four unless
//! Settings asks for another number). Mixes stay as they are until "New mixes" is pressed (radio
//! slots aren't touched by it); a radio slot asks for a link the first time and keeps it until
//! it's changed, and can have a picture of the user's own.
//!
//! Also here: the radio button (turns the last radio on and off), Save and ⋮ for the song a
//! station says it's playing, and "Identify Song" for stations that don't say.

use super::actions::{self, plural, Action};
use super::dialogs::{Dialog, PromptKind};
use super::images::ImgKey;
use super::theme;
use super::widgets::{self, fmt_long};
use super::{mylist, App, Route};
use crate::mixes::{self, Mix, MixKind, Mixes};
use crate::player::{Context, Ctx, Item, OnlineItem, Status};
use crate::radio::{self, Identified, Station};
use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, RichText, Sense, Stroke, Ui, Vec2};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct MixesView {
    loaded: bool,
    pub data: Option<Mixes>,
    /// Making new mixes (picking songs) right now.
    making: bool,
    /// Looking for a mix's new songs right now (its id).
    finding: Option<String>,
    /// The songs mixes went on with when their pages were scrolled down (mix id → songs). The
    /// mixes themselves stay as they are.
    grown: HashMap<String, Vec<Item>>,
    /// More songs for a mix's page are being looked for right now.
    growing: bool,
    /// None could be had then (wait before trying again).
    grow_failed: Option<Instant>,
    stations: Vec<Option<Station>>,
    /// Radio slots whose new link is being checked.
    probing: HashSet<usize>,
    /// A YouTube radio getting its first songs (slot or the radio button).
    starting: bool,
    /// "Identify Song": waiting for enough sound, asking Shazam, and the answer.
    listening: bool,
    asking: bool,
    heard: Option<Identified>,
    /// The song a station says it's playing, looked up on YouTube Music for Save and ⋮:
    /// (what the station said, then the song — None inside when it isn't there).
    on_air: Option<(String, Option<Option<OnlineItem>>)>,
    /// Save was pressed while that was being looked up: the download opens once it's found.
    save_on_air: bool,
}

impl MixesView {
    /// The radio slots are read at once: the queue and player bar show their pictures.
    pub fn new(core: &crate::app_state::Core) -> MixesView {
        MixesView { stations: radio::load(core), ..Default::default() }
    }
}

/// Loads the mixes and radio slots the first time the page opens; makes the first mixes.
pub fn opened(app: &mut App) {
    if app.mixes.loaded {
        return;
    }
    app.mixes.loaded = true;
    app.spawn_core(|core| mixes::load(core), |app, data| {
        let empty = data.as_ref().is_none_or(|m| m.genres.is_empty() && m.bands.is_empty());
        app.mixes.data = data;
        if empty {
            remake(app);
        } else {
            find_next(app);
        }
    });
}

/// New mixes, in place of the ones there are (the "New mixes" button).
pub fn remake(app: &mut App) {
    if app.mixes.making {
        return;
    }
    app.mixes.making = true;
    let lib = app.lib.clone();
    let before = app.mixes.data.clone();
    app.spawn(
        move || mixes::plan(&lib, before.as_ref()),
        |app, made| {
            app.mixes.making = false;
            let data = made.clone();
            app.spawn_core(move |core| mixes::save(core, &data).map_err(|e| e.to_string()), |app, r| {
                if let Err(e) = r {
                    app.toasts.error(format!("Couldn't save the mixes: {e}"));
                }
            });
            app.mixes.data = Some(made);
            app.mixes.grown.clear();
            app.mixes.grow_failed = None;
            find_next(app);
        },
    );
}

/// Looks for the new songs of the next mix that still needs them (one mix at a time).
fn find_next(app: &mut App) {
    if app.mixes.finding.is_some() {
        return;
    }
    let Some(data) = &app.mixes.data else { return };
    let Some(mix) = data.all().find(|m| m.finding).cloned() else { return };
    let made_at = data.made_at;
    app.mixes.finding = Some(mix.id());
    let lib = app.lib.clone();
    app.spawn_core(
        move |core| mixes::find_new(core, &lib, mix),
        move |app, mix| {
            app.mixes.finding = None;
            let Some(data) = &mut app.mixes.data else { return };
            // New mixes were made meanwhile: this one is gone.
            if data.made_at == made_at && data.replace(mix) {
                let data = data.clone();
                app.spawn_core(move |core| mixes::save(core, &data).ok(), |_, _| {});
            }
            find_next(app);
        },
    );
}

/// Looks for a mix's missing new songs again (after YouTube couldn't be reached, or found too
/// few), bands it didn't know included.
pub fn find_again(app: &mut App, id: &str) {
    if let Some(data) = &mut app.mixes.data {
        for m in data.genres.iter_mut().chain(data.bands.iter_mut()) {
            if m.id() == id {
                m.finding = true;
                m.look_again = true;
                m.note = None;
            }
        }
    }
    find_next(app);
}

/// More songs at the end of a mix's page, which was scrolled down to it: a mix goes on without
/// end. When it's the one playing, they go on its queue too.
fn grow(app: &mut App, id: String, on_page: Vec<Item>) {
    let failed = app.mixes.grow_failed.is_some_and(|at| at.elapsed() < Duration::from_secs(30));
    let Some(made_at) = app.mixes.data.as_ref().map(|d| d.made_at).filter(|_| !app.mixes.growing && !failed) else { return };
    app.mixes.growing = true;
    let lib = app.lib.clone();
    app.spawn_core(
        move |core| {
            // The page shows each song once.
            let more = mixes::more(core, &lib, &id, &on_page).unwrap_or_default();
            let more: Vec<Item> = more.into_iter().filter(|i| !on_page.contains(i)).collect();
            (id, more)
        },
        move |app, (id, more)| {
            app.mixes.growing = false;
            app.mixes.grow_failed = more.is_empty().then(Instant::now);
            // New mixes were made meanwhile: that one is gone.
            if more.is_empty() || app.mixes.data.as_ref().is_none_or(|d| d.made_at != made_at) {
                return;
            }
            app.player.mix_grew(&id, &more);
            app.mixes.grown.entry(id).or_default().extend(more);
        },
    );
}

fn mix_ctx(mix: &Mix) -> Context {
    Context::new(Ctx::Made { id: mix.id() }, mix.title())
}

/// The mix's songs to play: your files (when still there) and the online ones.
fn playable(app: &App, mix: &Mix) -> Vec<Item> {
    mylist::play_items(&app.lib, &mix.items)
}

// ---------------------------------------------------------------------------------------------
// The page: like the band grid — covers with the name and a line under them, the play button
// on the one under the pointer. Each row has a shape of its own (genres square, bands round
// like artists, radio wide) and a soft colour from the user's sketch (red, green, blue) on a
// dot by its heading.

const GAP: f32 = 14.0;

#[derive(Clone, Copy, PartialEq)]
enum Row {
    Genres,
    Bands,
    Radio,
}

impl Row {
    fn color(self) -> Color32 {
        match self {
            Row::Genres => Color32::from_rgb(0xf2, 0x8b, 0x82),
            Row::Bands => Color32::from_rgb(0x81, 0xc9, 0x95),
            Row::Radio => Color32::from_rgb(0x8a, 0xb4, 0xf8),
        }
    }

    /// The pictures' height for a card this wide.
    fn art_height(self, w: f32) -> f32 {
        match self {
            Row::Radio => (w * 9.0 / 16.0).round(),
            _ => w,
        }
    }
}

pub fn show(app: &mut App, ui: &mut Ui) {
    opened(app);
    egui::Frame::NONE.inner_margin(egui::Margin { left: 18, right: 14, top: 10, bottom: 0 }).show(ui, |ui| {
        let area = ui.available_rect_before_wrap();
        let title = ui.label(RichText::new("Mixes n' Radio").size(24.0).strong());
        ui.add_space(6.0);
        let row = ui.horizontal(|ui| {
            if ui.add_enabled(!app.mixes.making, egui::Button::new("🎲  New mixes")).clicked() {
                app.actions.push(Action::MixesRemake);
            }
            let status = match &app.mixes.data {
                _ if app.mixes.making => Some("Picking genres and bands…".to_string()),
                Some(d) if app.mixes.finding.is_some() => Some(format!("Finding new songs · {} to go", d.all().filter(|m| m.finding).count())),
                Some(d) => Some(format!("Made {}", widgets::fmt_ago(d.made_at))),
                None => None,
            };
            if app.mixes.making || app.mixes.finding.is_some() {
                widgets::spinner(ui, 12.0);
            }
            if let Some(s) = status {
                ui.label(RichText::new(s).size(12.0).color(theme::text_3()));
            }
        });
        let text = title.rect.union(row.response.rect);
        widgets::header_viz(app, ui, text.right(), Rect::from_min_max(area.min, Pos2::new(area.right(), text.bottom())));
        ui.add_space(10.0);
        egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt("mixes-page").show(ui, |ui| {
            let data = app.mixes.data.clone();
            let lib = app.lib.clone();
            let loading = app.mixes.making || data.is_none();
            heading(ui, Row::Genres, "GENRES");
            match &data {
                Some(d) if !d.genres.is_empty() => cards(ui, 4, |ui, i, w| match d.genres.get(i) {
                    Some(m) => mix_card(app, ui, m, w, Row::Genres),
                    None => blank_card(ui, w, "Give more of your songs a genre to get more of these"),
                }),
                _ if loading => waiting(ui),
                _ if lib.tracks().is_empty() => note(ui, "Add a music folder in Settings first."),
                _ => note(ui, "None of your songs have a genre yet. “Fill tags online” (right-click songs) can find them."),
            }
            ui.add_space(16.0);
            heading(ui, Row::Bands, "BANDS");
            match &data {
                Some(d) if !d.bands.is_empty() => cards(ui, 4, |ui, i, w| {
                    if let Some(m) = d.bands.get(i) {
                        mix_card(app, ui, m, w, Row::Bands);
                    }
                }),
                _ if loading => waiting(ui),
                _ => note(ui, "No bands in your library yet."),
            }
            ui.add_space(16.0);
            heading(ui, Row::Radio, "RADIO");
            cards(ui, slot_count(app), |ui, i, w| radio_card(app, ui, i, w));
            ui.add_space(16.0);
        });
    });
}

fn heading(ui: &mut Ui, row: Row, title: &str) {
    ui.horizontal(|ui| {
        let (dot, _) = ui.allocate_exact_size(Vec2::new(8.0, 14.0), Sense::hover());
        ui.painter().circle_filled(dot.center(), 3.5, row.color());
        ui.label(RichText::new(title).size(10.5).strong().color(theme::text_3()));
    });
    ui.add_space(6.0);
}

fn waiting(ui: &mut Ui) {
    ui.horizontal(|ui| {
        widgets::spinner(ui, 14.0);
        ui.label(RichText::new("Making your mixes…").color(theme::text_3()));
    });
}

fn note(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).color(theme::text_3()));
}

/// `n` cards, four side by side in each row.
fn cards(ui: &mut Ui, n: usize, mut card: impl FnMut(&mut Ui, usize, f32)) {
    let w = ((ui.available_width() - 8.0 - 3.0 * GAP) / 4.0).clamp(110.0, 220.0);
    for row in 0..n.div_ceil(4) {
        if row > 0 {
            ui.add_space(GAP);
        }
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            for i in row * 4..n.min(row * 4 + 4) {
                card(ui, i, w);
            }
        });
    }
}

/// Room for a card: the picture and two lines under it. Returns (picture, its response,
/// pointer over it). Under the pointer it gets the band grid's highlight.
fn card_space(ui: &mut Ui, w: f32, h: f32, id: impl std::hash::Hash + std::fmt::Debug) -> (Rect, egui::Response, bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h + 44.0), Sense::hover());
    let resp = ui.interact(rect, ui.scope_id().with(("card", id)), Sense::click());
    // By pointer position, not resp.hovered(): the buttons on top take the hover (see bands.rs).
    let over = ui.rect_contains_pointer(rect);
    if over {
        ui.painter().rect_filled(rect.expand(5.0), theme::radius() + 3, theme::surface());
    }
    (Rect::from_min_size(rect.min, Vec2::new(w, h)), resp, over)
}

fn card_text(ui: &Ui, art: Rect, name: &str, meta: &str, meta_color: Color32) {
    let name_rect = Rect::from_min_size(art.left_bottom() + Vec2::new(0.0, 6.0), Vec2::new(art.width(), 18.0));
    widgets::clipped_text(ui, name_rect, name, FontId::proportional(13.5), theme::text());
    let meta_rect = Rect::from_min_size(name_rect.left_bottom(), Vec2::new(art.width(), 16.0));
    widgets::clipped_text(ui, meta_rect, meta, FontId::proportional(11.5), meta_color);
}

/// The two lines under a round picture, centred (left-aligned when they don't fit).
fn card_text_centred(ui: &Ui, art: Rect, name: &str, meta: &str, meta_color: Color32) {
    for (i, (text, font, color)) in [(name, FontId::proportional(13.5), theme::text()), (meta, FontId::proportional(11.5), meta_color)].into_iter().enumerate() {
        let top = art.bottom() + 6.0 + i as f32 * 18.0;
        let row = Rect::from_min_size(Pos2::new(art.left(), top), Vec2::new(art.width(), if i == 0 { 18.0 } else { 16.0 }));
        let g = ui.painter().layout_no_wrap(text.to_string(), font.clone(), color);
        if g.size().x <= art.width() {
            ui.painter().galley(Pos2::new(art.center().x - g.size().x / 2.0, row.center().y - g.size().y / 2.0), g, color);
        } else {
            widgets::clipped_text(ui, row, text, font, color);
        }
    }
}

/// The round play button on a card's picture, as on the band grid.
fn fab(ui: &Ui, art: Rect, id: impl std::hash::Hash + std::fmt::Debug, icon: &str, tip: &str, accent: &theme::Accent) -> bool {
    let c = art.right_bottom() + Vec2::new(-24.0, -24.0);
    let r = ui.interact(Rect::from_center_size(c, Vec2::splat(36.0)), ui.scope_id().with(("fab", id)), Sense::click());
    ui.painter().circle_filled(c, 18.0, if r.hovered() { accent.second } else { accent.main });
    ui.painter().text(c, Align2::CENTER_CENTER, icon, FontId::proportional(15.0), Color32::WHITE);
    r.on_hover_text(tip).clicked()
}

/// An empty place in a row.
fn blank_card(ui: &mut Ui, w: f32, text: &str) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, w + 44.0), Sense::hover());
    let art = Rect::from_min_size(rect.min, Vec2::splat(w));
    ui.painter().rect_stroke(art.shrink(1.0), theme::radius(), (1.0, theme::border()), egui::StrokeKind::Inside);
    let g = ui.painter().layout(text.to_string(), FontId::proportional(12.0), theme::text_3(), w - 28.0);
    ui.painter().galley(art.center() - g.size() / 2.0, g, theme::text_3());
}

/// Pictures for a mix: the band's covers, else one cover per band of its songs, else an online
/// song's picture.
fn mix_pictures(app: &App, mix: &Mix) -> (Vec<i64>, Option<String>) {
    let lib = &app.lib;
    let mut covers: Vec<i64> = match mix.kind {
        MixKind::Band => lib.band(&mix.key).map(|b| b.covers.clone()).unwrap_or_default(),
        MixKind::Genre => Vec::new(),
    };
    if covers.is_empty() {
        let mut bands = HashSet::new();
        covers = mix
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Local { id } => lib.track(*id).filter(|t| t.has_cover && bands.insert(t.band_key.clone())).map(|t| t.id),
                _ => None,
            })
            .take(4)
            .collect();
    }
    let web = mix.items.iter().find_map(|i| match i {
        Item::Online(o) => o.thumbnail_large.clone().or(o.thumbnail.clone()),
        _ => None,
    });
    (covers, web)
}

/// The mix's picture (its page's header uses it too).
pub fn mix_art(app: &mut App, ui: &Ui, mix: &Mix, rect: Rect, radius: u8) {
    let (covers, web) = mix_pictures(app, mix);
    if covers.is_empty() {
        widgets::image_or_placeholder(ui, &mut app.images, web.map(ImgKey::Web), rect, &mix.name, radius);
    } else {
        widgets::mosaic(ui, &mut app.images, &covers, rect, &mix.name, radius);
    }
}

/// A band's picture, round like an artist's: its cover, else an online song's picture.
fn band_art(app: &mut App, ui: &Ui, mix: &Mix, rect: Rect) {
    let (covers, web) = mix_pictures(app, mix);
    let key = covers.first().map(|id| ImgKey::Thumb(*id)).or(web.map(ImgKey::Web));
    let round = (rect.width() / 2.0).min(255.0) as u8;
    widgets::image_or_placeholder(ui, &mut app.images, key, rect, &mix.name, round);
}

fn mix_card(app: &mut App, ui: &mut Ui, mix: &Mix, w: f32, row: Row) {
    let accent = theme::accent(&app.settings.accent);
    let id = mix.id();
    let (art, resp, over) = card_space(ui, w, row.art_height(w), &id);
    let (meta, color) = mix_meta(app, mix);
    if row == Row::Bands {
        band_art(app, ui, mix, art);
        card_text_centred(ui, art, &mix.title(), &meta, color);
    } else {
        mix_art(app, ui, mix, art, theme::radius());
        // A thin line in the row's colour along the picture's foot.
        let r = theme::radius();
        let foot = Rect::from_min_max(Pos2::new(art.left(), art.bottom() - 3.0), art.max);
        ui.painter().rect_filled(foot, egui::CornerRadius { nw: 0, ne: 0, sw: r, se: r }, row.color());
        card_text(ui, art, &mix.title(), &meta, color);
    }
    let mut played = false;
    if over && !mix.items.is_empty() && fab(ui, art, &id, "▶", &format!("Play the {}", mix.title()), &accent) {
        app.actions.push(Action::PlayItems { items: playable(app, mix), start: None, shuffle: Some(false), ctx: Some(mix_ctx(mix)) });
        played = true;
    }
    if resp.clicked() && !played {
        app.actions.push(Action::Go(Route::Mix(id)));
    }
    resp.context_menu(|ui| mix_menu(app, ui, mix));
}

fn mix_meta(app: &App, mix: &Mix) -> (String, Color32) {
    let new = mix.new_ids.len();
    let yours = mix.items.len() - new.min(mix.items.len());
    if mix.finding {
        let now = app.mixes.finding.as_deref() == Some(mix.id().as_str());
        return (format!("{yours} yours · {}", if now { "finding new songs…" } else { "new songs to come…" }), theme::text_3());
    }
    if let Some(note) = &mix.note {
        if new == 0 {
            return (format!("{yours} yours · {note}"), theme::warn());
        }
    }
    (format!("{yours} yours · {new} new"), theme::text_3())
}

fn mix_menu(app: &mut App, ui: &mut Ui, mix: &Mix) {
    let items = playable(app, mix);
    if ui.button("▶  Play").clicked() {
        app.actions.push(Action::PlayItems { items: items.clone(), start: None, shuffle: Some(false), ctx: Some(mix_ctx(mix)) });
        ui.close();
    }
    if ui.button("🔀  Shuffle").clicked() {
        app.actions.push(Action::PlayItems { items: items.clone(), start: None, shuffle: Some(true), ctx: Some(mix_ctx(mix)) });
        ui.close();
    }
    if ui.button("＋  Add to queue").clicked() {
        app.actions.push(Action::Enqueue(items.clone()));
        app.toasts.info(format!("Added the {} to the queue", mix.title()));
        ui.close();
    }
    ui.separator();
    if ui.button("💾  Save as a custom mix…").clicked() {
        app.actions.push(Action::MineNew(mix.items.iter().filter(|i| !i.is_station()).cloned().collect()));
        ui.close();
    }
}

// ---------------------------------------------------------------------------------------------
// A mix's own page

pub fn show_mix(app: &mut App, ui: &mut Ui, id: &str) {
    opened(app);
    let Some(mix) = app.mixes.data.as_ref().and_then(|d| d.get(id)).cloned() else {
        ui.add_space(40.0);
        ui.vertical_centered(|ui| {
            if app.mixes.data.is_none() {
                widgets::spinner(ui, 16.0);
            } else {
                ui.label(RichText::new("This mix was replaced by new ones.").color(theme::text_3()));
                if ui.button("Back to Mixes n' Radio").clicked() {
                    app.actions.push(Action::Go(Route::Mixes));
                }
            }
        });
        return;
    };
    // The song table keeps its selection per list.
    let salt = id.bytes().fold(7i64, |h, b| h.wrapping_mul(31).wrapping_add(b as i64));
    app.my_view.open(-(salt.unsigned_abs() as i64 % i64::MAX) - 1);
    let lib = app.lib.clone();
    let names = HashMap::new();
    // Its songs, and the ones it went on with as the page was scrolled down.
    let mut items = mix.items.clone();
    if let Some(grown) = app.mixes.grown.get(id) {
        items.extend(grown.iter().filter(|i| !mix.items.contains(i)).cloned());
    }
    let shown: Vec<mylist::Shown> = items.iter().map(|i| mylist::shown_named(&lib, &names, i)).collect();
    let rows: Vec<usize> = (0..items.len()).collect();
    let ctx = mix_ctx(&mix);
    egui::Frame::NONE.inner_margin(egui::Margin { left: 18, right: 14, top: 10, bottom: 0 }).show(ui, |ui| {
        mix_header(app, ui, &mix, &items, &shown, &ctx);
        ui.add_space(8.0);
        if items.is_empty() {
            ui.label(RichText::new("No songs in this one.").color(theme::text_3()));
            return;
        }
        let area = ui.available_rect_before_wrap();
        let at_end = mylist::list(app, ui, |app| &mut app.my_view.table, &items, &shown, &rows, &ctx);
        if at_end && !mix.finding {
            grow(app, mix.id(), items);
            if app.mixes.growing {
                let spot = Rect::from_center_size(area.center_bottom() - Vec2::new(0.0, 18.0), Vec2::splat(18.0));
                ui.put(spot, egui::Spinner::new().size(18.0));
            }
        }
    });
}

/// `items` are the songs on its page (more than the mix's own once it was scrolled down), `shown`
/// their rows.
fn mix_header(app: &mut App, ui: &mut Ui, mix: &Mix, items: &[Item], shown: &[mylist::Shown], ctx: &Context) {
    let accent = theme::accent(&app.settings.accent);
    let lib = app.lib.clone();
    let duration: f64 = shown.iter().filter_map(|s| s.duration).sum();
    let streamed = mylist::missing_online(&lib, items);
    let m = mix.clone();
    let round = mix.kind == MixKind::Band;
    let playing = mylist::playing_art(app, items, shown);
    widgets::page_header(
        app,
        ui,
        move |app, ui, rect, _| match playing {
            Some(key) => {
                let radius = if round { (rect.width() / 2.0).min(255.0) as u8 } else { theme::radius() };
                widgets::playing_picture(app, ui, key, rect, &m.name, radius);
            }
            None if round => band_art(app, ui, &m, rect),
            None => mix_art(app, ui, &m, rect, theme::radius()),
        },
        |app, ui| {
        let (kicker, row) = if mix.kind == MixKind::Genre { ("GENRE MIX", Row::Genres) } else { ("BAND MIX", Row::Bands) };
        ui.horizontal(|ui| ui.label(RichText::new(kicker).size(10.5).color(row.color()).strong()));
        ui.label(RichText::new(mix.title()).size(24.0).strong());
        let new = mix.new_ids.len();
        let yours = mix.items.len() - new.min(mix.items.len());
        let what = if mix.kind == MixKind::Genre { "songs of this genre" } else { "songs by them" };
        // Short, so the visualizer fits beside it; the whole story is in the tooltip.
        let line = format!("Endless  ·  {yours} yours  ·  {new} new to start with");
        let mut tip = format!("Starts with {yours} of your {} {what}", mix.saved);
        if new > 0 {
            tip += &format!(" and {new} new from YouTube Music");
        }
        tip += &format!(", then goes on without end: scroll down for more, or let it play.\nHere so far: {}, {}", plural(items.len(), "song"), fmt_long(duration));
        ui.label(RichText::new(line).color(theme::text_2())).on_hover_text(tip);
        if mix.finding {
            ui.horizontal(|ui| {
                widgets::spinner(ui, 12.0);
                ui.label(RichText::new("Finding new songs for it…").size(12.0).color(theme::text_3()));
            });
        } else if let Some(note) = &mix.note {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("⚠ {note}")).size(12.0).color(theme::warn()));
                if ui.small_button("Look again").clicked() {
                    app.actions.push(Action::MixFindAgain(mix.id()));
                }
            });
        }
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            let songs = mylist::play_items(&lib, items);
            let enabled = !songs.is_empty();
            if ui.add_enabled(enabled, egui::Button::new(RichText::new("▶  Play").color(Color32::WHITE).strong()).fill(accent.main)).clicked() {
                app.actions.push(Action::PlayItems { items: songs.clone(), start: None, shuffle: Some(false), ctx: Some(ctx.clone()) });
            }
            if ui.add_enabled(enabled, egui::Button::new("🔀  Shuffle")).clicked() {
                app.actions.push(Action::PlayItems { items: songs, start: None, shuffle: Some(true), ctx: Some(ctx.clone()) });
            }
            if !streamed.is_empty() && ui.button(format!("⬇  {} missing", streamed.len())).on_hover_text("Download the online songs you don't have yet").clicked() {
                app.actions.push(Action::YtDownload { label: mix.title(), items: streamed.clone() });
            }
            if ui.button("💾  Save…").on_hover_text("Save the songs here as a custom mix").clicked() {
                app.actions.push(Action::MineNew(items.to_vec()));
            }
        });
    });
}

// ---------------------------------------------------------------------------------------------
// Radio slots

/// A broadcast mark: a dot with two waves on each side.
fn broadcast(p: &Painter, c: Pos2, scale: f32, color: Color32) {
    p.circle_filled(c, 2.6 * scale, color);
    let stroke = Stroke::new(1.9 * scale, color);
    for r in [6.5, 11.0] {
        let r = r * scale;
        for mid in [0.0, std::f32::consts::PI] {
            let pts: Vec<Pos2> = (0..=12)
                .map(|k| {
                    let a = mid - 0.75 + 1.5 * k as f32 / 12.0;
                    c + Vec2::new(a.cos(), a.sin()) * r
                })
                .collect();
            p.add(egui::Shape::line(pts, stroke));
        }
    }
}

/// A station without a picture: the usual placeholder colours, with a broadcast mark instead
/// of the note.
pub(super) fn station_art(ui: &Ui, art: Rect, seed: &str) {
    let hue = (crate::util::hash64(seed.as_bytes()) % 360) as f32 / 360.0;
    let a: Color32 = egui::ecolor::Hsva::new(hue, 0.55, 0.45, 1.0).into();
    let b: Color32 = egui::ecolor::Hsva::new((hue + 0.12) % 1.0, 0.6, 0.28, 1.0).into();
    ui.painter().rect_filled(art, theme::radius(), a.lerp_to_gamma(b, 0.5));
    broadcast(ui.painter(), art.center(), art.height() / 34.0, Color32::from_white_alpha(140));
}

/// A station's picture: the one chosen for its radio slot, else the station's own. (The queue
/// and the player keep copies of a station, so its slot is found by the link.)
pub(super) fn station_picture(app: &App, st: &Station) -> Option<ImgKey> {
    let st = app.mixes.stations.iter().flatten().find(|s| s.link == st.link).unwrap_or(st);
    match &st.art {
        Some(name) => Some(ImgKey::File(radio::art_path(&app.core, name))),
        None => st.image.clone().map(ImgKey::Web),
    }
}

/// A picture filling a wide card, cropped to its shape (not squeezed).
fn wide_picture(app: &mut App, ui: &Ui, rect: Rect, key: ImgKey, seed: &str) {
    let Some(tex) = app.images.get(&key) else {
        return station_art(ui, rect, seed);
    };
    let [w, h] = tex.size();
    let (want, have) = (rect.width() / rect.height(), w as f32 / h.max(1) as f32);
    let uv = if have > want {
        let d = (1.0 - want / have) / 2.0;
        Rect::from_min_max(Pos2::new(d, 0.0), Pos2::new(1.0 - d, 1.0))
    } else {
        let d = (1.0 - have / want) / 2.0;
        Rect::from_min_max(Pos2::new(0.0, d), Pos2::new(1.0, 1.0 - d))
    };
    egui::Image::new((tex.id(), rect.size())).uv(uv).corner_radius(theme::radius()).paint_at(ui, rect);
}

fn radio_card(app: &mut App, ui: &mut Ui, slot: usize, w: f32) {
    let accent = theme::accent(&app.settings.accent);
    let h = Row::Radio.art_height(w);
    if app.mixes.probing.contains(&slot) {
        let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h + 44.0), Sense::hover());
        let art = Rect::from_min_size(rect.min, Vec2::new(w, h));
        ui.painter().rect_stroke(art.shrink(1.0), theme::radius(), (1.0, theme::border()), egui::StrokeKind::Inside);
        ui.put(Rect::from_center_size(art.center(), Vec2::splat(20.0)), egui::Spinner::new().size(20.0));
        card_text(ui, art, "Checking the link…", "", theme::text_3());
        return;
    }
    let Some(st) = app.mixes.stations.get(slot).cloned().flatten() else {
        // An empty slot: click to give it a link.
        let (art, resp, over) = card_space(ui, w, h, ("radio", slot));
        ui.painter().rect_stroke(art.shrink(1.0), theme::radius(), (1.0, if over { theme::text_3() } else { theme::border() }), egui::StrokeKind::Inside);
        ui.painter().text(art.center() - Vec2::new(0.0, 10.0), Align2::CENTER_CENTER, "＋", FontId::proportional(26.0), theme::text_3());
        ui.painter().text(art.center() + Vec2::new(0.0, 16.0), Align2::CENTER_CENTER, "Add a radio", FontId::proportional(12.5), theme::text_3());
        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            app.actions.push(Action::RadioEdit(slot));
        }
        return;
    };
    let (art, resp, over) = card_space(ui, w, h, ("radio", slot));
    let live = is_current(app, &st);
    let playing = live && matches!(app.player.status, Status::Playing | Status::Loading);
    match station_picture(app, &st) {
        Some(key) => wide_picture(app, ui, art, key, &st.name),
        None => station_art(ui, art, &st.name),
    }
    if playing && !app.player.buffering() {
        // The station on air: the visualizer plays over its picture (dimmed so it shows).
        ui.painter().rect_filled(art, theme::radius(), Color32::from_black_alpha(120));
        super::viz::draw(app, ui, art, super::vizgl::Place::Radio);
    }
    if live {
        ui.painter().rect_stroke(art, theme::radius(), (2.0, accent.main), egui::StrokeKind::Inside);
        let pill = Rect::from_min_size(art.left_top() + Vec2::new(8.0, 8.0), Vec2::new(40.0, 18.0));
        ui.painter().rect_filled(pill, 9, theme::bad());
        ui.painter().text(pill.center(), Align2::CENTER_CENTER, "LIVE", FontId::proportional(10.5), Color32::WHITE);
    }
    let (meta, meta_color) = if live {
        match app.player.on_air() {
            Some(t) => (format!("♪ {t}"), accent.text),
            None if app.player.buffering() => ("Tuning in…".to_string(), theme::text_3()),
            None => (st.kind_label().to_string(), accent.text),
        }
    } else {
        (st.kind_label().to_string(), theme::text_3())
    };
    card_text(ui, art, &st.name, &meta, meta_color);
    let mut on_button = false;
    if over {
        let (icon, tip) = if playing { ("⏸", "Pause") } else { ("▶", "Play") };
        if fab(ui, art, ("radio", slot), icon, tip, &accent) {
            on_button = true;
            app.actions.push(Action::RadioSlot(slot));
        }
        // Change the link.
        let c = art.right_top() + Vec2::new(-18.0, 18.0);
        let r = ui.interact(Rect::from_center_size(c, Vec2::splat(26.0)), ui.scope_id().with(("edit", slot)), Sense::click());
        ui.painter().circle_filled(c, 13.0, if r.hovered() { theme::surface_3() } else { theme::surface_2() });
        ui.painter().text(c, Align2::CENTER_CENTER, "✎", FontId::proportional(13.0), theme::text());
        if r.on_hover_text("Change this radio's link").clicked() {
            on_button = true;
            app.actions.push(Action::RadioEdit(slot));
        }
    }
    if resp.clicked() && !on_button {
        app.actions.push(Action::RadioSlot(slot));
    }
    resp.on_hover_text(&st.link).context_menu(|ui| {
        if ui.button("▶  Play").clicked() {
            app.actions.push(Action::PlayStation(st.clone()));
            ui.close();
        }
        if ui.button("✎  Change link…").clicked() {
            app.actions.push(Action::RadioEdit(slot));
            ui.close();
        }
        if ui.button("📋  Copy link").clicked() {
            actions::copy_link(app, ui, st.link.clone());
            ui.close();
        }
        ui.separator();
        let label = if st.art.is_some() { "🖼  Change custom artwork…" } else { "🖼  Add custom artwork…" };
        if ui.button(label).clicked() {
            app.actions.push(Action::RadioArt(slot));
            ui.close();
        }
        if st.art.is_some() && ui.button("↺  Remove custom artwork").clicked() {
            app.actions.push(Action::RadioArtRemove(slot));
            ui.close();
        }
        ui.separator();
        if ui.button(RichText::new("✕  Remove").color(theme::bad())).clicked() {
            app.actions.push(Action::RadioRemove(slot));
            ui.close();
        }
    });
}

/// This radio is the one on now (paused or not).
fn is_current(app: &App, st: &Station) -> bool {
    if !app.player.on_radio() {
        return false;
    }
    match app.player.station() {
        Some(cur) => cur.link == st.link,
        // A YouTube radio: its songs play.
        None => app.player.last_radio().is_some_and(|l| l.link == st.link),
    }
}

/// A radio tile was clicked: play it, pause / go on if it's the one playing, or ask for its
/// link when the slot is empty.
pub fn slot_clicked(app: &mut App, slot: usize) {
    let Some(st) = app.mixes.stations.get(slot).cloned().flatten() else {
        return edit_slot(app, slot);
    };
    if is_current(app, &st) {
        app.player.toggle();
    } else {
        play_station(app, st);
    }
}

pub fn edit_slot(app: &mut App, slot: usize) {
    let current = app.mixes.stations.get(slot).cloned().flatten().map(|s| s.link).unwrap_or_default();
    let title = if current.is_empty() { "Add a radio" } else { "Change this radio" };
    app.dialogs.push(Dialog::prompt(
        title,
        "Radio link",
        current,
        String::new(),
        "A station's stream, a YouTube live stream or a YouTube radio / mix link.",
        "Save",
        PromptKind::RadioLink(slot),
    ));
}

/// The link typed in for a slot: checked, named, then kept.
pub fn set_slot(app: &mut App, slot: usize, link: String) {
    app.mixes.probing.insert(slot);
    app.spawn_core(
        move |core| radio::probe(core, &link).map_err(|e| format!("{e:#}")),
        move |app, r| {
            app.mixes.probing.remove(&slot);
            match r {
                Ok(mut st) => {
                    app.toasts.success(format!("Added “{}” ({})", st.name, st.kind_label()));
                    if app.mixes.stations.len() <= slot {
                        app.mixes.stations.resize(slot + 1, None);
                    }
                    // A new link for the slot keeps the picture chosen for it.
                    st.art = app.mixes.stations[slot].as_ref().and_then(|old| old.art.clone());
                    app.mixes.stations[slot] = Some(st);
                    save_slots(app);
                }
                Err(e) => app.toasts.error(format!("That link didn't work: {e}")),
            }
        },
    );
}

pub fn remove_slot(app: &mut App, slot: usize) {
    if let Some(art) = app.mixes.stations.get_mut(slot).and_then(Option::take).and_then(|st| st.art) {
        app.spawn_core(move |core| radio::remove_art(core, &art), |_, _| {});
    }
    save_slots(app);
}

/// How many radio slots the page shows (Settings).
pub(super) fn slot_count(app: &App) -> usize {
    app.settings.radio_slots.clamp(1, radio::MAX_SLOTS)
}

/// Radios kept in slots past the number Settings shows.
pub(super) fn hidden_radios(app: &App) -> usize {
    app.mixes.stations.iter().skip(slot_count(app)).flatten().count()
}

/// "Add custom artwork…": asks for a picture and keeps a copy of it for the slot.
pub fn choose_art(app: &mut App, slot: usize) {
    let Some(link) = app.mixes.stations.get(slot).cloned().flatten().map(|s| s.link) else { return };
    app.spawn_core(
        |core| {
            let picked = crate::api::pick_file(Some("Choose artwork for the radio".into()), true)?;
            Some(radio::save_art(core, &picked).map_err(|e| format!("{e:#}")))
        },
        move |app, r| match r {
            None => {}
            Some(Err(e)) => app.toasts.error(format!("Couldn't use that picture: {e}")),
            Some(Ok(name)) => match app.mixes.stations.get_mut(slot).and_then(Option::as_mut).filter(|st| st.link == link) {
                Some(st) => {
                    let old = st.art.replace(name);
                    art_changed(app, old);
                }
                // The slot was changed meanwhile.
                None => app.spawn_core(move |core| radio::remove_art(core, &name), |_, _| {}),
            },
        },
    );
}

pub fn remove_art(app: &mut App, slot: usize) {
    let old = app.mixes.stations.get_mut(slot).and_then(Option::as_mut).and_then(|st| st.art.take());
    if old.is_some() {
        art_changed(app, old);
    }
}

/// Saves the slots after a picture changed, and drops the old picture's file.
fn art_changed(app: &mut App, old: Option<String>) {
    save_slots(app);
    if let Some(old) = old {
        app.spawn_core(move |core| radio::remove_art(core, &old), |_, _| {});
    }
    super::media_keys::refresh(app);
}

fn save_slots(app: &mut App) {
    let slots = app.mixes.stations.clone();
    app.spawn_core(move |core| radio::save(core, &slots).map_err(|e| e.to_string()), |app, r| {
        if let Err(e) = r {
            app.toasts.error(format!("Couldn't save the radio: {e}"));
        }
    });
}

/// Turns a radio on: a station straight away, a YouTube radio once its first songs are in.
pub fn play_station(app: &mut App, st: Station) {
    if !st.plays_songs() {
        app.player.play_station(st);
        return;
    }
    let radio::Kind::YouTube { list, video } = st.kind.clone() else { return };
    if app.mixes.starting {
        return;
    }
    app.mixes.starting = true;
    app.toasts.info(format!("Tuning in to {}…", st.name));
    app.spawn(
        move || crate::youtube::radio(&list, video.as_deref(), None).map_err(|e| format!("{e:#}")),
        move |app, r| {
            app.mixes.starting = false;
            match r {
                Ok((songs, token)) if !songs.is_empty() => {
                    let songs: Vec<OnlineItem> = songs.into_iter().map(crate::ytplaylists::online_item).collect();
                    app.player.play_radio(songs, token, st);
                }
                Ok(_) => app.toasts.error("YouTube Music sent no songs for that radio"),
                Err(e) => app.toasts.error(format!("Couldn't start the radio: {e}")),
            }
        },
    );
}

/// The radio button: turns the radio off (back to the queue from before), or the last radio on.
pub fn toggle_radio(app: &mut App) {
    if app.player.on_radio() {
        app.player.leave_radio();
        return;
    }
    match app.player.last_radio().cloned() {
        Some(st) => play_station(app, st),
        None => {
            app.toasts.info("Add a radio on the Mixes n' Radio page first");
            if app.prefs.mini {
                super::mini::toggle(app);
            }
            app.go(Route::Mixes);
        }
    }
}

/// The radio button for the player bar and the mini player.
pub fn radio_button(app: &mut App, ui: &mut Ui) {
    let accent = theme::accent(&app.settings.accent);
    let on = app.player.on_radio();
    let tip = if on {
        let back = app.player.parked_len().map(|n| format!(" — back to your queue ({})", plural(n, "song"))).unwrap_or_default();
        format!("Turn the radio off{back}")
    } else {
        match app.player.last_radio() {
            Some(st) => format!("Turn on {}", st.name),
            None => "Radio: add a station on the Mixes n' Radio page".to_string(),
        }
    };
    if widgets::icon_button(ui, "📻", &tip, 14.0, if on { Some(accent.text) } else { None }).clicked() {
        app.actions.push(Action::RadioToggle);
    }
}

pub const IDENTIFY: (&str, &str) = ("🎵", "Identify Song");

/// "Identify Song", after the playing station's name in the player bar and the mini player,
/// for stations that don't say what they're playing.
pub fn identify_chip(app: &mut App, ui: &mut Ui) {
    if app.mixes.listening || app.mixes.asking {
        widgets::spinner(ui, 11.0);
        let text = if app.mixes.listening { "Listening…" } else { "Asking Shazam…" };
        ui.label(RichText::new(text).size(11.0).color(theme::text_3()));
        return;
    }
    let accent = theme::accent(&app.settings.accent);
    if widgets::chip(ui, IDENTIFY, "Ask Shazam what's playing", Some(accent)).clicked() {
        app.actions.push(Action::RadioIdentify);
    }
}

/// The song on air, as far as it's been looked up on YouTube Music.
#[derive(Clone)]
enum OnAir {
    Looking,
    Found(OnlineItem),
    Missing,
}

/// None until Save or ⋮ asks for it.
fn on_air_state(app: &App, said: &str) -> Option<OnAir> {
    match &app.mixes.on_air {
        Some((s, found)) if s == said => Some(match found {
            None => OnAir::Looking,
            Some(Some(o)) => OnAir::Found(o.clone()),
            Some(None) => OnAir::Missing,
        }),
        _ => None,
    }
}

fn look_up_on_air(app: &mut App, said: &str) {
    app.mixes.on_air = Some((said.to_string(), None));
    app.mixes.save_on_air = false;
    let asked = said.to_string();
    app.spawn(
        {
            let asked = asked.clone();
            move || radio::find_on_air(&asked)
        },
        move |app, song| {
            // The station has moved on to another song meanwhile.
            let Some((said, found)) = &mut app.mixes.on_air else { return };
            if *said != asked {
                return;
            }
            *found = Some(song.clone());
            if std::mem::take(&mut app.mixes.save_on_air) {
                match song {
                    Some(o) => app.actions.push(Action::Download(o)),
                    None => not_on_youtube(app, &asked),
                }
            }
        },
    );
}

/// Save pressed for a song YouTube Music doesn't have under that name: the search opens with
/// it, to look for it another way.
fn not_on_youtube(app: &mut App, said: &str) {
    app.toasts.info(format!("Couldn't find “{said}” on YouTube Music — try searching for it"));
    search_for(app, said);
}

fn search_for(app: &mut App, said: &str) {
    app.search.query = said.replace(" - ", " ").trim().to_string();
    app.search.open = true;
    app.search.focus = true;
}

/// Save and ⋮ for the song a station says it's playing (`said`, "Artist - Title"). It's looked
/// up on YouTube Music the first time either is pressed.
pub fn on_air_chips(app: &mut App, ui: &mut Ui, said: &str) {
    let state = on_air_state(app, said);
    if matches!(state, Some(OnAir::Looking)) && app.mixes.save_on_air {
        widgets::spinner(ui, 11.0);
    } else if widgets::chip(ui, super::playerbar::SAVE, "Save this song to a folder", None).clicked() {
        match state.clone() {
            Some(OnAir::Found(o)) => app.actions.push(Action::Download(o)),
            Some(OnAir::Missing) => not_on_youtube(app, said),
            Some(OnAir::Looking) => app.mixes.save_on_air = true,
            None => {
                look_up_on_air(app, said);
                app.mixes.save_on_air = true;
            }
        }
    }
    let more = widgets::chip(ui, super::playerbar::MORE, "Add to a playlist, copy its link", None);
    if more.clicked() && state.is_none() {
        look_up_on_air(app, said);
    }
    egui::Popup::menu(&more).show(|ui| match on_air_state(app, said) {
        Some(OnAir::Found(o)) => super::playerbar::song_menu(app, ui, &o),
        Some(OnAir::Missing) => {
            ui.label(RichText::new("It isn't on YouTube Music under that name.").size(12.0).color(theme::text_3()));
            if ui.button("🔍  Search for it").clicked() {
                search_for(app, said);
                ui.close();
            }
        }
        _ => {
            ui.horizontal(|ui| {
                widgets::spinner(ui, 12.0);
                ui.label(RichText::new("Finding it on YouTube Music…").size(12.0).color(theme::text_3()));
            });
        }
    });
}

pub fn identify(app: &mut App) {
    if app.player.station().is_none() {
        return;
    }
    if app.player.status != Status::Playing {
        app.toasts.info("Play the station first, then ask what's on");
        return;
    }
    app.mixes.heard = None;
    app.mixes.listening = true;
}

/// Each frame: once enough of the station was heard, asks Shazam.
pub fn tick(app: &mut App) {
    if !app.mixes.listening {
        return;
    }
    if app.player.station().is_none() || app.player.status == Status::Paused || app.player.status == Status::Idle {
        app.mixes.listening = false;
        return;
    }
    if app.player.engine.recent_secs() < 10.0 {
        return;
    }
    app.mixes.listening = false;
    app.mixes.asking = true;
    let (samples, rate) = app.player.engine.recent_audio();
    let said = app.player.on_air();
    app.spawn(
        move || radio::identify(&samples, rate, said.as_deref()).map_err(|e| format!("{e:#}")),
        |app, r| {
            app.mixes.asking = false;
            match r {
                Ok(h) => app.mixes.heard = Some(h),
                Err(e) => app.toasts.error(format!("Couldn't tell what's playing: {e}")),
            }
        },
    );
}

/// What "Identify Song" found: download it, add it to a playlist, copy its link.
pub fn heard_window(app: &mut App, ctx: &egui::Context) {
    let Some(h) = app.mixes.heard.clone() else { return };
    let accent = theme::accent(&app.settings.accent);
    let mut open = true;
    let mut close = false;
    egui::Window::new("On the radio")
        .id(egui::Id::unique("radio-heard"))
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .anchor(Align2::RIGHT_BOTTOM, Vec2::new(-16.0, -90.0))
        .default_width(320.0)
        .show(ctx, |ui| {
            ui.set_max_width(340.0);
            ui.horizontal(|ui| {
                if let Some(o) = &h.song {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(48.0), Sense::hover());
                    widgets::image_or_placeholder(ui, &mut app.images, o.thumbnail.clone().map(ImgKey::Web), r, &h.title, 4);
                }
                ui.vertical(|ui| {
                    ui.label(RichText::new(&h.title).size(15.0).strong());
                    if !h.artist.is_empty() {
                        ui.label(RichText::new(&h.artist).color(theme::text_2()));
                    }
                    ui.label(RichText::new(format!("Recognised by {}", h.by)).size(11.0).color(theme::text_3()));
                });
            });
            ui.add_space(6.0);
            match &h.song {
                Some(o) => {
                    ui.horizontal_wrapped(|ui| {
                        if ui.add(egui::Button::new(RichText::new("⬇  Download").color(Color32::WHITE).strong()).fill(accent.main)).clicked() {
                            download_now(app, o.clone());
                        }
                        ui.menu_button("＋  Add to playlist", |ui| add_menu(app, ui, o));
                        if ui.button("📋  Copy link").clicked() {
                            actions::copy_link(app, ui, format!("https://music.youtube.com/watch?v={}", o.video_id));
                        }
                    });
                }
                None => {
                    ui.label(RichText::new("It isn't on YouTube Music under that name.").size(12.0).color(theme::text_3()));
                    if ui.button("🔍  Search for it").clicked() {
                        app.search.query = format!("{} {}", h.artist, h.title).trim().to_string();
                        app.search.open = true;
                        app.search.focus = true;
                        close = true;
                    }
                }
            }
        });
    if !open || close {
        app.mixes.heard = None;
    }
}

/// Your custom mixes and your own YouTube playlists, to put the song on.
pub(super) fn add_menu(app: &mut App, ui: &mut Ui, o: &OnlineItem) {
    let lib = app.lib.clone();
    let item = Item::Online(o.clone());
    let mut any = false;
    for p in &lib.snap.my_playlists {
        any = true;
        if ui.button(format!("🎚  {}", p.name)).clicked() {
            app.actions.push(Action::MineAdd { id: p.id, items: vec![item.clone()] });
            ui.close();
        }
    }
    let yours: Vec<_> = lib.snap.yt_playlists.iter().filter(|p| p.editable && p.spotify().is_none()).collect();
    if !yours.is_empty() {
        if any {
            ui.separator();
        }
        for p in yours {
            any = true;
            if ui.button(format!("▶  {} (YouTube)", p.name)).clicked() {
                app.actions.push(Action::YtAddSongs { id: p.id, items: vec![item.clone()] });
                ui.close();
            }
        }
    }
    if any {
        ui.separator();
    }
    if ui.button("＋  New custom mix…").clicked() {
        app.actions.push(Action::MineNew(vec![item]));
        ui.close();
    }
}

/// Downloads a song right away, to the download folder and format used last (no questions);
/// the first time, the download dialog asks where.
fn download_now(app: &mut App, o: OnlineItem) {
    if !app.has_ytdlp {
        super::install::open(app, Some("Downloading from YouTube needs yt-dlp."));
        return;
    }
    let Some(folder) = app.settings.download_folder.clone().or_else(|| app.settings.library_folders.first().cloned()) else {
        app.actions.push(Action::Download(o));
        return;
    };
    let (format, embed) = (app.settings.download_format.clone(), app.settings.embed_cover);
    let label = format!("{} — {}", o.artist, o.title);
    app.toasts.info(format!("Downloading “{}”…", o.title));
    app.run(move |core| crate::api::yt_download_many(core, label, vec![o], folder, format, embed), |_, _| {});
}
