//! The Export dialog.

use crate::FirstLookApp;
use crate::export::{ImageFormat, Target};
use egui::RichText;

pub fn dialog(app: &mut FirstLookApp, ctx: &egui::Context) {
    let Some(mut d) = app.export_dialog.take() else {
        return;
    };
    let mut open = true;
    let mut go = false;
    egui::Window::new("Export")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(380.0)
        .anchor(egui::Align2::CENTER_TOP, [0.0, 60.0])
        .show(ctx, |ui| {
            ui.label(RichText::new("Image").strong());
            ui.horizontal(|ui| {
                ui.radio_value(&mut d.whole_view, false, "The focused pane");
                ui.radio_value(&mut d.whole_view, true, "The whole view (every pane)");
            });
            ui.horizontal_wrapped(|ui| {
                for f in ImageFormat::ALL {
                    ui.radio_value(&mut d.format, f, f.label());
                }
            });
            ui.label(
                RichText::new(if d.format.vector() {
                    "Axes, text, lines, coastlines, colorbars and annotations are vectors; the data itself is embedded as an image at screen resolution."
                } else {
                    "At screen resolution; maximize the pane (Ctrl+M) or enlarge the window for more pixels."
                })
                .weak()
                .small(),
            );
            ui.add_space(6.0);
            if ui.button(RichText::new("Save…").strong()).clicked() {
                go = true;
            }
        });
    if go {
        let target = if d.whole_view {
            Target::All
        } else {
            match app.focused {
                Some(p) => Target::Pane(p),
                None => Target::All,
            }
        };
        let name = format!("firstlook.{}", d.format.ext());
        app.save_dialog(
            crate::SaveKind::Image {
                target,
                format: d.format,
            },
            "Export image",
            &name,
            &[(d.format.label(), &[d.format.ext()])],
        );
        app.last_export = d.clone();
        return;
    }
    if open {
        app.export_dialog = Some(d);
    }
}

/// Open the dialog with the last choices.
pub fn open(app: &mut FirstLookApp) {
    app.export_dialog = Some(app.last_export.clone());
}
