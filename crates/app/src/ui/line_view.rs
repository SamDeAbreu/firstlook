//! A line pane: any number of 1-D series on a shared x axis. Time axes from
//! different files line up by date (each series is placed in seconds since
//! 1970 of its own calendar).

use super::axes::{format_ticks, nice_ticks, time_ticks};
use super::layout::PaneCtx;
use crate::panes::{LinePane, Series, unix_ref};
use crate::{Action, HoverReadout};
use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Shape, Stroke, Ui, pos2, vec2};
use firstlook_core::cf::CfTime;
use firstlook_core::coords::{format_data_value, format_number};

/// The time units labels are decoded with, if the first series is in time.
pub fn axis_time(p: &LinePane) -> Option<CfTime> {
    p.series
        .iter()
        .filter(|s| s.visible)
        .find_map(|s| s.x_coord().dim.time.as_ref().map(unix_ref))
}

/// X positions of a series on the pane's axis.
pub fn series_xs(s: &Series) -> Vec<f64> {
    let c = s.x_coord();
    let n = s.values().map(|v| v.len()).unwrap_or(0);
    let stride = 1;
    match &c.dim.time {
        Some(t) => {
            let r = unix_ref(t);
            (0..n)
                .map(|i| {
                    t.decode(c.value(i * stride))
                        .map(|d| r.encode(&d))
                        .unwrap_or(f64::NAN)
                })
                .collect()
        }
        None => (0..n).map(|i| c.value(i * stride)).collect(),
    }
}

pub(crate) fn format_x(t: Option<&CfTime>, v: f64, step: f64) -> String {
    match t {
        Some(t) => match t.decode(v) {
            Some(d) => d.format(
                t.resolution_for_step(step)
                    .max(firstlook_core::cf::TimeResolution::Day),
            ),
            None => format_number(v, step),
        },
        None => format_number(v, step / 10.0),
    }
}

