//! Axis ticks drawn as small pills on the canvas edges (Octant-style), with
//! optional faint grid lines. Tick values are in coordinate space; labels
//! use decoded dates and hemispheres where they apply.

use crate::state::Mapping;
use crate::theme;
use egui::{Align2, Color32, FontId, Painter, Pos2, Rect, Stroke, pos2, vec2};
use firstlook_core::cf::AxisKind;
use firstlook_core::coords::{Coord, format_number};

/// "Nice" tick values covering `[lo, hi]`, about `target` of them.
pub fn nice_ticks(lo: f64, hi: f64, target: usize) -> Vec<f64> {
    if !lo.is_finite() || !hi.is_finite() || hi <= lo || target == 0 {
        return vec![];
    }
    let raw = (hi - lo) / target as f64;
    let mag = 10f64.powf(raw.log10().floor());
    let norm = raw / mag;
    let step = mag
        * if norm < 1.5 {
            1.0
        } else if norm < 3.0 {
            2.0
        } else if norm < 7.0 {
            5.0
        } else {
            10.0
        };
    // Integer multiples, divided rather than multiplied for sub-unit steps so
    // values land exactly (0.3, not 0.30000000000000004).
    let inv = (1.0 / step).round();
    let exact = |k: f64| {
        if step < 1.0 && inv > 0.0 {
            k / inv
        } else {
            k * step
        }
    };
    let mut k = (lo / step).ceil();
    let mut out = Vec::new();
    while exact(k) <= hi + step * 1e-9 && out.len() < 200 {
        let v = exact(k);
        out.push(if v == 0.0 { 0.0 } else { v });
        k += 1.0;
    }
    out
}

/// Label for an axis tick or readout: dates for time, hemispheres for
/// lat/lon when `hemi` is set, plain numbers otherwise.
pub fn format_coord(coord: &Coord, v: f64, hemi: bool) -> String {
    if coord.dim.time.is_some() || coord.labels.is_some() {
        return coord.format_value(v, false);
    }
    let step = coord.step().abs();
    match (coord.dim.kind, hemi) {
        (AxisKind::Latitude, true) => {
            let s = format_number(v.abs(), step);
            if v > 0.0 {
                format!("{s}°N")
            } else if v < 0.0 {
                format!("{s}°S")
            } else {
                "0°".into()
            }
        }
        (AxisKind::Longitude, true) => {
            let w = (v + 180.0).rem_euclid(360.0) - 180.0;
            let s = format_number(w.abs(), step);
            if w > 0.0 && w < 180.0 {
                format!("{s}°E")
            } else if w < 0.0 {
                format!("{s}°W")
            } else {
                format!("{s}°")
            }
        }
        _ => format_number(v, step / 10.0),
    }
}

/// A tick label on a rounded backing, shifted inward so it never hangs past
/// `bounds` (end ticks sit right on the pane edge and would be cut off).
fn pill(
    painter: &Painter,
    bounds: Rect,
    pos: Pos2,
    anchor: Align2,
    text: &str,
    dark: bool,
) -> Rect {
    let font = FontId::proportional(11.0);
    let color = if dark {
        Color32::from_rgb(0xC9, 0xCC, 0xD0)
    } else {
        Color32::from_rgb(0x30, 0x34, 0x3A)
    };
    let galley = painter.layout_no_wrap(text.to_string(), font, color);
    let size = galley.size() + vec2(8.0, 3.0);
    let rect = keep_inside(anchor.anchor_size(pos, size), bounds.shrink(1.0));
    painter.rect_filled(rect, 4.0, theme::pill_fill(dark));
    painter.galley(rect.min + vec2(4.0, 1.5), galley, color);
    rect
}

