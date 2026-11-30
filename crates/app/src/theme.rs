//! Dark (default) and light visuals.
//!
//! The dark palette is adapted from Octant's `src/ui/theme.rs`
//! (https://github.com/ndvis/octant, MIT OR Apache-2.0): egui's brightness
//! levels moved onto one cool hue. See NOTICE.

use egui::{Color32, Stroke, Theme, Visuals};

pub const DARK_PANEL: Color32 = Color32::from_rgb(0x12, 0x14, 0x16);
pub const DARK_WINDOW: Color32 = Color32::from_rgb(0x19, 0x1B, 0x1D);
pub const DARK_STROKE: Color32 = Color32::from_rgb(0x2A, 0x2E, 0x33);
const DARK_EXTREME: Color32 = Color32::from_rgb(0x0C, 0x0E, 0x10);
const DARK_TEXT: Color32 = Color32::from_rgb(0x8D, 0x92, 0x98);
const DARK_BUTTON_TEXT: Color32 = Color32::from_rgb(0xC9, 0xCC, 0xD0);
const DARK_HOVER_TEXT: Color32 = Color32::from_rgb(0xDD, 0xE0, 0xE3);
const DARK_STRONG_TEXT: Color32 = Color32::from_rgb(0xE6, 0xE8, 0xEB);

/// Accent for selections and active toggles.
pub const ACCENT: Color32 = Color32::from_rgb(0x0B, 0x63, 0x8C);
pub const ACCENT_LIGHT: Color32 = Color32::from_rgb(0x2D, 0x8C, 0xC4);

/// A font for figures: egui family name, real family, weight and slant.
pub struct FigFont {
    pub name: &'static str,
    pub family: &'static str,
    pub bold: bool,
    pub italic: bool,
    pub data: &'static [u8],
}

macro_rules! fig_font {
    ($name:expr, $family:expr, $bold:expr, $italic:expr, $file:expr) => {
        FigFont {
            name: $name,
            family: $family,
            bold: $bold,
            italic: $italic,
            data: include_bytes!(concat!("../assets/fonts/", $file)),
        }
    };
}

/// CMU Serif's license, written beside Python exports that use it.
pub const CMU_LICENSE: &str = include_str!("../assets/fonts/LICENSE-CMU.txt");

/// DejaVu Sans, shared by the matplotlib-style figures and the symbol
/// fallback (included once).
const DEJAVU_SANS: &[u8] = include_bytes!("../assets/fonts/DejaVuSans.ttf");

/// Fonts for figures: Liberation Sans and Serif (metric-compatible with
/// Arial and Times New Roman), SIL Open Font License 1.1, see
/// `assets/fonts/LICENSE-Liberation.txt`; DejaVu Sans as matplotlib ships
/// it (its default font), Bitstream Vera license, see
/// `LICENSE-DejaVu.txt`; and CMU Serif (Computer Modern, the LaTeX look),
/// SIL Open Font License 1.1, see `LICENSE-CMU.txt`.
pub const FIGURE_FONTS: [FigFont; 12] = [
    fig_font!(
        "fig-sans",
        "Liberation Sans",
        false,
        false,
        "LiberationSans-Regular.ttf"
    ),
    fig_font!(
        "fig-sans-bold",
        "Liberation Sans",
        true,
        false,
        "LiberationSans-Bold.ttf"
    ),
    fig_font!(
        "fig-sans-italic",
        "Liberation Sans",
        false,
        true,
        "LiberationSans-Italic.ttf"
    ),
    fig_font!(
        "fig-serif",
        "Liberation Serif",
        false,
        false,
        "LiberationSerif-Regular.ttf"
    ),
    fig_font!(
        "fig-serif-bold",
        "Liberation Serif",
        true,
        false,
        "LiberationSerif-Bold.ttf"
    ),
    fig_font!(
        "fig-serif-italic",
        "Liberation Serif",
        false,
        true,
        "LiberationSerif-Italic.ttf"
    ),
    FigFont {
        name: "fig-dejavu",
        family: "DejaVu Sans",
        bold: false,
        italic: false,
        data: DEJAVU_SANS,
    },
    fig_font!(
        "fig-dejavu-bold",
        "DejaVu Sans",
        true,
        false,
        "DejaVuSans-Bold.ttf"
    ),
    fig_font!(
        "fig-dejavu-italic",
        "DejaVu Sans",
        false,
        true,
        "DejaVuSans-Oblique.ttf"
    ),
    fig_font!("fig-cm", "CMU Serif", false, false, "CMUSerif-Roman.ttf"),
    fig_font!("fig-cm-bold", "CMU Serif", true, false, "CMUSerif-Bold.ttf"),
    fig_font!(
        "fig-cm-italic",
        "CMU Serif",
        false,
        true,
        "CMUSerif-Italic.ttf"
    ),
];

/// Math symbols Liberation lacks (∇, ∘, ⟨⟩, …): DejaVu Sans, Bitstream
/// Vera license; see `assets/fonts/LICENSE-DejaVu.txt`.
pub const SYMBOL_FONT: FigFont = FigFont {
    name: "fig-symbols",
    family: "DejaVu Sans",
    bold: false,
    italic: false,
    data: DEJAVU_SANS,
};

