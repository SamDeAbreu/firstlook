//! The pointer shared by linked panes: where the pointer is over one pane,
//! in coordinates, so every other linked pane marks the same place with a
//! crosshair and its own value there.
//!
//! The place is passed on as maps pass on their views (see `view_link`):
//! longitude and latitude between geographic maps, globes and meshes;
//! coordinate values (or, where units differ, the same fraction of the
//! grid) between other flat grids; the x coordinate between line plots
//! along the same kind of axis.

use crate::panes::PaneId;
use egui::{Color32, FontId, Painter, Pos2, Rect, Stroke, pos2, vec2};
use firstlook_core::coords::Coord;

/// One axis of a flat grid at the pointer.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AxisAt {
    pub value: f64,
    pub units: Option<String>,
    pub has_values: bool,
    /// The same place as a fraction of the axis length.
    pub frac: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum At {
    /// Longitude and latitude in degrees.
    LonLat([f64; 2]),
    /// A flat grid without geography: x then y.
    Plane([AxisAt; 2]),
    /// A line plot's x coordinate (dates are on a common scale already).
    Line {
        x: f64,
        time: bool,
        units: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Pointer {
    pub from: PaneId,
    pub at: At,
    /// The vertical level there, when the pane shows one (a 3-D view's
    /// point, or the level a map is on), for 3-D views to mark.
    pub z: Option<AxisAt>,
    /// What the pane under the pointer is linked by: steps (the chain
    /// button) and Link view. Panes linked the same way follow it.
    pub steps: bool,
    pub view: bool,
}

impl Pointer {
    /// Whether a pane linked like this shows the pointer of `self`.
    pub(crate) fn reaches(&self, id: PaneId, steps: bool, view: bool) -> bool {
        self.from != id && ((self.steps && steps) || (self.view && view))
    }
}

/// The axis of `c` at fractional index `i`.
pub(crate) fn axis_at(c: &Coord, i: f64) -> AxisAt {
    AxisAt {
        value: c.value_at(i),
        units: c.dim.units.clone(),
        has_values: c.values.is_some(),
        frac: (i + 0.5) / c.len().max(1) as f64,
    }
}

/// The fractional index on `c` of `a` (by value when the units match,
/// else by fraction), `None` outside the axis.
pub(crate) fn index_on(c: &Coord, a: &AxisAt) -> Option<f64> {
    let n = c.len() as f64;
    let i = if a.has_values && c.values.is_some() && a.units == c.dim.units {
        crate::view_link::index_of(c, a.value)?
    } else {
        a.frac * n - 0.5
    };
    inside(i, n)
}

/// The fractional index of longitude or latitude `x` on `c`.
pub(crate) fn index_of_degrees(c: &Coord, x: f64) -> Option<f64> {
    inside(crate::view_link::index_of(c, x)?, c.len() as f64)
}

fn inside(i: f64, n: f64) -> Option<f64> {
    (i.is_finite() && (-0.5..n - 0.5).contains(&i)).then_some(i)
}

/// The crosshair at `p` on a pane drawn by `painter`, with `label` (the
/// pane's value there) beside it.
pub(crate) fn crosshair(painter: &Painter, area: Rect, p: Pos2, label: &str, dark: bool) {
    if !area.contains(p) {
        return;
    }
    let (arm, gap) = (13.0, 3.5);
    let halo = Stroke::new(3.0, Color32::from_black_alpha(150));
    let line = Stroke::new(1.5, Color32::WHITE);
    for stroke in [halo, line] {
        for d in [
            vec2(1.0, 0.0),
            vec2(-1.0, 0.0),
            vec2(0.0, 1.0),
            vec2(0.0, -1.0),
        ] {
            painter.line_segment([p + d * gap, p + d * arm], stroke);
        }
    }
    if label.is_empty() {
        return;
    }
    let galley = painter.layout_no_wrap(
        label.to_string(),
        FontId::proportional(12.0),
        if dark {
            Color32::from_gray(235)
        } else {
            Color32::from_gray(20)
        },
    );
    let size = galley.size() + vec2(12.0, 6.0);
    // Below right of the cross, flipped to stay on the pane.
    let mut o = p + vec2(10.0, 10.0);
    if o.x + size.x > area.right() - 2.0 {
        o.x = p.x - 10.0 - size.x;
    }
    if o.y + size.y > area.bottom() - 2.0 {
        o.y = p.y - 10.0 - size.y;
    }
    let r = Rect::from_min_size(
        pos2(o.x.max(area.left() + 2.0), o.y.max(area.top() + 2.0)),
        size,
    );
    painter.rect_filled(r, 4.0, crate::theme::card_fill(dark));
    painter.galley(r.min + vec2(6.0, 3.0), galley, Color32::PLACEHOLDER);
}

/// "value units", "missing", or "…" while not loaded.
pub(crate) fn value_label(v: Option<f32>, units: Option<&str>) -> String {
    match v {
        None => "…".into(),
        Some(x) if !x.is_finite() => "missing".into(),
        Some(x) => {
            let t = firstlook_core::coords::format_data_value(x as f64);
            match units {
                Some(u) if !u.is_empty() => format!("{t} {u}"),
                _ => t,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn axis(n: usize, step: f64, units: &str) -> Coord {
        Coord {
            dim: firstlook_core::cf::DimCoord {
                dim: "x".into(),
                len: n,
                var: None,
                kind: firstlook_core::cf::AxisKind::Other,
                units: Some(units.into()),
                long_name: None,
                time: None,
                bounds: None,
            },
            values: Some((0..n).map(|i| i as f64 * step).collect::<Vec<_>>().into()),
            labels: None,
        }
    }

    #[test]
    fn places_pass_by_value_or_fraction() {
        let a = axis(11, 1.0, "m");
        let b = axis(21, 0.5, "m");
        let at = axis_at(&a, 4.0);
        assert!((index_on(&b, &at).unwrap() - 8.0).abs() < 1e-9);
        // Other units: the same fraction of the axis.
        let c = axis(22, 1.0, "s");
        let f = index_on(&c, &at).unwrap();
        assert!(((f + 0.5) / 22.0 - (4.5 / 11.0)).abs() < 1e-9);
        // Beyond the grid: nowhere.
        assert!(index_on(&a, &axis_at(&b, 20.0 + 6.0)).is_none());
    }

    #[test]
    fn linked_panes_follow_alike() {
        let p = Pointer {
            from: 1,
            at: At::LonLat([0.0, 0.0]),
            z: None,
            steps: true,
            view: false,
        };
        assert!(p.reaches(2, true, false));
        assert!(!p.reaches(2, false, true));
        assert!(!p.reaches(1, true, true));
    }
}