/// Moves `r` (without resizing) so it lies inside `bounds` where it fits.
fn keep_inside(r: Rect, bounds: Rect) -> Rect {
    let mut d = vec2(0.0, 0.0);
    if r.left() < bounds.left() {
        d.x = bounds.left() - r.left();
    } else if r.right() > bounds.right() {
        d.x = bounds.right() - r.right();
    }
    if r.top() < bounds.top() {
        d.y = bounds.top() - r.top();
    } else if r.bottom() > bounds.bottom() {
        d.y = bounds.bottom() - r.bottom();
    }
    r.translate(d)
}

/// Ticks at multiples of degree-friendly steps (…, 10, 15, 30, 45, 60, 90).
pub fn degree_ticks(lo: f64, hi: f64, target: usize) -> Vec<f64> {
    if !lo.is_finite() || !hi.is_finite() || hi <= lo || target == 0 {
        return vec![];
    }
    let raw = (hi - lo) / target as f64;
    if raw < 1.0 {
        return nice_ticks(lo, hi, target);
    }
    let step = [
        1.0, 2.0, 5.0, 10.0, 15.0, 20.0, 30.0, 45.0, 60.0, 90.0, 180.0,
    ]
    .into_iter()
    .find(|&s| s >= raw * 0.9)
    .unwrap_or(180.0);
    let mut v = (lo / step).ceil() * step;
    let mut out = Vec::new();
    while v <= hi + 1e-9 && out.len() < 200 {
        out.push(v);
        v += step;
    }
    out
}

/// Ticks for a CF time coordinate: whole minutes/hours/days/months/years
/// in the coordinate's own calendar. Values are in the coordinate's units.
pub fn time_ticks(t: &firstlook_core::cf::CfTime, lo: f64, hi: f64, target: usize) -> Vec<f64> {
    use firstlook_core::cf::CalDateTime;
    if !lo.is_finite() || !hi.is_finite() || hi <= lo || target == 0 {
        return vec![];
    }
    let unit_s = t.encode(&CalDateTime {
        second: 1.0,
        ..t.epoch
    }) - t.encode(&t.epoch);
    let span_s = (hi - lo) / unit_s.max(1e-30);
    let raw_s = span_s / target as f64;
    const DAY: f64 = 86400.0;
    let steps = [
        1.0,
        2.0,
        5.0,
        10.0,
        15.0,
        30.0,
        60.0,
        120.0,
        300.0,
        600.0,
        900.0,
        1800.0,
        3600.0,
        2.0 * 3600.0,
        3.0 * 3600.0,
        6.0 * 3600.0,
        12.0 * 3600.0,
        DAY,
        2.0 * DAY,
        5.0 * DAY,
        7.0 * DAY,
        14.0 * DAY,
    ];
    if let Some(&step_s) = steps.iter().find(|&&s| s >= raw_s * 0.8) {
        // Align to multiples of the step counted from the epoch's midnight.
        let midnight = t.encode(&CalDateTime::date(t.epoch.year, t.epoch.month, t.epoch.day));
        let step = step_s * unit_s;
        let mut v = midnight + ((lo - midnight) / step).ceil() * step;
        let mut out = Vec::new();
        while v <= hi + step * 1e-9 && out.len() < 200 {
            out.push(v);
            v += step;
        }
        return out;
    }
    // Months and years: walk the calendar.
    let (Some(a), Some(_)) = (t.decode(lo), t.decode(hi)) else {
        return nice_ticks(lo, hi, target);
    };
    let months = (raw_s / (30.0 * DAY)).max(1.0);
    let step_m = [1, 2, 3, 6, 12, 24, 60, 120, 240, 600, 1200]
        .into_iter()
        .find(|&m| m as f64 >= months * 0.8)
        .unwrap_or(1200);
    let mut total = a.year * 12 + a.month as i64 - 1;
    total = (total + step_m - 1).div_euclid(step_m) * step_m;
    let mut out = Vec::new();
    loop {
        let d = CalDateTime::date(total.div_euclid(12), (total.rem_euclid(12) + 1) as u32, 1);
        let v = t.encode(&d);
        if v > hi || out.len() >= 200 {
            break;
        }
        if v >= lo {
            out.push(v);
        }
        total += step_m;
    }
    out
}

