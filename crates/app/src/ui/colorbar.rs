//! Colorbar overlay on the canvas, colormap swatches and the picker.

use crate::panes::MapPane as Plot;
use crate::state::{ColorSettings, LimitsMode};
use crate::theme;
use egui::{Align2, Color32, FontId, Mesh, Painter, Rect, RichText, Stroke, Ui, pos2, vec2};
use firstlook_core::coords::format_data_value;
use firstlook_render::{Colormap, ColormapKind, ColormapRegistry, Norm, NormKind};

/// Horizontal gradient of a colormap in `rect`.
pub fn paint_gradient(p: &Painter, rect: Rect, cm: &Colormap, reversed: bool) {
    paint_gradient_levels(p, rect, cm, reversed, 0);
}

pub fn paint_gradient_levels(p: &Painter, rect: Rect, cm: &Colormap, reversed: bool, levels: u32) {
    let n = 96;
    let mut mesh = Mesh::default();
    for i in 0..=n {
        let t = i as f32 / n as f32;
        let tq = if levels > 1 {
            let l = levels as f32;
            (((t * l).floor()).min(l - 1.0) + 0.5) / l
        } else {
            t
        };
        let [r, g, b] = cm.sample(tq, reversed);
        let c = Color32::from_rgb(r, g, b);
        let x = rect.left() + t * rect.width();
        let base = mesh.vertices.len() as u32;
        mesh.colored_vertex(pos2(x, rect.top()), c);
        mesh.colored_vertex(pos2(x, rect.bottom()), c);
        if i > 0 {
            mesh.add_triangle(base - 2, base - 1, base);
            mesh.add_triangle(base - 1, base + 1, base);
        }
    }
    p.add(mesh);
}

/// A list of colormaps grouped by kind; clicking one selects it.
pub fn colormap_picker(ui: &mut Ui, registry: &ColormapRegistry, c: &mut ColorSettings) {
    egui::ScrollArea::vertical()
        .max_height(360.0)
        .show(ui, |ui| {
            for kind in [
                ColormapKind::Sequential,
                ColormapKind::Diverging,
                ColormapKind::Cyclic,
                ColormapKind::Misc,
                ColormapKind::Qualitative,
            ] {
                let maps: Vec<&Colormap> =
                    registry.all().iter().filter(|m| m.kind == kind).collect();
                if maps.is_empty() {
                    continue;
                }
                ui.label(RichText::new(kind.label()).weak().small());
                for m in maps {
                    let selected = m.name.eq_ignore_ascii_case(&c.cmap);
                    let (rect, resp) = ui.allocate_exact_size(
                        vec2(ui.available_width(), 20.0),
                        egui::Sense::click(),
                    );
                    if selected || resp.hovered() {
                        let fill = if selected {
                            ui.visuals().selection.bg_fill
                        } else {
                            ui.visuals().widgets.hovered.weak_bg_fill
                        };
                        ui.painter().rect_filled(rect, 4.0, fill);
                    }
                    let sw = Rect::from_min_size(
                        rect.min + vec2(4.0, 4.0),
                        vec2(110.0, rect.height() - 8.0),
                    );
                    paint_gradient(ui.painter(), sw, m, c.reversed);
                    ui.painter().text(
                        pos2(sw.right() + 8.0, rect.center().y),
                        Align2::LEFT_CENTER,
                        &m.name,
                        FontId::proportional(12.5),
                        ui.visuals().text_color(),
                    );
                    let resp =
                        resp.on_hover_text(format!("{} ({}, {})", m.name, m.family, m.license));
                    if resp.clicked() {
                        c.cmap = m.name.clone();
                    }
                }
                ui.add_space(4.0);
            }
            ui.label(
                RichText::new("More than 200 colormaps arrive in milestone 5.")
                    .weak()
                    .small(),
            );
        });
}

pub fn norm_of(plot: &Plot) -> Norm {
    Norm {
        kind: plot.color.norm,
        vmin: plot.range.0,
        vmax: plot.range.1,
        linthresh: plot.color.linthresh,
        levels: plot.color.levels,
    }
}

fn colorbar_ticks(norm: &Norm, n: usize) -> Vec<f64> {
    match norm.kind {
        NormKind::Log => {
            let lo = norm.effective_vmin().log10().ceil() as i32;
            let hi = norm.vmax.log10().floor() as i32;
            let step = ((hi - lo) as usize / n.max(1)).max(1);
            (lo..=hi).step_by(step).map(|e| 10f64.powi(e)).collect()
        }
        _ => super::axes::nice_ticks(norm.vmin, norm.vmax, n),
    }
}

