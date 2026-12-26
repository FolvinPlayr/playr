//! Modal dialogs: confirm, prompt, tag editor, convert, download, song info, merge band,
//! folder picker, online cover picker and online tag lookup.

use super::actions::{self, plural, Action};
use super::images::ImgKey;
use super::theme;
use super::widgets::{self, fmt_ago, fmt_time};
use super::App;
use crate::api::{self, FolderOption, TagsOut, TrackDetails};
use crate::extras::CoverSuggestion;
use crate::fileops::{TagItem, TagWriteRequest};
use crate::lookup::OnlineTags;
use crate::model::norm;
use crate::player::OnlineItem;
use crate::settings::Settings;
use crate::tags::{FileInfo, TagEdit};
use egui::{Color32, RichText, Ui, Vec2};
use std::collections::HashMap;

pub enum PromptKind {
    RenameTrack(i64),
    RenamePlaylist(i64),
    NewPlaylist(Vec<String>),
    RenameYt(i64),
    /// A playlist made by hand, with these songs.
    NewMine(Vec<crate::player::Item>),
    RenameMine(i64),
    /// The link of a radio slot on the Mixes n' Radio page.
    RadioLink(usize),
}

pub enum CoverTarget {
    Playlist(i64),
    /// Picked image goes into the open tag editor.
    Tags,
    /// Picked image is the cover to add to song `id` in the "Fill tags online" dialog `token`.
    Fill { token: u64, id: i64 },
}

const FIELDS: [(&str, &str); 8] = [
    ("title", "Title"),
    ("artist", "Artist / band"),
    ("album", "Album"),
    ("albumArtist", "Album artist"),
    ("genre", "Genre"),
    ("year", "Year"),
    ("track", "Track #"),
    ("comment", "Comment"),
];

pub struct TagEditor {
    ids: Vec<i64>,
    files: Option<Vec<TagsOut>>,
    /// Field values as first loaded (None = differs between files) and as edited now.
    original: Vec<Option<String>>,
    values: Vec<String>,
    /// "keep" | "remove" | path to a new image
    cover: String,
    file_name: String,
    fill_from_names: bool,
    rename_from_tags: bool,
    saving: bool,
    /// "Fill from online": running, its outcome, and which services gave each field (and
    /// whether that's confirmed by two of them).
    online_busy: bool,
    online_note: Option<(String, bool)>,
    online_sources: Vec<Option<(String, bool)>>,
    /// Details only one service had, waiting for the user to accept or ignore them: (field
    /// index, value, sources), and a cover.
    online_unconfirmed: Vec<(usize, String, String)>,
    online_unconfirmed_cover: Option<String>,
}

/// "Fill tags online" for a batch of songs: each one is looked up in turn, then the user picks
/// which to save.
pub struct FillOnline {
    token: u64,
    rows: Vec<FillRow>,
    overwrite: bool,
    add_covers: bool,
    editing: Option<FillEdit>,
}

/// The found detail being changed right now (its row's `edits` follow every keystroke).
struct FillEdit {
    id: i64,
    /// Index in FIELDS.
    field: usize,
    text: String,
    /// The row's edit before this one, for Esc.
    before: Option<String>,
    /// Just opened: takes the keyboard on its first frame.
    fresh: bool,
}

struct FillRow {
    id: i64,
    name: String,
    state: RowState,
    selected: bool,
    /// Also save the details only one service had.
    use_unconfirmed: bool,
    /// Details the user changed (index in FIELDS → their value). They're saved whether or not
    /// a service confirmed them; an empty one leaves the song's own detail alone.
    edits: HashMap<usize, String>,
    /// A cover the user picked in place of the one found.
    cover: Option<String>,
}

enum RowState {
    Waiting,
    Searching,
    Found(Box<api::TrackLookup>),
    Failed(String),
}

pub enum Dialog {
    Confirm { title: String, message: String, confirm: String, danger: bool, action: Action },
    Prompt { title: String, label: String, value: String, suffix: String, hint: String, confirm: String, kind: PromptKind, focused: bool },
    Convert { ids: Vec<i64>, quality: String, delete_original: bool },
    Tags(Box<TagEditor>),
    Info { id: i64, details: Option<Box<TrackDetails>> },
    Merge { from: String, filter: String },
    /// "Merge bands?" — band `from` was dropped on band `into`.
    MergeConfirm { from: String, into: String },
    Folders { ids: Vec<i64>, copy: bool, options: Option<Vec<FolderOption>>, filter: String },
    Download { item: OnlineItem, name: String, folder: String, format: String, embed: bool, options: Option<Vec<FolderOption>> },
    Covers { artist: String, title: String, query: String, results: Option<Vec<CoverSuggestion>>, target: CoverTarget, busy: bool, focused: bool },
    FillOnline(Box<FillOnline>),
    YtImport(Box<super::ytdialogs::Import>),
    YtDownload(Box<super::ytdialogs::DownloadMany>),
    YtExport(Box<super::ytdialogs::Export>),
    SpotifyImport(Box<super::ytdialogs::SpotifyImport>),
    YtAddSongs(Box<super::ytdialogs::AddSongs>),
    /// "Install yt-dlp and deno?"
    InstallTools(Box<super::install::InstallTools>),
}

impl Dialog {
    pub fn confirm(title: impl Into<String>, message: String, confirm: impl Into<String>, danger: bool, action: Action) -> Dialog {
        Dialog::Confirm { title: title.into(), message, confirm: confirm.into(), danger, action }
    }

    pub fn prompt(title: &str, label: &str, value: String, suffix: String, hint: &str, confirm: &str, kind: PromptKind) -> Dialog {
        Dialog::Prompt { title: title.into(), label: label.into(), value, suffix, hint: hint.into(), confirm: confirm.into(), kind, focused: false }
    }

    pub fn convert(ids: Vec<i64>, s: &Settings) -> Dialog {
        Dialog::Convert { ids, quality: s.mp3_quality.clone(), delete_original: s.delete_original_after_convert }
    }

    pub fn merge(from: String) -> Dialog {
        Dialog::Merge { from, filter: String::new() }
    }

    pub fn cover_picker(artist: String, title: String, target: CoverTarget) -> Dialog {
        let query = if title.is_empty() { artist.clone() } else { format!("{artist} {title}") };
        Dialog::Covers { artist, title, query, results: None, target, busy: false, focused: false }
    }
}

#[derive(Default)]
pub struct Dialogs {
    pub(super) stack: Vec<Dialog>,
}

impl Dialogs {
    pub fn push(&mut self, d: Dialog) {
        self.stack.push(d);
    }

    pub fn is_open(&self) -> bool {
        !self.stack.is_empty()
    }
}

pub fn open_tags(app: &mut App, ids: Vec<i64>) {
    let ed = TagEditor {
        ids: ids.clone(),
        files: None,
        original: vec![None; FIELDS.len()],
        values: vec![String::new(); FIELDS.len()],
        cover: "keep".into(),
        file_name: String::new(),
        fill_from_names: false,
        rename_from_tags: false,
        saving: false,
        online_busy: false,
        online_note: None,
        online_sources: vec![None; FIELDS.len()],
        online_unconfirmed: Vec::new(),
        online_unconfirmed_cover: None,
    };
    app.dialogs.push(Dialog::Tags(Box::new(ed)));
    app.run(move |core| api::read_tags(core, ids), |app, files| {
        if let Some(ed) = tag_editor_mut(app) {
            let get = |f: &TagsOut, k: &str| info_value(&f.info, k);
            for (n, (k, _)) in FIELDS.iter().enumerate() {
                let first = files.first().map(|f| get(f, k)).unwrap_or_default();
                let same = files.iter().all(|f| get(f, k) == first);
                ed.original[n] = if same { Some(first.clone()) } else { None };
                ed.values[n] = if same { first } else { String::new() };
            }
            if files.len() == 1 {
                ed.file_name = crate::library::file_stem(&files[0].file_name).to_string();
            }
            ed.files = Some(files);
        }
    });
}