/// Ticks for any coordinate (dates, degrees or plain numbers).
pub fn coord_ticks(coord: &Coord, lo: f64, hi: f64, n: usize) -> Vec<f64> {
    if let Some(t) = &coord.dim.time {
        return time_ticks(t, lo, hi, n);
    }
    let degrees = coord.values.is_some()
        && matches!(coord.dim.kind, AxisKind::Longitude | AxisKind::Latitude);
    if degrees {
        degree_ticks(lo, hi, n)
    } else {
        nice_ticks(lo, hi, n)
    }
}

/// Format tick values with just enough decimals to tell them apart.
pub fn format_ticks(ticks: &[f64]) -> Vec<String> {
    let step = ticks
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(f64::INFINITY, f64::min);
    ticks
        .iter()
        .map(|&v| {
            let a = v.abs();
            if a != 0.0 && !(1e-3..1e6).contains(&a) {
                format!("{v:.2e}")
            } else {
                format_number(v, if step.is_finite() { step } else { 1.0 })
            }
        })
        .collect()
}

/// Half a screen pixel, in source index units, between `s0` and `s1`: a
/// tick at an end of the axis is kept when it is that close, so rounding
/// cannot make it come and go from frame to frame.
pub(crate) fn edge_slack(s0: f64, s1: f64, to_screen: impl Fn(f64) -> f32) -> f64 {
    let px = (to_screen(s1) - to_screen(s0)).abs() as f64;
    if px > 0.0 && s1 > s0 {
        (0.5 * (s1 - s0) / px).min(0.5)
    } else {
        1e-6
    }
}

/// Ticks along one axis: returns (screen position, label).
pub(crate) fn axis_ticks(
    coord: &Coord,
    s0: f64,
    s1: f64,
    n: usize,
    to_screen: impl Fn(f64) -> f32,
) -> Vec<(f32, String)> {
    let (s0, s1) = (s0.min(s1), s0.max(s1));
    let tol = edge_slack(s0, s1, &to_screen);
    let c0 = coord.value_at(s0 - tol - 0.5);
    let c1 = coord.value_at(s1 + tol - 0.5);
    let (lo, hi) = (c0.min(c1), c0.max(c1));
    coord_ticks(coord, lo, hi, n)
        .into_iter()
        .filter_map(|v| {
            let s = coord.index_of(v).unwrap_or(v) + 0.5;
            (s >= s0 - tol && s <= s1 + tol).then(|| (to_screen(s), format_coord(coord, v, false)))
        })
        .collect()
}

pub struct AxesSpec<'a> {
    pub x: &'a Coord,
    pub y: &'a Coord,
    pub extent: (usize, usize),
    pub grid: bool,
}