pub fn show(ctx: &mut PaneCtx, p: &mut LinePane, ui: &mut Ui) {
    let xs_cache: Vec<std::sync::Arc<[f64]>> = p.series.iter().map(|s| s.xs.clone()).collect();
    let rect = ui.available_rect_before_wrap();
    let resp = ui.allocate_rect(rect, Sense::click_and_drag());
    if resp.clicked() || resp.drag_started() {
        ctx.actions.push(Action::Focus(ctx.id));
    }
    let painter = ui.painter_at(rect);
    let text = ui.visuals().text_color();
    let weak = ui.visuals().weak_text_color();
    let dark = ui.visuals().dark_mode;

    if p.series.is_empty() {
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            "No series yet.\nClick a point on a map to plot its time series here,\nor use the box or polygon tool on a map to average an area.",
            FontId::proportional(14.0),
            weak,
        );
        return;
    }
    let plot = if ctx.print {
        rect
    } else {
        Rect::from_min_max(rect.min + vec2(72.0, 30.0), rect.max - vec2(18.0, 46.0))
    };
    if !plot.is_positive() {
        return;
    }
    let tx = axis_time(p);

    // Data extent.
    let (mut x0, mut x1) = (f64::INFINITY, f64::NEG_INFINITY);
    for (s, xs) in p.series.iter().zip(&xs_cache) {
        if !s.visible {
            continue;
        }
        for &x in xs.iter() {
            if x.is_finite() {
                x0 = x0.min(x);
                x1 = x1.max(x);
            }
        }
    }
    if !x0.is_finite() {
        loading_legend(&painter, rect, p, text, weak);
        return;
    }
    if x0 == x1 {
        x0 -= 0.5;
        x1 += 0.5;
    }
    let (vx0, vx1) = p.x_range.unwrap_or((x0, x1));

    // Interaction: x zoom and pan; double-click resets.
    let sx = |x: f64, a: f64, b: f64| plot.left() + ((x - a) / (b - a)) as f32 * plot.width();
    let inv =
        |px: f32, a: f64, b: f64| a + (px - plot.left()) as f64 / plot.width() as f64 * (b - a);
    let (mut a, mut b) = (vx0, vx1);
    if let Some(ptr) = resp.hover_pos() {
        let (scroll, zoom) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
        let factor = (-(scroll as f64) * 0.0018).exp() / zoom as f64;
        if (factor - 1.0).abs() > 1e-6 {
            let at = inv(ptr.x, a, b);
            a = at - (at - a) * factor;
            b = at + (b - at) * factor;
            p.x_range = Some((a, b));
        }
    }
    if resp.dragged() {
        let d = resp.drag_delta().x as f64 / plot.width() as f64 * (b - a);
        a -= d;
        b -= d;
        p.x_range = Some((a, b));
    }
    if resp.double_clicked() {
        p.x_range = None;
        (a, b) = (x0, x1);
    }

    // Y extent over the visible x range.
    let (mut y0, mut y1) = (f64::INFINITY, f64::NEG_INFINITY);
    for (s, xs) in p.series.iter().zip(&xs_cache) {
        let (true, Some(v)) = (s.visible, s.values()) else {
            continue;
        };
        for (i, &x) in xs.iter().enumerate() {
            if x >= a && x <= b && v[i].is_finite() {
                y0 = y0.min(v[i] as f64);
                y1 = y1.max(v[i] as f64);
            }
        }
    }
    if !y0.is_finite() {
        (y0, y1) = (0.0, 1.0);
    }
    let pad = ((y1 - y0) * 0.06).max(1e-9 * y1.abs().max(1.0));
    let (y0, y1) = p.y_range.unwrap_or((y0 - pad, y1 + pad));
    let sy = |y: f64| plot.bottom() - ((y - y0) / (y1 - y0)) as f32 * plot.height();

    if ctx.print {
        let first = p.series.iter().find(|s| s.visible);
        p.drawn = Some(crate::panes::LineAxes {
            x: (a, b),
            y: (y0, y1),
            time: tx,
            x_label: first.map(|s| s.x_coord().dim.label()).unwrap_or_default(),
            y_label: first
                .map(|s| match s.var.units() {
                    Some(u) => format!("{} [{u}]", s.var.name),
                    None => s.var.name.clone(),
                })
                .unwrap_or_default(),
        });
    }
    let n_xt = (plot.width() / 140.0).max(2.0) as usize;
    let xt = match &tx {
        Some(t) => time_ticks(t, a, b, n_xt),
        None => nice_ticks(a, b, n_xt),
    };
    let step = xt.windows(2).map(|w| w[1] - w[0]).next().unwrap_or(b - a);
    if !ctx.print {
        // Axes.
        let grid = Stroke::new(
            1.0,
            if dark {
                Color32::from_white_alpha(20)
            } else {
                Color32::from_black_alpha(25)
            },
        );
        let yt = nice_ticks(y0, y1, (plot.height() / 55.0) as usize);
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
        for v in &xt {
            let x = sx(*v, a, b);
            painter.line_segment([pos2(x, plot.top()), pos2(x, plot.bottom())], grid);
            painter.text(
                pos2(x, plot.bottom() + 6.0),
                Align2::CENTER_TOP,
                format_x(tx.as_ref(), *v, step),
                FontId::proportional(11.0),
                text,
            );
        }
        painter.rect_stroke(plot, 0.0, grid, egui::StrokeKind::Outside);
        let xlabel = p
            .series
            .iter()
            .find(|s| s.visible)
            .map(|s| s.x_coord().dim.label())
            .unwrap_or_default();
        painter.text(
            pos2(plot.center().x, plot.bottom() + 24.0),
            Align2::CENTER_TOP,
            xlabel,
            FontId::proportional(12.0),
            weak,
        );
    }

    // Series, drawn as a min/max envelope per pixel column when dense.
    let clip = painter.with_clip_rect(plot.expand(1.0));
    for (s, xs) in p.series.iter().zip(&xs_cache) {
        let (true, Some(v)) = (s.visible, s.values()) else {
            continue;
        };
        draw_series(
            &clip,
            xs,
            v,
            s.color,
            plot,
            |x| sx(x, a, b),
            &sy,
            a,
            b,
            ctx.line_scale,
            s.style,
        );
    }

    if !ctx.print {
        legend(&painter, plot, p, text, weak, dark);
    }

    // Hover: values of every series at the pointer's x.
    if let Some(ptr) = resp.hover_pos()
        && plot.expand(6.0).contains(ptr)
        && !resp.dragged()
        && !ctx.exporting
    {
        let xv = inv(ptr.x, a, b);
        painter.line_segment(
            [pos2(ptr.x, plot.top()), pos2(ptr.x, plot.bottom())],
            Stroke::new(1.0, weak),
        );
        let mut lines: Vec<(Color32, String)> = Vec::new();
        let mut readout = HoverReadout::default();
        for (s, xs) in p.series.iter().zip(&xs_cache) {
            let (true, Some(v)) = (s.visible, s.values()) else {
                continue;
            };
            let Some(i) = nearest(xs, xv) else { continue };
            let val = v[i] as f64;
            if val.is_finite() {
                clip.circle(
                    pos2(sx(xs[i], a, b), sy(val)),
                    4.0,
                    s.color,
                    Stroke::new(1.5, Color32::WHITE),
                );
            }
            let vt = if val.is_finite() {
                format_data_value(val)
            } else {
                "missing".into()
            };
            lines.push((
                s.color,
                format!("{}  {vt} {}", s.label, s.var.units().unwrap_or("")),
            ));
            if readout.value.is_none() {
                readout.value = val.is_finite().then_some(val);
                readout.value_text = vt;
            }
        }
        let head = format_x(tx.as_ref(), xv, step / 4.0);
        readout.coords.push(("x".into(), head.clone()));
        hover_box(
            &painter,
            plot,
            ptr,
            &head,
            &lines,
            text,
            dark,
            ui.visuals().window_stroke.color,
        );
        *ctx.hover = Some(readout);
        if resp.clicked() {
            ctx.actions.push(Action::JumpTo {
                pane: ctx.id,
                x: xv,
                time: tx,
            });
        }
    }
}