/// A tag field's current value, by its key in FIELDS.
fn info_value(i: &FileInfo, key: &str) -> String {
    match key {
        "title" => i.title.clone(),
        "artist" => i.artist.clone(),
        "album" => i.album.clone(),
        "albumArtist" => i.album_artist.clone(),
        "genre" => i.genre.clone(),
        "year" => i.year.map(|y| y.to_string()),
        "track" => i.track.map(|t| t.to_string()),
        _ => i.comment.clone(),
    }
    .unwrap_or_default()
}

fn tag_editor_mut(app: &mut App) -> Option<&mut TagEditor> {
    app.dialogs.stack.iter_mut().find_map(|d| match d {
        Dialog::Tags(ed) => Some(&mut **ed),
        _ => None,
    })
}

pub fn open_fill_online(app: &mut App, ids: Vec<i64>) {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let token = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let rows = ids
        .iter()
        .map(|&id| FillRow {
            id,
            name: app.lib.track(id).map(|t| crate::library::file_stem(&t.file_name).to_string()).unwrap_or_else(|| "Missing song".into()),
            state: RowState::Waiting,
            selected: true,
            use_unconfirmed: false,
            edits: HashMap::new(),
            cover: None,
        })
        .collect();
    app.dialogs.push(Dialog::FillOnline(Box::new(FillOnline { token, rows, overwrite: false, add_covers: true, editing: None })));
    fill_next(app, token);
}

fn fill_dialog(app: &mut App, token: u64) -> Option<&mut FillOnline> {
    app.dialogs.stack.iter_mut().find_map(|d| match d {
        Dialog::FillOnline(f) if f.token == token => Some(&mut **f),
        _ => None,
    })
}

/// Looks up the next waiting song. One at a time: the services limit how often they may be
/// asked. Closing the dialog ends the chain.
fn fill_next(app: &mut App, token: u64) {
    let Some(f) = fill_dialog(app, token) else { return };
    let Some(row) = f.rows.iter_mut().find(|r| matches!(r.state, RowState::Waiting)) else { return };
    row.state = RowState::Searching;
    let id = row.id;
    app.spawn_core(move |core| api::lookup_track(core, id), move |app, r| {
        let Some(f) = fill_dialog(app, token) else { return };
        if let Some(row) = f.rows.iter_mut().find(|r| r.id == id) {
            row.state = match r {
                Ok(l) => RowState::Found(Box::new(l)),
                Err(e) => RowState::Failed(e),
            };
        }
        fill_next(app, token);
    });
}

/// One field saving would change.
struct Change<'a> {
    field: usize,
    old: String,
    new: &'a str,
    sources: String,
    confirmed: bool,
    /// `new` is the user's own value.
    edited: bool,
}

impl Change<'_> {
    /// Whether there's something to save: the user may have emptied the field, or put back what
    /// the song has.
    fn saves(&self) -> bool {
        !self.new.is_empty() && self.new != self.old.trim()
    }
}

/// What was found that differs from a song's tags, with the user's `edits` in place of what they
/// changed. Unconfirmed details the user didn't change are only included with `unconfirmed`.
fn planned_changes<'a>(l: &'a api::TrackLookup, edits: &'a HashMap<usize, String>, overwrite: bool, unconfirmed: bool) -> Vec<Change<'a>> {
    let mut out = Vec::new();
    for (i, (k, _)) in FIELDS.iter().enumerate() {
        let edit = edits.get(&i);
        let Some(found) = l.found.field(k).filter(|f| unconfirmed || edit.is_some() || f.confirmed()) else { continue };
        let old = info_value(&l.info, k);
        let old_t = old.trim();
        if old_t == found.value || (!old_t.is_empty() && !overwrite) {
            continue;
        }
        let sources = match edit {
            Some(_) => format!("Changed by you — found: {}", found.value),
            None => found.sources_text(),
        };
        let new = edit.unwrap_or(&found.value).as_str();
        out.push(Change { field: i, old, new, sources, confirmed: found.confirmed(), edited: edit.is_some() });
    }
    out
}

/// The user's text for a field as it's saved: years and track numbers the file can't hold
/// become empty (which leaves the field alone).
fn clean_edit(field: usize, text: &str) -> String {
    let text = text.trim();
    let ok = match FIELDS[field].0 {
        "year" => text.parse::<u32>().is_ok_and(|y| (1000..=9999).contains(&y)),
        "track" => text.parse::<u32>().is_ok_and(|n| n > 0),
        _ => true,
    };
    if ok { text.to_string() } else { String::new() }
}

/// The cover saving would add (or swap in, with `overwrite`).
struct NewCover<'a> {
    url: &'a str,
    confirmed: bool,
    /// Picked by the user in place of the one found.
    picked: bool,
}

fn planned_cover<'a>(l: &'a api::TrackLookup, picked: Option<&'a str>, add_covers: bool, overwrite: bool, unconfirmed: bool) -> Option<NewCover<'a>> {
    if !add_covers || (l.info.has_cover && !overwrite) {
        return None;
    }
    let found = l.found.cover.as_ref().filter(|c| unconfirmed || picked.is_some() || c.confirmed())?;
    Some(NewCover { url: picked.unwrap_or(&found.value), confirmed: found.confirmed(), picked: picked.is_some() })
}

/// What the user did to a found detail this frame.
enum FillAct {
    /// Changed it (index in FIELDS).
    Set(usize, String),
    /// Back to what was found.
    Reset(usize),
    PickCover,
    ResetCover,
}

/// A found detail: its value, highlighted under the pointer, and a text field once clicked.
fn change_cell(ui: &mut Ui, row: i64, c: &Change, editing: &mut Option<FillEdit>, color: Color32, act: &mut Option<FillAct>) {
    let old = c.old.trim();
    let arrow = |ui: &mut Ui| {
        if !old.is_empty() {
            ui.label(RichText::new(format!("{old}  →")).size(12.0).color(color));
        }
    };
    if let Some(e) = editing.as_mut().filter(|e| e.id == row && e.field == c.field) {
        arrow(ui);
        let width = ui.available_width().clamp(120.0, 380.0);
        let field = egui::TextEdit::singleline(&mut e.text).id_salt(("fill-edit", row, c.field)).font(egui::FontId::proportional(12.0)).margin(egui::Margin::symmetric(4, 1));
        let resp = ui.add(field.desired_width(width).vertical_align(egui::Align::Center));
        if std::mem::take(&mut e.fresh) {
            widgets::focus_select_all(ui, &resp, &e.text);
            return;
        }
        if resp.changed() {
            let digits = match FIELDS[c.field].0 {
                "year" => 4,
                "track" => 3,
                _ => 0,
            };
            if digits > 0 {
                e.text = e.text.chars().filter(char::is_ascii_digit).take(digits).collect();
            }
            *act = Some(FillAct::Set(c.field, clean_edit(c.field, &e.text)));
        }
        if widgets::escaped(ui, &resp) {
            // Only the change is given up, the dialog stays open.
            ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
            *act = Some(match e.before.take() {
                Some(v) => FillAct::Set(c.field, v),
                None => FillAct::Reset(c.field),
            });
        }
        if !resp.has_focus() {
            *editing = None;
        }
        return;
    }
    let (text, color) = if c.new.is_empty() {
        ("left as it is".to_string(), theme::text_3())
    } else if old.is_empty() {
        (c.new.to_string(), if c.edited { theme::text() } else { color })
    } else {
        (format!("{old}  →  {}", c.new), if c.edited { theme::text() } else { color })
    };
    let back = ui.painter().add(egui::Shape::Noop);
    let resp = ui.add(egui::Label::new(RichText::new(text).size(12.0).color(color)).selectable(false).sense(egui::Sense::click()));
    if resp.hovered() {
        ui.painter().set(back, egui::Shape::rect_filled(resp.rect.expand2(Vec2::new(4.0, 1.0)), 3, theme::hover()));
    }
    let resp = resp.on_hover_cursor(egui::CursorIcon::Text).on_hover_text(format!("{}\nClick to change it", c.sources));
    if resp.clicked() {
        *editing = Some(FillEdit {
            id: row,
            field: c.field,
            text: c.new.to_string(),
            before: c.edited.then(|| c.new.to_string()),
            fresh: true,
        });
    }
    if c.edited && reset_button(ui) {
        *act = Some(FillAct::Reset(c.field));
    }
}

