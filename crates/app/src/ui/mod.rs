//! Window layout: top bar, data tree (left), plot controls (right), canvas
//! (center), status and stepping bar (bottom).

mod about;
pub(crate) mod axes;
mod bottom_bar;
mod colorbar;
pub(crate) mod controls;
mod empty;
#[cfg(not(target_arch = "wasm32"))]
mod export_ui;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod file_browser;
pub(crate) mod geo_view;
mod hover;
pub(crate) mod layout;
pub(crate) mod line_view;
pub(crate) mod map_view;
pub(crate) mod mesh_view;
mod notices;
pub(crate) mod pointer;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod remote_ui;
pub(crate) mod scene_view;
pub(crate) mod tools;
mod top_bar;
mod tree;
pub(crate) mod vectors;
pub(crate) mod widgets;

use crate::FirstLookApp;

pub fn show(app: &mut FirstLookApp, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    top_bar::show(app, ui);
    bottom_bar::show(app, ui);
    if app.settings.show_data {
        egui::Panel::left("firstlook_data")
            .resizable(true)
            .default_size(300.0)
            .size_range(150.0..=700.0)
            .frame(widgets::side_frame(ui))
            .show(ui, |ui| tree::show(app, ui));
    }
    let figure_mode = app.mode == crate::Mode::Figure;
    let has_content = !matches!(
        app.focused_pane().map(|e| &e.pane),
        None | Some(crate::panes::Pane::Empty)
    ) || app.view_pane_ids().len() > 1;
    if (has_content || figure_mode) && app.settings.show_controls {
        egui::Panel::right("firstlook_controls")
            .resizable(true)
            .default_size(300.0)
            .size_range(200.0..=600.0)
            .frame(widgets::side_frame(ui))
            .show(ui, |ui| {
                if figure_mode {
                    band(ui, "On the page", "placement, labels, axes, style");
                    egui::ScrollArea::vertical()
                        .id_salt("fig_panel_controls")
                        .max_height(ui.available_height() * 0.6)
                        .show(ui, |ui| crate::figure::ui::panel_controls(app, ui));
                    ui.add_space(10.0);
                    band(
                        ui,
                        "Data in the panel",
                        "variable, colormap, slices, series",
                    );
                }
                controls::show(app, ui)
            });
    }
    if figure_mode {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(crate::theme::canvas_bg(ui.visuals().dark_mode)))
            .show(ui, |ui| {
                crate::figure::ui::show(app, ui);
                app.canvas_rect = Some((ui.max_rect(), ui.layer_id()));
                notices::show(app, ui);
            });
    } else {
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(crate::theme::canvas_bg(ui.visuals().dark_mode)))
            .show(ui, |ui| {
                if !app.has_content() {
                    empty::show(app, ui);
                } else {
                    let time_cursor = app.time_cursor().and_then(|c| c.date);
                    let figure_tabs = app.figure_tab_names();
                    let view_panes = app.view_pane_ids();
                    let mut pointer_out = None;
                    let mut shell = layout::Shell {
                        panes: &mut app.panes,
                        store: &mut app.store,
                        colormaps: &app.colormaps,
                        settings: &app.settings,
                        requests: &mut app.requests,
                        actions: &mut app.actions,
                        hover: &mut app.hover,
                        picker: &mut app.picker,
                        focused: app.focused,
                        maximized: app.maximized,
                        annotations: &app.annotations,
                        exporting: app.exporting,
                        rects: &mut app.pane_rects,
                        has_data: !app.datasets.is_empty(),
                        playing: app.playback.map(|p| p.pane),
                        looping: app.settings.play_loop,
                        remote: app
                            .datasets
                            .iter()
                            .filter(|d| d.source.is_remote())
                            .map(|d| d.id)
                            .collect(),
                        time_cursor,
                        figure_tabs,
                        view_panes,
                        pointer: app.pointer.clone(),
                        pointer_out: &mut pointer_out,
                    };
                    app.tree.ui(&mut shell, ui);
                    // The other linked panes follow the pointer next frame.
                    if app.pointer != pointer_out {
                        app.pointer = pointer_out;
                        ui.ctx().request_repaint();
                    }
                }
                app.canvas_rect = Some((ui.max_rect(), ui.layer_id()));
                if !app.exporting {
                    notices::show(app, ui);
                }
            });
    }
    about::show(app, &ctx);
    crate::derive::dialog(app, &ctx);
    crate::save_derived::show(app, &ctx);
    #[cfg(not(target_arch = "wasm32"))]
    export_ui::dialog(app, &ctx);
    #[cfg(not(target_arch = "wasm32"))]
    crate::figure::render::dialog(app, &ctx);
    #[cfg(not(target_arch = "wasm32"))]
    {
        remote_ui::connect_dialog(app, &ctx);
        remote_ui::browser(app, &ctx);
        remote_ui::prompts(app, &ctx);
        file_browser::show(app, &ctx);
    }
    widgets::drop_overlay(&ctx);
}

/// A tinted heading strip that separates the two halves of the right panel
/// in Figure mode (how a panel sits on the page; what data it shows).
fn band(ui: &mut egui::Ui, title: &str, what: &str) {
    let dark = ui.visuals().dark_mode;
    let accent = if dark {
        crate::theme::ACCENT_LIGHT
    } else {
        crate::theme::ACCENT
    };
    egui::Frame::new()
        .fill(accent.gamma_multiply(if dark { 0.22 } else { 0.12 }))
        .stroke(egui::Stroke::new(1.0, accent.gamma_multiply(0.6)))
        .corner_radius(4.0)
        .inner_margin(egui::Margin::symmetric(8, 5))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(title)
                        .strong()
                        .color(ui.visuals().strong_text_color()),
                );
                ui.label(egui::RichText::new(what).small().weak());
            });
        });
    ui.add_space(4.0);
}
