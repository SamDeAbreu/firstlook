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
/// The dimension name along the x axis (of the first visible series).
pub fn axis_dim(p: &LinePane) -> Option<String> {
    p.series
        .iter()
        .find(|s| s.visible)
        .map(|s| s.x_coord().dim.dim.clone())
}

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

/// The plot area's geometry: the coordinate axis runs along x, or along y
/// (upwards) when the pane's axes are swapped.
#[derive(Clone, Copy)]
struct Frame {
    plot: Rect,
    swap: bool,
    /// Visible coordinate range (a may exceed b: a reversed axis).
    a: f64,
    b: f64,
    /// Visible value range.
    y0: f64,
    y1: f64,
}

impl Frame {
    /// Length of the coordinate axis in points.
    fn clen(&self) -> f32 {
        if self.swap {
            self.plot.height()
        } else {
            self.plot.width()
        }
    }
    /// Distance along the coordinate axis from its start.
    fn c_off(&self, c: f64) -> f32 {
        ((c - self.a) / (self.b - self.a)) as f32 * self.clen()
    }
    fn v_off(&self, v: f64) -> f32 {
        let len = if self.swap {
            self.plot.width()
        } else {
            self.plot.height()
        };
        ((v - self.y0) / (self.y1 - self.y0)) as f32 * len
    }
    fn at(&self, c: f64, v: f64) -> Pos2 {
        if self.swap {
            pos2(
                self.plot.left() + self.v_off(v),
                self.plot.bottom() - self.c_off(c),
            )
        } else {
            pos2(
                self.plot.left() + self.c_off(c),
                self.plot.bottom() - self.v_off(v),
            )
        }
    }
    /// Screen position of coordinate `c` along its axis (x, or y if swapped).
    fn c_screen(&self, c: f64) -> f32 {
        if self.swap {
            self.plot.bottom() - self.c_off(c)
        } else {
            self.plot.left() + self.c_off(c)
        }
    }
    fn v_screen(&self, v: f64) -> f32 {
        if self.swap {
            self.plot.left() + self.v_off(v)
        } else {
            self.plot.bottom() - self.v_off(v)
        }
    }
    /// The coordinate under a screen point.
    fn coord_at(&self, p: Pos2) -> f64 {
        let t = if self.swap {
            (self.plot.bottom() - p.y) / self.plot.height()
        } else {
            (p.x - self.plot.left()) / self.plot.width()
        };
        self.a + t as f64 * (self.b - self.a)
    }
    /// A line across the value axis at coordinate `c`.
    fn across(&self, c: f64) -> [Pos2; 2] {
        let k = self.c_screen(c);
        if self.swap {
            [pos2(self.plot.left(), k), pos2(self.plot.right(), k)]
        } else {
            [pos2(k, self.plot.top()), pos2(k, self.plot.bottom())]
        }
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
    let tx = axis_time(p);
    let swap = p.swap;
    let plot = if ctx.print {
        rect
    } else {
        // Date labels on a vertical axis need more room on the left.
        let left = if swap && tx.is_some() { 112.0 } else { 72.0 };
        Rect::from_min_max(rect.min + vec2(left, 30.0), rect.max - vec2(18.0, 46.0))
    };
    if !plot.is_positive() {
        return;
    }

    // Data extent along the coordinate.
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
    let (mut a, mut b) = p.x_range.unwrap_or((x0, x1));
    let mut f = Frame {
        plot,
        swap,
        a,
        b,
        y0: 0.0,
        y1: 1.0,
    };

    // The current-time marker: where the linked panes are, and whether the
    // pointer is on it (dragging it moves them instead of panning).
    let marker = match (&tx, ctx.time_cursor, ctx.linked && !ctx.print) {
        (Some(t), Some(date), true) => Some(t.encode(&date)),
        _ => None,
    };
    let drag_id = ui.scope_id().with(("time_marker_drag", ctx.id));
    let near_marker = |pos: Pos2, f: &Frame| {
        marker.is_some_and(|m| {
            let k = f.c_screen(m);
            let d = if f.swap { pos.y - k } else { pos.x - k };
            d.abs() <= 6.0 && plot.expand(4.0).contains(pos)
        })
    };
    // Where the button went down: the drag starts a few points later.
    if resp.drag_started()
        && let Some(pos) = ui.input(|i| i.pointer.press_origin())
        && near_marker(pos, &f)
    {
        ui.data_mut(|d| d.insert_temp(drag_id, true));
    }
    let dragging_marker = ui.data(|d| d.get_temp::<bool>(drag_id)).unwrap_or(false);
    if resp.drag_stopped() {
        ui.data_mut(|d| d.remove::<bool>(drag_id));
    }

    // Interaction: zoom and pan along the coordinate; double-click resets.
    let range_before = p.x_range;
    if let Some(ptr) = resp.hover_pos() {
        let (scroll, zoom) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
        let factor = (-(scroll as f64) * 0.0018).exp() / zoom as f64;
        if (factor - 1.0).abs() > 1e-6 {
            let at = f.coord_at(ptr);
            a = at - (at - a) * factor;
            b = at + (b - at) * factor;
            p.x_range = Some((a, b));
        }
        if near_marker(ptr, &f) || dragging_marker {
            ui.ctx().set_cursor_icon(if swap {
                egui::CursorIcon::ResizeVertical
            } else {
                egui::CursorIcon::ResizeHorizontal
            });
        }
    }
    if resp.dragged() && !dragging_marker {
        let d = resp.drag_delta();
        let shift = if swap {
            -d.y as f64 / plot.height() as f64
        } else {
            d.x as f64 / plot.width() as f64
        } * (b - a);
        a -= shift;
        b -= shift;
        p.x_range = Some((a, b));
    }
    if resp.double_clicked() {
        p.x_range = None;
        (a, b) = (x0, x1);
    }
    // Linked line plots follow a pan, zoom or reset made here.
    if p.link_view && p.x_range != range_before && !ctx.print {
        ctx.actions.push(Action::SyncView(ctx.id, false));
    }
    (f.a, f.b) = (a, b);
    let (lo, hi) = (a.min(b), a.max(b));

    // Value extent over the visible coordinate range.
    let (mut y0, mut y1) = (f64::INFINITY, f64::NEG_INFINITY);
    for (s, xs) in p.series.iter().zip(&xs_cache) {
        let (true, Some(v)) = (s.visible, s.values()) else {
            continue;
        };
        for (i, &x) in xs.iter().enumerate() {
            if x >= lo && x <= hi && v[i].is_finite() {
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
    (f.y0, f.y1) = (y0, y1);
    p.shown = Some(((a, b), (y0, y1)));

    let first = p.series.iter().find(|s| s.visible);
    let coord_label = first.map(|s| s.x_coord().dim.label()).unwrap_or_default();
    if ctx.print {
        let value_label = first
            .map(|s| match s.var.units() {
                Some(u) => format!("{} [{u}]", s.var.name),
                None => s.var.name.clone(),
            })
            .unwrap_or_default();
        p.drawn = Some(if swap {
            crate::panes::LineAxes {
                x: (y0, y1),
                y: (a, b),
                time: tx,
                x_label: value_label,
                y_label: coord_label.clone(),
                swap: true,
            }
        } else {
            crate::panes::LineAxes {
                x: (a, b),
                y: (y0, y1),
                time: tx,
                x_label: coord_label.clone(),
                y_label: value_label,
                swap: false,
            }
        });
    }
    let n_ct = (f.clen() / if swap { 55.0 } else { 140.0 }).max(2.0) as usize;
    let ct = match &tx {
        Some(t) => time_ticks(t, lo, hi, n_ct),
        None => nice_ticks(lo, hi, n_ct),
    };
    let step = ct.windows(2).map(|w| w[1] - w[0]).next().unwrap_or(hi - lo);
    if !ctx.print {
        let grid = Stroke::new(
            1.0,
            if dark {
                Color32::from_white_alpha(20)
            } else {
                Color32::from_black_alpha(25)
            },
        );
        let vlen = if swap { plot.width() } else { plot.height() };
        let vt = nice_ticks(
            y0.min(y1),
            y0.max(y1),
            (vlen / if swap { 110.0 } else { 55.0 }) as usize,
        );
        let value_ticks: Vec<(f32, String)> = vt
            .iter()
            .zip(format_ticks(&vt))
            .map(|(v, l)| (f.v_screen(*v), l))
            .collect();
        let coord_ticks: Vec<(f32, String)> = ct
            .iter()
            .map(|c| (f.c_screen(*c), format_x(tx.as_ref(), *c, step)))
            .collect();
        let (h_ticks, v_ticks) = if swap {
            (value_ticks, coord_ticks)
        } else {
            (coord_ticks, value_ticks)
        };
        for (y, label) in v_ticks {
            painter.line_segment([pos2(plot.left(), y), pos2(plot.right(), y)], grid);
            painter.text(
                pos2(plot.left() - 8.0, y),
                Align2::RIGHT_CENTER,
                label,
                FontId::proportional(11.0),
                text,
            );
        }
        for (x, label) in h_ticks {
            painter.line_segment([pos2(x, plot.top()), pos2(x, plot.bottom())], grid);
            painter.text(
                pos2(x, plot.bottom() + 6.0),
                Align2::CENTER_TOP,
                label,
                FontId::proportional(11.0),
                text,
            );
        }
        painter.rect_stroke(plot, 0.0, grid, egui::StrokeKind::Outside);
        if swap {
            painter.text(
                pos2(rect.left() + 8.0, plot.top() - 8.0),
                Align2::LEFT_BOTTOM,
                coord_label,
                FontId::proportional(12.0),
                weak,
            );
        } else {
            painter.text(
                pos2(plot.center().x, plot.bottom() + 24.0),
                Align2::CENTER_TOP,
                coord_label,
                FontId::proportional(12.0),
                weak,
            );
        }
    }

    // Series, drawn as a min/max envelope per pixel when dense.
    let clip = painter.with_clip_rect(plot.expand(1.0));
    for (s, xs) in p.series.iter().zip(&xs_cache) {
        let (true, Some(v)) = (s.visible, s.values()) else {
            continue;
        };
        draw_series(&clip, xs, v, s.color, &f, ctx.line_scale, s.style);
    }

    // The current time, with a handle on the coordinate axis.
    if let Some(m) = marker
        && m >= lo
        && m <= hi
    {
        let col = if dark {
            crate::theme::ACCENT_LIGHT
        } else {
            crate::theme::ACCENT
        };
        let [p0, p1] = f.across(m);
        clip.line_segment([p0, p1], Stroke::new(1.6, col));
        let h = 5.0;
        let tri = if swap {
            vec![p0, p0 + vec2(-h, -h), p0 + vec2(-h, h)]
        } else {
            vec![p1, p1 + vec2(-h, h), p1 + vec2(h, h)]
        };
        painter.add(Shape::convex_polygon(tri, col, Stroke::NONE));
    }
    if dragging_marker
        && resp.dragged()
        && let Some(ptr) = resp.interact_pointer_pos()
    {
        let c = f.coord_at(ptr).clamp(lo, hi);
        ctx.actions.push(Action::JumpTo {
            pane: ctx.id,
            x: c,
            time: tx,
            along: axis_dim(p),
        });
    }

    if !ctx.print && p.legend {
        legend(&painter, plot, p, text, weak, dark);
    }

    // The pointer over another linked line plot along the same kind of
    // axis: a line there, and this plot's values at it.
    let x_kind = p
        .primary()
        .map(|s| s.x_coord())
        .map(|x| (x.dim.time.is_some(), x.dim.units.clone()));
    if let Some(ptr) = ctx.pointer.clone()
        && let super::pointer::At::Line { x, time, units } = &ptr.at
        && let Some((my_time, my_units)) = &x_kind
        && my_time == time
        && (*time || my_units == units)
        && (lo..=hi).contains(x)
    {
        let [h0, h1] = f.across(*x);
        let halo = Stroke::new(3.0, Color32::from_black_alpha(110));
        painter.line_segment([h0, h1], halo);
        painter.line_segment([h0, h1], Stroke::new(1.5, Color32::WHITE));
        let mut lines: Vec<(Color32, String, String)> = Vec::new();
        for (s, xs) in p.series.iter().zip(&xs_cache) {
            let (true, Some(v)) = (s.visible, s.values()) else {
                continue;
            };
            let Some(i) = nearest(xs, *x) else { continue };
            let val = v[i] as f64;
            if val.is_finite() {
                clip.circle(
                    f.at(xs[i], val),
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
                s.label.clone(),
                format!("  {vt} {}", s.var.units().unwrap_or("")),
            ));
        }
        let mid = pos2((h0.x + h1.x) / 2.0, (h0.y + h1.y) / 2.0);
        hover_box(
            &painter,
            plot,
            mid,
            &format_x(tx.as_ref(), *x, step / 4.0),
            &lines,
            text,
            dark,
            ui.visuals().window_stroke.color,
        );
    }

    // Hover: values of every series at the pointer's coordinate.
    if let Some(ptr) = resp.hover_pos()
        && plot.expand(6.0).contains(ptr)
        && !(resp.dragged() && !dragging_marker)
        && !ctx.exporting
    {
        let xv = f.coord_at(ptr);
        // The readout names the sample it reports (of the first visible
        // series), not the pointer's in-between coordinate.
        let shown_x = p
            .series
            .iter()
            .zip(&xs_cache)
            .filter(|(s, _)| s.visible && s.values().is_some())
            .find_map(|(_, xs)| nearest(xs, xv).map(|i| xs[i]))
            .unwrap_or(xv);
        let [h0, h1] = f.across(shown_x);
        painter.line_segment([h0, h1], Stroke::new(1.0, weak));
        if let Some((time, units)) = x_kind.clone() {
            ctx.share_pointer(
                super::pointer::At::Line {
                    x: shown_x,
                    time,
                    units,
                },
                None,
            );
        }
        // (color, series name, value): a long name is shortened to fit.
        let mut lines: Vec<(Color32, String, String)> = Vec::new();
        let mut readout = HoverReadout::default();
        for (s, xs) in p.series.iter().zip(&xs_cache) {
            let (true, Some(v)) = (s.visible, s.values()) else {
                continue;
            };
            let Some(i) = nearest(xs, xv) else { continue };
            let val = v[i] as f64;
            if val.is_finite() {
                clip.circle(
                    f.at(xs[i], val),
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
                s.label.clone(),
                format!("  {vt} {}", s.var.units().unwrap_or("")),
            ));
            if readout.value.is_none() {
                readout.value = val.is_finite().then_some(val);
                readout.value_text = vt;
            }
        }
        let head = format_x(tx.as_ref(), shown_x, step / 4.0);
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
                along: axis_dim(p),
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

fn draw_series(
    painter: &egui::Painter,
    xs: &[f64],
    v: &[f32],
    color: Color32,
    f: &Frame,
    scale: f32,
    style: crate::panes::SeriesStyle,
) {
    use crate::panes::{Dash, MarkerKind};
    let scale = scale * style.width.max(0.1);
    let n = v.len().min(xs.len());
    let (lo, hi) = (f.a.min(f.b), f.a.max(f.b));
    let margin = (hi - lo) * 0.01;
    let in_view: Vec<usize> = (0..n)
        .filter(|&i| xs[i] >= lo - margin && xs[i] <= hi + margin)
        .collect();
    let stroke = Stroke::new(1.6 * scale, color);
    let clen = f.clen().max(1.0);
    if in_view.len() > (clen * 2.0) as usize {
        // Envelope: one segment across the value axis per pixel along the
        // coordinate axis.
        let bins = clen as usize + 1;
        let mut vlo = vec![f64::INFINITY; bins];
        let mut vhi = vec![f64::NEG_INFINITY; bins];
        for &i in &in_view {
            if v[i].is_finite() {
                let k = (f.c_off(xs[i]).max(0.0) as usize).min(bins - 1);
                vlo[k] = vlo[k].min(v[i] as f64);
                vhi[k] = vhi[k].max(v[i] as f64);
            }
        }
        let coord = |k: usize| f.a + (k as f64 + 0.5) / clen as f64 * (f.b - f.a);
        let mut prev: Option<Pos2> = None;
        for k in 0..bins {
            if vlo[k].is_finite() {
                let c = coord(k);
                painter.line_segment([f.at(c, vlo[k]), f.at(c, vhi[k])], stroke);
                let mid = f.at(c, (vlo[k] + vhi[k]) / 2.0);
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
            run.push(f.at(xs[i], v[i] as f64));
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
            let c = f.at(xs[i], v[i] as f64);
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
    lines: &[(Color32, String, String)],
    text: Color32,
    dark: bool,
    stroke: Color32,
) {
    let font = FontId::proportional(12.0);
    let head_g = painter.layout_no_wrap(head.to_string(), FontId::proportional(12.5), text);
    // The box fits the pane (which clips it): long series names are cut
    // with an ellipsis, the value always shows.
    let pane = painter.clip_rect();
    let room = (pane.width() - 8.0 - 16.0 - 20.0).max(60.0);
    let galleys: Vec<_> = lines
        .iter()
        .map(|(_, name, value)| {
            let value_g = painter.layout_no_wrap(value.clone(), font.clone(), text);
            let name_room = (room - value_g.size().x).max(30.0);
            let mut job = egui::text::LayoutJob::single_section(
                name.clone(),
                egui::TextFormat::simple(font.clone(), text),
            );
            job.wrap = egui::text::TextWrapping::truncate_at_width(name_room);
            (painter.layout_job(job), value_g)
        })
        .collect();
    let w = galleys
        .iter()
        .map(|(n, v)| n.size().x + v.size().x + 20.0)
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
    // Near the right edge: keep the box on the pane.
    origin.x = origin.x.min(pane.right() - w - 4.0).max(pane.left() + 4.0);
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
    for ((c, _, _), (name, value)) in lines.iter().zip(galleys) {
        painter.rect_filled(
            Rect::from_min_size(pos2(r.left() + 8.0, y + 3.0), vec2(10.0, 10.0)),
            2.0,
            *c,
        );
        let x = r.left() + 24.0 + name.size().x;
        painter.galley(pos2(r.left() + 24.0, y), name, text);
        painter.galley(pos2(x, y), value, text);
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
