//! "Link view" for flat panes: heatmaps, map projections, mesh grids and
//! line plots. Panes with it on follow each other's pan and zoom, as linked
//! 3-D panes share a camera.
//!
//! A view is passed on by coordinates, not grid cells, so a 1° and a 0.25°
//! grid show the same region, and a flat longitude/latitude heatmap lines
//! up with a projected map or globe. Where the coordinates do not match
//! (different units, no coordinate values), the same part of the grid is
//! shown instead (the same fractions of each axis).

use crate::panes::{GeoView, MapPane, Pane};
use firstlook_core::coords::Coord;
use firstlook_render::ProjParams;

/// One axis of a flat heatmap as shown.
#[derive(Debug, Clone)]
pub(crate) struct Axis {
    /// Coordinate value at the centre and coordinate units per point.
    value: f64,
    per_pt: f64,
    units: Option<String>,
    has_values: bool,
    /// The same as fractions of the axis length (cells), for grids whose
    /// coordinates do not match.
    frac: f64,
    frac_per_pt: f64,
}

/// What a linked pane shows, in terms other panes can follow.
#[derive(Debug, Clone)]
pub(crate) enum Shown {
    /// A flat heatmap (x then y). `lonlat` when its axes are longitude and
    /// latitude in degrees.
    Plane { axes: [Axis; 2], lonlat: bool },
    /// A projected map or mesh.
    Geo { proj: ProjParams, view: GeoView },
    /// A line plot's coordinate range (`None`: the whole data), with what
    /// the axis is (dates, or numbers in these units).
    Line {
        range: Option<(f64, f64)>,
        time: bool,
        units: Option<String>,
    },
    /// Back to the automatic fit (a double-click): followers fit too.
    Fit,
}

/// Plane units per degree along a meridian at `lonlat` (radians per degree
/// for a plain longitude/latitude plane), to carry zoom across projections.
fn plane_per_degree(p: &ProjParams, [lon, lat]: [f64; 2]) -> f64 {
    let d = 0.25;
    let (a, b) = (lat - d, lat + d);
    let (a, b) = if b > 89.9 {
        (a - d, lat)
    } else if a < -89.9 {
        (lat, b + d)
    } else {
        (a, b)
    };
    match (p.forward(lon, a), p.forward(lon, b)) {
        (Some(q0), Some(q1)) => {
            let k = (q1[0] - q0[0]).hypot(q1[1] - q0[1]) / (b - a);
            if k.is_finite() && k > 0.0 {
                k
            } else {
                1f64.to_radians()
            }
        }
        _ => 1f64.to_radians(),
    }
}

/// Longitude/latitude at the centre and degrees per point.
fn geo_lonlat(proj: &ProjParams, view: &GeoView) -> Option<([f64; 2], f64)> {
    let ll = proj.inverse(view.center[0], view.center[1])?;
    Some((ll, view.scale / plane_per_degree(proj, ll)))
}

fn is_lon(c: &Coord) -> bool {
    c.dim
        .units
        .as_deref()
        .is_some_and(|u| u.to_ascii_lowercase().contains("east"))
        || c.dim.kind == firstlook_core::cf::AxisKind::Longitude
}

/// The fractional index of coordinate value `x`, trying ±360° for a
/// longitude that sits outside the grid (0–360 against −180–180).
pub(crate) fn index_of(c: &Coord, x: f64) -> Option<f64> {
    let n = c.len() as f64;
    let i = c.index_of(x)?;
    if (-0.5..=n - 0.5).contains(&i) || !is_lon(c) {
        return Some(i);
    }
    for k in [-360.0, 360.0] {
        if let Some(j) = c.index_of(x + k)
            && (-0.5..=n - 0.5).contains(&j)
        {
            return Some(j);
        }
    }
    Some(i)
}

impl MapPane {
    /// The flat view as shown (where it is going, while it moves).
    fn shown_plane(&self) -> Option<Shown> {
        let v = self.target_view.or(self.view)?;
        let axis = |k: usize| {
            let d = [self.x_dim, self.y_dim][k];
            let c = &self.coords[d];
            let n = c.len().max(1) as f64;
            Axis {
                // View positions are cell edges: values sit at i + 0.5.
                value: c.value_at(v.center[k] - 0.5),
                per_pt: v.scale[k] * c.step().abs(),
                units: c.dim.units.clone(),
                has_values: c.values.is_some(),
                frac: v.center[k] / n,
                frac_per_pt: v.scale[k] / n,
            }
        };
        Some(Shown::Plane {
            axes: [axis(0), axis(1)],
            lonlat: self.is_geographic(),
        })
    }