/// "↺" after something the user changed.
fn reset_button(ui: &mut Ui) -> bool {
    ui.add(egui::Button::new(RichText::new("↺").size(11.0).color(theme::text_3())).small().frame(false)).on_hover_text("Back to what was found").clicked()
}

/// "Apple Music" / "Apple Music and Deezer".
fn names_text(sources: &[crate::lookup::Source]) -> String {
    let names: Vec<&str> = sources.iter().map(|s| s.name()).collect();
    match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => names.join(""),
    }
}

fn fill_online(app: &mut App, ui: &mut Ui, f: &mut FillOnline, accent: Color32) -> bool {
    ui.set_width(620.0);
    let n = f.rows.len();
    ui.label(RichText::new(if n == 1 { "Fill tags online".to_string() } else { format!("Fill tags of {n} songs online") }).size(17.0).strong());
    ui.add_space(4.0);
    ui.checkbox(&mut f.overwrite, "Also replace details the songs already have");
    let cover_label = if f.overwrite { "Add cover art, replacing the songs' own" } else { "Add cover art to songs that have none" };
    ui.checkbox(&mut f.add_covers, cover_label);
    ui.add_space(4.0);
    let done = f.rows.iter().filter(|r| matches!(r.state, RowState::Found(_) | RowState::Failed(_))).count();
    if done < n {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(RichText::new(format!("Looking up {} of {n}…", done + 1)).color(theme::text_2()));
        });
    }
    let (overwrite, add_covers, token) = (f.overwrite, f.add_covers, f.token);
    let editing = &mut f.editing;
    let mut editing_shown = false;
    egui::ScrollArea::vertical().max_height(400.0).auto_shrink([false, true]).show(ui, |ui| {
        for row in &mut f.rows {
            let (changes, cover) = match &row.state {
                RowState::Found(l) => (planned_changes(l, &row.edits, overwrite, true), planned_cover(l, row.cover.as_deref(), add_covers, overwrite, true)),
                _ => (Vec::new(), None),
            };
            let confirmed_changes = changes.iter().any(|c| c.confirmed) || cover.as_ref().is_some_and(|c| c.confirmed);
            let unconfirmed_changes = changes.iter().any(|c| !c.confirmed) || cover.as_ref().is_some_and(|c| !c.confirmed);
            let has_changes = changes.iter().any(|c| c.saves() && (c.confirmed || c.edited || row.use_unconfirmed))
                || cover.as_ref().is_some_and(|c| c.confirmed || c.picked || row.use_unconfirmed);
            let mut act = None;
            ui.horizontal(|ui| {
                ui.add_enabled(has_changes, egui::Checkbox::without_text(&mut row.selected));
                ui.label(RichText::new(&row.name).strong());
                let (status, color) = match &row.state {
                    RowState::Waiting => (String::new(), theme::text_3()),
                    RowState::Searching => ("Looking up…".into(), theme::text_3()),
                    RowState::Failed(e) => (e.clone(), theme::bad()),
                    RowState::Found(l) if confirmed_changes => (format!("Found on {} of {}", l.found.matched.len(), l.found.asked.len()), theme::good()),
                    RowState::Found(l) if unconfirmed_changes => {
                        (format!("⚠ Only {} has the details below", names_text(&l.found.unconfirmed_sources())), theme::warn())
                    }
                    RowState::Found(l) if l.found.matched.len() < 2 || (l.found.title.is_none() && l.found.album.is_none()) => {
                        (l.found.why_empty().to_string(), theme::warn())
                    }
                    RowState::Found(_) => ("Nothing to change".into(), theme::text_3()),
                };
                if !status.is_empty() {
                    ui.label(RichText::new(status).size(11.5).color(color));
                }
            });
            let RowState::Found(l) = &row.state else {
                ui.add_space(4.0);
                continue;
            };
            ui.indent(("heard", row.id), |ui| {
                ui.label(RichText::new(heard_text(&l.found)).size(11.5).color(theme::text_3()));
            });
            let old_cover = l.info.has_cover.then_some(ImgKey::Thumb(row.id));
            let mut grid = |ui: &mut Ui, id: (&str, i64), confirmed: bool, dim: bool| {
                egui::Grid::new(id).num_columns(2).spacing([10.0, 2.0]).show(ui, |ui| {
                    let color = if confirmed { theme::text() } else if dim { theme::text_3() } else { theme::warn() };
                    for c in changes.iter().filter(|c| c.confirmed == confirmed) {
                        ui.label(RichText::new(FIELDS[c.field].1).size(12.0).color(theme::text_3()));
                        ui.horizontal(|ui| change_cell(ui, row.id, c, editing, color, &mut act));
                        ui.end_row();
                    }
                    if let Some(new) = cover.as_ref().filter(|c| c.confirmed == confirmed) {
                        ui.label(RichText::new("Cover").size(12.0).color(theme::text_3()));
                        ui.horizontal(|ui| {
                            if let Some(old) = &old_cover {
                                let (r, _) = ui.allocate_exact_size(Vec2::splat(40.0), egui::Sense::hover());
                                widgets::image_or_placeholder(ui, &mut app.images, Some(old.clone()), r, "cover", 3);
                                ui.label(RichText::new("→").size(12.0).color(color));
                            }
                            let (r, resp) = ui.allocate_exact_size(Vec2::splat(40.0), egui::Sense::click());
                            widgets::image_or_placeholder(ui, &mut app.images, Some(ImgKey::Web(new.url.to_string())), r, "cover", 3);
                            if resp.hovered() {
                                ui.painter().rect_stroke(r, 3, (2.0, accent), egui::StrokeKind::Inside);
                            }
                            let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Click to pick another cover");
                            if resp.clicked() {
                                act = Some(FillAct::PickCover);
                            }
                            if new.picked && reset_button(ui) {
                                act = Some(FillAct::ResetCover);
                            }
                        });
                        ui.end_row();
                    }
                });
            };
            if confirmed_changes {
                ui.indent(row.id, |ui| grid(ui, ("fill-row", row.id), true, false));
            }
            if unconfirmed_changes {
                ui.indent(("unconfirmed", row.id), |ui| {
                    let who = names_text(&l.found.unconfirmed_sources());
                    ui.checkbox(
                        &mut row.use_unconfirmed,
                        RichText::new(format!("⚠ Also fill what only {who} has")).size(12.0).color(theme::warn()),
                    );
                    grid(ui, ("fill-row-unconfirmed", row.id), false, !row.use_unconfirmed);
                });
            }
            // Looked at after drawing: a click just now may have opened it.
            editing_shown |= editing.as_ref().is_some_and(|e| e.id == row.id && changes.iter().any(|c| c.field == e.field));
            ui.add_space(4.0);
            match act {
                Some(FillAct::Set(field, v)) => {
                    // The found value typed back in is no change.
                    if l.found.field(FIELDS[field].0).is_some_and(|found| found.value == v) {
                        row.edits.remove(&field);
                    } else {
                        row.edits.insert(field, v);
                    }
                }
                Some(FillAct::Reset(field)) => {
                    row.edits.remove(&field);
                }
                Some(FillAct::PickCover) => {
                    let term = |i: usize| row.edits.get(&i).cloned().or(l.found.field(FIELDS[i].0).map(|f| f.value.clone())).unwrap_or_default();
                    app.dialogs.stack.push(Dialog::cover_picker(term(1), term(0), CoverTarget::Fill { token, id: row.id }));
                }
                Some(FillAct::ResetCover) => row.cover = None,
                None => {}
            }
        }
    });
    if !editing_shown {
        // Its field isn't listed any more ("Also replace…" was unticked).
        f.editing = None;
    }
    let items: Vec<TagItem> = f
        .rows
        .iter()
        .filter(|r| r.selected)
        .filter_map(|r| {
            let RowState::Found(l) = &r.state else { return None };
            let mut edit = TagEdit::default();
            for c in planned_changes(l, &r.edits, overwrite, r.use_unconfirmed).into_iter().filter(Change::saves) {
                let new = c.new;
                let slot = match FIELDS[c.field].0 {
                    "title" => &mut edit.title,
                    "artist" => &mut edit.artist,
                    "album" => &mut edit.album,
                    "albumArtist" => &mut edit.album_artist,
                    "genre" => &mut edit.genre,
                    "year" => &mut edit.year,
                    _ => &mut edit.track,
                };
                *slot = Some(new.to_string());
            }
            let cover_url = planned_cover(l, r.cover.as_deref(), add_covers, overwrite, r.use_unconfirmed).map(|c| c.url.to_string());
            (!edit.is_empty() || cover_url.is_some()).then_some(TagItem { id: r.id, edit, cover_url })
        })
        .collect();
    let label = if items.is_empty() { "Save".to_string() } else { format!("Save {}", plural(items.len(), "song")) };
    let (ok, cancel) = buttons(ui, &label, false, !items.is_empty(), accent);
    if ok {
        let ids: Vec<i64> = items.iter().map(|i| i.id).collect();
        app.run(move |core| api::write_tags_each(core, items), move |app, r| {
            for id in &ids {
                app.images.invalidate_track(*id);
            }
            if r.errors.is_empty() {
                app.toasts.success(format!("Tags saved for {}", plural(r.done, "song")));
            } else {
                app.toasts.error(format!("{} failed — {}", r.errors.len(), r.errors[0]));
            }
        });
    }
    ok || cancel
}