/// Draw ticks, grid and axis titles for a heatmap.
pub fn draw(painter: &Painter, m: &Mapping, spec: &AxesSpec, dark: bool) {
    let rect = m.rect;
    let (nx, ny) = (spec.extent.0 as f64, spec.extent.1 as f64);
    // Visible data extent on screen.
    let a = m.to_screen([0.0, 0.0]);
    let b = m.to_screen([nx, ny]);
    let data = Rect::from_two_pos(a, b);
    let vis = data.intersect(rect);
    if !vis.is_positive() {
        return;
    }
    let ix0 = m.to_index(vis.left_center())[0];
    let ix1 = m.to_index(vis.right_center())[0];
    let iy0 = m.to_index(vis.center_top())[1];
    let iy1 = m.to_index(vis.center_bottom())[1];

    let xt = axis_ticks(
        spec.x,
        ix0,
        ix1,
        (vis.width() / 110.0).max(2.0) as usize,
        |s| m.x_to_screen(s),
    );
    let yt = axis_ticks(
        spec.y,
        iy0,
        iy1,
        (vis.height() / 70.0).max(2.0) as usize,
        |s| m.y_to_screen(s),
    );

    let grid_color = if dark {
        Color32::from_white_alpha(22)
    } else {
        Color32::from_black_alpha(28)
    };
    if spec.grid {
        for (x, _) in &xt {
            painter.line_segment(
                [pos2(*x, vis.top()), pos2(*x, vis.bottom())],
                Stroke::new(1.0, grid_color),
            );
        }
        for (y, _) in &yt {
            painter.line_segment(
                [pos2(vis.left(), *y), pos2(vis.right(), *y)],
                Stroke::new(1.0, grid_color),
            );
        }
    }
    // Data frame.
    painter.rect_stroke(
        data,
        0.0,
        Stroke::new(1.0, grid_color.gamma_multiply(1.6)),
        egui::StrokeKind::Outside,
    );

    // Tick labels sit just outside the data when there is room (letterboxed
    // maps), and on the canvas edge over the data otherwise (Octant-style).
    let below = rect.bottom() - vis.bottom() > 46.0;
    let (x_anchor, x_y) = if below {
        (Align2::CENTER_TOP, vis.bottom() + 5.0)
    } else {
        (Align2::CENTER_BOTTOM, rect.bottom() - 6.0)
    };
    let mut last_right = f32::NEG_INFINITY;
    for (x, label) in &xt {
        let w = label.len() as f32 * 3.2 + 4.0;
        if *x - w < last_right {
            continue;
        }
        let r = pill(painter, rect, pos2(*x, x_y), x_anchor, label, dark);
        last_right = r.right();
    }
    let outside_left = vis.left() - rect.left() > 64.0;
    let (y_anchor, y_x) = if outside_left {
        (Align2::RIGHT_CENTER, vis.left() - 5.0)
    } else {
        (Align2::LEFT_CENTER, rect.left() + 6.0)
    };
    let mut last_top = f32::INFINITY;
    let mut label_w: f32 = 0.0;
    for (y, label) in &yt {
        if *y + 10.0 > last_top {
            continue;
        }
        let r = pill(painter, rect, pos2(y_x, *y), y_anchor, label, dark);
        last_top = r.top();
        label_w = label_w.max(r.width());
    }
    // Axis titles.
    let x_title_y = if below {
        vis.bottom() + 27.0
    } else {
        rect.bottom() - 30.0
    };
    pill(
        painter,
        rect,
        pos2(vis.center().x, x_title_y),
        Align2::CENTER_TOP.flip_y_if(!below),
        &spec.x.dim.label(),
        dark,
    );
    if !outside_left {
        return; // no room for a vertical title beside the data
    }
    let left = vis.left() - label_w - 30.0;
    let title = spec.y.dim.label();
    let font = FontId::proportional(11.0);
    let color = if dark {
        Color32::from_rgb(0xC9, 0xCC, 0xD0)
    } else {
        Color32::from_rgb(0x30, 0x34, 0x3A)
    };
    let galley = painter.layout_no_wrap(title, font, color);
    let (w, h) = (galley.size().x + 8.0, galley.size().y + 3.0);
    let center = pos2(left + 4.0 + h / 2.0, vis.center().y);
    let bg = Rect::from_center_size(center, vec2(h, w));
    painter.rect_filled(bg, 4.0, theme::pill_fill(dark));
    let text_pos = pos2(
        center.x - galley.size().y / 2.0,
        center.y + galley.size().x / 2.0,
    );
    painter.add(
        egui::epaint::TextShape::new(text_pos, galley, color)
            .with_angle(-std::f32::consts::FRAC_PI_2),
    );
}

trait FlipY {
    fn flip_y_if(self, flip: bool) -> Self;
}

