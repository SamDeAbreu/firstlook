//! Right panel: context-sensitive controls for the current plot.

use super::colorbar::{colormap_picker, paint_gradient};
use super::widgets::section;
use crate::FirstLookApp;
use crate::icons::{self, Icon};
use crate::state::{LimitsMode, PlotKind, SliceData};
use egui::{RichText, Ui};
use firstlook_core::cf::AxisKind;
use firstlook_core::coords::format_data_value;
use firstlook_render::NormKind;

pub fn show(app: &mut FirstLookApp, ui: &mut Ui) {
    let Some(plot) = &app.plot else { return };
    let title = plot.var.display_name().to_string();
    let path = plot.var.path.clone();
    ui.label(RichText::new(title).strong().size(14.5));
    ui.label(RichText::new(path).weak().small());
    ui.add_space(4.0);
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            plot_type(app, ui);
            axes(app, ui);
            dimensions(app, ui);
            color(app, ui);
            view(app, ui);
            info(app, ui);
        });
}

fn plot_type(app: &mut FirstLookApp, ui: &mut Ui) {
    let Some(p) = &mut app.plot else { return };
    section(ui, "Plot type", true, |ui| {
        egui::Grid::new("plot_types")
            .num_columns(3)
            .spacing([4.0, 4.0])
            .show(ui, |ui| {
                let can2d = p.can_heatmap();
                let r = ui.add_enabled_ui(can2d, |ui| {
                    icons::button(
                        ui,
                        Icon::Heatmap,
                        Some("Heatmap"),
                        p.kind == PlotKind::Heatmap,
                        "2-D slice colored by value",
                    )
                });
                if r.inner.clicked() && p.kind != PlotKind::Heatmap {
                    p.kind = PlotKind::Heatmap;
                    p.needs_fit = true;
                }
                if icons::button(
                    ui,
                    Icon::Line,
                    Some("Line"),
                    p.kind == PlotKind::Line,
                    "1-D profile along one dimension",
                )
                .clicked()
                {
                    p.kind = PlotKind::Line;
                }
                for (k, (icon, label, when)) in [
                    (Icon::Globe, "Globe", "milestone 4"),
                    (Icon::Volume, "Volume", "milestone 5"),
                    (Icon::Surface, "Surface", "milestone 5"),
                    (Icon::Points, "Points", "milestone 5"),
                ]
                .into_iter()
                .enumerate()
                {
                    ui.add_enabled_ui(false, |ui| icons::button(ui, icon, Some(label), false, ""))
                        .response
                        .on_disabled_hover_text(format!("{label} plots arrive in {when}"));
                    if k == 0 {
                        ui.end_row();
                    }
                }
            });
    });
}

fn dim_label(p: &crate::state::Plot, d: usize) -> String {
    let dc = &p.cf.dims[d];
    let tag = dc.kind.letter();
    if tag.is_empty() {
        format!("{} ({})", dc.dim, dc.len)
    } else {
        format!("{} ({}) · {tag}", dc.dim, dc.len)
    }
}