pub fn open_info(app: &mut App, id: i64) {
    app.dialogs.push(Dialog::Info { id, details: None });
    app.run(move |core| api::track_details(core, id), move |app, d| {
        for dlg in &mut app.dialogs.stack {
            if let Dialog::Info { id: did, details } = dlg {
                if *did == id {
                    *details = Some(Box::new(d));
                    return;
                }
            }
        }
    });
}

pub fn open_folder_picker(app: &mut App, ids: Vec<i64>, copy: bool) {
    app.dialogs.push(Dialog::Folders { ids, copy, options: None, filter: String::new() });
    load_folder_options(app);
}

fn load_folder_options(app: &mut App) {
    app.run(api::folder_options, |app, opts| {
        for d in &mut app.dialogs.stack {
            match d {
                Dialog::Folders { options, .. } | Dialog::Download { options, .. } => *options = Some(opts.clone()),
                _ => {}
            }
        }
    });
}

pub fn open_download(app: &mut App, item: OnlineItem) {
    if !app.has_ytdlp {
        super::install::open(app, Some("Downloading from YouTube needs yt-dlp."));
        return;
    }
    let folder = app.settings.download_folder.clone().or_else(|| app.settings.library_folders.first().cloned()).unwrap_or_default();
    let (artist, title) = (item.artist.clone(), item.title.clone());
    app.dialogs.push(Dialog::Download {
        item,
        name: String::new(),
        folder,
        format: app.settings.download_format.clone(),
        embed: app.settings.embed_cover,
        options: None,
    });
    load_folder_options(app);
    app.run(move |core| api::default_download_name(core, artist, title), |app, n| {
        for d in &mut app.dialogs.stack {
            if let Dialog::Download { name, .. } = d {
                if name.is_empty() {
                    *name = n.clone();
                }
            }
        }
    });
}

pub(super) fn buttons(ui: &mut Ui, confirm: &str, danger: bool, enabled: bool, accent: Color32) -> (bool, bool) {
    buttons_named(ui, confirm, "Cancel", danger, enabled, accent)
}

/// `buttons` with another word than "Cancel" ("Not now").
pub(super) fn buttons_named(ui: &mut Ui, confirm: &str, cancel_label: &str, danger: bool, enabled: bool, accent: Color32) -> (bool, bool) {
    let mut ok = false;
    let mut cancel = false;
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let fill = if danger { theme::bad().gamma_multiply(0.85) } else { accent };
            if ui.add_enabled(enabled, egui::Button::new(RichText::new(confirm).color(Color32::WHITE).strong()).fill(fill)).clicked() {
                ok = true;
            }
            if ui.button(cancel_label).clicked() {
                cancel = true;
            }
        });
    });
    (ok, cancel)
}

pub(super) fn field(ui: &mut Ui, label: &str, value: &mut String, hint: &str, width: f32) -> egui::Response {
    ui.label(RichText::new(label).size(12.0).color(theme::text_2()));
    ui.add(egui::TextEdit::singleline(value).hint_text(hint).desired_width(width))
}

