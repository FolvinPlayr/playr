//! Keyboard shortcuts: defaults, the user's overrides (saved in settings), and key names.
//! Combos are stored like the first version stored them ("Ctrl+KeyK", "Space"), so custom
//! shortcuts carry over.

use super::actions::Action;
use super::{App, Route};
use egui::{Key, Modifiers};

/// (id, label, default combos)
pub const ACTIONS: &[(&str, &str, &[&str])] = &[
    ("playPause", "Play / pause", &["Space"]),
    ("next", "Next song", &["Ctrl+ArrowRight"]),
    ("prev", "Previous song", &["Ctrl+ArrowLeft"]),
    ("seekFwd", "Jump forward 10 s", &["Shift+ArrowRight"]),
    ("seekBack", "Jump back 10 s", &["Shift+ArrowLeft"]),
    ("volUp", "Volume up 5%", &["Ctrl+ArrowUp"]),
    ("volDown", "Volume down 5%", &["Ctrl+ArrowDown"]),
    ("mute", "Mute / unmute", &["KeyM"]),
    ("shuffle", "Shuffle on / off", &["Ctrl+KeyS"]),
    ("repeat", "Change repeat mode", &["Ctrl+KeyR"]),
    ("search", "Search YouTube Music", &["Ctrl+KeyK", "Slash"]),
    ("filter", "Filter the current list", &["Ctrl+KeyF"]),
    ("queue", "Show / hide the queue", &["Ctrl+KeyQ"]),
    ("visualizer", "Show / hide the visualizer", &["KeyV"]),
    ("miniPlayer", "Mini player / full player", &["Ctrl+KeyM"]),
    ("back", "Go back", &["Alt+ArrowLeft"]),
    ("goSongs", "Open All songs", &["Alt+Digit1"]),
    ("goBands", "Open Bands", &["Alt+Digit2"]),
    ("goStats", "Open Stats", &["Alt+Digit3"]),
    ("editTags", "Edit tags of selected songs", &["F2"]),
    ("songInfo", "Song info & stats", &["KeyI"]),
    ("deleteSongs", "Delete selected songs", &["Delete"]),
    ("selectAll", "Select all songs in the list", &["Ctrl+KeyA"]),
    ("zoomIn", "Make everything bigger", &["Ctrl+Equal"]),
    ("zoomOut", "Make everything smaller", &["Ctrl+Minus"]),
    ("zoomReset", "Reset interface size", &["Ctrl+Digit0"]),
];

const KEYS: &[(Key, &str, &str)] = &[
    (Key::Space, "Space", "Space"),
    (Key::Enter, "Enter", "Enter"),
    (Key::Escape, "Escape", "Esc"),
    (Key::Tab, "Tab", "Tab"),
    (Key::Backspace, "Backspace", "Backspace"),
    (Key::Delete, "Delete", "Delete"),
    (Key::Insert, "Insert", "Insert"),
    (Key::Home, "Home", "Home"),
    (Key::End, "End", "End"),
    (Key::PageUp, "PageUp", "Page Up"),
    (Key::PageDown, "PageDown", "Page Down"),
    (Key::ArrowLeft, "ArrowLeft", "←"),
    (Key::ArrowRight, "ArrowRight", "→"),
    (Key::ArrowUp, "ArrowUp", "↑"),
    (Key::ArrowDown, "ArrowDown", "↓"),
    (Key::Slash, "Slash", "/"),
    (Key::Backslash, "Backslash", "\\"),
    (Key::Minus, "Minus", "-"),
    (Key::Equals, "Equal", "="),
    (Key::Plus, "Equal", "="),
    (Key::Comma, "Comma", ","),
    (Key::Period, "Period", "."),
    (Key::Semicolon, "Semicolon", ";"),
    (Key::Quote, "Quote", "'"),
    (Key::Backtick, "Backquote", "`"),
    (Key::OpenBracket, "BracketLeft", "["),
    (Key::CloseBracket, "BracketRight", "]"),
    (Key::Num0, "Digit0", "0"),
    (Key::Num1, "Digit1", "1"),
    (Key::Num2, "Digit2", "2"),
    (Key::Num3, "Digit3", "3"),
    (Key::Num4, "Digit4", "4"),
    (Key::Num5, "Digit5", "5"),
    (Key::Num6, "Digit6", "6"),
    (Key::Num7, "Digit7", "7"),
    (Key::Num8, "Digit8", "8"),
    (Key::Num9, "Digit9", "9"),
];