    fn follow_plane(&mut self, axes: &[Axis; 2]) {
        let Some(mut v) = self.target_view.or(self.view) else {
            return;
        };
        for (k, a) in axes.iter().enumerate() {
            let d = [self.x_dim, self.y_dim][k];
            let c = &self.coords[d];
            let n = c.len().max(1) as f64;
            let step = c.step().abs();
            let by_value = a.has_values
                && c.values.is_some()
                && a.units == c.dim.units
                && step > 0.0
                && a.per_pt > 0.0;
            match by_value.then(|| index_of(c, a.value)).flatten() {
                Some(i) => {
                    v.center[k] = i + 0.5;
                    v.scale[k] = a.per_pt / step;
                }
                None => {
                    v.center[k] = a.frac * n;
                    v.scale[k] = a.frac_per_pt * n;
                }
            }
        }
        if v.scale.iter().all(|s| s.is_finite() && *s > 0.0)
            && v.center.iter().all(|c| c.is_finite())
        {
            self.target_view = Some(v);
            self.view.get_or_insert(v);
            self.auto_fit = false;
        }
    }

    /// Show the longitude/latitude point `ll` at `deg_per_pt` on a flat
    /// longitude/latitude heatmap.
    fn follow_lonlat(&mut self, ll: [f64; 2], deg_per_pt: f64) {
        let Some(mut v) = self.target_view.or(self.view) else {
            return;
        };
        for (k, d) in [self.x_dim, self.y_dim].into_iter().enumerate() {
            let c = &self.coords[d];
            let step = c.step().abs();
            let Some(i) = index_of(c, ll[k]) else { return };
            if step <= 0.0 {
                return;
            }
            v.center[k] = i + 0.5;
            v.scale[k] = deg_per_pt / step;
        }
        if v.scale.iter().all(|s| s.is_finite() && *s > 0.0) {
            self.target_view = Some(v);
            self.view.get_or_insert(v);
            self.auto_fit = false;
        }
    }
}

/// Move a projected view (`proj`, `target`) to show `lead`'s.
fn follow_geo(
    proj: &mut ProjParams,
    target: &mut Option<GeoView>,
    view: &mut Option<GeoView>,
    lead: &Shown,
) -> bool {
    let Some(mut t) = target.or(*view) else {
        return false;
    };
    match lead {
        Shown::Geo { proj: p, view: v } if p.proj == proj.proj => {
            // The same projection: the same centre (globes turn together).
            *proj = *p;
            t = *v;
        }
        _ => {
            let (ll, deg) = match lead {
                Shown::Geo { proj: p, view: v } => match geo_lonlat(p, v) {
                    Some(x) => x,
                    None => return false,
                },
                Shown::Plane { axes, lonlat: true } => {
                    ([axes[0].value, axes[1].value], axes[1].per_pt)
                }
                _ => return false,
            };
            if proj.proj.rotates() {
                // Turn the globe to face the point.
                proj.lon0 = (ll[0] + 540.0).rem_euclid(360.0) - 180.0;
                if proj.proj.uses_lat0() {
                    proj.lat0 = ll[1].clamp(-90.0, 90.0);
                }
            }
            let Some(c) = proj.forward(ll[0], ll[1]) else {
                return false;
            };
            t.center = c;
            t.scale = deg * plane_per_degree(proj, ll);
        }
    }
    if !(t.scale.is_finite() && t.scale > 0.0 && t.center.iter().all(|c| c.is_finite())) {
        return false;
    }
    *target = Some(t);
    view.get_or_insert(t);
    true
}

impl Pane {
    /// Whether "Link view" is on.
    pub(crate) fn link_view(&self) -> bool {
        match self {
            Pane::Map(m) => m.link_view,
            Pane::Line(l) => l.link_view,
            Pane::Scene(s) => s.link_view,
            Pane::Mesh(m) => m.link_view,
            Pane::Empty => false,
        }
    }