/// Draws the top dialog; returns true if it should close.
pub fn show(app: &mut App, ctx: &egui::Context) {
    let Some(mut dlg) = app.dialogs.stack.pop() else { return };
    let depth = app.dialogs.stack.len();
    let accent = theme::accent(&app.settings.accent).main;
    let mut close = false;
    let modal = egui::Modal::new(egui::Id::unique(("dialog", app.dialogs.stack.len()))).show(ctx, |ui| {
        match &mut dlg {
            Dialog::Confirm { title, message, confirm, danger, action } => {
                ui.set_max_width(420.0);
                ui.label(RichText::new(title.as_str()).size(17.0).strong());
                ui.add_space(4.0);
                ui.label(message.as_str());
                let (ok, cancel) = buttons(ui, confirm, *danger, true, accent);
                if ok || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    app.actions.push(action.clone());
                    close = true;
                }
                close |= cancel;
            }
            Dialog::Prompt { title, label, value, suffix, hint, confirm, kind, focused } => {
                ui.set_width(440.0);
                ui.label(RichText::new(title.as_str()).size(17.0).strong());
                ui.add_space(6.0);
                ui.label(RichText::new(label.as_str()).size(12.0).color(theme::text_2()));
                let resp = ui
                    .horizontal(|ui| {
                        let r = ui.add(egui::TextEdit::singleline(value).desired_width(if suffix.is_empty() { 420.0 } else { 370.0 }));
                        if !suffix.is_empty() {
                            ui.label(RichText::new(suffix.as_str()).color(theme::text_3()));
                        }
                        r
                    })
                    .inner;
                if !*focused {
                    *focused = true;
                    resp.request_focus();
                }
                if !hint.is_empty() {
                    ui.label(RichText::new(hint.as_str()).size(11.5).color(theme::text_3()));
                }
                let v = value.trim().to_string();
                let (ok, cancel) = buttons(ui, confirm, false, !v.is_empty(), accent);
                let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if (ok || enter) && !v.is_empty() {
                    match kind {
                        PromptKind::RenameTrack(id) => {
                            let id = *id;
                            app.run(move |core| api::rename_track(core, id, v), |app, _| app.toasts.success("Renamed"));
                        }
                        PromptKind::RenamePlaylist(id) => {
                            let id = *id;
                            app.run(move |core| api::rename_playlist(core, id, v), |_, _| {});
                        }
                        PromptKind::NewPlaylist(paths) => actions::create_playlist(app, paths.clone(), Some(v)),
                        PromptKind::RenameYt(id) => {
                            let id = *id;
                            app.run(move |core| api::yt_rename(core, id, v), |_, _| {});
                        }
                        PromptKind::NewMine(items) => {
                            let items = items.clone();
                            let n = items.len();
                            app.run(move |core| api::mine_create(core, v, items), move |app, id| {
                                if n > 0 {
                                    app.toasts.success(format!("Made a mix with {}", plural(n, "song")));
                                }
                                app.go(super::Route::MyPlaylist(id));
                            });
                        }
                        PromptKind::RenameMine(id) => {
                            let id = *id;
                            app.run(move |core| api::mine_rename(core, id, v), |_, _| {});
                        }
                        PromptKind::RadioLink(slot) => super::mixes::set_slot(app, *slot, v),
                    }
                    close = true;
                }
                close |= cancel;
            }
            Dialog::Convert { ids, quality, delete_original } => {
                ui.set_width(440.0);
                ui.label(RichText::new("Convert to MP3").size(17.0).strong());
                ui.label(RichText::new(plural(ids.len(), "song")).color(theme::text_3()));
                ui.add_space(6.0);
                ui.label(RichText::new("MP3 quality").size(12.0).color(theme::text_2()));
                egui::ComboBox::from_id_salt("conv-q").selected_text(quality_label(quality)).width(300.0).show_ui(ui, |ui| {
                    for q in ["v0", "320", "256", "192", "128"] {
                        ui.selectable_value(quality, q.to_string(), quality_label(q));
                    }
                });
                ui.checkbox(delete_original, format!("Move the originals to the {} afterwards", actions::trash_name()));
                let (ok, cancel) = buttons(ui, "Convert", false, true, accent);
                if ok {
                    let (ids, q, del) = (ids.clone(), quality.clone(), *delete_original);
                    app.run(move |core| api::convert_tracks(core, ids, Some(q), del), |app, _| {
                        app.toasts.info("Converting in the background…");
                    });
                    close = true;
                }
                close |= cancel;
            }
            Dialog::Tags(ed) => close = tag_editor(app, ui, ed, accent),
            Dialog::Info { id, details } => close = info(app, ui, *id, details.as_deref(), accent),
            Dialog::Merge { from, filter } => {
                ui.set_width(420.0);
                let name = app.lib.band(from).map(|b| b.name.clone()).unwrap_or_default();
                ui.label(RichText::new(format!("Merge “{name}” into…")).size(17.0).strong());
                ui.label(RichText::new("Files aren't renamed, and you can undo it in Settings.").size(12.0).color(theme::text_3()));
                ui.add_space(6.0);
                let r = ui.add(egui::TextEdit::singleline(filter).hint_text("Search bands…").desired_width(400.0));
                if ui.memory(|m| m.focused().is_none()) {
                    r.request_focus();
                }
                let q = norm(filter.trim());
                egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                    let lib = app.lib.clone();
                    for b in lib.bands.iter().filter(|b| !b.unknown && b.key != *from && (q.is_empty() || norm(&b.name).contains(&q))).take(200) {
                        if ui.selectable_label(false, format!("{}  ·  {}", b.name, plural(b.tracks.len(), "song"))).clicked() {
                            app.actions.push(Action::MergeInto { from: from.clone(), into: b.key.clone() });
                            close = true;
                        }
                    }
                });
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            }
            Dialog::MergeConfirm { from, into } => close = merge_confirm(app, ui, from, into, accent),
            Dialog::Folders { ids, copy, options, filter } => {
                ui.set_width(460.0);
                let verb = if *copy { "Copy" } else { "Move" };
                ui.label(RichText::new(format!("{verb} {} to…", plural(ids.len(), "song"))).size(17.0).strong());
                ui.add(egui::TextEdit::singleline(filter).hint_text("Filter folders…").desired_width(440.0));
                let q = norm(filter.trim());
                match options {
                    None => {
                        ui.spinner();
                    }
                    Some(opts) => {
                        egui::ScrollArea::vertical().max_height(340.0).show(ui, |ui| {
                            let mut any = false;
                            for o in opts.iter().filter(|o| q.is_empty() || norm(&o.label).contains(&q) || norm(&o.path).contains(&q)) {
                                any = true;
                                let tag = if o.kind == "playlist" { "  PLAYLIST" } else { "" };
                                let text = format!("📁 {}  ·  {}{tag}", o.label, plural(o.songs, "song"));
                                if ui.selectable_label(false, text).on_hover_text(&o.path).clicked() {
                                    app.actions.push(Action::Move { ids: ids.clone(), dest: Some(o.path.clone()), copy: *copy });
                                    close = true;
                                }
                            }
                            if !any {
                                ui.label(RichText::new("No matching folders").color(theme::text_3()));
                            }
                        });
                    }
                }
                ui.horizontal(|ui| {
                    if ui.button("Browse…").clicked() {
                        let (ids, copy) = (ids.clone(), *copy);
                        app.spawn(|| api::pick_folder(Some("Choose a folder".into()), None), move |app, p| {
                            if let Some(p) = p {
                                app.actions.push(Action::Move { ids, dest: Some(p), copy });
                            }
                        });
                        close = true;
                    }
                    if ui.button("Cancel").clicked() {
                        close = true;
                    }
                });
            }
            Dialog::Download { item, name, folder, format, embed, options } => {
                ui.set_width(480.0);
                ui.label(RichText::new("Download song").size(17.0).strong());
                ui.horizontal(|ui| {
                    let (r, _) = ui.allocate_exact_size(Vec2::splat(48.0), egui::Sense::hover());
                    widgets::image_or_placeholder(ui, &mut app.images, item.thumbnail.clone().map(ImgKey::Web), r, &item.title, 4);
                    ui.vertical(|ui| {
                        ui.label(RichText::new(&item.title).strong());
                        ui.label(RichText::new(&item.artist).color(theme::text_3()));
                    });
                });
                ui.add_space(6.0);
                field(ui, "File name", name, "", 460.0);
                let existing = app.lib.tracks().iter().find(|t| norm(&t.title) == norm(&item.title) && norm(&t.band) == norm(&item.artist)).map(|t| t.file_name.clone());
                if let Some(f) = existing {
                    ui.colored_label(theme::warn(), format!("You may already have this: {f}"));
                }
                ui.add_space(4.0);
                ui.label(RichText::new("Save to folder").size(12.0).color(theme::text_2()));
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("dl-folder").selected_text(crate::library::folder_name(folder)).width(360.0).show_ui(ui, |ui| match options {
                        None => {
                            ui.spinner();
                        }
                        Some(opts) => {
                            for o in opts {
                                ui.selectable_value(folder, o.path.clone(), &o.label).on_hover_text(&o.path);
                            }
                        }
                    });
                    if ui.button("Browse…").clicked() {
                        if let Some(p) = api::pick_folder(Some("Save to folder".into()), Some(folder.clone())) {
                            *folder = p;
                        }
                    }
                });
                ui.horizontal(|ui| {
                    ui.selectable_value(format, "mp3".to_string(), "MP3");
                    ui.selectable_value(format, "original".to_string(), "Original quality (no re-encode)");
                });
                ui.checkbox(embed, "Embed cover art");
                if folder.is_empty() {
                    ui.colored_label(theme::warn(), "Add a music folder first (Settings → Music folders).");
                }
                let (ok, cancel) = buttons(ui, "Download", false, !folder.is_empty() && !name.trim().is_empty(), accent);
                if ok {
                    let req = crate::youtube::DownloadRequest {
                        video_id: item.video_id.clone(),
                        file_name: name.trim().to_string(),
                        folder: folder.clone(),
                        format: format.clone(),
                        title: item.title.clone(),
                        artist: item.artist.clone(),
                        album: item.album.clone(),
                        cover_url: item.thumbnail_large.clone().or(item.thumbnail.clone()),
                        embed_cover: *embed,
                    };
                    app.run(move |core| api::yt_download(core, req), |app, _| {
                        app.toasts.info("Downloading in the background…");
                    });
                    close = true;
                }
                close |= cancel;
            }
            Dialog::FillOnline(f) => close = fill_online(app, ui, f, accent),
            Dialog::YtImport(d) => close = super::ytdialogs::import(app, ui, d, accent),
            Dialog::YtDownload(d) => close = super::ytdialogs::download(app, ui, d, accent),
            Dialog::YtExport(d) => close = super::ytdialogs::export(app, ui, d, accent),
            Dialog::SpotifyImport(d) => close = super::ytdialogs::spotify(app, ui, d, accent),
            Dialog::YtAddSongs(d) => close = super::ytdialogs::add_songs_dialog(app, ui, d, accent),
            Dialog::InstallTools(d) => close = super::install::show(app, ui, d, accent),
            Dialog::Covers { artist, title, query, results, target, busy, focused } => {
                ui.set_width(560.0);
                ui.label(RichText::new("Find a picture").size(17.0).strong());
                let r = ui.add(egui::TextEdit::singleline(query).hint_text("Band, album or artwork").desired_width(540.0));
                if !*focused {
                    *focused = true;
                    r.request_focus();
                }
                let search = (r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter))) || results.is_none() && !*busy;
                if search {
                    *busy = true;
                    *results = Some(Vec::new());
                    let (a, t) = if query.trim() == format!("{artist} {title}").trim() { (artist.clone(), title.clone()) } else { (query.clone(), String::new()) };
                    app.run(move |_| api::cover_suggestions(a, t), |app, list| {
                        if let Some(Dialog::Covers { results, busy, .. }) = app.dialogs.stack.last_mut() {
                            *results = Some(list);
                            *busy = false;
                        }
                    });
                }
                if *busy {
                    ui.spinner();
                }
                let list = results.clone().unwrap_or_default();
                if !*busy && list.is_empty() {
                    ui.label(RichText::new("No pictures found.").color(theme::text_3()));
                }
                egui::ScrollArea::vertical().max_height(380.0).show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for c in &list {
                            let (rect, resp) = ui.allocate_exact_size(Vec2::splat(120.0), egui::Sense::click());
                            widgets::image_or_placeholder(ui, &mut app.images, Some(ImgKey::Web(c.thumb.clone())), rect, &c.label, 4);
                            if resp.hovered() {
                                ui.painter().rect_stroke(rect, 4, (2.0, accent), egui::StrokeKind::Inside);
                            }
                            if resp.on_hover_text(format!("{} · {}", c.label, c.source)).clicked() {
                                let url = c.url.clone();
                                match target {
                                    CoverTarget::Playlist(id) => {
                                        let id = *id;
                                        app.run(move |core| api::fetch_cover(core, url).and_then(|p| api::set_playlist_image(core, id, Some(p))), |_, _| {});
                                    }
                                    CoverTarget::Tags => {
                                        app.run(move |core| api::fetch_cover(core, url), |app, path| {
                                            for d in &mut app.dialogs.stack {
                                                if let Dialog::Tags(ed) = d {
                                                    ed.cover = path.clone();
                                                }
                                            }
                                        });
                                    }
                                    CoverTarget::Fill { token, id } => {
                                        if let Some(row) = fill_dialog(app, *token).and_then(|f| f.rows.iter_mut().find(|r| r.id == *id)) {
                                            row.cover = Some(url);
                                        }
                                    }
                                }
                                close = true;
                            }
                        }
                    });
                });
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            }
        }
    });
    // A click beside the dialog mustn't throw away details the user typed in.
    let edited = matches!(dlg, Dialog::FillOnline(ref f) if f.rows.iter().any(|r| !r.edits.is_empty() || r.cover.is_some()));
    let missed = edited && modal.backdrop_response.clicked();
    if !missed && modal.should_close() && !matches!(dlg, Dialog::Tags(ref e) if e.saving) {
        close = true;
    }
    if !close {
        // Dialogs opened from this one (e.g. the cover picker) stay on top of it.
        let at = depth.min(app.dialogs.stack.len());
        app.dialogs.stack.insert(at, dlg);
    }
}

