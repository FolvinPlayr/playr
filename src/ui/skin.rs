//! Skins: looks drawn from pixel-art sprites (borrowed from game UI texture packs) instead of
//! flat shapes. The default skin has no sprites and everything draws as before.
//!
//! Sprites are scaled by whole pixels (one texel = `texel()` points, about 2) and stretched
//! Minecraft-style: corners stay put, edges and middles are tiled.

use egui::{Color32, ColorImage, Context, Mesh, Painter, Pos2, Rect, TextureHandle, TextureOptions, Ui, Vec2};
use std::cell::RefCell;
use std::rc::Rc;

pub struct Sprite {
    tex: TextureHandle,
    w: f32,
    h: f32,
    /// Texels kept unstretched on each side: left, top, right, bottom.
    border: [f32; 4],
}

/// Which of the Bog packs a skin comes from; the visualizer dresses up for each.
#[derive(Clone, Copy, PartialEq)]
pub enum Season {
    Bog,
    Winter,
    Fall,
}

pub struct Skin {
    pub season: Season,
    /// Ragged wooden board: panels and cards.
    pub panel: Sprite,
    pub button: Sprite,
    pub button_hover: Sprite,
    pub slider: Sprite,
    pub slider_hover: Sprite,
    pub handle: Sprite,
    pub handle_hover: Sprite,
    /// off, off hovered, on, on hovered
    pub checkbox: [Sprite; 4],
    /// Parchment square (the play button).
    pub slot: Sprite,
    pub slot_hover: Sprite,
    pub bar_bg: Sprite,
    pub bar_fill: Sprite,
    /// Hanging from the sidebar's top-left corner.
    vine: Sprite,
    /// Sitting on top of the player bar (grass, snow), in the gaps between its controls.
    edge: Vec<Sprite>,
    /// Edge sprites' bottoms sit this many texels below the board's top edge.
    edge_drop: f32,
    /// Extra snow on the sidebar's top edge.
    sidebar_cap: bool,
}

type Files = &'static [(&'static str, &'static [u8])];

#[cfg(bog_art)]
macro_rules! pack {
    ($dir:literal: $($name:literal),*) => {
        &[$(($name, include_bytes!(concat!("../../assets/skins/", $dir, "/", $name, ".png")) as &[u8])),*]
    };
}

/// Built without assets/skins/ (see build.rs): the packs are empty and not offered.
#[cfg(not(bog_art))]
macro_rules! pack {
    ($dir:literal: $($name:literal),*) => {
        &[]
    };
}

const BOG: Files = pack!("bog": "panel", "button", "button_hover", "slider", "slider_hover", "handle", "handle_hover",
    "checkbox", "checkbox_hover", "checkbox_on", "checkbox_on_hover", "slot", "slot_hover", "bar_bg", "bar_fill",
    "vine_tl", "edge_a");
const BOG_WINTER: Files = pack!("bog_winter": "panel", "button", "button_hover", "slider", "slider_hover", "handle",
    "handle_hover", "checkbox", "checkbox_hover", "checkbox_on", "checkbox_on_hover", "slot", "slot_hover", "bar_bg",
    "bar_fill", "vine_tl", "edge_a", "edge_b");
const BOG_FALL: Files = pack!("bog_fall": "panel", "button", "button_hover", "slider", "slider_hover", "handle",
    "handle_hover", "checkbox", "checkbox_hover", "checkbox_on", "checkbox_on_hover", "slot", "slot_hover", "bar_bg",
    "bar_fill", "vine_tl", "edge_a", "edge_b");

thread_local! {
    static ACTIVE: RefCell<Option<Rc<Skin>>> = const { RefCell::new(None) };
}

/// The current skin's sprites, or None for the plain look.
pub fn get() -> Option<Rc<Skin>> {
    ACTIVE.with(|a| a.borrow().clone())
}

/// A skin's sprites, season, edge drop and sidebar cap; None for the plain look.
fn spec(id: &str) -> Option<(Files, Season, f32, bool)> {
    match id {
        "bog" => Some((BOG, Season::Bog, 3.0, false)),
        "bog_winter" => Some((BOG_WINTER, Season::Winter, 15.0, true)),
        "bog_fall" => Some((BOG_FALL, Season::Fall, 14.0, false)),
        _ => None,
    }
}

/// Whether this build can show a skin (the plain look always; Bog only with its art).
pub fn available(id: &str) -> bool {
    spec(id).is_none_or(|(files, ..)| !files.is_empty())
}

/// Loads a skin's sprites onto the GPU (and drops the previous skin's).
pub fn load(ctx: &Context, id: &str) {
    let skin = spec(id)
        .filter(|(files, ..)| !files.is_empty())
        .map(|(files, season, edge_drop, sidebar_cap)| Rc::new(build(ctx, id, files, season, edge_drop, sidebar_cap)));
    ACTIVE.with(|a| *a.borrow_mut() = skin);
}

