//! Colours, fonts and the overall egui style.

use egui::{Color32, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle};
use std::cell::Cell;
use std::sync::Arc;

/// The interface colours. They depend on the skin, so they're read at draw time.
#[derive(Clone, Copy)]
pub struct Palette {
    pub bg: Color32,
    pub bg_side: Color32,
    pub surface: Color32,
    pub surface_2: Color32,
    pub surface_3: Color32,
    pub hover: Color32,
    pub border: Color32,
    pub text: Color32,
    pub text_2: Color32,
    pub text_3: Color32,
    pub good: Color32,
    pub warn: Color32,
    pub bad: Color32,
    pub star: Color32,
    /// Skins with their own colour scheme replace the user's accent.
    pub accent: Option<Accent>,
    pub radius: u8,
}

const fn rgb(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

const DEFAULT: Palette = Palette {
    bg: rgb(0x0b0d12),
    bg_side: rgb(0x0e1117),
    surface: rgb(0x141821),
    surface_2: rgb(0x1a1f2a),
    surface_3: rgb(0x222836),
    hover: Color32::from_rgba_premultiplied(11, 11, 11, 11),
    border: rgb(0x1f232b),
    text: rgb(0xeef1f7),
    text_2: rgb(0xaab2c2),
    text_3: rgb(0x6e7789),
    good: rgb(0x34d399),
    warn: rgb(0xfbbf24),
    bad: rgb(0xf87171),
    star: rgb(0xfbbf24),
    accent: None,
    radius: 6,
};

/// Bog's UI: dark bog-wood boards, parchment, moss-green highlights.
const BOG: Palette = Palette {
    bg: rgb(0x110d0a),
    bg_side: rgb(0x110d0a),
    surface: rgb(0x2b2119),
    surface_2: rgb(0x382c23),
    surface_3: rgb(0x4f3b2e),
    hover: Color32::from_rgba_premultiplied(14, 12, 9, 14),
    border: rgb(0x000000),
    text: rgb(0xf1e6d2),
    text_2: rgb(0xc9b89c),
    text_3: rgb(0x8f7c64),
    good: rgb(0x7ed383),
    warn: rgb(0xe8b04a),
    bad: rgb(0xe06c5a),
    star: rgb(0xe8c25a),
    accent: Some(Accent { main: rgb(0x6ec173), second: rgb(0x3f7d4a), text: rgb(0xadf0af) }),
    radius: 0,
};

/// Bog's Winter UI: the same boards, frosted, with icy highlights.
const BOG_WINTER: Palette = Palette {
    text: rgb(0xeef2f4),
    text_2: rgb(0xc6c2b8),
    good: rgb(0x90b8d9),
    accent: Some(Accent { main: rgb(0x90b8d9), second: rgb(0x5f86a8), text: rgb(0xdcdfe1) }),
    ..BOG
};

/// Bog's Fall UI: the same boards, with amber highlights, autumn vines and pumpkins.
const BOG_FALL: Palette = Palette {
    text: rgb(0xf6e7cf),
    good: rgb(0xedbd6a),
    accent: Some(Accent { main: rgb(0xedbd6a), second: rgb(0xc6943e), text: rgb(0xfbdca7) }),
    ..BOG
};

/// (id, name, description) of each skin; its colour choices are in `skin_variants`.
pub const SKINS: [(&str, &str, &str); 2] = [
    ("default", "Playr", "The standard dark look."),
    ("bog", "Bog", "Bog-wood boards and parchment, from Bog's UI packs."),
];

/// The skin a skin id belongs to: "bog_winter" is a colour of "bog".
pub fn skin_family(id: &str) -> &str {
    if id.starts_with("bog") && super::skin::available(id) {
        "bog"
    } else {
        "default"
    }
}

/// Colour choices of a skin that brings its own: (id, name, swatch colour).
pub fn skin_variants(family: &str) -> Vec<(&'static str, &'static str, Color32)> {
    let swatch = |id: &str| palette_for(id).accent.map(|a| a.main).unwrap_or(Color32::GRAY);
    match family {
        "bog" => vec![("bog", "Bog", swatch("bog")), ("bog_winter", "Winter", swatch("bog_winter")), ("bog_fall", "Fall", swatch("bog_fall"))],
        _ => Vec::new(),
    }
}

fn palette_for(skin: &str) -> Palette {
    match skin {
        "bog" => BOG,
        "bog_winter" => BOG_WINTER,
        "bog_fall" => BOG_FALL,
        _ => DEFAULT,
    }
}

thread_local! {
    static PALETTE: Cell<Palette> = const { Cell::new(DEFAULT) };
}

pub fn pal() -> Palette {
    PALETTE.with(|p| p.get())
}

pub fn bg() -> Color32 {
    pal().bg
}
pub fn bg_side() -> Color32 {
    pal().bg_side
}
pub fn surface() -> Color32 {
    pal().surface
}
pub fn surface_2() -> Color32 {
    pal().surface_2
}
pub fn surface_3() -> Color32 {
    pal().surface_3
}
pub fn hover() -> Color32 {
    pal().hover
}
pub fn border() -> Color32 {
    pal().border
}
pub fn text() -> Color32 {
    pal().text
}
pub fn text_2() -> Color32 {
    pal().text_2
}
pub fn text_3() -> Color32 {
    pal().text_3
}
pub fn good() -> Color32 {
    pal().good
}
pub fn warn() -> Color32 {
    pal().warn
}
pub fn bad() -> Color32 {
    pal().bad
}
pub fn star() -> Color32 {
    pal().star
}

/// Corner radius of the current skin.
pub fn radius() -> u8 {
    pal().radius
}

/// The user-picked accent colour.
#[derive(Clone, Copy)]
pub struct Accent {
    pub main: Color32,
    pub second: Color32,
    pub text: Color32,
}

pub const ACCENTS: [(&str, &str); 6] = [
    ("violet", "Violet"),
    ("ember", "Ember"),
    ("ocean", "Ocean"),
    ("forest", "Forest"),
    ("gold", "Gold"),
    ("rose", "Rose"),
];

/// The accent in use: the skin's own, or else the named one.
pub fn accent(name: &str) -> Accent {
    pal().accent.unwrap_or_else(|| accent_named(name))
}

pub fn accent_named(name: &str) -> Accent {
    let (m, s, t) = match name {
        "ember" => (0xf97316, 0xef4444, 0xfdba74),
        "ocean" => (0x0ea5e9, 0x6366f1, 0x7dd3fc),
        "forest" => (0x10b981, 0x14b8a6, 0x6ee7b7),
        "gold" => (0xeab308, 0xf97316, 0xfde047),
        "rose" => (0xf43f5e, 0xa855f7, 0xfda4af),
        _ => (0x8b5cf6, 0xec4899, 0xc4b5fd),
    };
    Accent { main: rgb(m), second: rgb(s), text: rgb(t) }
}

pub fn apply(ctx: &egui::Context, accent_name: &str, skin: &str) {
    // A skin this build has no art for falls back to the plain look.
    let skin = if super::skin::available(skin) { skin } else { "default" };
    let p = palette_for(skin);
    PALETTE.with(|c| c.set(p));
    super::skin::load(ctx, skin);
    let a = accent(accent_name);
    let r = p.radius;
    let skinned = p.accent.is_some();
    ctx.all_styles_mut(|style| {
        style.text_styles = [
            (TextStyle::Heading, FontId::proportional(20.0)),
            (TextStyle::Body, FontId::proportional(13.5)),
            (TextStyle::Monospace, FontId::monospace(12.5)),
            (TextStyle::Button, FontId::proportional(13.5)),
            (TextStyle::Small, FontId::proportional(11.5)),
        ]
        .into();
        style.spacing.item_spacing = egui::vec2(8.0, 5.0);
        style.spacing.button_padding = egui::vec2(9.0, 4.0);
        style.spacing.interact_size.y = 24.0;
        style.spacing.scroll.floating = true;
        style.spacing.scroll.bar_width = 8.0;
        style.animation_time = 0.08;
        let v = &mut style.visuals;
        *v = egui::Visuals::dark();
        v.panel_fill = p.bg;
        v.window_fill = p.surface;
        v.extreme_bg_color = if skinned { rgb(0x1a140f) } else { rgb(0x10131a) };
        v.faint_bg_color = p.surface;
        v.code_bg_color = p.surface_2;
        v.window_stroke = Stroke::new(1.0, p.border);
        v.window_corner_radius = (if skinned { 0 } else { r + 4 }).into();
        v.menu_corner_radius = (if skinned { 0 } else { r + 2 }).into();
        v.selection.bg_fill = a.main.gamma_multiply(0.45);
        v.selection.stroke = Stroke::new(1.0, a.text);
        v.hyperlink_color = a.text;
        v.override_text_color = Some(p.text);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.text_2);
        for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
            w.corner_radius = r.into();
        }
        v.widgets.inactive.weak_bg_fill = p.surface_2;
        v.widgets.inactive.bg_fill = p.surface_2;
        v.widgets.inactive.bg_stroke = Stroke::NONE;
        v.widgets.inactive.fg_stroke = Stroke::new(1.0, p.text_2);
        v.widgets.hovered.weak_bg_fill = p.surface_3;
        v.widgets.hovered.bg_fill = p.surface_3;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, rgb(0x303644));
        v.widgets.hovered.fg_stroke = Stroke::new(1.0, p.text);
        v.widgets.active.weak_bg_fill = a.main.gamma_multiply(0.6);
        v.widgets.active.bg_fill = a.main.gamma_multiply(0.6);
        v.widgets.active.fg_stroke = Stroke::new(1.0, p.text);
        v.widgets.open.weak_bg_fill = p.surface_3;
        if skinned {
            // The packs' buttons: dark wood with a black rim that lights up in the accent.
            v.widgets.inactive.weak_bg_fill = p.surface;
            v.widgets.inactive.bg_fill = p.surface;
            v.widgets.inactive.bg_stroke = Stroke::new(1.0, rgb(0x050403));
            v.widgets.hovered.weak_bg_fill = p.surface;
            v.widgets.hovered.bg_fill = p.surface_2;
            v.widgets.hovered.bg_stroke = Stroke::new(1.0, a.text);
            v.widgets.active.weak_bg_fill = p.surface_3;
            v.widgets.active.bg_fill = a.main;
            v.widgets.active.bg_stroke = Stroke::new(1.0, a.text);
            v.widgets.open.bg_stroke = Stroke::new(1.0, a.text);
            v.selection.bg_fill = a.main.gamma_multiply(0.35);
        }
        v.slider_trailing_fill = true;
        v.striped = false;
        v.popup_shadow = egui::Shadow { offset: [0, 6], blur: 18, spread: 0, color: Color32::from_black_alpha(120) };
        v.window_shadow = egui::Shadow { offset: [0, 10], blur: 30, spread: 0, color: Color32::from_black_alpha(140) };
    });
}