/// Asks before merging one band into another: shows which goes into which (as on the Bands
/// page: cover, name, songs) and what changes. "Other way round" swaps them.
fn merge_confirm(app: &mut App, ui: &mut Ui, from: &mut String, into: &mut String, accent: Color32) -> bool {
    let lib = app.lib.clone();
    // Gone in the meantime (a rescan, or merged some other way).
    let (Some(f), Some(t)) = (lib.band(from), lib.band(into)) else { return true };
    ui.set_width(460.0);
    ui.label(RichText::new("Merge bands?").size(17.0).strong());
    ui.add_space(10.0);

    let art = 84.0;
    let arrow = 60.0;
    let (row, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), art + 40.0), egui::Sense::hover());
    let col = (row.width() - arrow) / 2.0;
    for (i, b) in [f, t].into_iter().enumerate() {
        let cell = egui::Rect::from_min_size(row.min + Vec2::new(i as f32 * (col + arrow), 0.0), Vec2::new(col, row.height()));
        let cover = egui::Rect::from_center_size(egui::pos2(cell.center().x, row.top() + art / 2.0), Vec2::splat(art));
        widgets::mosaic(ui, &mut app.images, &b.covers, cover, &b.key, theme::radius());
        let centred = |y: f32, text: &str, size: f32, color: Color32| {
            let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), egui::FontId::proportional(size), color);
            job.wrap = egui::text::TextWrapping::truncate_at_width(col);
            let galley = ui.painter().layout_job(job);
            ui.painter().galley(egui::pos2(cell.center().x - galley.size().x / 2.0, y), galley, color);
        };
        centred(cover.bottom() + 6.0, &b.name, 13.5, theme::text());
        centred(cover.bottom() + 24.0, &plural(b.tracks.len(), "song"), 11.5, theme::text_3());
    }
    let mid = egui::pos2(row.left() + col + arrow / 2.0, row.top() + art / 2.0);
    ui.painter().text(mid, egui::Align2::CENTER_CENTER, "→", egui::FontId::proportional(26.0), accent);
    ui.add_space(8.0);

    let following = lib.snap.aliases.iter().filter(|a| crate::naming::band_key(&a.target_name) == f.key).count();
    if following > 0 {
        let names = if following == 1 { "The name already merged into it goes".to_string() } else { format!("The {following} names already merged into it go") };
        ui.label(format!("{names} along to {}.", t.name));
    }
    ui.add_space(2.0);
    ui.label(
        RichText::new("Files aren't renamed, and you can undo it in Settings.")
            .size(12.0)
            .color(theme::text_3()),
    );

    let short = |s: &str| if s.chars().count() > 24 { format!("{}…", s.chars().take(23).collect::<String>()) } else { s.to_string() };
    let (mut ok, mut cancel, mut swap) = (false, false, false);
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        swap = ui.button("⇄  Other way round").clicked();
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let label = RichText::new(format!("Merge into {}", short(&t.name))).color(Color32::WHITE).strong();
            ok = ui.add(egui::Button::new(label).fill(accent)).clicked();
            cancel = ui.button("Cancel").clicked();
        });
    });
    if swap {
        std::mem::swap(from, into);
    } else if ok || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
        app.actions.push(Action::MergeInto { from: from.clone(), into: into.clone() });
        return true;
    }
    cancel
}

fn quality_label(q: &str) -> &'static str {
    match q {
        "320" => "320 kbps",
        "256" => "256 kbps",
        "192" => "192 kbps",
        "128" => "128 kbps",
        _ => "Best (VBR ~245 kbps) — recommended",
    }
}