fn axes(app: &mut FirstLookApp, ui: &mut Ui) {
    let Some(p) = &mut app.plot else { return };
    let n = p.var.ndim();
    section(ui, "Axes", true, |ui| {
        let candidates: Vec<usize> = (0..n).filter(|&d| p.var.dims[d].len > 1).collect();
        match p.kind {
            PlotKind::Heatmap => {
                egui::Grid::new("axes_grid")
                    .num_columns(2)
                    .spacing([8.0, 4.0])
                    .show(ui, |ui| {
                        for (label, which) in [("X (horizontal)", 0), ("Y (vertical)", 1)] {
                            ui.label(label);
                            let cur = if which == 0 { p.x_dim } else { p.y_dim };
                            let mut pick = cur;
                            egui::ComboBox::from_id_salt(("axis", which))
                                .selected_text(dim_label(p, cur))
                                .width(170.0)
                                .show_ui(ui, |ui| {
                                    for &d in &candidates {
                                        ui.selectable_value(&mut pick, d, dim_label(p, d));
                                    }
                                })
                                .response
                                .on_hover_text("Dimension drawn along this screen axis");
                            if pick != cur {
                                let other = if which == 0 {
                                    &mut p.y_dim
                                } else {
                                    &mut p.x_dim
                                };
                                if *other == pick {
                                    *other = cur;
                                }
                                if which == 0 {
                                    p.x_dim = pick;
                                } else {
                                    p.y_dim = pick;
                                }
                                p.lock_aspect = p.cf.dims[p.x_dim].kind == AxisKind::Longitude
                                    && p.cf.dims[p.y_dim].kind == AxisKind::Latitude;
                                p.needs_fit = true;
                            }
                            ui.end_row();
                        }
                    });
                if icons::button(
                    ui,
                    Icon::Swap,
                    Some("Swap X and Y"),
                    false,
                    "Transpose the view",
                )
                .clicked()
                {
                    std::mem::swap(&mut p.x_dim, &mut p.y_dim);
                    p.needs_fit = true;
                }
            }
            PlotKind::Line => {
                ui.horizontal(|ui| {
                    ui.label("Along");
                    let cur = p.line_dim;
                    let mut pick = cur;
                    egui::ComboBox::from_id_salt("line_dim")
                        .selected_text(dim_label(p, cur))
                        .width(170.0)
                        .show_ui(ui, |ui| {
                            for d in 0..n {
                                ui.selectable_value(&mut pick, d, dim_label(p, d));
                            }
                        })
                        .response
                        .on_hover_text("Dimension along the line's horizontal axis");
                    p.line_dim = pick;
                });
            }
        }
    });
}

fn dimensions(app: &mut FirstLookApp, ui: &mut Ui) {
    let Some(p) = &app.plot else { return };
    let free: Vec<usize> = p.free_dims();
    if free.is_empty() {
        return;
    }
    let mut steps: Vec<(usize, i64)> = Vec::new();
    let mut sets: Vec<(usize, usize)> = Vec::new();
    section(ui, "Dimensions", true, |ui| {
        for &d in &free {
            let dc = &p.cf.dims[d];
            let coord = &p.coords[d];
            let n = dc.len;
            let idx = p.indices[d];
            ui.horizontal(|ui| {
                ui.label(RichText::new(&dc.dim).strong());
                if !dc.kind.letter().is_empty() {
                    super::widgets::badge(
                        ui,
                        dc.kind.letter(),
                        match dc.kind {
                            AxisKind::Time => "Time axis",
                            AxisKind::Vertical { .. } => "Vertical axis",
                            _ => "Horizontal axis",
                        },
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(format!("{} / {}", idx + 1, n)).weak().small());
                });
            });
            if n <= 1 {
                ui.label(RichText::new(coord.format_index(0, true)).weak());
                continue;
            }
            ui.horizontal(|ui| {
                if icons::small(
                    ui,
                    Icon::ChevronLeft,
                    "Previous (Left arrow for the animation dimension)",
                )
                .clicked()
                {
                    steps.push((d, -1));
                }
                let mut v = idx;
                ui.spacing_mut().slider_width = (ui.available_width() - 30.0).max(60.0);
                let r = ui.add(egui::Slider::new(&mut v, 0..=n - 1).show_value(false));
                r.on_hover_text(format!("{} (index {idx})", coord.format_index(idx, true)));
                if v != idx {
                    sets.push((d, v));
                }
                if icons::small(
                    ui,
                    Icon::ChevronRight,
                    "Next (Right arrow for the animation dimension)",
                )
                .clicked()
                {
                    steps.push((d, 1));
                }
            });
            ui.label(
                RichText::new(coord.format_index(idx, true))
                    .color(ui.visuals().strong_text_color()),
            )
            .on_hover_text(dc.label());
            ui.add_space(4.0);
        }
    });
    for (d, s) in steps {
        app.step_dim(d, s);
    }
    if let Some(p) = &mut app.plot {
        for (d, v) in sets {
            p.indices[d] = v;
        }
    }
}

