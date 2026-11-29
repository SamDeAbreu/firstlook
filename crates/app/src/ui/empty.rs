//! What the canvas shows before anything is plotted.

use crate::FirstLookApp;
use crate::icons::{self, Icon};
use egui::{RichText, Ui};
use std::path::PathBuf;

pub fn show(app: &mut FirstLookApp, ui: &mut Ui) {
    let rect = ui.available_rect_before_wrap();
    let w = 440.0f32.min(rect.width() - 32.0);
    let top = rect.top() + (rect.height() * 0.18).max(24.0);
    let area = egui::Rect::from_min_size(
        egui::pos2(rect.center().x - w / 2.0, top),
        egui::vec2(w, rect.bottom() - top),
    );
    ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
        ui.vertical_centered(|ui| {
            icons::inline(ui, Icon::Logo, 72.0, ui.visuals().strong_text_color());
            ui.add_space(8.0);
            ui.label(RichText::new("FirstLook").size(30.0).color(ui.visuals().strong_text_color()));
            ui.label(RichText::new("Fast views of NetCDF and HDF5 data").weak());
            ui.add_space(18.0);
            if !app.datasets.is_empty() {
                ui.label("Pick a variable in the Data panel to plot it.");
                ui.add_space(10.0);
            }
            #[cfg(target_arch = "wasm32")]
            ui.label("Pick a file under Files on the server, in the Data panel.");
            #[cfg(not(target_arch = "wasm32"))]
            {
                if ui
                    .add(egui::Button::new(RichText::new("Open files…").size(15.0)).min_size(egui::vec2(180.0, 34.0)))
                    .on_hover_text("Ctrl+O")
                    .clicked()
                {
                    app.open_dialog(ui.ctx());
                }
                ui.add_space(6.0);
                ui.label(RichText::new("or drop .nc / .h5 files anywhere on this window").weak().small());
            }
            ui.add_space(22.0);
            if !app.settings.recent.is_empty() {
                ui.label(RichText::new("Recent").strong());
                ui.add_space(4.0);
                let mut open = None;
                for p in app.settings.recent.iter().take(6) {
                    let path = std::path::Path::new(p);
                    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.clone());
                    let parent = path.parent().map(|d| d.display().to_string()).unwrap_or_default();
                    if ui.link(name).on_hover_text(p).clicked() {
                        open = Some(p.clone());
                    }
                    ui.label(RichText::new(parent).weak().small());
                }
                if let Some(p) = open {
                    app.open_path(PathBuf::from(p));
                }
            }
            ui.add_space(22.0);
            ui.label(RichText::new("Tips: scroll to zoom, drag to pan, double-click or R to reset, Left/Right arrows to step through time.").weak().small());
        });
    });
}