fn tag_editor(app: &mut App, ui: &mut Ui, ed: &mut TagEditor, accent: Color32) -> bool {
    let mut close = false;
    ui.set_width(560.0);
    let n = ed.ids.len();
    ui.label(RichText::new(if n == 1 { "Edit tags".to_string() } else { format!("Edit tags of {n} songs") }).size(17.0).strong());
    let Some(files) = &ed.files else {
        ui.spinner();
        if ui.button("Cancel").clicked() {
            close = true;
        }
        return close;
    };
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        // Cover
        ui.vertical(|ui| {
            let (rect, resp) = ui.allocate_exact_size(Vec2::splat(120.0), egui::Sense::click());
            let key = match ed.cover.as_str() {
                "keep" => files.first().filter(|f| f.info.has_cover).map(|f| ImgKey::Cover(f.id)),
                "remove" => None,
                path => Some(ImgKey::File(path.to_string())),
            };
            widgets::image_or_placeholder(ui, &mut app.images, key, rect, "cover", 6);
            let status = match ed.cover.as_str() {
                "keep" => "",
                "remove" => "Cover will be removed",
                _ => "New cover will be saved",
            };
            if !status.is_empty() {
                ui.label(RichText::new(status).size(11.0).color(theme::warn()));
            }
            ui.horizontal(|ui| {
                if ui.small_button("Change…").clicked() {
                    if let Some(p) = api::pick_file(Some("Choose cover art".into()), true) {
                        ed.cover = p;
                    }
                }
                if ui.small_button("Find online").clicked() {
                    let (artist, title) = search_terms(&ed.values, files);
                    let title = if n == 1 { title } else { String::new() };
                    app.dialogs.stack.push(Dialog::cover_picker(artist, title, CoverTarget::Tags));
                }
            });
            if ui.small_button("Remove cover").clicked() {
                ed.cover = "remove".into();
            }
            let _ = resp;
        });
        ui.add_space(8.0);
        ui.vertical(|ui| {
            egui::Grid::new("tag-fields").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                for (i, (_, label)) in FIELDS.iter().enumerate() {
                    match &ed.online_sources[i] {
                        Some((src, true)) => {
                            ui.label(RichText::new(format!("{label} ✓")).size(12.0).color(theme::good())).on_hover_text(src);
                        }
                        Some((src, false)) => {
                            ui.label(RichText::new(format!("{label} ⚠")).size(12.0).color(theme::warn())).on_hover_text(src);
                        }
                        None => {
                            ui.label(RichText::new(*label).size(12.0).color(theme::text_2()));
                        }
                    }
                    let hint = if ed.original[i].is_none() { "Different in each file — leave empty to keep" } else { "" };
                    ui.add(egui::TextEdit::singleline(&mut ed.values[i]).hint_text(hint).desired_width(300.0));
                    ui.end_row();
                }
            });
        });
    });
    ui.add_space(6.0);
    if n == 1 {
        let f = &files[0];
        ui.horizontal(|ui| {
            ui.label(RichText::new("File name").size(12.0).color(theme::text_2()));
            ui.add(egui::TextEdit::singleline(&mut ed.file_name).desired_width(340.0));
            ui.label(RichText::new(format!(".{}", f.ext)).color(theme::text_3()));
        });
        ui.horizontal(|ui| {
            if ui.small_button("Fill from file name").clicked() {
                if let Some(b) = &f.name_band {
                    ed.values[1] = b.clone();
                }
                ed.values[0] = f.name_title.clone();
            }
            if ui.small_button("Name file from tags").clicked() {
                let (a, t) = (ed.values[1].trim(), ed.values[0].trim());
                ed.file_name = match app.settings.name_style.as_str() {
                    "band_dash_title" if !a.is_empty() => format!("{a} - {t}"),
                    "title" => t.to_string(),
                    _ if !a.is_empty() => format!("{} {t}", a.to_uppercase()),
                    _ => t.to_string(),
                };
            }
            if ui.add_enabled(!ed.online_busy, egui::Button::new("Fill from online").small()).clicked() {
                let (artist, title) = search_terms(&ed.values, files);
                let id = f.id;
                let want_cover = ed.cover == "keep" && !f.info.has_cover;
                ed.online_busy = true;
                ed.online_note = None;
                app.run(move |core| api::lookup_tags(core, id, artist, title), move |app, found| apply_online(app, found, want_cover));
            }
            if ed.online_busy {
                ui.spinner();
            }
        });
        if let Some((note, ok)) = &ed.online_note {
            ui.label(RichText::new(note.as_str()).size(11.5).color(if *ok { theme::good() } else { theme::warn() }));
        }
        if !ed.online_unconfirmed.is_empty() || ed.online_unconfirmed_cover.is_some() {
            match unconfirmed_box(app, ui, &ed.online_unconfirmed, ed.online_unconfirmed_cover.as_deref()) {
                Some(true) => {
                    for (i, value, sources) in ed.online_unconfirmed.drain(..) {
                        ed.values[i] = value;
                        ed.online_sources[i] = Some((sources, false));
                    }
                    if let Some(url) = ed.online_unconfirmed_cover.take() {
                        fetch_cover_into_editor(app, url);
                    }
                }
                Some(false) => {
                    ed.online_unconfirmed.clear();
                    ed.online_unconfirmed_cover = None;
                }
                None => {}
            }
        }
    } else {
        ui.checkbox(&mut ed.fill_from_names, "Set artist & title from each file name");
        ui.checkbox(&mut ed.rename_from_tags, "Rename files to match their tags");
        if ui.small_button("Fill from online…").clicked() {
            app.actions.push(Action::FillOnline(ed.ids.clone()));
            close = true;
        }
    }
    let (ok, cancel) = buttons(ui, if ed.saving { "Saving…" } else { "Save" }, false, !ed.saving, accent);
    if ok {
        let mut edit = TagEdit::default();
        for (i, (k, _)) in FIELDS.iter().enumerate() {
            let v = ed.values[i].trim().to_string();
            let changed = match &ed.original[i] {
                Some(orig) => v != *orig,
                None => !v.is_empty(),
            };
            if !changed {
                continue;
            }
            let slot = match *k {
                "title" => &mut edit.title,
                "artist" => &mut edit.artist,
                "album" => &mut edit.album,
                "albumArtist" => &mut edit.album_artist,
                "genre" => &mut edit.genre,
                "year" => &mut edit.year,
                "track" => &mut edit.track,
                _ => &mut edit.comment,
            };
            *slot = Some(v);
        }
        let new_name = if n == 1 {
            let stem = crate::library::file_stem(&files[0].file_name);
            Some(ed.file_name.trim().to_string()).filter(|s| !s.is_empty() && s != stem)
        } else {
            None
        };
        let req = TagWriteRequest {
            ids: ed.ids.clone(),
            edit,
            cover: Some(ed.cover.clone()),
            fill_from_names: ed.fill_from_names,
            rename_from_tags: ed.rename_from_tags,
            new_file_name: new_name,
        };
        ed.saving = true;
        let ids = ed.ids.clone();
        app.run(move |core| api::write_tags(core, req), move |app, r| {
            for id in &ids {
                app.images.invalidate_track(*id);
            }
            app.dialogs.stack.retain(|d| !matches!(d, Dialog::Tags(_)));
            if r.errors.is_empty() {
                app.toasts.success("Tags saved");
            } else {
                app.toasts.error(format!("{} failed — {}", r.errors.len(), r.errors[0]));
            }
        });
    }
    if cancel {
        close = true;
    }
    close
}

/// Artist and title to search for: what the fields say, or else what the file name says.
fn search_terms(values: &[String], files: &[TagsOut]) -> (String, String) {
    let first = files.first();
    let artist = Some(values[1].trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| first.and_then(|f| f.name_band.clone()))
        .unwrap_or_default();
    let title = Some(values[0].trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| first.map(|f| f.name_title.clone()))
        .unwrap_or_default();
    (artist, title)
}

/// Whether a lookup went by the song's sound or by its name.
fn heard_text(found: &OnlineTags) -> String {
    match (&found.heard, &found.listen_error) {
        (Some(h), _) => format!("Recognised as {} — {}.", h.artist, h.title),
        (None, Some(e)) => format!("Couldn't recognise it by sound ({e}), looked up by name."),
        (None, None) => "Looked up by name.".into(),
    }
}