fn color(app: &mut FirstLookApp, ui: &mut Ui) {
    let registry = app.colormaps.clone();
    let Some(p) = &mut app.plot else { return };
    if p.kind != PlotKind::Heatmap {
        return;
    }
    let range = p.range;
    let c = &mut p.color;
    section(ui, "Color", true, |ui| {
        ui.horizontal(|ui| {
            ui.label("Colormap");
            let idx = registry.index_of(&c.cmap).unwrap_or(0);
            let cm = registry.get(idx);
            let (rect, resp) = ui.allocate_exact_size(
                egui::vec2(ui.available_width() - 4.0, 20.0),
                egui::Sense::click(),
            );
            paint_gradient(ui.painter(), rect, cm, c.reversed);
            ui.painter().text(
                rect.left_center() + egui::vec2(6.0, 0.0),
                egui::Align2::LEFT_CENTER,
                &cm.name,
                egui::FontId::proportional(12.0),
                egui::Color32::WHITE,
            );
            if resp.hovered() {
                ui.painter().rect_stroke(
                    rect,
                    3.0,
                    ui.visuals().widgets.hovered.fg_stroke,
                    egui::StrokeKind::Outside,
                );
            }
            let resp = resp.on_hover_text(format!(
                "{} · {} ({})\nClick to choose another colormap",
                cm.name,
                cm.family,
                cm.kind.label()
            ));
            egui::Popup::from_toggle_button_response(&resp)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    ui.set_width(260.0);
                    colormap_picker(ui, &registry, c);
                });
        });
        ui.checkbox(&mut c.reversed, "Reverse colormap")
            .on_hover_text("Flip the colormap end to end");

        ui.horizontal(|ui| {
            ui.label("Scale");
            egui::ComboBox::from_id_salt("norm")
                .selected_text(c.norm.label())
                .show_ui(ui, |ui| {
                    for k in [NormKind::Linear, NormKind::Log, NormKind::SymLog] {
                        ui.selectable_value(&mut c.norm, k, k.label());
                    }
                })
                .response
                .on_hover_text("How values map to colors. Log ignores values ≤ 0; symmetric log handles both signs.");
        });
        if c.norm == NormKind::SymLog {
            ui.horizontal(|ui| {
                ui.label("Linear within ±");
                ui.add(
                    egui::DragValue::new(&mut c.linthresh)
                        .speed(0.01)
                        .range(1e-12..=f64::MAX),
                )
                .on_hover_text("Symmetric log is linear inside this band around zero");
            });
        }

        ui.horizontal(|ui| {
            ui.label("Limits");
            ui.selectable_value(&mut c.limits, LimitsMode::Auto, "Min–max")
                .on_hover_text("Full range of the current slice");
            ui.selectable_value(&mut c.limits, LimitsMode::Robust, "2–98 %")
                .on_hover_text("Ignore the most extreme 2 % at each end");
            ui.selectable_value(&mut c.limits, LimitsMode::Manual, "Manual")
                .on_hover_text("Fixed limits that stay put while you step through slices");
        });
        ui.horizontal(|ui| {
            let (mut lo, mut hi) = if c.limits == LimitsMode::Manual {
                c.manual
            } else {
                range
            };
            let speed = ((hi - lo).abs() / 300.0).max(1e-9);
            let a = ui
                .add(
                    egui::DragValue::new(&mut lo)
                        .speed(speed)
                        .custom_formatter(|v, _| format_data_value(v)),
                )
                .on_hover_text("Lower color limit (drag or type)");
            ui.label("to");
            let b = ui
                .add(
                    egui::DragValue::new(&mut hi)
                        .speed(speed)
                        .custom_formatter(|v, _| format_data_value(v)),
                )
                .on_hover_text("Upper color limit (drag or type)");
            if a.changed() || b.changed() {
                c.limits = LimitsMode::Manual;
                c.manual = (lo, hi);
            }
        });
        ui.checkbox(&mut c.symmetric, "Center on zero")
            .on_hover_text(
                "Make the limits symmetric about zero (for anomalies and diverging colormaps)",
            );
        ui.horizontal(|ui| {
            let mut discrete = c.levels > 0;
            if ui
                .checkbox(&mut discrete, "Discrete levels")
                .on_hover_text("Quantize colors into bands")
                .changed()
            {
                c.levels = if discrete { 10 } else { 0 };
            }
            if discrete {
                ui.add(egui::DragValue::new(&mut c.levels).range(2..=64));
            }
        });
        ui.checkbox(&mut c.smooth, "Smooth (bilinear)")
            .on_hover_text("Interpolate between cell centers instead of drawing cells as blocks");
        ui.horizontal(|ui| {
            ui.label("Opacity");
            ui.add(egui::Slider::new(&mut c.opacity, 0.0..=1.0).show_value(true));
        });
    });
}

