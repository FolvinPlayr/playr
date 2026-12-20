//! The playing song's lyrics, shown in the queue panel in place of the queue. Timed lyrics
//! light up the line being sung and follow the song (a click on a line plays from there);
//! after scrolling by hand they wait a few seconds before following again.

use super::theme;
use super::widgets::{self, fmt_time};
use super::App;
use crate::lyrics::{Lyrics, Query};
use crate::player::Item;
use egui::{Align, RichText, Sense, Ui};
use std::path::PathBuf;
use std::sync::Arc;

/// Seconds after scrolling by hand before the lyrics follow the song again.
const FOLLOW_AFTER: f64 = 4.0;

#[derive(Default)]
pub struct LyricsView {
    /// The song the lyrics are for (see `wanted`), and what was found.
    key: Option<String>,
    state: State,
    /// When the lyrics were last scrolled by hand.
    scrolled_at: Option<f64>,
    /// The line lit last frame.
    line: Option<usize>,
}

#[derive(Default)]
enum State {
    #[default]
    Loading,
    Found(Arc<Lyrics>),
    Missing,
    Failed(String),
}

enum Want {
    /// (key, what to look for).
    Song(String, Query),
    /// Nothing to look for, and why.
    Nothing(&'static str),
}

/// What the playing song's lyrics would be looked up by.
fn wanted(app: &App) -> Want {
    let Some(q) = app.player.current() else { return Want::Nothing("Nothing playing yet.") };
    match &q.item {
        Item::Local { id } => {
            let Some(t) = app.lib.track(*id) else { return Want::Nothing("This song's file is missing.") };
            let key = format!("local:{id}");
            let tags = match (&t.tag_artist, &t.tag_title) {
                (Some(a), Some(b)) if !a.trim().is_empty() && !b.trim().is_empty() => Some((a.clone(), b.clone())),
                _ => None,
            };
            // yt-dlp ends its file names with " [videoid]".
            let stem = crate::library::file_stem(&t.file_name);
            let video_id = stem.strip_suffix(']').and_then(|s| s.rsplit_once('[')).map(|(_, id)| id).filter(|id| crate::youtube::valid_video_id(id));
            let query = Query {
                path: Some(PathBuf::from(&t.path)),
                artist: t.band.clone(),
                title: t.title.clone(),
                duration: Some(t.duration).filter(|d| *d > 0.0),
                tags,
                video_id: video_id.map(str::to_string),
                key: Some(key.clone()),
            };
            Want::Song(key, query)
        }
        Item::Online(o) => {
            let key = format!("yt:{}", o.video_id);
            let query = Query {
                path: None,
                artist: o.artist.clone(),
                title: o.title.clone(),
                duration: o.duration,
                tags: None,
                video_id: Some(o.video_id.clone()),
                key: Some(key.clone()),
            };
            Want::Song(key, query)
        }
        // A station: the song on air, when it says ("Band - Song"); not remembered, and without
        // times (the station's clock isn't the song's).
        Item::Station(_) => match app.player.on_air() {
            Some(on_air) => {
                let (artist, title) = on_air.split_once(" - ").map(|(a, t)| (a.trim().to_string(), t.trim().to_string())).unwrap_or((String::new(), on_air.clone()));
                Want::Song(format!("station:{on_air}"), Query { path: None, artist, title, duration: None, tags: None, video_id: None, key: None })
            }
            None => Want::Nothing("This station doesn't say which song is on."),
        },
    }
}

fn load(app: &mut App, key: String, q: Query, fresh: bool) {
    app.lyrics.key = Some(key.clone());
    app.lyrics.state = State::Loading;
    app.lyrics.line = None;
    app.spawn_core(
        move |core| crate::lyrics::find(core, &q, fresh).map_err(|e| format!("{e:#}")),
        move |app, r| {
            if app.lyrics.key.as_deref() != Some(&key) {
                return;
            }
            app.lyrics.state = match r {
                Ok(Some(l)) => {
                    theme::ensure_glyphs(&app.ctx, &l.plain);
                    State::Found(Arc::new(l))
                }
                Ok(None) => State::Missing,
                Err(e) => State::Failed(e),
            };
        },
    );
}

/// Fills the rest of the queue panel.
pub fn show(app: &mut App, ui: &mut Ui) {
    let (key, query) = match wanted(app) {
        Want::Song(key, query) => (key, query),
        Want::Nothing(why) => {
            app.lyrics.key = None;
            return note(ui, why);
        }
    };
    if app.lyrics.key.as_deref() != Some(&key) {
        load(app, key, query, false);
        return note(ui, "Looking for lyrics…");
    }
    // The song's name, and ↻ to look its lyrics up again.
    if let Some(q) = app.player.current() {
        let (title, band) = super::playerbar::now_playing_text(app, &q.item);
        let text = if band.is_empty() { title } else { format!("{title} — {band}") };
        let busy = matches!(app.lyrics.state, State::Loading);
        let mut again = false;
        widgets::split_row(
            ui,
            |ui| {
                ui.add(egui::Label::new(RichText::new(text).color(theme::text_3()).size(12.0)).truncate());
            },
            |ui| {
                again = !busy && widgets::icon_button(ui, "↻", "Look for this song's lyrics again", 11.0, None).clicked();
            },
        );
        if again {
            return load(app, key, query, true);
        }
        ui.add_space(2.0);
    }
    match &app.lyrics.state {
        State::Loading => {
            ui.add_space(16.0);
            ui.horizontal(|ui| {
                widgets::spinner(ui, 14.0);
                ui.label(RichText::new("Looking for lyrics…").color(theme::text_3()));
            });
        }
        State::Missing => {
            note(ui, "No lyrics found for this song.");
            ui.label(RichText::new("Playr looks for a .lrc file next to the song, then in LRCLIB, NetEase Cloud Music and YouTube Music, and last listens to the song to recognise it.").size(11.5).color(theme::text_3()));
            ui.add_space(6.0);
            look_again(app, ui, query, "🔍  Look again");
        }
        State::Failed(e) => {
            let e = e.clone();
            note(ui, "Couldn't look for lyrics right now.");
            ui.label(RichText::new(e).size(11.5).color(theme::text_3()));
            ui.add_space(6.0);
            look_again(app, ui, query, "↻  Try again");
        }
        State::Found(l) => {
            let l = l.clone();
            words(app, ui, &l);
        }
    }
}

/// A grey line of text with some room above it.
fn note(ui: &mut Ui, text: &str) {
    ui.add_space(16.0);
    ui.label(RichText::new(text).color(theme::text_3()));
}

fn look_again(app: &mut App, ui: &mut Ui, query: Query, label: &str) {
    if ui.button(label).on_hover_text("Look the lyrics up online again").clicked() {
        if let Some(key) = app.lyrics.key.clone() {
            load(app, key, query, true);
        }
    }
}

fn words(app: &mut App, ui: &mut Ui, l: &Lyrics) {
    let accent = theme::accent(&app.settings.accent);
    let now = ui.input(|i| i.time);
    let area = ui.available_rect_before_wrap();
    if ui.rect_contains_pointer(area) && ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::MouseWheel { .. }))) {
        app.lyrics.scrolled_at = Some(now);
    }
    let follow = app.lyrics.scrolled_at.is_none_or(|t| now - t > FOLLOW_AFTER);
    // The line being sung (a moment early, so it lights up as the words start).
    let pos = app.player.position();
    let current = if l.lines.is_empty() { None } else { l.lines.iter().rposition(|(t, _)| *t <= pos + 0.2) };
    let moved = current != app.lyrics.line;
    app.lyrics.line = current;
    let mut seek = None;
    egui::ScrollArea::vertical().auto_shrink([false, false]).id_salt("lyrics").show(ui, |ui| {
        ui.add_space(6.0);
        if l.instrumental && l.plain.is_empty() {
            ui.label(RichText::new("♪  Instrumental — no words to sing along to").color(theme::text_2()));
        } else if l.lines.is_empty() {
            ui.label(RichText::new(&l.plain).size(14.0).color(theme::text_2()));
        } else {
            ui.spacing_mut().item_spacing.y = 7.0;
            for (i, (t, text)) in l.lines.iter().enumerate() {
                let color = match current {
                    Some(c) if c == i => accent.text,
                    Some(c) if i < c => theme::text_3(),
                    _ => theme::text_2(),
                };
                let shown = if text.is_empty() { "♪" } else { text.as_str() };
                let resp = ui.add(egui::Label::new(RichText::new(shown).size(14.5).color(color)).wrap().sense(Sense::click()));
                if Some(i) == current && moved && follow {
                    resp.scroll_to_me(Some(Align::Center));
                }
                if resp.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(format!("Play from {}", fmt_time(*t))).clicked() {
                    seek = Some(*t);
                }
            }
        }
        ui.add_space(14.0);
        ui.label(RichText::new(&l.source).size(11.0).color(theme::text_3()));
        // Room below, so the last lines can come up to the middle too.
        ui.add_space(ui.clip_rect().height() / 2.0);
    });
    if let Some(t) = seek {
        app.player.seek(t);
        app.lyrics.scrolled_at = None;
    }
}
