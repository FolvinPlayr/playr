//! Colours, fonts and the overall egui style.

use egui::{Color32, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle};
use std::sync::Arc;

pub const BG: Color32 = Color32::from_rgb(0x0b, 0x0d, 0x12);
pub const BG_SIDE: Color32 = Color32::from_rgb(0x0e, 0x11, 0x17);
pub const SURFACE: Color32 = Color32::from_rgb(0x14, 0x18, 0x21);
pub const SURFACE_2: Color32 = Color32::from_rgb(0x1a, 0x1f, 0x2a);
pub const SURFACE_3: Color32 = Color32::from_rgb(0x22, 0x28, 0x36);
pub const HOVER: Color32 = Color32::from_rgba_premultiplied(11, 11, 11, 11);
pub const BORDER: Color32 = Color32::from_rgb(0x1f, 0x23, 0x2b);
pub const TEXT: Color32 = Color32::from_rgb(0xee, 0xf1, 0xf7);
pub const TEXT_2: Color32 = Color32::from_rgb(0xaa, 0xb2, 0xc2);
pub const TEXT_3: Color32 = Color32::from_rgb(0x6e, 0x77, 0x89);
pub const GOOD: Color32 = Color32::from_rgb(0x34, 0xd3, 0x99);
pub const WARN: Color32 = Color32::from_rgb(0xfb, 0xbf, 0x24);
pub const BAD: Color32 = Color32::from_rgb(0xf8, 0x71, 0x71);
pub const STAR: Color32 = Color32::from_rgb(0xfb, 0xbf, 0x24);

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

pub fn accent(name: &str) -> Accent {
    let (m, s, t) = match name {
        "ember" => (0xf97316, 0xef4444, 0xfdba74),
        "ocean" => (0x0ea5e9, 0x6366f1, 0x7dd3fc),
        "forest" => (0x10b981, 0x14b8a6, 0x6ee7b7),
        "gold" => (0xeab308, 0xf97316, 0xfde047),
        "rose" => (0xf43f5e, 0xa855f7, 0xfda4af),
        _ => (0x8b5cf6, 0xec4899, 0xc4b5fd),
    };
    let c = |v: u32| Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8);
    Accent { main: c(m), second: c(s), text: c(t) }
}

/// Corner radius for the chosen corner style.
pub fn radius(shape: &str) -> u8 {
    match shape {
        "soft" => 4,
        "sharp" => 2,
        "square" => 0,
        _ => 6,
    }
}

pub fn apply(ctx: &egui::Context, accent_name: &str, shape: &str) {
    let a = accent(accent_name);
    let r = radius(shape);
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
        v.panel_fill = BG;
        v.window_fill = SURFACE;
        v.extreme_bg_color = Color32::from_rgb(0x10, 0x13, 0x1a);
        v.faint_bg_color = SURFACE;
        v.code_bg_color = SURFACE_2;
        v.window_stroke = Stroke::new(1.0, BORDER);
        v.window_corner_radius = (r + 4).into();
        v.menu_corner_radius = (r + 2).into();
        v.selection.bg_fill = a.main.gamma_multiply(0.45);
        v.selection.stroke = Stroke::new(1.0, a.text);
        v.hyperlink_color = a.text;
        v.override_text_color = Some(TEXT);
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER);
        v.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_2);
        for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
            w.corner_radius = r.into();
        }
        v.widgets.inactive.weak_bg_fill = SURFACE_2;
        v.widgets.inactive.bg_fill = SURFACE_2;
        v.widgets.inactive.bg_stroke = Stroke::NONE;
        v.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT_2);
        v.widgets.hovered.weak_bg_fill = SURFACE_3;
        v.widgets.hovered.bg_fill = SURFACE_3;
        v.widgets.hovered.bg_stroke = Stroke::new(1.0, Color32::from_rgb(0x30, 0x36, 0x44));
        v.widgets.hovered.fg_stroke = Stroke::new(1.0, TEXT);
        v.widgets.active.weak_bg_fill = a.main.gamma_multiply(0.6);
        v.widgets.active.bg_fill = a.main.gamma_multiply(0.6);
        v.widgets.active.fg_stroke = Stroke::new(1.0, TEXT);
        v.widgets.open.weak_bg_fill = SURFACE_3;
        v.slider_trailing_fill = true;
        v.striped = false;
        v.popup_shadow = egui::Shadow { offset: [0, 6], blur: 18, spread: 0, color: Color32::from_black_alpha(120) };
        v.window_shadow = egui::Shadow { offset: [0, 10], blur: 30, spread: 0, color: Color32::from_black_alpha(140) };
    });
}

fn read_font(paths: &[&str]) -> Option<(Vec<u8>, String)> {
    paths.iter().find_map(|p| std::fs::read(p).ok().map(|b| (b, p.to_string())))
}

/// System fonts: a clean UI font, plus fallbacks so Japanese/Chinese/Korean names show up.
/// Fallback fonts are only loaded when the library actually contains such characters.
pub fn install_fonts(ctx: &egui::Context, need_cjk: bool) {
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

/// Does any text use Chinese/Japanese/Korean characters?
pub fn has_cjk<'a>(mut texts: impl Iterator<Item = &'a str>) -> bool {
    texts.any(|t| {
        t.chars().any(|c| {
            matches!(c as u32,
                0x3040..=0x30ff | 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xac00..=0xd7af | 0xff00..=0xffef | 0xf900..=0xfaff)
        })
    })
}
