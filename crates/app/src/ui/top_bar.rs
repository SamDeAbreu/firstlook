//! Top bar: brand, the File menu (View ▸ and Figure ▸) and the View /
//! Figure switch on the left;
//! the path field, theme, cache and About on the right.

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
                file_menu(app, ui);
                ui.separator();
                // View and Figure appear once there is something to show.
                if app.has_content() || app.mode == crate::Mode::Figure {
                    mode_switch(app, ui);
                    ui.separator();
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icons::button(
                        ui,
                        Icon::PanelRight,
                        None,
                        app.settings.show_controls,
                        "Show or hide the plot controls on the right (Ctrl+Alt+B)",
                    )
                    .clicked()
                    {
                        app.settings.show_controls = !app.settings.show_controls;
                    }
                    if icons::button(
                        ui,
                        Icon::PanelLeft,
                        None,
                        app.settings.show_data,
                        "Show or hide the Data panel on the left (Ctrl+B)",
                    )
                    .clicked()
                    {
                        app.settings.show_data = !app.settings.show_data;
                    }
                    ui.separator();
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
                    cache_menu(app, ui);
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
                    ui.add_space(6.0);
                    // Last, so it takes only the room the buttons leave.
                    path_field(app, ui);
                });
            });
        });
}

/// File: View ▸ (open data, recent files, share the session, export the
/// view) and Figure ▸ (new, open, save, export the figure).
fn file_menu(app: &mut FirstLookApp, ui: &mut Ui) {
    let resp = icons::button(
        ui,
        Icon::Open,
        Some("File"),
        false,
        "Open data, share this session, export; new, open and save figures",
    );
    egui::Popup::menu(&resp).show(|ui| {
        ui.set_min_width(200.0);
        ui.menu_button("View", |ui| view_items(app, ui));
        ui.menu_button("Figure", |ui| figure_items(app, ui));
    });
}

fn view_items(app: &mut FirstLookApp, ui: &mut Ui) {
    ui.set_min_width(240.0);
    #[cfg(not(target_arch = "wasm32"))]
    {
        if ui
            .add(egui::Button::new("Open local…").shortcut_text("Ctrl+O"))
            .on_hover_text("Open NetCDF/HDF5 files, saved sessions or figures. You can also drop files on the window.")
            .clicked()
        {
            app.open_dialog(ui.ctx());
            ui.close();
        }
        if ui
            .button("Open folder as one dataset…")
            .on_hover_text("Join the NetCDF/HDF5 files of a folder along time, as one dataset. To pick some of a folder's files, type a pattern in the path box, like /data/tas_*.nc")
            .clicked()
        {
            app.open_folder_dialog(ui.ctx());
            ui.close();
        }
        if ui
            .button("Open remote…")
            .on_hover_text("Browse and open files on a remote machine (e.g. Bouchet)")
            .clicked()
        {
            super::remote_ui::open_remote(app);
            ui.close();
        }
    }
    ui.menu_button("Recent", |ui| recent_items(app, ui));
    #[cfg(not(target_arch = "wasm32"))]
    if app.last_session.is_some()
        && app.pending_view.is_none()
        && ui
            .button("Restore last session")
            .on_hover_text("Open again the files, plots and settings that were open when FirstLook last closed")
            .clicked()
    {
        app.restore_last_session();
        ui.close();
    }
    ui.separator();
    ui.menu_button("Share session", |ui| share_items(app, ui));
    if ui
        .button("Copy as Python (netCDF4)")
        .on_hover_text("Code that reads what the focused pane shows (the same variable, steps and region) with netCDF4 and plots it with matplotlib")
        .clicked()
    {
        app.copy_python(None);
        ui.close();
    }
    #[cfg(not(target_arch = "wasm32"))]
    if ui
        .add(egui::Button::new("Export view…").shortcut_text("Ctrl+E"))
        .on_hover_text("An image (PNG, JPEG, WebP, SVG, PDF) or animation of a pane or the whole view, or its data")
        .clicked()
    {
        app.mode = crate::Mode::View;
        super::export_ui::open(app);
        ui.close();
    }
}

fn figure_items(app: &mut FirstLookApp, ui: &mut Ui) {
    ui.set_min_width(240.0);
    if ui
        .button("New figure")
        .on_hover_text("An empty figure in a new tab, with the current style")
        .clicked()
    {
        app.figure_tab_new();
        app.mode = crate::Mode::Figure;
        ui.close();
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        if ui
            .button("Open figure…")
            .on_hover_text("Open a saved figure (.firstlook-figure); it opens in a new tab unless this one is empty")
            .clicked()
        {
            app.open_dialog(ui.ctx());
            ui.close();
        }
        if ui
            .button("Save figure…")
            .on_hover_text("Save the current figure (layout, styles, and the data it shows by file location) to open it again later")
            .clicked()
        {
            app.mode = crate::Mode::Figure;
            app.save_dialog(
                crate::SaveKind::FigureFile,
                "Save figure",
                &format!("figure.{}", crate::figure::file::FIGURE_EXTENSION),
                &[("FirstLook figure", &[crate::figure::file::FIGURE_EXTENSION])],
            );
            ui.close();
        }
        ui.separator();
        if ui
            .button("Export figure…")
            .on_hover_text("The current figure as PDF, SVG, PNG or TIFF at print size, or as a Python (matplotlib) script")
            .clicked()
        {
            app.mode = crate::Mode::Figure;
            crate::figure::render::open_dialog(app);
            ui.close();
        }
    }
}