/// The floating colorbar at the bottom of the canvas. Returns true when the
/// pointer is over it (so the canvas skips its hover card).
pub fn overlay(
    ui: &mut Ui,
    canvas: Rect,
    data_bottom: f32,
    plot: &mut Plot,
    registry: &ColormapRegistry,
    picker_open: &mut bool,
) -> bool {
    let dark = ui.visuals().dark_mode;
    let w = (canvas.width() - 140.0).clamp(220.0, 460.0);
    let h = 66.0;
    // Below the axis labels when the map leaves room (letterboxed), else
    // over the bottom of the data, as in Octant.
    let below = data_bottom + 50.0;
    let cy = if canvas.bottom() - below >= h + 6.0 {
        below + h / 2.0
    } else {
        canvas.bottom() - 10.0 - h / 2.0
    };
    let card = Rect::from_center_size(pos2(canvas.center().x, cy), vec2(w, h));
    let painter = ui.painter_at(canvas);
    painter.rect(
        card,
        8.0,
        theme::card_fill(dark),
        Stroke::new(1.0, ui.visuals().window_stroke.color),
        egui::StrokeKind::Inside,
    );

    let title = match plot.var.units() {
        Some(u) => format!("{} ({u})", plot.var.name),
        None => plot.var.name.clone(),
    };
    painter.text(
        pos2(card.center().x, card.top() + 12.0),
        Align2::CENTER_CENTER,
        title,
        FontId::proportional(12.0),
        ui.visuals().text_color(),
    );

    let bar = Rect::from_min_max(
        pos2(card.left() + 56.0, card.top() + 24.0),
        pos2(card.right() - 56.0, card.top() + 38.0),
    );
    let cm = registry.get(registry.index_of(&plot.color.cmap).unwrap_or(0));
    paint_gradient_levels(&painter, bar, cm, plot.color.reversed, plot.color.levels);
    painter.rect_stroke(
        bar,
        0.0,
        Stroke::new(1.0, Color32::from_black_alpha(90)),
        egui::StrokeKind::Outside,
    );

    let norm = norm_of(plot);
    let tick_color = ui.visuals().text_color();
    let n = (bar.width() / 70.0) as usize;
    let ticks = colorbar_ticks(&norm, n.max(2));
    let labels = if norm.kind == NormKind::Log {
        ticks.iter().map(|v| format_data_value(*v)).collect()
    } else {
        super::axes::format_ticks(&ticks)
    };
    for (v, label) in ticks.into_iter().zip(labels) {
        let t = norm.raw(v);
        if !(0.0..=1.0).contains(&t) {
            continue;
        }
        let x = bar.left() + t as f32 * bar.width();
        painter.line_segment(
            [pos2(x, bar.bottom()), pos2(x, bar.bottom() + 4.0)],
            Stroke::new(1.0, tick_color),
        );
        painter.text(
            pos2(x, bar.bottom() + 5.0),
            Align2::CENTER_TOP,
            label,
            FontId::proportional(10.5),
            tick_color,
        );
    }

    // Editable limits at the bar's ends.
    let (mut lo, mut hi) = plot.range;
    let speed = ((hi - lo).abs() / 300.0).max(1e-9);
    let lo_rect =
        Rect::from_center_size(pos2(card.left() + 29.0, bar.center().y), vec2(50.0, 20.0));
    let hi_rect =
        Rect::from_center_size(pos2(card.right() - 29.0, bar.center().y), vec2(50.0, 20.0));
    let a = ui
        .put(
            lo_rect,
            egui::DragValue::new(&mut lo)
                .speed(speed)
                .custom_formatter(|v, _| format_data_value(v)),
        )
        .on_hover_text("Lower limit: drag or double-click to type");
    let b = ui
        .put(
            hi_rect,
            egui::DragValue::new(&mut hi)
                .speed(speed)
                .custom_formatter(|v, _| format_data_value(v)),
        )
        .on_hover_text("Upper limit: drag or double-click to type");
    if a.changed() || b.changed() {
        plot.color.limits = LimitsMode::Manual;
        plot.color.manual = (lo, hi);
    }

    let bar_resp = ui.interact(
        bar.expand(3.0),
        ui.scope_id().with("colorbar_bar"),
        egui::Sense::click(),
    );
    if bar_resp.hovered() {
        painter.rect_stroke(
            bar.expand(2.0),
            2.0,
            Stroke::new(1.0, ui.visuals().strong_text_color()),
            egui::StrokeKind::Outside,
        );
    }
    if bar_resp
        .on_hover_text("Click to choose a colormap")
        .clicked()
    {
        *picker_open = !*picker_open;
    }
    if *picker_open {
        let area = egui::Area::new(ui.scope_id().with("cmap_picker"))
            .order(egui::Order::Foreground)
            .pivot(Align2::CENTER_BOTTOM)
            .fixed_pos(pos2(card.center().x, card.top() - 6.0))
            .show(ui.ctx(), |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_width(270.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Colormap").strong());
                        ui.checkbox(&mut plot.color.reversed, "Reversed");
                    });
                    colormap_picker(ui, registry, &mut plot.color);
                });
            });
        let clicked_outside = ui.input(|i| i.pointer.any_click())
            && !area.response.contains_pointer()
            && !bar_resp_contains(ui, bar);
        if clicked_outside || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            *picker_open = false;
        }
    }
    ui.rect_contains_pointer(card)
}

fn bar_resp_contains(ui: &Ui, bar: Rect) -> bool {
    ui.input(|i| i.pointer.interact_pos())
        .is_some_and(|p| bar.expand(3.0).contains(p))
}