/// egui's fonts plus the figure fonts, each a family of its own (with the
/// symbol font and the default fonts behind it for missing glyphs).
pub fn fonts() -> egui::FontDefinitions {
    let mut defs = egui::FontDefinitions::default();
    let fallback = defs
        .families
        .get(&egui::FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    defs.font_data.insert(
        SYMBOL_FONT.name.to_string(),
        std::sync::Arc::new(egui::FontData::from_static(SYMBOL_FONT.data)),
    );
    for f in &FIGURE_FONTS {
        defs.font_data.insert(
            f.name.to_string(),
            std::sync::Arc::new(egui::FontData::from_static(f.data)),
        );
        let mut family = vec![f.name.to_string(), SYMBOL_FONT.name.to_string()];
        family.extend(fallback.iter().cloned());
        defs.families
            .insert(egui::FontFamily::Name(f.name.into()), family);
    }
    defs
}

pub fn install(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
    ctx.style_mut_of(Theme::Dark, |s| {
        s.visuals = dark();
        common(s);
    });
    ctx.style_mut_of(Theme::Light, |s| {
        s.visuals = light();
        common(s);
    });
}

fn common(style: &mut egui::Style) {
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(8.0, 3.0);
    style.spacing.interact_size.y = 22.0;
    style.spacing.slider_width = 150.0;
    style.spacing.combo_width = 150.0;
    style.interaction.tooltip_delay = 0.35;
    style.animation_time = 0.12;
}

pub fn dark() -> Visuals {
    let mut v = Visuals::dark();
    v.panel_fill = DARK_PANEL;
    v.window_fill = DARK_WINDOW;
    v.window_stroke.color = DARK_STROKE;
    v.extreme_bg_color = DARK_EXTREME;
    v.faint_bg_color = Color32::from_rgb(0x16, 0x18, 0x1B);
    v.selection.bg_fill = ACCENT;
    v.selection.stroke = Stroke::new(1.0, DARK_STRONG_TEXT);
    v.hyperlink_color = ACCENT_LIGHT;
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = DARK_WINDOW;
    w.noninteractive.weak_bg_fill = DARK_WINDOW;
    w.noninteractive.bg_stroke.color = DARK_STROKE;
    w.noninteractive.fg_stroke.color = DARK_TEXT;
    w.inactive.weak_bg_fill = Color32::from_rgb(0x2F, 0x32, 0x36);
    w.inactive.bg_fill = Color32::from_rgb(0x39, 0x3C, 0x40);
    w.inactive.fg_stroke.color = DARK_BUTTON_TEXT;
    w.hovered.weak_bg_fill = Color32::from_rgb(0x3D, 0x40, 0x44);
    w.hovered.bg_fill = Color32::from_rgb(0x43, 0x46, 0x4B);
    w.hovered.fg_stroke.color = DARK_HOVER_TEXT;
    w.active.weak_bg_fill = Color32::from_rgb(0x25, 0x28, 0x2C);
    w.active.bg_fill = Color32::from_rgb(0x34, 0x37, 0x3B);
    w.active.fg_stroke.color = DARK_STRONG_TEXT;
    w.open.weak_bg_fill = Color32::from_rgb(0x2A, 0x2D, 0x31);
    w.open.bg_fill = DARK_WINDOW;
    w.open.bg_stroke.color = DARK_STROKE;
    w.open.fg_stroke.color = DARK_BUTTON_TEXT;
    v
}

pub fn light() -> Visuals {
    let mut v = Visuals::light();
    v.panel_fill = Color32::from_rgb(0xF4, 0xF5, 0xF7);
    v.window_fill = Color32::from_rgb(0xFB, 0xFB, 0xFC);
    v.window_stroke.color = Color32::from_rgb(0xD6, 0xD9, 0xDE);
    v.extreme_bg_color = Color32::WHITE;
    v.faint_bg_color = Color32::from_rgb(0xEC, 0xEE, 0xF1);
    v.selection.bg_fill = Color32::from_rgb(0xC6, 0xE2, 0xF2);
    v.selection.stroke = Stroke::new(1.0, Color32::from_rgb(0x0B, 0x4F, 0x70));
    v.hyperlink_color = ACCENT;
    v.widgets.noninteractive.bg_stroke.color = Color32::from_rgb(0xDC, 0xDF, 0xE4);
    v
}

/// The canvas background behind plots.
pub fn canvas_bg(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(0x0F, 0x11, 0x13)
    } else {
        Color32::from_rgb(0xE9, 0xEB, 0xEE)
    }
}

/// Translucent card fill for floating canvas overlays (hover card, colorbar).
pub fn card_fill(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgba_unmultiplied(0x19, 0x1B, 0x1D, 235)
    } else {
        Color32::from_rgba_unmultiplied(0xFB, 0xFB, 0xFC, 240)
    }
}

/// Small pill behind axis tick labels on the canvas.
pub fn pill_fill(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgba_unmultiplied(0x12, 0x14, 0x16, 215)
    } else {
        Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 225)
    }
}

pub fn weak_text(ui: &egui::Ui) -> Color32 {
    ui.visuals().weak_text_color()
}

pub fn strong_text(ui: &egui::Ui) -> Color32 {
    ui.visuals().strong_text_color()
}
