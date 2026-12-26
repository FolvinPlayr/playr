//! Colours, fonts and the overall egui style.

use egui::{Color32, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle};
use std::cell::Cell;
use std::sync::Arc;

const fn rgb(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

pub const fn bg() -> Color32 {
    rgb(0x0b0d12)
}
pub const fn bg_side() -> Color32 {
    rgb(0x0e1117)
}
pub const fn surface() -> Color32 {
    rgb(0x141821)
}
pub const fn surface_2() -> Color32 {
    rgb(0x1a1f2a)
}
pub const fn surface_3() -> Color32 {
    rgb(0x222836)
}
pub const fn hover() -> Color32 {
    Color32::from_rgba_premultiplied(11, 11, 11, 11)
}
pub const fn border() -> Color32 {
    rgb(0x1f232b)
}
pub const fn text() -> Color32 {
    rgb(0xeef1f7)
}
pub const fn text_2() -> Color32 {
    rgb(0xaab2c2)
}
pub const fn text_3() -> Color32 {
    rgb(0x6e7789)
}
pub const fn good() -> Color32 {
    rgb(0x34d399)
}
pub const fn warn() -> Color32 {
    rgb(0xfbbf24)
}
pub const fn bad() -> Color32 {
    rgb(0xf87171)
}
pub const fn star() -> Color32 {
    rgb(0xfbbf24)
}

/// Corner radius of pictures, buttons and boxes.
pub const fn radius() -> u8 {
    6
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

/// An accent by its name in the settings.
pub fn accent(name: &str) -> Accent {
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

pub fn apply(ctx: &egui::Context, accent_name: &str) {
    let a = accent(accent_name);
    let r = radius();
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
        v.panel_fill = bg();
        v.window_fill = surface();
        v.extreme_bg_color = rgb(0x10131a);
        v.faint_bg_color = surface();
        v.code_bg_color = surface_2();
        v.window_stroke = Stroke::new(1.0, border());
        v.window_corner_radius = (r + 4).into();
        v.menu_corner_radius = (r + 2).into();
        v.selection.bg_fill = a.main.gamma_multiply(0.45);
        v.selection.stroke = Stroke::new(1.0, a.text);
        v.hyperlink_color = a.text;
        v.override_text_color = Some(text());
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, border());
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, text_2());
        for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
            w.corner_radius = r.into();
        }
        v.widgets.inactive.weak_bg_fill = surface_2();
        v.widgets.inactive.bg_fill = surface_2();
        v.widgets.inactive.bg_stroke = Stroke::NONE;
        v.widgets.inactive.fg_stroke = Stroke::new(1.0, text_2());
        v.widgets.hovered.weak_bg_fill = surface_3();
        v.widgets.hovered.bg_fill = surface_3();
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, rgb(0x303644));
        v.widgets.hovered.fg_stroke = Stroke::new(1.0, text());
        v.widgets.active.weak_bg_fill = a.main.gamma_multiply(0.6);
        v.widgets.active.bg_fill = a.main.gamma_multiply(0.6);
        v.widgets.active.fg_stroke = Stroke::new(1.0, text());
        v.widgets.open.weak_bg_fill = surface_3();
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
