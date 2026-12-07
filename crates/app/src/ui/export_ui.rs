//! The Export dialog (images, animations, data) and the progress window
//! of an animation being captured.

use crate::FirstLookApp;
use crate::export::anim::AnimFormat;
use crate::export::{AnimColors, DataFormat, ExportKind, ImageFormat, Target};
use crate::panes::Pane;
use egui::RichText;

pub fn dialog(app: &mut FirstLookApp, ctx: &egui::Context) {
    progress(app, ctx);
    let Some(mut d) = app.export_dialog.take() else {
        return;
    };
    let mut open = true;
    let mut go = false;
    // The focused pane's animation dimension and its coordinates.
    let focused = app.focused;
    let anim = focused.and_then(|p| {
        let (coords, free) = app.pane_dims(p)?;
        let cf = firstlook_core::cf::VarCf {
            dims: coords.iter().map(|c| c.dim.clone()).collect(),
            ..crate::empty_cf()
        };
        let dim = crate::panes::animation_dim(&cf, &free)?;
        Some((p, dim, coords[dim].clone()))
    });
    let scene =
        focused.filter(|p| matches!(app.panes.get(p).map(|e| &e.pane), Some(Pane::Scene(_))));
    if scene.is_none() || anim.is_none() {
        // Only a 3-D pane orbits; one with nothing to step through must.
        d.orbit = scene.is_some();
    }
    let data_ok = matches!(
        focused.and_then(|p| app.panes.get(&p)).map(|e| &e.pane),
        Some(Pane::Map(_) | Pane::Line(_) | Pane::Mesh(_))
    );
    // The animation's frame size: the pane (or view) as drawn on screen.
    let ppp = ctx.pixels_per_point();
    let frame_px = |whole: bool| -> Option<(u32, u32)> {
        let r = if whole {
            app.canvas_rect.map(|(r, _)| r)
        } else {
            focused
                .and_then(|p| app.pane_rects.get(&p))
                .map(|(r, _)| *r)
        }?;
        Some((
            (r.width() * ppp) as u32 & !1,
            (r.height() * ppp) as u32 & !1,
        ))
    };
    let sizes = (frame_px(false), frame_px(true));
    egui::Window::new("Export")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(420.0)
        .anchor(egui::Align2::CENTER_TOP, [0.0, 60.0])
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut d.kind, ExportKind::Image, "Image");
                ui.add_enabled_ui(anim.is_some() || scene.is_some(), |ui| {
                    ui.selectable_value(&mut d.kind, ExportKind::Animation, "Animation")
                        .on_disabled_hover_text("The focused pane has no dimension to step through");
                });
                ui.add_enabled_ui(data_ok, |ui| {
                    ui.selectable_value(&mut d.kind, ExportKind::Data, "Data")
                        .on_disabled_hover_text("Focus a map or line plot to export its data");
                });
            });
            ui.separator();
            if d.kind != ExportKind::Data {
                ui.horizontal(|ui| {
                    ui.radio_value(&mut d.whole_view, false, "The focused pane");
                    ui.radio_value(&mut d.whole_view, true, "The whole view (every pane)");
                });
            }
            match d.kind {
                ExportKind::Image => {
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
                }
                ExportKind::Animation => {
                    ui.horizontal(|ui| {
                        for f in AnimFormat::ALL {
                            ui.radio_value(&mut d.anim, f, f.label());
                        }
                    });
                    if let Some((w, h)) = if d.whole_view { sizes.1 } else { sizes.0 } {
                        ui.label(
                            RichText::new(format!(
                                "Frames of {w} × {h} pixels, as on screen: maximize the pane (Ctrl+M) or enlarge the window for more. MP4 keeps colors closest; GIF has 256 colors per frame."
                            ))
                            .weak()
                            .small(),
                        );
                    }
                    if scene.is_some() {
                        ui.horizontal(|ui| {
                            ui.add_enabled_ui(anim.is_some(), |ui| {
                                ui.radio_value(&mut d.orbit, false, "Step through time");
                            });
                            ui.radio_value(&mut d.orbit, true, "Orbit the camera")
                                .on_hover_text("One full turn around the turn-around point, at the current step and tilt");
                        });
                    }
                    if d.orbit {
                        ui.horizontal(|ui| {
                            ui.add(egui::DragValue::new(&mut d.orbit_frames).range(8..=720).suffix(" frames"));
                            ui.label("at");
                            ui.add(egui::DragValue::new(&mut d.fps).range(1.0..=60.0).speed(0.2).suffix(" frames/s"));
                        });
                        ui.label(
                            RichText::new(format!(
                                "{:.1}° per frame, {:.1} s for one turn; it loops seamlessly.",
                                360.0 / d.orbit_frames.max(1) as f32,
                                d.orbit_frames as f32 / d.fps.max(0.1)
                            ))
                            .weak()
                            .small(),
                        );
                    } else if let Some((_, dim, coord)) = &anim {
                    let n = coord.len().max(1);
                    if d.to == usize::MAX {
                        // First use: the first 24 steps.
                        d.to = (d.from + 23).min(n - 1);
                    }
                    d.to = d.to.min(n - 1);
                    d.from = d.from.min(d.to);
                    let label = |i: usize| format!("{} (#{i})", coord.format_index(i, true));
                    ui.label(format!("Steps of {} (dimension {dim})", coord.dim.dim));
                    egui::Grid::new("export-steps").num_columns(3).show(ui, |ui| {
                        ui.label("From");
                        ui.add(egui::Slider::new(&mut d.from, 0..=n - 1).show_value(false));
                        ui.label(label(d.from));
                        ui.end_row();
                        ui.label("To");
                        ui.add(egui::Slider::new(&mut d.to, 0..=n - 1).show_value(false));
                        ui.label(label(d.to));
                        ui.end_row();
                    });
                    ui.horizontal(|ui| {
                        ui.label("Every");
                        ui.add(egui::DragValue::new(&mut d.every).range(1..=n.max(1)).suffix(" step(s)"));
                        ui.label("at");
                        ui.add(egui::DragValue::new(&mut d.fps).range(1.0..=60.0).speed(0.2).suffix(" frames/s"));
                    });
                    ui.horizontal(|ui| {
                        ui.label("Color limits");
                        ui.radio_value(&mut d.colors, AnimColors::AllFrames, "Over all frames")
                            .on_hover_text("One colorbar for the whole animation, wide enough that every frame keeps its 2–98 % (or min–max, per the limits mode) inside it. The frames are read once first to find it.");
                        ui.radio_value(&mut d.colors, AnimColors::PerFrame, "Each frame")
                            .on_hover_text("Each frame gets its own 2–98 % (or min–max): the colorbar changes between frames.");
                        ui.radio_value(&mut d.colors, AnimColors::AsShown, "As shown now")
                            .on_hover_text("The colorbar of the step shown now, for every frame; other steps may go past its ends.");
                    });
                    let frames = (d.to.saturating_sub(d.from)) / d.every.max(1) + 1;
                    ui.label(
                        RichText::new(format!(
                            "{frames} frames, {:.1} s. Each frame waits until every pane has drawn that step fully.",
                            frames as f32 / d.fps.max(0.1)
                        ))
                        .weak()
                        .small(),
                    );
                    }
                }
                ExportKind::Data => {
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut d.data, DataFormat::Csv, "CSV");
                        ui.radio_value(&mut d.data, DataFormat::NetCdf, "NetCDF");
                    });
                    ui.label(
                        RichText::new(
                            "Maps: the plane shown (at its current step), at full resolution, with its coordinates. Line plots: every series. Remote data is read from the cluster and written on this computer.",
                        )
                        .weak()
                        .small(),
                    );
                }
            }
            ui.add_space(6.0);
            if ui.button(RichText::new("Save…").strong()).clicked() {
                go = true;
            }
        });
    if go {
        let target = match (d.whole_view, focused) {
            (false, Some(p)) => Target::Pane(p),
            _ => Target::All,
        };
        match d.kind {
            ExportKind::Image => app.save_dialog(
                crate::SaveKind::Image {
                    target,
                    format: d.format,
                },
                "Export image",
                &format!("firstlook.{}", d.format.ext()),
                &[(d.format.label(), &[d.format.ext()])],
            ),
            ExportKind::Animation => {
                let job = match (scene, &anim) {
                    (Some(p), _) if d.orbit => {
                        Some((p, 0, (0..d.orbit_frames.max(1)).collect(), true))
                    }
                    (_, Some((p, dim, _))) => Some((
                        *p,
                        *dim,
                        (d.from..=d.to)
                            .step_by(d.every.max(1))
                            .collect::<Vec<usize>>(),
                        false,
                    )),
                    _ => None,
                };
                if let Some((pane, dim, steps, orbit)) = job {
                    app.save_dialog(
                        crate::SaveKind::Animation {
                            target,
                            pane,
                            dim,
                            steps,
                            orbit,
                            format: d.anim,
                            fps: d.fps,
                            colors: d.colors,
                        },
                        "Export animation",
                        &format!("firstlook.{}", d.anim.ext()),
                        &[(d.anim.label(), &[d.anim.ext()])],
                    );
                }
            }
            ExportKind::Data => {
                if let Some(p) = focused {
                    app.save_dialog(
                        crate::SaveKind::Data {
                            pane: p,
                            format: d.data,
                        },
                        "Export data",
                        &format!("firstlook.{}", d.data.ext()),
                        &[(
                            if d.data == DataFormat::Csv {
                                "CSV"
                            } else {
                                "NetCDF"
                            },
                            &[d.data.ext()],
                        )],
                    );
                }
            }
        }
        app.last_export = d;
        return;
    }
    if open {
        app.export_dialog = Some(d);
    }
}

/// While an animation is captured: its progress and a Cancel button.
fn progress(app: &mut FirstLookApp, ctx: &egui::Context) {
    let Some(a) = &mut app.anim_capture else {
        return;
    };
    // Not in the frames being captured.
    if a.requested {
        return;
    }
    egui::Window::new("Exporting an animation")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::LEFT_BOTTOM, [16.0, -48.0])
        .show(ctx, |ui| {
            ui.label(format!(
                "{} {} of {}",
                if a.scan.is_some() {
                    "Finding the color limits: frame"
                } else {
                    "Frame"
                },
                (a.k + 1).min(a.steps.len()),
                a.steps.len()
            ));
            ui.add(
                egui::ProgressBar::new(a.k as f32 / a.steps.len().max(1) as f32)
                    .desired_width(240.0),
            );
            if ui.button("Cancel").clicked() {
                a.cancel = true;
            }
        });
}

/// Open the dialog with the last choices.
pub fn open(app: &mut FirstLookApp) {
    app.export_dialog = Some(app.last_export.clone());
}