/// Puts what was found online into the open tag editor (the user still has to press Save).
/// Confirmed details go straight into the fields; the rest wait for the user to accept them.
fn apply_online(app: &mut App, found: OnlineTags, want_cover: bool) {
    let Some(ed) = tag_editor_mut(app) else { return };
    ed.online_busy = false;
    ed.online_unconfirmed.clear();
    ed.online_unconfirmed_cover = None;
    let mut filled = 0;
    for (i, (k, _)) in FIELDS.iter().enumerate() {
        ed.online_sources[i] = None;
        let Some(f) = found.field(k) else { continue };
        if !f.confirmed() {
            if ed.values[i].trim() != f.value {
                ed.online_unconfirmed.push((i, f.value.clone(), f.sources_text()));
            }
            continue;
        }
        if ed.values[i].trim() != f.value {
            ed.values[i] = f.value.clone();
            filled += 1;
        }
        ed.online_sources[i] = Some((f.sources_text(), true));
    }
    let confirmed = ed.online_sources.iter().filter(|s| s.is_some()).count();
    let heard = heard_text(&found);
    ed.online_note = Some(if confirmed == 0 {
        (format!("{heard} {}", found.why_empty()), false)
    } else {
        let names: Vec<&str> = found.matched.iter().map(|s| s.name()).collect();
        let what = if filled == 0 { "Everything already matches".to_string() } else { format!("Filled in {}", plural(filled, "field")) };
        (format!("{heard} {what} ({}).", names.join(", ")), true)
    });
    match found.cover.filter(|_| want_cover) {
        Some(c) if c.confirmed() => fetch_cover_into_editor(app, c.value),
        Some(c) => ed.online_unconfirmed_cover = Some(c.value),
        None => {}
    }
}

fn fetch_cover_into_editor(app: &mut App, url: String) {
    app.run(move |core| api::fetch_cover(core, url), |app, path| {
        if let Some(ed) = tag_editor_mut(app) {
            if ed.cover == "keep" {
                ed.cover = path;
            }
        }
    });
}

/// Details only one service had, with a warning. Returns `Some(true)` when the user wants them
/// filled in, `Some(false)` when they'd rather ignore them.
fn unconfirmed_box(app: &mut App, ui: &mut Ui, fields: &[(usize, String, String)], cover: Option<&str>) -> Option<bool> {
    let mut choice = None;
    egui::Frame::new().stroke(egui::Stroke::new(1.0, theme::warn())).corner_radius(6.0).inner_margin(8.0).show(ui, |ui| {
        ui.label(RichText::new("⚠ Only one service has these. Do they fit this song?").size(12.0).color(theme::warn()));
        egui::Grid::new("tag-unconfirmed").num_columns(2).spacing([10.0, 2.0]).show(ui, |ui| {
            for (i, value, sources) in fields {
                ui.label(RichText::new(FIELDS[*i].1).size(12.0).color(theme::text_3()));
                ui.label(RichText::new(value).size(12.0)).on_hover_text(sources);
                ui.end_row();
            }
            if let Some(url) = cover {
                ui.label(RichText::new("Cover").size(12.0).color(theme::text_3()));
                let (r, _) = ui.allocate_exact_size(Vec2::splat(40.0), egui::Sense::hover());
                widgets::image_or_placeholder(ui, &mut app.images, Some(ImgKey::Web(url.to_string())), r, "cover", 3);
                ui.end_row();
            }
        });
        ui.horizontal(|ui| {
            if ui.small_button("Fill these in").clicked() {
                choice = Some(true);
            }
            if ui.small_button("Ignore").clicked() {
                choice = Some(false);
            }
        });
    });
    choice
}

fn info(app: &mut App, ui: &mut Ui, id: i64, d: Option<&TrackDetails>, accent: Color32) -> bool {
    let mut close = false;
    ui.set_width(560.0);
    let Some(d) = d else {
        ui.label(RichText::new("Song info").size(17.0).strong());
        ui.spinner();
        return ui.button("Close").clicked();
    };
    let t = &d.track;
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(Vec2::splat(110.0), egui::Sense::hover());
        let key = t.has_cover.then_some(ImgKey::Cover(id));
        widgets::image_or_placeholder(ui, &mut app.images, key, r, &t.title, 6);
        ui.vertical(|ui| {
            ui.label(RichText::new(&t.title).size(18.0).strong());
            ui.label(RichText::new(if t.band.is_empty() { "Unknown band" } else { &t.band }).color(theme::text_2()));
            if let Some(a) = &t.album {
                ui.label(RichText::new(a).color(theme::text_3()));
            }
            widgets::stars(ui, t.stats.rating, 14.0, false);
            ui.label(RichText::new(format!("Rating {:.1}{}", t.stats.rating, if t.stats.manual_rating.is_some() { " (set by you)" } else { " (learned)" })).size(11.5).color(theme::text_3()));
        });
    });
    ui.add_space(8.0);
    egui::Grid::new("info-grid").num_columns(4).spacing([16.0, 4.0]).show(ui, |ui| {
        let s = &t.stats;
        let kv = |ui: &mut Ui, k: &str, v: String| {
            ui.label(RichText::new(k).color(theme::text_3()).size(12.0));
            ui.label(v);
        };
        kv(ui, "Listened", s.listens.to_string());
        kv(ui, "Skipped", s.skips.to_string());
        ui.end_row();
        kv(ui, "Time listened", widgets::fmt_long(s.listen_time));
        kv(ui, "Usually heard", format!("{:.0}%", s.avg_fraction * 100.0));
        ui.end_row();
        kv(ui, "First played", s.first_played.map(widgets::fmt_date).unwrap_or("–".into()));
        kv(ui, "Last played", s.last_played.map(fmt_ago).unwrap_or("–".into()));
        ui.end_row();
        kv(ui, "Length", fmt_time(t.duration));
        kv(ui, "Format", format!("{}{}", t.ext.to_uppercase(), d.info.bitrate.map(|b| format!(" · {b} kbps")).unwrap_or_default()));
        ui.end_row();
        kv(ui, "Artist tag", d.info.artist.clone().unwrap_or("–".into()));
        kv(ui, "Genre / year", format!("{} {}", d.info.genre.clone().unwrap_or_default(), d.info.year.map(|y| y.to_string()).unwrap_or_default()));
        ui.end_row();
    });
    ui.add_space(4.0);
    ui.label(RichText::new(&t.path).size(11.0).color(theme::text_3()));
    ui.add_space(8.0);
    ui.label(RichText::new("Recent plays").strong());
    if d.plays.is_empty() {
        ui.label(RichText::new("No plays yet.").color(theme::text_3()));
    }
    egui::ScrollArea::vertical().max_height(160.0).show(ui, |ui| {
        for p in &d.plays {
            ui.horizontal(|ui| {
                ui.label(RichText::new(fmt_ago(p.started_at)).size(12.0).color(theme::text_2()));
                let (label, color) = if p.fraction >= 0.8 { ("Listened", theme::good()) } else if p.outcome == "skip" { ("Skipped", theme::bad()) } else { ("Partial", theme::text_3()) };
                let (r, _) = ui.allocate_exact_size(Vec2::new(120.0, 6.0), egui::Sense::hover());
                ui.painter().rect_filled(r, 3, theme::surface_3());
                ui.painter().rect_filled(egui::Rect::from_min_size(r.min, Vec2::new(r.width() * p.fraction as f32, r.height())), 3, color);
                ui.label(RichText::new(format!("{label} · {:.0}%", p.fraction * 100.0)).size(12.0).color(color));
            });
        }
    });
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add(egui::Button::new(RichText::new("Close").color(Color32::WHITE)).fill(accent)).clicked() {
                close = true;
            }
            if ui.button("✎ Edit tags").clicked() {
                app.actions.push(Action::EditTags(vec![id]));
                close = true;
            }
            if ui.button("📂 Show in folder").clicked() {
                app.actions.push(Action::Reveal(t.path.clone()));
            }
        });
    });
    close
}