fn view(app: &mut FirstLookApp, ui: &mut Ui) {
    let Some(p) = &mut app.plot else { return };
    if p.kind != PlotKind::Heatmap {
        return;
    }
    let s = &mut app.settings;
    section(ui, "View", true, |ui| {
        if ui
            .checkbox(&mut p.lock_aspect, "Keep aspect ratio")
            .on_hover_text(
                "Draw cells with their true coordinate proportions (on for lon/lat grids)",
            )
            .changed()
        {
            p.needs_fit = true;
        }
        ui.checkbox(&mut s.show_grid, "Grid lines")
            .on_hover_text("Faint lines at the axis ticks");
        ui.checkbox(&mut s.show_hover_card, "Hover card")
            .on_hover_text("Show the value under the pointer");
        if icons::button(
            ui,
            Icon::Reset,
            Some("Reset view"),
            false,
            "Fit the whole field (R, or double-click the plot)",
        )
        .clicked()
        {
            p.needs_fit = true;
        }
    });
}

fn info(app: &mut FirstLookApp, ui: &mut Ui) {
    let Some(p) = &app.plot else { return };
    let Some(l) = &p.loaded else { return };
    section(ui, "Slice statistics", false, |ui| {
        let st = l.data.stats();
        egui::Grid::new("stats")
            .num_columns(2)
            .spacing([10.0, 2.0])
            .show(ui, |ui| {
                let units = p.var.units().unwrap_or("");
                super::widgets::kv(
                    ui,
                    "Minimum",
                    format!("{} {units}", format_data_value(st.min)),
                );
                super::widgets::kv(
                    ui,
                    "Maximum",
                    format!("{} {units}", format_data_value(st.max)),
                );
                super::widgets::kv(
                    ui,
                    "Mean",
                    format!("{} {units}", format_data_value(st.mean)),
                );
                super::widgets::kv(ui, "Std. dev.", format_data_value(st.std));
                let pct = if st.total > 0 {
                    100.0 * st.valid as f64 / st.total as f64
                } else {
                    0.0
                };
                super::widgets::kv(
                    ui,
                    "Valid",
                    format!("{} of {} ({pct:.1} %)", st.valid, st.total),
                );
                if let SliceData::D2(s) = &l.data {
                    let stride = if s.xs.stride > 1 || s.ys.stride > 1 {
                        format!(" (every {}×{} cell)", s.xs.stride, s.ys.stride)
                    } else {
                        String::new()
                    };
                    super::widgets::kv(
                        ui,
                        "Resolution",
                        format!("{} × {}{stride}", s.grid.width, s.grid.height),
                    );
                }
                super::widgets::kv(ui, "Read time", format!("{:.1} ms", l.read_ms));
            });
    });
}