impl FlipY for Align2 {
    fn flip_y_if(self, flip: bool) -> Self {
        if flip {
            Align2([self.0[0], egui::Align::Max])
        } else {
            self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn time_ticks_align() {
        let t = firstlook_core::cf::CfTime::parse("hours since 1900-01-01 00:00:00", None).unwrap();
        let lo = 1_078_776.0 + 4.0;
        let ticks = time_ticks(&t, lo, lo + 140.0, 7);
        assert!(!ticks.is_empty());
        for v in &ticks {
            assert_eq!((*v as i64).rem_euclid(24), 0, "ticks fall on midnight: {v}");
        }
        let d = firstlook_core::cf::CfTime::parse("days since 2000-01-01", Some("noleap")).unwrap();
        let ticks = time_ticks(&d, 0.0, 365.0 * 3.0, 6);
        let first = d.decode(ticks[0]).unwrap();
        assert_eq!((first.month, first.day), (1, 1));
    }

    #[test]
    fn end_ticks_survive_rounding() {
        // An axis whose edges sit exactly on ticks (0 and 10): rounding in
        // the view moves an edge by far less than a pixel, and the end tick
        // must stay (it used to come and go, so it flickered).
        let c = Coord {
            dim: firstlook_core::cf::DimCoord {
                dim: "x".into(),
                len: 11,
                var: None,
                kind: AxisKind::Other,
                units: None,
                long_name: None,
                time: None,
                bounds: None,
            },
            values: Some((0..11).map(f64::from).collect::<Vec<_>>().into()),
            labels: None,
        };
        let px = |s: f64| (s * 40.0) as f32;
        for e in [-1e-5, 0.0, 1e-5] {
            let t = axis_ticks(&c, 0.5 - e, 10.5 + e, 5, px);
            let labels: Vec<&str> = t.iter().map(|(_, l)| l.as_str()).collect();
            assert_eq!(labels.first(), Some(&"0"), "{e}");
            assert_eq!(labels.last(), Some(&"10"), "{e}");
        }
    }

    #[test]
    fn tick_labels_are_distinct() {
        let labels = format_ticks(&[286.95, 287.0, 287.05, 287.1]);
        assert_eq!(labels, vec!["286.95", "287", "287.05", "287.1"]);
    }

    #[test]
    fn degree_steps() {
        assert_eq!(
            degree_ticks(-180.0, 180.0, 6),
            vec![-180.0, -120.0, -60.0, 0.0, 60.0, 120.0, 180.0]
        );
        assert_eq!(
            degree_ticks(-90.0, 90.0, 4),
            vec![-90.0, -45.0, 0.0, 45.0, 90.0]
        );
    }

    #[test]
    fn ticks() {
        assert_eq!(
            nice_ticks(0.0, 10.0, 5),
            vec![0.0, 2.0, 4.0, 6.0, 8.0, 10.0]
        );
        assert_eq!(
            nice_ticks(-180.0, 180.0, 6),
            vec![-150.0, -100.0, -50.0, 0.0, 50.0, 100.0, 150.0]
        );
        let t = nice_ticks(0.1, 0.35, 3);
        assert_eq!(t, vec![0.1, 0.2, 0.3]);
        assert!(nice_ticks(1.0, 1.0, 4).is_empty());
    }

    #[test]
    fn end_labels_stay_in_the_pane() {
        let pane = Rect::from_min_max(pos2(0.0, 0.0), pos2(100.0, 50.0));
        // A label centered on the left edge moves right, keeping its size.
        let r = keep_inside(
            Rect::from_center_size(pos2(0.0, 40.0), vec2(30.0, 12.0)),
            pane,
        );
        assert_eq!(r.left(), 0.0);
        assert_eq!(r.width(), 30.0);
        // Over the top-right corner: moves left and down.
        let r = keep_inside(
            Rect::from_center_size(pos2(100.0, 0.0), vec2(30.0, 12.0)),
            pane,
        );
        assert_eq!((r.right(), r.top()), (100.0, 0.0));
        // Already inside: unchanged.
        let inner = Rect::from_center_size(pos2(50.0, 25.0), vec2(30.0, 12.0));
        assert_eq!(keep_inside(inner, pane), inner);
    }
}
