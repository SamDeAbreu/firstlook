//! Basic 1-D line plot (milestone 2 adds multiple series, point picking
//! and area averages).

use super::axes::{coord_ticks, format_coord, format_ticks, nice_ticks};
use crate::state::SliceData;
use crate::{GridscopeApp, HoverReadout};
use egui::{Align2, Color32, FontId, Rect, Shape, Stroke, Ui, pos2, vec2};
use gridscope_core::coords::format_data_value;

pub fn show(app: &mut GridscopeApp, ui: &mut Ui, rect: Rect, resp: &egui::Response) {
    let Some(p) = &app.plot else { return };
    let Some(l) = &p.loaded else { return };
    let SliceData::D1(s) = &l.data else { return };
    let coord = &p.coords[p.line_dim];
    let painter = ui.painter_at(rect);
    let text = ui.visuals().text_color();
    let weak = ui.visuals().weak_text_color();
    let plot = Rect::from_min_max(rect.min + vec2(78.0, 46.0), rect.max - vec2(30.0, 56.0));
    if !plot.is_positive() {
        return;
    }
    let n = s.values.len();
    let xs: Vec<f64> = (0..n).map(|i| coord.value(s.xs.source_index(i))).collect();
    let (mut x0, mut x1) = (f64::INFINITY, f64::NEG_INFINITY);
    for &x in &xs {
        if x.is_finite() {
            x0 = x0.min(x);
            x1 = x1.max(x);
        }
    }
    if x0 == x1 {
        x0 -= 0.5;
        x1 += 0.5;
    }
    let (mut y0, mut y1) = (s.stats.min, s.stats.max);
    if !y0.is_finite() {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "All values are missing in this slice",
            FontId::proportional(14.0),
            weak,
        );
        return;
    }
    let pad = ((y1 - y0) * 0.06).max(1e-12);
    y0 -= pad;
    y1 += pad;
    let sx = |x: f64| plot.left() + ((x - x0) / (x1 - x0)) as f32 * plot.width();
    let sy = |y: f64| plot.bottom() - ((y - y0) / (y1 - y0)) as f32 * plot.height();

    let grid = Stroke::new(
        1.0,
        if ui.visuals().dark_mode {
            Color32::from_white_alpha(20)
        } else {
            Color32::from_black_alpha(25)
        },
    );
    let yt = nice_ticks(y0, y1, (plot.height() / 60.0) as usize);
    for (v, label) in yt.iter().zip(format_ticks(&yt)) {
        let y = sy(*v);
        painter.line_segment([pos2(plot.left(), y), pos2(plot.right(), y)], grid);
        painter.text(
            pos2(plot.left() - 8.0, y),
            Align2::RIGHT_CENTER,
            label,
            FontId::proportional(11.0),
            text,
        );
    }
    for v in coord_ticks(coord, x0, x1, (plot.width() / 130.0) as usize) {
        let x = sx(v);
        painter.line_segment([pos2(x, plot.top()), pos2(x, plot.bottom())], grid);
        painter.text(
            pos2(x, plot.bottom() + 6.0),
            Align2::CENTER_TOP,
            format_coord(coord, v, false),
            FontId::proportional(11.0),
            text,
        );
    }
    painter.rect_stroke(plot, 0.0, grid, egui::StrokeKind::Outside);
    painter.text(
        pos2(plot.center().x, plot.bottom() + 26.0),
        Align2::CENTER_TOP,
        coord.dim.label(),
        FontId::proportional(12.0),
        weak,
    );
    painter.text(
        pos2(plot.left(), plot.top() - 10.0),
        Align2::LEFT_BOTTOM,
        p.title(),
        FontId::proportional(13.0),
        text,
    );

    // Line, broken at missing values.
    let color = crate::theme::ACCENT_LIGHT;
    let mut run: Vec<egui::Pos2> = Vec::new();
    let flush = |run: &mut Vec<egui::Pos2>| {
        if run.len() == 1 {
            painter.circle_filled(run[0], 2.0, color);
        } else if run.len() > 1 {
            painter.add(Shape::line(std::mem::take(run), Stroke::new(1.8, color)));
        }
        run.clear();
    };
    for (i, &v) in s.values.iter().enumerate() {
        if v.is_finite() && xs[i].is_finite() {
            run.push(pos2(sx(xs[i]), sy(v as f64)));
        } else {
            flush(&mut run);
        }
    }
    flush(&mut run);
    if n <= 64 {
        for (i, &v) in s.values.iter().enumerate() {
            if v.is_finite() {
                painter.circle_filled(pos2(sx(xs[i]), sy(v as f64)), 2.5, color);
            }
        }
    }

    // Hover: nearest sample.
    if let Some(pos) = resp.hover_pos()
        && plot.expand(8.0).contains(pos)
    {
        let best = (0..n).filter(|&i| xs[i].is_finite()).min_by(|&a, &b| {
            (sx(xs[a]) - pos.x)
                .abs()
                .total_cmp(&(sx(xs[b]) - pos.x).abs())
        });
        if let Some(i) = best {
            let x = sx(xs[i]);
            painter.line_segment(
                [pos2(x, plot.top()), pos2(x, plot.bottom())],
                Stroke::new(1.0, weak),
            );
            let v = s.values[i] as f64;
            if v.is_finite() {
                painter.circle_stroke(pos2(x, sy(v)), 5.0, Stroke::new(2.0, Color32::WHITE));
            }
            let mut coords = Vec::new();
            for d in 0..p.var.ndim() {
                let idx = if d == p.line_dim {
                    s.xs.source_index(i)
                } else {
                    p.indices[d]
                };
                let c = &p.coords[d];
                coords.push((c.dim.dim.clone(), format_coord(c, c.value(idx), true)));
            }
            let readout = HoverReadout {
                value: v.is_finite().then_some(v),
                value_text: if v.is_finite() {
                    format_data_value(v)
                } else {
                    "missing".into()
                },
                coords,
            };
            let label = format!(
                "{} {}\n{}",
                readout.value_text,
                p.var.units().unwrap_or(""),
                readout
                    .coords
                    .iter()
                    .map(|(k, v)| format!("{k} {v}"))
                    .collect::<Vec<_>>()
                    .join("   ")
            );
            let anchor = if x > plot.center().x {
                Align2::RIGHT_TOP
            } else {
                Align2::LEFT_TOP
            };
            let off = if x > plot.center().x { -10.0 } else { 10.0 };
            let galley = painter.layout(label, FontId::proportional(12.0), text, 400.0);
            let r = anchor.anchor_size(
                pos2(x + off, plot.top() + 8.0),
                galley.size() + vec2(16.0, 12.0),
            );
            painter.rect(
                r,
                6.0,
                crate::theme::card_fill(ui.visuals().dark_mode),
                Stroke::new(1.0, ui.visuals().window_stroke.color),
                egui::StrokeKind::Inside,
            );
            painter.galley(r.min + vec2(8.0, 6.0), galley, text);
            app.hover = Some(readout);
        }
    }
}
