//! Makes the app look at home on each system: the system's own fonts,
//! its accent colour, light or dark following the system setting, and
//! spacing and corner rounding closer to native controls.

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle,
    Theme, ThemePreference, Visuals,
};

/// System font files to try, best first: (proportional, monospace).
#[cfg(target_os = "macos")]
const FONTS: (&[&str], &[&str]) = (
    &[
        "/System/Library/Fonts/SFNS.ttf",
        "/System/Library/Fonts/Helvetica.ttc",
    ],
    &[
        "/System/Library/Fonts/SFNSMono.ttf",
        "/System/Library/Fonts/Menlo.ttc",
    ],
);
#[cfg(windows)]
const FONTS: (&[&str], &[&str]) = (
    &["C:\\Windows\\Fonts\\segoeui.ttf"],
    &[
        "C:\\Windows\\Fonts\\CascadiaMono.ttf",
        "C:\\Windows\\Fonts\\consola.ttf",
    ],
);
#[cfg(not(any(target_os = "macos", windows)))]
const FONTS: (&[&str], &[&str]) = (
    &[
        "/usr/share/fonts/opentype/inter/Inter-Regular.otf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ],
    &[
        "/usr/share/fonts/truetype/jetbrains-mono/JetBrainsMono-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
    ],
);

/// The system's accent colour for selections, in light and dark mode.
#[cfg(target_os = "macos")]
const ACCENT: (Color32, Color32) = (
    Color32::from_rgb(0, 122, 255),
    Color32::from_rgb(10, 132, 255),
);
#[cfg(not(target_os = "macos"))]
const ACCENT: (Color32, Color32) = (
    Color32::from_rgb(0, 103, 192),
    Color32::from_rgb(0, 120, 212),
);

pub fn apply(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
    ctx.set_theme(ThemePreference::System);
    ctx.all_styles_mut(|style| {
        style.text_styles = [
            (TextStyle::Small, FontId::proportional(11.0)),
            (TextStyle::Body, FontId::proportional(13.0)),
            (TextStyle::Button, FontId::proportional(13.0)),
            (TextStyle::Heading, FontId::proportional(17.0)),
            (TextStyle::Monospace, FontId::monospace(12.5)),
        ]
        .into();
        let s = &mut style.spacing;
        s.item_spacing = egui::vec2(8.0, 6.0);
        s.button_padding = egui::vec2(9.0, 3.0);
        s.interact_size.y = 22.0;
        s.menu_margin = egui::Margin::same(6);
    });
    ctx.style_mut_of(Theme::Light, |s| light(&mut s.visuals));
    ctx.style_mut_of(Theme::Dark, |s| dark(&mut s.visuals));
}

/// The system fonts first, then egui's own (which cover symbols and emoji).
fn fonts() -> FontDefinitions {
    let mut defs = FontDefinitions::default();
    for (family, files, name) in [
        (FontFamily::Proportional, FONTS.0, "system-ui"),
        (FontFamily::Monospace, FONTS.1, "system-mono"),
    ] {
        if let Some(data) = first_font(files) {
            defs.font_data.insert(name.into(), data.into());
            defs.families
                .entry(family)
                .or_default()
                .insert(0, name.into());
        }
    }
    defs
}

fn first_font(files: &[&str]) -> Option<FontData> {
    files
        .iter()
        .find_map(|f| std::fs::read(f).ok())
        .map(FontData::from_owned)
}

fn rounding(v: &mut Visuals) {
    let r = CornerRadius::same(5);
    for w in [
        &mut v.widgets.noninteractive,
        &mut v.widgets.inactive,
        &mut v.widgets.hovered,
        &mut v.widgets.active,
        &mut v.widgets.open,
    ] {
        w.corner_radius = r;
        w.expansion = 0.0;
    }
    v.window_corner_radius = CornerRadius::same(10);
    v.menu_corner_radius = CornerRadius::same(8);
}

fn light(v: &mut Visuals) {
    rounding(v);
    let gray = |n| Color32::from_gray(n);
    v.panel_fill = gray(246);
    v.window_fill = gray(250);
    v.extreme_bg_color = Color32::WHITE;
    v.faint_bg_color = gray(242);
    v.selection.bg_fill = ACCENT.0;
    v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    v.hyperlink_color = ACCENT.0;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, gray(222));
    v.widgets.inactive.weak_bg_fill = Color32::WHITE;
    v.widgets.inactive.bg_fill = gray(232);
    v.widgets.inactive.bg_stroke = Stroke::new(1.0, gray(208));
    v.widgets.hovered.weak_bg_fill = gray(240);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0, gray(190));
    v.widgets.active.weak_bg_fill = gray(224);
    v.widgets.active.bg_stroke = Stroke::new(1.0, gray(180));
}

fn dark(v: &mut Visuals) {
    rounding(v);
    let gray = |n| Color32::from_gray(n);
    v.panel_fill = gray(38);
    v.window_fill = gray(44);
    v.extreme_bg_color = gray(30);
    v.faint_bg_color = gray(46);
    v.selection.bg_fill = ACCENT.1;
    v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
    v.hyperlink_color = Color32::from_rgb(100, 170, 255);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, gray(58));
    v.widgets.inactive.weak_bg_fill = gray(72);
    v.widgets.inactive.bg_fill = gray(64);
    v.widgets.inactive.bg_stroke = Stroke::NONE;
    v.widgets.hovered.weak_bg_fill = gray(86);
    v.widgets.hovered.bg_stroke = Stroke::NONE;
    v.widgets.active.weak_bg_fill = gray(100);
    v.widgets.active.bg_stroke = Stroke::NONE;
}