fn recent_items(app: &mut FirstLookApp, ui: &mut Ui) {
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
        ui.close();
    }
}

/// Save, open and share the session (files, panes, layout, settings).
fn share_items(app: &mut FirstLookApp, ui: &mut Ui) {
    ui.set_min_width(260.0);
    if ui
        .button("Copy session link")
        .on_hover_text("A firstlook://view/… link that reopens these files, panes and settings, for anyone who can open the same files (for cluster data: the same cluster)")
        .clicked()
    {
        app.copy_view_link();
        ui.close();
    }
    #[cfg(not(target_arch = "wasm32"))]
    if ui
        .add(egui::Button::new("Save session…").shortcut_text("Ctrl+S"))
        .clicked()
    {
        app.save_dialog(
            crate::SaveKind::View,
            "Save this session",
            "session.firstlook",
            &[("FirstLook session", &["firstlook"])],
        );
        ui.close();
    }
    #[cfg(not(target_arch = "wasm32"))]
    if ui.button("Open session…").clicked() {
        app.open_dialog(ui.ctx());
        ui.close();
    }
    ui.label(
        RichText::new("Or paste a session link into the path bar. Sessions name files by location; they never hold data.")
            .weak()
            .small(),
    );
}

fn path_field(app: &mut FirstLookApp, ui: &mut Ui) {
    let w = (ui.available_width() - 4.0).clamp(60.0, 520.0);
    let resp = ui.add(
        egui::TextEdit::singleline(&mut app.path_input)
            .hint_text("Path or ssh://host/path, then Enter")
            .desired_width(w),
    );
    resp.clone().on_hover_text("Type or paste a local path, or ssh://host/path for a file on a remote machine, and press Enter. A folder, or a pattern like /data/tas_*.nc, opens its files joined along time as one dataset.");
    if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
        let text = app.path_input.trim().trim_matches('"').to_string();
        if !text.is_empty() {
            app.open_path(PathBuf::from(text));
            app.path_input.clear();
        }
    }
}

fn cache_menu(app: &mut FirstLookApp, ui: &mut Ui) {
    let resp = icons::button(
        ui,
        Icon::Database,
        Some("Cache"),
        false,
        "Memory used for decoded data, and its limit",
    );
    egui::Popup::menu(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        ui.set_min_width(300.0);
        let st = app.store.blocks.stats();
        ui.label(RichText::new("Block cache").strong());
        ui.label(firstlook_core::tiles::describe(&st));
        ui.label(RichText::new(format!("{:.1} GB read from files so far", st.bytes_read as f64 / 1e9)).weak().small());
        ui.add_space(4.0);
        let mut mb = app.settings.cache_mb as f64;
        let r = ui.add(
            egui::Slider::new(&mut mb, 128.0..=65536.0)
                .logarithmic(true)
                .text("MB limit")
                .custom_formatter(|v, _| format!("{:.0}", v)),
        );
        r.on_hover_text("Decoded chunks are kept up to this size and evicted least-recently-used first. Saved for next time.");
        if (mb as usize) != app.settings.cache_mb {
            app.set_cache_budget(mb as usize);
        }
        ui.add_space(4.0);
        let (tb, tn) = app.store.tile_bytes();
        ui.label(RichText::new("Tile cache").strong());
        ui.label(format!("{:.0} MB in {tn} tiles · {:.0} ms per tile on average", tb as f64 / 1048576.0, app.store.mean_tile_ms()));
        ui.add_space(4.0);
        ui.label(RichText::new("Time steps of 3-D and mesh views").strong());
        ui.label(format!(
            "{:.0} MB of {:.0} MB (3-D), {:.0} MB of {:.0} MB (meshes), including steps read ahead",
            app.scene_cache.bytes() as f64 / 1048576.0,
            app.scene_cache.cap() as f64 / 1048576.0,
            app.mesh_steps.bytes() as f64 / 1048576.0,
            app.mesh_steps.cap() as f64 / 1048576.0
        ));
        ui.add_space(6.0);
        if ui.button("Clear caches").on_hover_text("Free all cached data; visible tiles are read again").clicked() {
            app.store.clear();
            app.scene_cache.clear();
            app.mesh_steps.clear();
        }
    });
}

/// View / Figure.
fn mode_switch(app: &mut FirstLookApp, ui: &mut Ui) {
    use crate::Mode;
    let mut mode = app.mode;
    if icons::button(
        ui,
        Icon::Heatmap,
        Some("View"),
        mode == Mode::View,
        "Explore the data in tiled panes",
    )
    .clicked()
    {
        mode = Mode::View;
    }
    let n = app.figure.figure.panels.len();
    let tip = if n == 0 {
        "Compose a figure for a paper: panels on a page at its printed size. Send panes to it with the page button in their tab bars.".to_string()
    } else {
        format!("Compose a figure for a paper ({n} panels)")
    };
    if icons::button(ui, Icon::Figure, Some("Figure"), mode == Mode::Figure, &tip).clicked() {
        mode = Mode::Figure;
    }
    if mode != app.mode {
        app.mode = mode;
        // The controls follow the panes of the mode shown.
        app.focused = match mode {
            Mode::Figure => app
                .figure
                .selected
                .and_then(|s| app.figure.figure.panels.get(s))
                .map(|p| p.pane),
            Mode::View => app.tree.tiles.iter().find_map(|(_, t)| match t {
                egui_tiles::Tile::Pane(p) => Some(*p),
                _ => None,
            }),
        };
    }
}