fn read_font(paths: &[&str]) -> Option<(Vec<u8>, String)> {
    paths.iter().find_map(|p| std::fs::read(p).ok().map(|b| (b, p.to_string())))
}

thread_local! {
    /// Which fallback fonts are in: 0 none, 1 Japanese and Korean, 2 Chinese as well.
    static FONT_LEVEL: Cell<u8> = const { Cell::new(0) };
}

/// System fonts: a clean UI font, plus fallbacks so Japanese/Chinese/Korean names show up.
/// Fallback fonts are only loaded when the library actually contains such characters
/// (`level` 1), and the Chinese one only when text turns up that the others can't draw
/// (`ensure_glyphs`).
pub fn install_fonts(ctx: &egui::Context, level: u8) {
    FONT_LEVEL.with(|l| l.set(level));
    let need_cjk = level >= 1;
    let mut fonts = FontDefinitions::default();
    let add = |fonts: &mut FontDefinitions, name: &str, data: Vec<u8>, index: u32, first: bool| {
        let mut fd = FontData::from_owned(data);
        fd.index = index;
        fonts.font_data.insert(name.into(), Arc::new(fd));
        let list = fonts.families.entry(FontFamily::Proportional).or_default();
        if first {
            list.insert(0, name.into());
        } else {
            list.push(name.into());
        }
    };
    #[cfg(windows)]
    let ui_fonts: &[&str] = &["C:\\Windows\\Fonts\\segoeui.ttf"];
    #[cfg(not(windows))]
    let ui_fonts: &[&str] = &[
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
    ];
    if let Some((data, _)) = read_font(ui_fonts) {
        add(&mut fonts, "ui", data, 0, true);
    }
    // Symbols used as icons (♫ ★ ⏵ …) that the UI font may lack.
    #[cfg(windows)]
    let sym_fonts: &[&str] = &["C:\\Windows\\Fonts\\seguisym.ttf"];
    #[cfg(not(windows))]
    let sym_fonts: &[&str] = &["/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", "/usr/share/fonts/TTF/DejaVuSans.ttf"];
    if let Some((data, _)) = read_font(sym_fonts) {
        add(&mut fonts, "symbols", data, 0, false);
    }
    if need_cjk {
        #[cfg(windows)]
        let cjk: &[&str] = &["C:\\Windows\\Fonts\\YuGothM.ttc", "C:\\Windows\\Fonts\\msgothic.ttc", "C:\\Windows\\Fonts\\msyh.ttc"];
        #[cfg(not(windows))]
        let cjk: &[&str] = &[
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
        ];
        if let Some((data, _)) = read_font(cjk) {
            add(&mut fonts, "cjk", data, 0, false);
        }
        #[cfg(windows)]
        if let Some((data, _)) = read_font(&["C:\\Windows\\Fonts\\malgun.ttf"]) {
            add(&mut fonts, "korean", data, 0, false);
        }
    }
    if level >= 2 {
        // Simplified Chinese has characters the Japanese fonts lack.
        #[cfg(windows)]
        let chinese: &[&str] = &["C:\\Windows\\Fonts\\msyh.ttc", "C:\\Windows\\Fonts\\simsun.ttc"];
        #[cfg(not(windows))]
        let chinese: &[&str] = &[
            "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
            "/usr/share/fonts/wenquanyi/wqy-microhei/wqy-microhei.ttc",
            "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
        ];
        if let Some((data, _)) = read_font(chinese) {
            add(&mut fonts, "chinese", data, 0, false);
            // Its glyphs sit lower than the Japanese font's; lifted so mixed lines stay level.
            if let Some(fd) = fonts.font_data.get_mut("chinese") {
                Arc::make_mut(fd).tweak.y_offset_factor = -0.19;
            }
        }
    }
    // Monospace falls back to the proportional fonts for anything it lacks.
    let prop = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let mono = fonts.families.entry(FontFamily::Monospace).or_default();
    for f in prop {
        if !mono.contains(&f) {
            mono.push(f);
        }
    }
    ctx.set_fonts(fonts);
}

/// Makes sure `text` can be drawn: Chinese lyrics on a library of Japanese names need the
/// Chinese font too. Loads the next fallback fonts when characters are missing.
pub fn ensure_glyphs(ctx: &egui::Context, text: &str) {
    let level = FONT_LEVEL.with(|l| l.get());
    if level >= 2 || !has_cjk(std::iter::once(text)) {
        return;
    }
    let font = FontId::proportional(14.0);
    let missing = ctx.fonts_mut(|f| text.chars().filter(|c| is_cjk(*c)).any(|c| !f.has_glyph(&font, c)));
    if missing {
        install_fonts(ctx, level + 1);
    }
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32, 0x3040..=0x30ff | 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xac00..=0xd7af | 0xff00..=0xffef | 0xf900..=0xfaff)
}

/// Does any text use Chinese/Japanese/Korean characters?
pub fn has_cjk<'a>(mut texts: impl Iterator<Item = &'a str>) -> bool {
    texts.any(|t| {
        t.chars().any(|c| {
            matches!(c as u32,
                0x3040..=0x30ff | 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xac00..=0xd7af | 0xff00..=0xffef | 0xf900..=0xfaff)
        })
    })
}