fn nearest(xs: &[f64], x: f64) -> Option<usize> {
    if xs.is_empty() {
        return None;
    }
    // Coordinates are usually monotonic: binary search, then check neighbours.
    let asc = xs.first() <= xs.last();
    let pos = xs.partition_point(|&v| if asc { v < x } else { v > x });
    [pos.saturating_sub(1), pos.min(xs.len() - 1)]
        .into_iter()
        .filter(|&i| xs[i].is_finite())
        .min_by(|&i, &j| (xs[i] - x).abs().total_cmp(&(xs[j] - x).abs()))
}

#[allow(clippy::too_many_arguments)]
fn draw_series(
    painter: &egui::Painter,
    xs: &[f64],
    v: &[f32],
    color: Color32,
    plot: Rect,
    sx: impl Fn(f64) -> f32,
    sy: &impl Fn(f64) -> f32,
    a: f64,
    b: f64,
    scale: f32,
    style: crate::panes::SeriesStyle,
) {
    use crate::panes::{Dash, MarkerKind};
    let scale = scale * style.width.max(0.1);
    let n = v.len().min(xs.len());
    let in_view: Vec<usize> = (0..n)
        .filter(|&i| xs[i] >= a - (b - a) * 0.01 && xs[i] <= b + (b - a) * 0.01)
        .collect();
    let stroke = Stroke::new(1.6 * scale, color);
    if in_view.len() > (plot.width() * 2.0) as usize {
        // Envelope: one vertical segment per pixel column.
        let cols = plot.width().max(1.0) as usize + 1;
        let mut lo = vec![f64::INFINITY; cols];
        let mut hi = vec![f64::NEG_INFINITY; cols];
        for &i in &in_view {
            if v[i].is_finite() {
                let c = ((sx(xs[i]) - plot.left()).max(0.0) as usize).min(cols - 1);
                lo[c] = lo[c].min(v[i] as f64);
                hi[c] = hi[c].max(v[i] as f64);
            }
        }
        let mut prev: Option<Pos2> = None;
        for c in 0..cols {
            if lo[c].is_finite() {
                let x = plot.left() + c as f32;
                painter.line_segment([pos2(x, sy(lo[c])), pos2(x, sy(hi[c]))], stroke);
                let mid = pos2(x, sy((lo[c] + hi[c]) / 2.0));
                if let Some(p) = prev {
                    painter.line_segment([p, mid], Stroke::new(scale, color));
                }
                prev = Some(mid);
            } else {
                prev = None;
            }
        }
        return;
    }
    let mut run: Vec<Pos2> = Vec::new();
    let flush = |run: &mut Vec<Pos2>| {
        if run.len() == 1 {
            painter.circle_filled(run[0], 2.0 * scale, color);
        } else if run.len() > 1 {
            let pts = std::mem::take(run);
            match style.dash {
                Dash::Solid => {
                    painter.add(Shape::line(pts, stroke));
                }
                Dash::Dashed => {
                    painter.extend(Shape::dashed_line(&pts, stroke, 6.0 * scale, 4.0 * scale));
                }
                Dash::Dotted => {
                    painter.extend(Shape::dotted_line(&pts, color, 3.2 * scale, 0.9 * scale));
                }
            }
        }
        run.clear();
    };
    for &i in &in_view {
        if v[i].is_finite() && xs[i].is_finite() {
            run.push(pos2(sx(xs[i]), sy(v[i] as f64)));
        } else {
            flush(&mut run);
        }
    }
    flush(&mut run);
    let marker = match style.marker {
        MarkerKind::Auto if in_view.len() <= 64 => MarkerKind::Circle,
        MarkerKind::Auto => MarkerKind::None,
        m => m,
    };
    if marker != MarkerKind::None {
        let r = 2.5 * scale;
        for &i in &in_view {
            if !v[i].is_finite() {
                continue;
            }
            let c = pos2(sx(xs[i]), sy(v[i] as f64));
            match marker {
                MarkerKind::Square => {
                    painter.rect_filled(
                        Rect::from_center_size(c, egui::vec2(1.7 * r, 1.7 * r)),
                        0.0,
                        color,
                    );
                }
                MarkerKind::Triangle => {
                    painter.add(Shape::convex_polygon(
                        vec![
                            c + egui::vec2(0.0, -1.15 * r),
                            c + egui::vec2(r, 0.7 * r),
                            c + egui::vec2(-r, 0.7 * r),
                        ],
                        color,
                        Stroke::NONE,
                    ));
                }
                _ => {
                    painter.circle_filled(c, r, color);
                }
            }
        }
    }
}

