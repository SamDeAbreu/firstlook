//! Window layout: top bar, data tree (left), plot controls (right), canvas
//! (center), status and stepping bar (bottom).

mod about;
mod axes;
mod bottom_bar;
mod canvas;
mod colorbar;
mod controls;
mod empty;
mod hover;
mod line;
mod notices;
mod top_bar;
mod tree;
pub(crate) mod widgets;

use crate::FirstLookApp;

pub fn show(app: &mut FirstLookApp, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    top_bar::show(app, ui);
    bottom_bar::show(app, ui);
    egui::Panel::left("firstlook_data")
        .resizable(true)
        .default_size(300.0)
        .size_range(200.0..=600.0)
        .frame(widgets::side_frame(ui))
        .show(ui, |ui| tree::show(app, ui));
    if app.plot.is_some() {
        egui::Panel::right("firstlook_controls")
            .resizable(true)
            .default_size(300.0)
            .size_range(240.0..=520.0)
            .frame(widgets::side_frame(ui))
            .show(ui, |ui| controls::show(app, ui));
    }
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(crate::theme::canvas_bg(ui.visuals().dark_mode)))
        .show(ui, |ui| {
            if app.plot.is_some() {
                canvas::show(app, ui);
            } else {
                empty::show(app, ui);
            }
            notices::show(app, ui);
        });
    about::show(app, &ctx);
    widgets::drop_overlay(&ctx);
}