/// The stored code for a key ("KeyK", "F2", "Space"...).
pub fn code_of(key: Key) -> Option<String> {
    if let Some((_, code, _)) = KEYS.iter().find(|(k, _, _)| *k == key) {
        return Some(code.to_string());
    }
    let name = key.name();
    if name.len() == 1 && name.chars().all(|c| c.is_ascii_alphabetic()) {
        return Some(format!("Key{}", name.to_ascii_uppercase()));
    }
    if name.starts_with('F') && name[1..].parse::<u8>().is_ok() {
        return Some(name.to_string());
    }
    None
}

fn key_of(code: &str) -> Option<Key> {
    if let Some((k, _, _)) = KEYS.iter().find(|(_, c, _)| *c == code) {
        return Some(*k);
    }
    if let Some(letter) = code.strip_prefix("Key") {
        return Key::from_name(letter);
    }
    Key::from_name(code)
}

pub fn combo_of(mods: Modifiers, key: Key) -> Option<String> {
    let code = code_of(key)?;
    let mut parts = Vec::new();
    if mods.ctrl || mods.command {
        parts.push("Ctrl");
    }
    if mods.alt {
        parts.push("Alt");
    }
    if mods.shift {
        parts.push("Shift");
    }
    let mut s = parts.join("+");
    if !s.is_empty() {
        s.push('+');
    }
    s.push_str(&code);
    Some(s)
}

