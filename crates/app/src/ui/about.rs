//! About dialog: version, libraries, licenses and attributions, shortcuts.

use crate::FirstLookApp;
use crate::icons::{self, Icon};
use egui::RichText;

pub fn show(app: &mut FirstLookApp, ctx: &egui::Context) {
    if !app.show_about {
        return;
    }
    let mut open = true;
    egui::Window::new("About FirstLook")
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_size([520.0, 560.0])
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                icons::inline(ui, Icon::Logo, 40.0, ui.visuals().strong_text_color());
                ui.vertical(|ui| {
                    ui.label(RichText::new("FirstLook").size(20.0).strong());
                    ui.label(format!("Version {}  ·  MIT OR Apache-2.0", crate::VERSION));
                    ui.weak(format!(
                        "Build {}  ·  protocol {}",
                        firstlook_protocol::BUILD,
                        firstlook_protocol::PROTOCOL_VERSION
                    ))
                    .on_hover_text("The code this copy was built from. The agent on a remote machine must be the same build; FirstLook offers to update it when it is not.");
                });
            });
            ui.label("A fast viewer for NetCDF and HDF5 data, on your machine or on a remote cluster.");
            ui.add_space(6.0);
            egui::ScrollArea::vertical().show(ui, |ui| {
                super::widgets::section(ui, "Keyboard shortcuts", true, |ui| {
                    egui::Grid::new("keys").num_columns(2).show(ui, |ui| {
                        for (k, v) in [
                            ("Ctrl+O", "Open files"),
                            ("Ctrl+B", "Show or hide the Data panel"),
                            ("Ctrl+Alt+B", "Show or hide the plot controls"),
                            ("Ctrl+M", "Maximize the focused pane (again, or Esc, to restore)"),
                            ("Ctrl+S", "Save the session (files, panes, settings) as a .firstlook file"),
                            ("Ctrl+Z / Ctrl+Shift+Z", "Undo / redo layout, settings and figure edits (Cmd+Z / Cmd+Shift+Z on macOS)"),
                            ("Ctrl+E", "Export an image, animation or data"),
                            ("Left / Right", "Previous / next step of the animation dimension (time)"),
                            ("Home / End", "First / last step"),
                            ("Up / Down", "Step the second free dimension (e.g. level)"),
                            ("R or double-click", "Reset the view"),
                            ("Scroll / pinch", "Zoom at the pointer"),
                            ("Drag", "Pan"),
                            ("Point tool, then click a map", "Time series at that point (the pin in the map's tool strip)"),
                            ("Shift+drag on a map", "Box-mean time series (also the box tool)"),
                            ("Right-click a map", "Plot along any dimension through that point"),
                            ("Right / middle drag", "Pan, whichever map tool is selected"),
                            ("Polygon tool", "Double-click or Enter finishes, Esc cancels, Backspace undoes a corner"),
                            ("Click a line plot", "Move linked maps to that date"),
                            ("Right-click a variable", "Open in a new pane, or add as a line series"),
                        ] {
                            ui.label(RichText::new(k).monospace());
                            ui.label(v);
                            ui.end_row();
                        }
                    });
                });
                super::widgets::section(ui, "Libraries", true, |ui| {
                    #[cfg(not(target_arch = "wasm32"))]
                    ui.label(format!("netCDF-C {} (with HDF5, statically linked)", firstlook_core::backends::netcdf::library_version()));
                    ui.label("egui / eframe 0.37 and wgpu 30 for the interface and GPU rendering");
                    if !app.has_gpu {
                        ui.colored_label(egui::Color32::from_rgb(0xE0, 0x6C, 0x6C), "No GPU renderer is active.");
                    }
                });
                super::widgets::section(ui, "Attributions", true, |ui| {
                    ui.label(
                        "FirstLook's layout and visual design are modeled on Octant \
                         (github.com/ndvis/octant, © Lazaro Alonso, MIT OR Apache-2.0). \
                         The dark theme palette is adapted from Octant's theme. See the NOTICE file.",
                    );
                    ui.add_space(4.0);
                    ui.label("netCDF-C: © University Corporation for Atmospheric Research/Unidata, BSD-3-Clause.");
                    ui.label("HDF5: © The HDF Group, BSD-3-Clause.");
                    ui.label("zlib: © Jean-loup Gailly and Mark Adler, zlib license.");
                    ui.label("libdeflate: © 2016 Eric Biggers, 2024 Google LLC, MIT license (through libdeflater, Apache-2.0).");
                    ui.label("egui_tiles (pane layout): © Rerun Technologies AB, MIT OR Apache-2.0.");
                    ui.label("Export: image (MIT OR Apache-2.0); svg2pdf, usvg and fontdb (MIT OR Apache-2.0); mp4 (MIT).");
                    ui.label("Figure fonts: Liberation Sans and Serif 2.1.5, © 2012 Red Hat, Inc. (SIL Open Font License 1.1); DejaVu Sans, as matplotlib ships it, © 2003 Bitstream, Inc. (Bitstream Vera license); CMU Serif (Computer Modern Unicode, after D. E. Knuth; SIL Open Font License 1.1).");
                    ui.label("Browser front end and serve mode: tungstenite, httparse, getrandom, flate2, wasm-bindgen, js-sys, web-sys (MIT OR Apache-2.0).");
                    ui.label("OpenH264 (MP4 export): © Cisco Systems, BSD-2-Clause, built from source (Cisco's H.264 patent license covers only its own binaries).");
                    ui.label("Coastlines: made with Natural Earth (naturalearthdata.com), public domain.");
                    ui.label("Projections after Snyder (1987) and Šavrič, Patterson & Jenny (2019, Equal Earth).");
                });
                super::widgets::section(ui, &format!("Colormaps ({})", app.colormaps.len()), false, |ui| {
                    ui.label(RichText::new("Sampled from their original packages; hover a source for its maps.").weak().small());
                    // One row per source and license, in registry order.
                    let mut groups: Vec<(String, String, Vec<String>)> = Vec::new();
                    for m in app.colormaps.all() {
                        match groups.iter_mut().find(|g| g.0 == m.family && g.1 == m.license) {
                            Some(g) => g.2.push(m.name.clone()),
                            None => groups.push((m.family.clone(), m.license.clone(), vec![m.name.clone()])),
                        }
                    }
                    egui::Grid::new("cmaps").num_columns(3).striped(true).show(ui, |ui| {
                        for (fam, lic, names) in &groups {
                            ui.label(fam).on_hover_text(names.join(", "));
                            ui.label(RichText::new(lic).weak());
                            ui.label(RichText::new(format!("{} maps", names.len())).weak());
                            ui.end_row();
                        }
                    });
                });
            });
        });
    if !open {
        app.show_about = false;
    }
}
