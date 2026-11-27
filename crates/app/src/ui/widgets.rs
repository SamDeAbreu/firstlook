//! Small shared widgets and frames.

use egui::{Color32, CornerRadius, Frame, Margin, RichText, Stroke, Ui};

pub fn side_frame(ui: &Ui) -> Frame {
    Frame::new()
        .fill(ui.visuals().panel_fill)
        .inner_margin(Margin::symmetric(10, 8))
        .stroke(Stroke::new(
            1.0,
            ui.visuals().widgets.noninteractive.bg_stroke.color,
        ))
}

/// A section header like Octant's panel headers: small caps, dim.
pub fn section(ui: &mut Ui, title: &str, default_open: bool, add: impl FnOnce(&mut Ui)) {
    let id = ui.make_persistent_id(("section", title));
    egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, default_open)
        .show_header(ui, |ui| {
            ui.label(RichText::new(title).strong().size(13.0));
        })
        .body(|ui| {
            ui.add_space(2.0);
            add(ui);
            ui.add_space(4.0);
        });
}

/// Small rounded badge (e.g. dtype, format).
pub fn badge(ui: &mut Ui, text: &str, tooltip: &str) {
    let fill = if ui.visuals().dark_mode {
        Color32::from_rgb(0x26, 0x2A, 0x2F)
    } else {
        Color32::from_rgb(0xE1, 0xE5, 0xEA)
    };
    Frame::new()
        .fill(fill)
        .corner_radius(CornerRadius::same(4))
        .inner_margin(Margin::symmetric(5, 1))
        .show(ui, |ui| {
            ui.label(
                RichText::new(text)
                    .size(10.5)
                    .color(ui.visuals().weak_text_color()),
            );
        })
        .response
        .on_hover_text(tooltip);
}

/// Key–value row in a two-column grid.
pub fn kv(ui: &mut Ui, key: &str, value: impl Into<egui::WidgetText>) {
    ui.label(RichText::new(key).color(ui.visuals().weak_text_color()));
    ui.add(egui::Label::new(value).wrap().selectable(true));
    ui.end_row();
}

/// Full-window overlay while files are dragged over the window.
pub fn drop_overlay(ctx: &egui::Context) {
    let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
    if !hovering {
        return;
    }
    let rect = ctx.content_rect();
    let painter = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::unique("drop"),
    ));
    painter.rect_filled(rect, 0.0, Color32::from_black_alpha(170));
    let inner = rect.shrink(24.0);
    painter.rect_stroke(
        inner,
        12.0,
        Stroke::new(2.0, crate::theme::ACCENT_LIGHT),
        egui::StrokeKind::Inside,
    );
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        "Drop NetCDF or HDF5 files to open them",
        egui::FontId::proportional(22.0),
        Color32::WHITE,
    );
}

/// Human-readable byte size.
pub fn bytes(n: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KB", "MB", "GB", "TB", "PB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}