/// "Ctrl+KeyK" → "Ctrl + K"
pub fn pretty(combo: &str) -> String {
    combo
        .split('+')
        .map(|p| {
            if let Some((_, _, nice)) = KEYS.iter().find(|(_, c, _)| *c == p) {
                nice.to_string()
            } else if let Some(l) = p.strip_prefix("Key") {
                l.to_string()
            } else {
                p.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join(" + ")
}

pub fn bindings(app: &App, id: &str) -> Vec<String> {
    match app.settings.keybinds.get(id) {
        Some(list) => list.clone(),
        None => ACTIONS.iter().find(|(a, _, _)| *a == id).map(|(_, _, d)| d.iter().map(|s| s.to_string()).collect()).unwrap_or_default(),
    }
}

/// How many times `combo` was pressed this frame (judged by each key event's own modifiers,
/// so quick presses aren't lost when several arrive in one frame).
fn presses(ctx: &egui::Context, combo: &str) -> usize {
    let mut parts: Vec<&str> = combo.split('+').collect();
    let Some(code) = parts.pop() else { return 0 };
    let Some(key) = key_of(code) else { return 0 };
    let (ctrl, alt, shift) = (parts.contains(&"Ctrl"), parts.contains(&"Alt"), parts.contains(&"Shift"));
    ctx.input(|i| {
        i.events
            .iter()
            .filter(|e| match e {
                egui::Event::Key { key: k, pressed: true, modifiers: m, .. } => {
                    *k == key && (m.ctrl || m.command) == ctrl && m.alt == alt && m.shift == shift
                }
                _ => false,
            })
            .count()
    })
}

/// Set while the settings page records a new shortcut: (action id, replace index).
pub static CAPTURE: parking_lot::Mutex<Option<(String, Option<usize>)>> = parking_lot::Mutex::new(None);

pub fn handle(app: &mut App, ctx: &egui::Context) {
    if CAPTURE.lock().is_some() {
        return;
    }
    if app.dialogs.is_open() {
        return;
    }
    let typing = ctx.egui_wants_keyboard_input();
    for (id, _, _) in ACTIONS {
        // While typing only shortcuts with Ctrl/Alt (or F-keys) work, so text can be typed.
        let combos = bindings(app, id);
        let hits: usize = combos
            .iter()
            .filter(|c| !typing || c.contains("Ctrl+") || c.contains("Alt+") || c.starts_with('F'))
            .map(|c| presses(ctx, c))
            .sum();
        if hits == 0 || (typing && matches!(*id, "selectAll" | "deleteSongs")) {
            continue;
        }
        // Repeatable actions (seek, volume) run once per press; the rest once.
        let times = if matches!(*id, "seekFwd" | "seekBack" | "volUp" | "volDown" | "next" | "prev") { hits } else { 1 };
        for _ in 0..times {
            run(app, ctx, id);
        }
    }
}

fn run(app: &mut App, ctx: &egui::Context, id: &str) {
    // The mini player has no song lists or YouTube search; Ctrl+F finds a song in its queue.
    if app.prefs.mini && id == "filter" {
        return super::mini::start_find(app);
    }
    if app.prefs.mini && matches!(id, "search" | "back" | "goSongs" | "goBands" | "goStats" | "editTags" | "songInfo" | "deleteSongs" | "selectAll") {
        return;
    }
    let p = &mut app.player;
    match id {
        "playPause" => p.toggle(),
        "next" => p.next(),
        "prev" => p.prev(),
        "seekFwd" => {
            let t = p.position() + 10.0;
            p.seek(t);
        }
        "seekBack" => {
            let t = (p.position() - 10.0).max(0.0);
            p.seek(t);
        }
        "volUp" => {
            let v = p.volume + 0.05;
            p.set_volume(v);
        }
        "volDown" => {
            let v = p.volume - 0.05;
            p.set_volume(v);
        }
        "mute" => p.toggle_mute(),
        "shuffle" => p.toggle_shuffle(),
        "repeat" => p.cycle_repeat(),
        "search" => {
            app.search.focus = true;
            app.search.open = !app.search.query.trim().is_empty();
        }
        "filter" => match app.route {
            Route::Bands => app.bands_view.focus_filter = true,
            Route::Songs | Route::Band(_) | Route::Playlist(_) => app.songs.focus_filter = true,
            _ => {}
        },
        "queue" if app.prefs.mini => super::mini::toggle_queue(app),
        "queue" => {
            app.prefs.queue_open = !app.prefs.queue_open;
            app.queue_scroll = app.prefs.queue_open;
            app.save_prefs();
        }
        "visualizer" => {
            app.prefs.viz_open = !app.prefs.viz_open;
            app.save_prefs();
        }
        "miniPlayer" => super::mini::toggle(app),
        "back" => app.actions.push(Action::Back),
        "goSongs" => app.actions.push(Action::Go(Route::Songs)),
        "goBands" => app.actions.push(Action::Go(Route::Bands)),
        "goStats" => app.actions.push(Action::Go(Route::Stats)),
        "editTags" | "songInfo" | "deleteSongs" | "selectAll" => {
            if !matches!(app.route, Route::Songs | Route::Band(_) | Route::Playlist(_)) {
                return;
            }
            if id == "selectAll" {
                let mut list = std::mem::take(&mut app.songs.list);
                list.select_all(app);
                app.songs.list = list;
                return;
            }
            let ids = app.songs.list.selected_ids(app);
            if ids.is_empty() {
                return;
            }
            app.actions.push(match id {
                "editTags" => Action::EditTags(ids),
                "songInfo" => Action::Info(ids[0]),
                _ => Action::Delete(ids),
            });
        }
        "zoomIn" | "zoomOut" | "zoomReset" => {
            let z = ctx.zoom_factor();
            let nz = match id {
                "zoomIn" => (z + 0.1).min(2.5),
                "zoomOut" => (z - 0.1).max(0.6),
                _ => 1.0,
            };
            let nz = (nz * 100.0).round() / 100.0;
            app.update_settings(serde_json::json!({ "uiZoom": nz }));
        }
        _ => {}
    }
}