fn build(ctx: &Context, id: &str, files: Files, season: Season, edge_drop: f32, sidebar_cap: bool) -> Skin {
    let sprite = |name: &str, border: [f32; 4]| -> Sprite {
        let bytes = files.iter().find(|(n, _)| *n == name).map(|(_, b)| *b).unwrap_or_default();
        let img = image::load_from_memory(bytes).map(|i| i.to_rgba8()).unwrap_or_else(|_| image::RgbaImage::new(1, 1));
        let (w, h) = img.dimensions();
        let color = ColorImage::from_rgba_unmultiplied([w as usize, h as usize], img.as_raw());
        let tex = ctx.load_texture(format!("skin-{id}-{name}"), color, TextureOptions::NEAREST);
        Sprite { tex, w: w as f32, h: h as f32, border }
    };
    let b3 = [3.0; 4];
    // The button art has an inner frame 4 texels in; keep it out of the tiled middle.
    let b7 = [7.0; 4];
    let edge = ["edge_a", "edge_b"].iter().filter(|n| files.iter().any(|(f, _)| f == *n)).map(|n| sprite(n, [0.0; 4])).collect();
    Skin {
        season,
        panel: sprite("panel", [6.0, 12.0, 6.0, 12.0]),
        button: sprite("button", b7),
        button_hover: sprite("button_hover", b7),
        slider: sprite("slider", b7),
        slider_hover: sprite("slider_hover", b7),
        handle: sprite("handle", b7),
        handle_hover: sprite("handle_hover", b7),
        checkbox: [
            sprite("checkbox", [0.0; 4]),
            sprite("checkbox_hover", [0.0; 4]),
            sprite("checkbox_on", [0.0; 4]),
            sprite("checkbox_on_hover", [0.0; 4]),
        ],
        slot: sprite("slot", b3),
        slot_hover: sprite("slot_hover", b3),
        bar_bg: sprite("bar_bg", [1.0, 0.0, 1.0, 0.0]),
        bar_fill: sprite("bar_fill", [1.0, 0.0, 1.0, 0.0]),
        vine: sprite("vine_tl", [0.0; 4]),
        edge,
        edge_drop,
        sidebar_cap,
    }
}

/// Points per texel: `n` whole physical pixels per texel, n ≈ 2 points.
pub fn texel(ctx: &Context) -> f32 {
    texel_n(ctx, 2.0)
}

pub fn texel_n(ctx: &Context, pts: f32) -> f32 {
    let ppp = ctx.pixels_per_point();
    (pts * ppp).round().max(1.0) / ppp
}

fn snap(ctx: &Context, r: Rect) -> Rect {
    let ppp = ctx.pixels_per_point();
    let s = |v: f32| (v * ppp).round() / ppp;
    Rect::from_min_max(Pos2::new(s(r.min.x), s(r.min.y)), Pos2::new(s(r.max.x), s(r.max.y)))
}

/// Repeats the texels `src` over `dest`, cutting the last row / column short.
fn tile(mesh: &mut Mesh, s: &Sprite, dest: Rect, src: Rect, t: f32, tint: Color32) {
    if dest.width() <= 0.01 || dest.height() <= 0.01 || src.width() <= 0.0 || src.height() <= 0.0 {
        return;
    }
    let (tw, th) = (src.width() * t, src.height() * t);
    let mut y = dest.top();
    while y < dest.bottom() - 0.01 {
        let h = (dest.bottom() - y).min(th);
        let mut x = dest.left();
        while x < dest.right() - 0.01 {
            let w = (dest.right() - x).min(tw);
            let uv = Rect::from_min_max(
                Pos2::new(src.left() / s.w, src.top() / s.h),
                Pos2::new((src.left() + w / t) / s.w, (src.top() + h / t) / s.h),
            );
            mesh.add_rect_with_uv(Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, h)), uv, tint);
            x += w;
        }
        y += h;
    }
}

/// Draws a sprite stretched over `rect`: corners as they are, edges and middle tiled.
pub fn nine(painter: &Painter, s: &Sprite, rect: Rect, tint: Color32) {
    painter.add(nine_mesh(painter.ctx(), s, rect, tint));
}

fn nine_mesh(ctx: &Context, s: &Sprite, rect: Rect, tint: Color32) -> Mesh {
    let t = texel(ctx);
    let r = snap(ctx, rect);
    let [bl, bt, br, bb] = s.border;
    let (lw, rw) = ((bl * t).min(r.width() / 2.0), (br * t).min(r.width() / 2.0));
    let (th, bh) = ((bt * t).min(r.height() / 2.0), (bb * t).min(r.height() / 2.0));
    let xs = [r.left(), r.left() + lw, r.right() - rw, r.right()];
    let ys = [r.top(), r.top() + th, r.bottom() - bh, r.bottom()];
    let sx = [0.0, lw / t, s.w - rw / t, s.w];
    let sy = [0.0, th / t, s.h - bh / t, s.h];
    let mut mesh = Mesh::with_texture(s.tex.id());
    for i in 0..3 {
        for j in 0..3 {
            let dest = Rect::from_min_max(Pos2::new(xs[i], ys[j]), Pos2::new(xs[i + 1], ys[j + 1]));
            let src = Rect::from_min_max(Pos2::new(sx[i], sy[j]), Pos2::new(sx[i + 1], sy[j + 1]));
            tile(&mut mesh, s, dest, src, t, tint);
        }
    }
    mesh
}