    pub(crate) fn set_link_view(&mut self, on: bool) {
        match self {
            Pane::Map(m) => m.link_view = on,
            Pane::Line(l) => l.link_view = on,
            Pane::Scene(s) => s.link_view = on,
            Pane::Mesh(m) => m.link_view = on,
            Pane::Empty => {}
        }
    }

    /// The flat view this pane shows, for linked panes to follow (`None`
    /// for 3-D panes, which share a camera instead).
    pub(crate) fn shown(&self) -> Option<Shown> {
        match self {
            Pane::Map(m) => match (m.projection, m.is_geographic()) {
                (Some(proj), true) => Some(Shown::Geo {
                    proj,
                    view: m.geo_target.or(m.geo_view)?,
                }),
                _ => m.shown_plane(),
            },
            Pane::Mesh(m) => Some(Shown::Geo {
                proj: m.projection,
                view: m.geo_target.or(m.geo_view)?,
            }),
            Pane::Line(l) => {
                let x = l.primary().map(|s| s.x_coord())?;
                Some(Shown::Line {
                    range: l.x_range,
                    time: x.dim.time.is_some(),
                    units: x.dim.units.clone(),
                })
            }
            Pane::Scene(_) | Pane::Empty => None,
        }
    }

    /// Whether this pane can follow `lead` (line plots follow line plots
    /// along the same kind of axis; maps and meshes follow each other).
    pub(crate) fn can_follow(&self, lead: &Shown) -> bool {
        match (self, lead) {
            (Pane::Line(l), Shown::Line { time, units, .. }) => l
                .primary()
                .map(|s| s.x_coord())
                .is_some_and(|x| x.dim.time.is_some() == *time && (*time || x.dim.units == *units)),
            (Pane::Map(_) | Pane::Mesh(_), Shown::Plane { .. } | Shown::Geo { .. }) => true,
            (Pane::Map(_) | Pane::Mesh(_) | Pane::Line(_), Shown::Fit) => true,
            _ => false,
        }
    }

    /// Show what `lead` shows, as far as this pane can.
    pub(crate) fn follow(&mut self, lead: &Shown) {
        if !self.can_follow(lead) {
            return;
        }
        match (self, lead) {
            (Pane::Line(l), Shown::Line { range, .. }) => l.x_range = *range,
            (Pane::Line(l), Shown::Fit) => l.x_range = None,
            (Pane::Map(m), Shown::Fit) => m.needs_fit = true,
            (Pane::Mesh(m), Shown::Fit) => m.needs_fit = true,
            (Pane::Map(m), lead) => {
                if let (Some(mut proj), true) = (m.projection, m.is_geographic()) {
                    if follow_geo(&mut proj, &mut m.geo_target, &mut m.geo_view, lead) {
                        m.projection = Some(proj);
                        m.auto_fit = false;
                    }
                    return;
                }
                match lead {
                    Shown::Plane { axes, .. } => m.follow_plane(axes),
                    Shown::Geo { proj, view } if m.is_geographic() => {
                        if let Some((ll, deg)) = geo_lonlat(proj, view) {
                            m.follow_lonlat(ll, deg);
                        }
                    }
                    _ => {}
                }
            }
            (Pane::Mesh(m), lead) => {
                let mut proj = m.projection;
                if follow_geo(&mut proj, &mut m.geo_target, &mut m.geo_view, lead) {
                    m.projection = proj;
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use firstlook_render::Projection;

    #[test]
    fn lonlat_round_trips_through_projections() {
        for proj in [
            Projection::PlateCarree,
            Projection::Mercator,
            Projection::EqualEarth,
        ] {
            let p = ProjParams::new(proj);
            let ll = [30.0, 45.0];
            let c = p.forward(ll[0], ll[1]).unwrap();
            let v = GeoView {
                center: c,
                scale: 0.2 * plane_per_degree(&p, ll),
            };
            let (back, deg) = geo_lonlat(&p, &v).unwrap();
            assert!(
                (back[0] - 30.0).abs() < 1e-6 && (back[1] - 45.0).abs() < 1e-6,
                "{proj:?}"
            );
            assert!((deg - 0.2).abs() < 1e-3, "{proj:?}: {deg}");
        }
    }
}