fn legend(
    painter: &egui::Painter,
    plot: Rect,
    p: &LinePane,
    text: Color32,
    weak: Color32,
    dark: bool,
) {
    let mut y = plot.top() + 8.0;
    let x = plot.left() + 10.0;
    let rows: Vec<(Color32, String, bool)> = p
        .series
        .iter()
        .map(|s| {
            let state = match s.state.as_ref().and_then(|st| st.progress()) {
                Some(f) => format!("  loading {:.0}%", f * 100.0),
                None => match &s.state {
                    Some(crate::panes::SeriesState::Failed { error, .. }) => {
                        format!("  failed: {error}")
                    }
                    _ => String::new(),
                },
            };
            (s.color, format!("{}{state}", s.label), s.visible)
        })
        .collect();
    let w = rows
        .iter()
        .map(|r| r.1.len() as f32 * 6.4)
        .fold(80.0, f32::max)
        + 30.0;
    let bg = Rect::from_min_size(
        pos2(x - 6.0, y - 4.0),
        vec2(w.min(plot.width() - 12.0), rows.len() as f32 * 18.0 + 6.0),
    );
    painter.rect_filled(bg, 6.0, crate::theme::card_fill(dark).gamma_multiply(0.85));
    for (c, label, visible) in rows {
        painter.line_segment(
            [pos2(x, y + 7.0), pos2(x + 16.0, y + 7.0)],
            Stroke::new(2.5, if visible { c } else { c.gamma_multiply(0.3) }),
        );
        painter.text(
            pos2(x + 22.0, y),
            Align2::LEFT_TOP,
            label,
            FontId::proportional(11.5),
            if visible { text } else { weak },
        );
        y += 18.0;
    }
}