/// Draws a sprite at its natural size (in texels), top-left at `pos`, optionally mirrored.
pub fn stamp(painter: &Painter, s: &Sprite, pos: Pos2, t: f32, mirror: bool) {
    let ppp = painter.ctx().pixels_per_point();
    let pos = Pos2::new((pos.x * ppp).round() / ppp, (pos.y * ppp).round() / ppp);
    let rect = Rect::from_min_size(pos, Vec2::new(s.w * t, s.h * t));
    let uv = if mirror {
        Rect::from_min_max(Pos2::new(1.0, 0.0), Pos2::new(0.0, 1.0))
    } else {
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0))
    };
    painter.image(s.tex.id(), rect, uv, Color32::WHITE);
}

/// Gap between a panel's edge and its board, so the dark background shows between boards.
pub const INSET: f32 = 3.0;

/// The wooden board behind a panel whose whole area is `rect`.
pub fn board(painter: &Painter, rect: Rect) {
    if let Some(skin) = get() {
        nine(painter, &skin.panel, rect.shrink(INSET), Color32::WHITE);
    }
}

/// A board as a shape, for filling in behind contents after they're laid out.
pub fn board_shape(ctx: &Context, rect: Rect) -> Option<egui::Shape> {
    get().map(|skin| nine_mesh(ctx, &skin.panel, rect, Color32::WHITE).into())
}

/// Extra room inside a panel when its contents sit on a board.
pub fn pad() -> i8 {
    if get().is_some() {
        6
    } else {
        0
    }
}

/// Paints the board behind a panel's contents: call it first thing inside the panel, whose
/// frame has margin `m`.
pub fn panel_board(ui: &Ui, m: egui::Margin) {
    if get().is_none() {
        return;
    }
    let r = ui.max_rect();
    let full = Rect::from_min_max(
        r.min - Vec2::new(m.left as f32, m.top as f32),
        r.max + Vec2::new(m.right as f32, m.bottom as f32),
    );
    board(&ui.painter().with_clip_rect(full), full);
}

/// A button-like background (nav items, icon buttons): lit up when `lit`.
pub fn button(painter: &Painter, rect: Rect, lit: bool) -> bool {
    match get() {
        Some(skin) => {
            nine(painter, if lit { &skin.button_hover } else { &skin.button }, rect, Color32::WHITE);
            true
        }
        None => false,
    }
}

/// Where the big panels ended up this frame, for the decorations drawn over them.
#[derive(Default, Clone, Copy)]
pub struct Frame {
    pub sidebar: Option<Rect>,
    pub queue: Option<Rect>,
    pub bar: Option<Rect>,
    /// Stretches of the bar's top (left, right x) with no buttons or text under them.
    pub bar_gaps: [(f32, f32); 2],
}

/// Vines, grass and snow, drawn over the panels (but under popups and dialogs).
pub fn decorate(ui: &Ui, f: Frame) {
    let Some(skin) = get() else { return };
    let t = texel(ui.ctx());
    let painter = ui.painter().with_clip_rect(ui.ctx().content_rect());
    if let Some(r) = f.sidebar {
        stamp(&painter, &skin.vine, Pos2::new(r.left() - 4.0 * t, r.top() + INSET), t, false);
        if skin.sidebar_cap {
            if let Some(snow) = skin.edge.last() {
                let x = r.right() - INSET - snow.w * t - 4.0 * t;
                if x > r.left() + 90.0 {
                    stamp(&painter, snow, Pos2::new(x, r.top() + INSET + (skin.edge_drop - snow.h) * t), t, true);
                }
            }
        }
    }
    if let Some(r) = f.queue {
        stamp(&painter, &skin.vine, Pos2::new(r.right() - skin.vine.w * t + 6.0 * t, r.top() + INSET), t, true);
    }
    if let Some(r) = f.bar {
        for (i, (a, b)) in f.bar_gaps.into_iter().enumerate() {
            let Some(s) = skin.edge.get(i % skin.edge.len().max(1)) else { continue };
            let w = s.w * t;
            if b - a >= w {
                let y = r.top() + INSET + (skin.edge_drop - s.h) * t;
                stamp(&painter, s, Pos2::new((a + b - w) / 2.0, y), t, i == 1);
            }
        }
    }
}
