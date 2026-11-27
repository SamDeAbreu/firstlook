//! Top bar: brand, Open / Recent / path field on the left; theme and About
//! on the right.

use crate::FirstLookApp;
use crate::icons::{self, Icon};
use egui::{RichText, Ui};
use std::path::PathBuf;

pub fn show(app: &mut FirstLookApp, root: &mut Ui) {
    egui::Panel::top("firstlook_top")
        .exact_size(36.0)
        .frame(
            egui::Frame::new()
                .fill(root.visuals().panel_fill)
                .inner_margin(egui::Margin::symmetric(8, 4))
                .stroke(egui::Stroke::new(
                    1.0,
                    root.visuals().widgets.noninteractive.bg_stroke.color,
                )),
        )
        .show(root, |ui| {
            ui.horizontal_centered(|ui| {
                icons::inline(ui, Icon::Logo, 20.0, ui.visuals().strong_text_color());
                ui.label(
                    RichText::new("FirstLook")
                        .size(16.0)
                        .color(ui.visuals().strong_text_color()),
                );
                ui.add_space(10.0);
                ui.separator();
                if icons::button(
                    ui,
                    Icon::Open,
                    Some("Open"),
                    false,
                    "Open NetCDF/HDF5 files (Ctrl+O). You can also drop files on the window.",
                )
                .clicked()
                {
                    app.open_dialog(ui.ctx());
                }
                recent_menu(app, ui);
                let remote = icons::button(
                    ui,
                    Icon::Remote,
                    Some("Remote"),
                    false,
                    "Connect to a remote machine over SSH (milestone 3)",
                );
                if remote.clicked() {
                    app.notify(
                        crate::NoticeKind::Info,
                        "Remote mode (SSH, Slurm, Duo) arrives in milestone 3.",
                    );
                }
                ui.add_space(6.0);
                path_field(app, ui);

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icons::button(
                        ui,
                        Icon::Info,
                        Some("About"),
                        app.show_about,
                        "About FirstLook, licenses and keyboard shortcuts",
                    )
                    .clicked()
                    {
                        app.show_about = !app.show_about;
                    }
                    let dark = ui.visuals().dark_mode;
                    let (icon, label) = if dark {
                        (Icon::Moon, "Dark")
                    } else {
                        (Icon::Sun, "Light")
                    };
                    if icons::button(
                        ui,
                        icon,
                        Some(label),
                        false,
                        "Switch between dark and light themes",
                    )
                    .clicked()
                    {
                        app.settings.dark = !dark;
                        ui.ctx().set_theme(if app.settings.dark {
                            egui::Theme::Dark
                        } else {
                            egui::Theme::Light
                        });
                    }
                });
            });
        });
}

fn recent_menu(app: &mut FirstLookApp, ui: &mut Ui) {
    let resp = icons::button(
        ui,
        Icon::Recent,
        Some("Recent"),
        false,
        "Recently opened files",
    );
    egui::Popup::menu(&resp).show(|ui| {
        ui.set_min_width(320.0);
        if app.settings.recent.is_empty() {
            ui.label(RichText::new("No recent files yet").weak());
            return;
        }
        let mut open = None;
        for p in &app.settings.recent {
            let name = std::path::Path::new(p)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.clone());
            if ui.button(name).on_hover_text(p).clicked() {
                open = Some(p.clone());
            }
        }
        ui.separator();
        if ui.button("Clear recent files").clicked() {
            app.settings.recent.clear();
        }
        if let Some(p) = open {
            app.open_path(PathBuf::from(p));
        }
    });
}

fn path_field(app: &mut FirstLookApp, ui: &mut Ui) {
    let w = (ui.available_width() - 220.0).clamp(160.0, 520.0);
    let resp = ui.add(
        egui::TextEdit::singleline(&mut app.path_input)
            .hint_text("Path to a .nc / .h5 file, then Enter")
            .desired_width(w),
    );
    resp.clone().on_hover_text("Type or paste a file path and press Enter. Remote ssh://host/path URLs arrive in milestone 3.");
    if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
        let text = app.path_input.trim().trim_matches('"').to_string();
        if !text.is_empty() {
            app.open_path(PathBuf::from(text));
            app.path_input.clear();
        }
    }
}