fn loading_legend(painter: &egui::Painter, rect: Rect, p: &LinePane, text: Color32, weak: Color32) {
    let msg: Vec<String> = p
        .series
        .iter()
        .map(|s| match s.state.as_ref().and_then(|st| st.progress()) {
            Some(f) => format!("{}: loading {:.0}%", s.label, f * 100.0),
            None => format!("{}: no data", s.label),
        })
        .collect();
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        msg.join("\n"),
        FontId::proportional(13.0),
        text,
    );
    let _ = weak;
}

#[allow(clippy::too_many_arguments)]
fn hover_box(
    painter: &egui::Painter,
    plot: Rect,
    ptr: Pos2,
    head: &str,
    lines: &[(Color32, String)],
    text: Color32,
    dark: bool,
    stroke: Color32,
) {
    let font = FontId::proportional(12.0);
    let head_g = painter.layout_no_wrap(head.to_string(), FontId::proportional(12.5), text);
    let galleys: Vec<_> = lines
        .iter()
        .map(|(_, l)| painter.layout_no_wrap(l.clone(), font.clone(), text))
        .collect();
    let w = galleys
        .iter()
        .map(|g| g.size().x + 20.0)
        .fold(head_g.size().x, f32::max)
        + 16.0;
    let h = 10.0 + head_g.size().y + 6.0 + galleys.len() as f32 * 17.0 + 6.0;
    let mut origin = pos2(
        ptr.x + 14.0,
        (ptr.y + 14.0)
            .min(plot.bottom() - h - 4.0)
            .max(plot.top() + 4.0),
    );
    if origin.x + w > plot.right() {
        origin.x = ptr.x - 14.0 - w;
    }
    let r = Rect::from_min_size(origin, vec2(w, h));
    painter.rect(
        r,
        6.0,
        crate::theme::card_fill(dark),
        Stroke::new(1.0, stroke),
        egui::StrokeKind::Inside,
    );
    painter.galley(r.min + vec2(8.0, 6.0), head_g, text);
    let mut y = r.top() + 28.0;
    for ((c, _), g) in lines.iter().zip(galleys) {
        painter.rect_filled(
            Rect::from_min_size(pos2(r.left() + 8.0, y + 3.0), vec2(10.0, 10.0)),
            2.0,
            *c,
        );
        painter.galley(pos2(r.left() + 24.0, y), g, text);
        y += 17.0;
    }
}

#[cfg(test)]
mod tests {
    use super::nearest;

    #[test]
    fn nearest_sample() {
        let xs = [0.0, 1.0, 2.0, 3.0];
        assert_eq!(nearest(&xs, 1.4), Some(1));
        assert_eq!(nearest(&xs, 1.6), Some(2));
        assert_eq!(nearest(&xs, -5.0), Some(0));
        assert_eq!(nearest(&xs, 9.0), Some(3));
        let desc = [3.0, 2.0, 1.0];
        assert_eq!(nearest(&desc, 1.9), Some(1));
        assert_eq!(nearest(&[], 1.0), None);
    }
}
