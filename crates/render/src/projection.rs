//! Map projections on the unit sphere, used on the CPU (coastlines,
//! graticule, hover, picking) and mirrored in `heatmap.wgsl` (per-pixel
//! inverse projection). Plane coordinates have y pointing north.
//!
//! Formulas follow Snyder, *Map Projections: A Working Manual* (USGS
//! Professional Paper 1395, 1987), and Šavrič, Patterson & Jenny, "The Equal
//! Earth map projection" (IJGIS 33, 2019).

use serde::{Deserialize, Serialize};
use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, PI};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Projection {
    PlateCarree,
    Mercator,
    EqualEarth,
    Mollweide,
    LambertAzimuthal,
    NorthPolarStereo,
    SouthPolarStereo,
    /// The globe: the hemisphere facing the viewer.
    Orthographic,
}

impl Projection {
    pub const ALL: [Projection; 8] = [
        Projection::PlateCarree,
        Projection::Mercator,
        Projection::EqualEarth,
        Projection::Mollweide,
        Projection::LambertAzimuthal,
        Projection::NorthPolarStereo,
        Projection::SouthPolarStereo,
        Projection::Orthographic,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Projection::PlateCarree => "Plate Carrée",
            Projection::Mercator => "Mercator",
            Projection::EqualEarth => "Equal Earth",
            Projection::Mollweide => "Mollweide",
            Projection::LambertAzimuthal => "Lambert azimuthal equal-area",
            Projection::NorthPolarStereo => "North polar stereographic",
            Projection::SouthPolarStereo => "South polar stereographic",
            Projection::Orthographic => "Globe (orthographic)",
        }
    }

    /// Shader id (0 is reserved for "no projection").
    pub fn id(self) -> u32 {
        match self {
            Projection::PlateCarree => 1,
            Projection::Mercator => 2,
            Projection::EqualEarth => 3,
            Projection::Mollweide => 4,
            Projection::LambertAzimuthal => 5,
            Projection::NorthPolarStereo => 6,
            Projection::SouthPolarStereo => 7,
            Projection::Orthographic => 8,
        }
    }

    /// Dragging rotates the sphere (azimuthal views) instead of panning.
    pub fn rotates(self) -> bool {
        matches!(
            self,
            Projection::Orthographic | Projection::LambertAzimuthal
        )
    }

    /// World maps cut at the centre's antimeridian (lines crossing it
    /// leave one side and come back on the other).
    pub fn has_seam(self) -> bool {
        matches!(
            self,
            Projection::PlateCarree
                | Projection::Mercator
                | Projection::EqualEarth
                | Projection::Mollweide
        )
    }

    /// Only the central longitude matters (polar and cylindrical views).
    pub fn uses_lat0(self) -> bool {
        self.rotates()
    }
}

/// A projection with its centre (degrees).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ProjParams {
    pub proj: Projection,
    pub lon0: f64,
    pub lat0: f64,
}

/// Mercator is cut at this latitude.
pub const MERCATOR_MAX_LAT: f64 = 85.0;

const EE_A1: f64 = 1.340264;
const EE_A2: f64 = -0.081106;
const EE_A3: f64 = 0.000893;
const EE_A4: f64 = 0.003796;
const SQRT3_2: f64 = 0.866_025_403_784_438_6;

/// Wrap an angle (radians) into [−π, π).
fn wrap_pi(x: f64) -> f64 {
    (x + PI).rem_euclid(2.0 * PI) - PI
}

impl ProjParams {
    pub fn new(proj: Projection) -> ProjParams {
        let lat0 = match proj {
            Projection::NorthPolarStereo => 90.0,
            Projection::SouthPolarStereo => -90.0,
            Projection::Orthographic | Projection::LambertAzimuthal => 20.0,
            _ => 0.0,
        };
        ProjParams {
            proj,
            lon0: 0.0,
            lat0,
        }
    }

    /// Plane coordinates of (lon, lat) in degrees, or `None` when the point
    /// is not shown (the far side of the globe, beyond Mercator's cut-off).
    pub fn forward(&self, lon: f64, lat: f64) -> Option<[f64; 2]> {
        let l = wrap_pi((lon - self.lon0).to_radians());
        let p = lat.clamp(-90.0, 90.0).to_radians();
        let (p0, l0) = (self.lat0.to_radians(), self.lon0.to_radians());
        let _ = l0;
        Some(match self.proj {
            Projection::PlateCarree => [l, p],
            Projection::Mercator => {
                if lat.abs() > MERCATOR_MAX_LAT {
                    return None;
                }
                [l, (FRAC_PI_4 + p / 2.0).tan().ln()]
            }
            Projection::EqualEarth => {
                let t = (SQRT3_2 * p.sin()).asin();
                let (t2, t6) = (t * t, t.powi(6));
                let d = EE_A1 + 3.0 * EE_A2 * t2 + t6 * (7.0 * EE_A3 + 9.0 * EE_A4 * t2);
                [
                    2.0 * 3f64.sqrt() * l * t.cos() / (3.0 * d),
                    t * (EE_A1 + EE_A2 * t2 + t6 * (EE_A3 + EE_A4 * t2)),
                ]
            }
            Projection::Mollweide => {
                // Solve 2θ + sin 2θ = π sin φ.
                let mut t = p;
                let target = PI * p.sin();
                for _ in 0..30 {
                    let f = 2.0 * t + (2.0 * t).sin() - target;
                    let df = 2.0 + 2.0 * (2.0 * t).cos();
                    if df.abs() < 1e-12 {
                        break;
                    }
                    let step = f / df;
                    t -= step;
                    if step.abs() < 1e-12 {
                        break;
                    }
                }
                [2.0 * 2f64.sqrt() / PI * l * t.cos(), 2f64.sqrt() * t.sin()]
            }
            Projection::Orthographic => {
                let cosc = p0.sin() * p.sin() + p0.cos() * p.cos() * l.cos();
                if cosc < 0.0 {
                    return None;
                }
                [
                    p.cos() * l.sin(),
                    p0.cos() * p.sin() - p0.sin() * p.cos() * l.cos(),
                ]
            }
            Projection::LambertAzimuthal => {
                let cosc = p0.sin() * p.sin() + p0.cos() * p.cos() * l.cos();
                if cosc <= -1.0 + 1e-9 {
                    return None;
                }
                let k = (2.0 / (1.0 + cosc)).sqrt();
                [
                    k * p.cos() * l.sin(),
                    k * (p0.cos() * p.sin() - p0.sin() * p.cos() * l.cos()),
                ]
            }
            Projection::NorthPolarStereo => {
                if lat < 0.0 {
                    return None;
                }
                let r = 2.0 * (FRAC_PI_4 - p / 2.0).tan();
                [r * l.sin(), -r * l.cos()]
            }
            Projection::SouthPolarStereo => {
                if lat > 0.0 {
                    return None;
                }
                let r = 2.0 * (FRAC_PI_4 + p / 2.0).tan();
                [r * l.sin(), r * l.cos()]
            }
        })
    }

    /// (lon, lat) in degrees of plane point (x, y), or `None` outside the map.
    pub fn inverse(&self, x: f64, y: f64) -> Option<[f64; 2]> {
        let p0 = self.lat0.to_radians();
        let (l, p) = match self.proj {
            Projection::PlateCarree => {
                if x.abs() > PI || y.abs() > FRAC_PI_2 {
                    return None;
                }
                (x, y)
            }
            Projection::Mercator => {
                let ymax = (FRAC_PI_4 + MERCATOR_MAX_LAT.to_radians() / 2.0).tan().ln();
                if x.abs() > PI || y.abs() > ymax {
                    return None;
                }
                (x, 2.0 * y.exp().atan() - FRAC_PI_2)
            }
            Projection::EqualEarth => {
                // Newton on θ from y.
                let mut t = y / EE_A1;
                for _ in 0..20 {
                    let (t2, t6) = (t * t, t.powi(6));
                    let f = t * (EE_A1 + EE_A2 * t2 + t6 * (EE_A3 + EE_A4 * t2)) - y;
                    let df = EE_A1 + 3.0 * EE_A2 * t2 + t6 * (7.0 * EE_A3 + 9.0 * EE_A4 * t2);
                    let step = f / df;
                    t -= step;
                    if step.abs() < 1e-12 {
                        break;
                    }
                }
                let s = t.sin() / SQRT3_2;
                if s.abs() > 1.0 {
                    return None;
                }
                let (t2, t6) = (t * t, t.powi(6));
                let d = EE_A1 + 3.0 * EE_A2 * t2 + t6 * (7.0 * EE_A3 + 9.0 * EE_A4 * t2);
                let l = 3.0 * x * d / (2.0 * 3f64.sqrt() * t.cos());
                if l.abs() > PI {
                    return None;
                }
                (l, s.asin())
            }
            Projection::Mollweide => {
                let s = y / 2f64.sqrt();
                if s.abs() > 1.0 {
                    return None;
                }
                let t = s.asin();
                let l = PI * x / (2.0 * 2f64.sqrt() * t.cos());
                if l.abs() > PI {
                    return None;
                }
                (
                    l,
                    ((2.0 * t + (2.0 * t).sin()) / PI).clamp(-1.0, 1.0).asin(),
                )
            }
            Projection::Orthographic => {
                let r = x.hypot(y);
                if r > 1.0 {
                    return None;
                }
                if r < 1e-12 {
                    (0.0, p0)
                } else {
                    let c = r.asin();
                    let p = (c.cos() * p0.sin() + y * c.sin() * p0.cos() / r)
                        .clamp(-1.0, 1.0)
                        .asin();
                    let l = (x * c.sin()).atan2(r * c.cos() * p0.cos() - y * c.sin() * p0.sin());
                    (l, p)
                }
            }
            Projection::LambertAzimuthal => {
                let r = x.hypot(y);
                if r > 2.0 {
                    return None;
                }
                if r < 1e-12 {
                    (0.0, p0)
                } else {
                    let c = 2.0 * (r / 2.0).asin();
                    let p = (c.cos() * p0.sin() + y * c.sin() * p0.cos() / r)
                        .clamp(-1.0, 1.0)
                        .asin();
                    let l = (x * c.sin()).atan2(r * p0.cos() * c.cos() - y * p0.sin() * c.sin());
                    (l, p)
                }
            }
            Projection::NorthPolarStereo => {
                let r = x.hypot(y);
                if r > 2.0 {
                    return None;
                }
                (x.atan2(-y), FRAC_PI_2 - 2.0 * (r / 2.0).atan())
            }
            Projection::SouthPolarStereo => {
                let r = x.hypot(y);
                if r > 2.0 {
                    return None;
                }
                (x.atan2(y), -(FRAC_PI_2 - 2.0 * (r / 2.0).atan()))
            }
        };
        let lon = wrap_pi(l + self.lon0.to_radians()).to_degrees();
        Some([lon, p.to_degrees()])
    }

    /// Bounding box of the whole map in plane coordinates:
    /// `[xmin, ymin, xmax, ymax]`.
    pub fn extent(&self) -> [f64; 4] {
        match self.proj {
            Projection::PlateCarree => [-PI, -FRAC_PI_2, PI, FRAC_PI_2],
            Projection::Mercator => {
                let y = (FRAC_PI_4 + MERCATOR_MAX_LAT.to_radians() / 2.0).tan().ln();
                [-PI, -y, PI, y]
            }
            Projection::EqualEarth => {
                let x = self.forward(self.lon0 + 179.999_999, 0.0).unwrap()[0];
                let y = self.forward(self.lon0, 90.0).unwrap()[1];
                [-x, -y, x, y]
            }
            Projection::Mollweide => {
                let (x, y) = (2.0 * 2f64.sqrt(), 2f64.sqrt());
                [-x, -y, x, y]
            }
            Projection::Orthographic => [-1.0, -1.0, 1.0, 1.0],
            Projection::LambertAzimuthal
            | Projection::NorthPolarStereo
            | Projection::SouthPolarStereo => [-2.0, -2.0, 2.0, 2.0],
        }
    }

    /// Project a polyline of (lon, lat) points, splitting it where points
    /// are hidden or where it jumps across the map's edge (e.g. the
    /// antimeridian on a world map). Returns plane-space runs.
    pub fn project_line(&self, pts: impl IntoIterator<Item = [f64; 2]>) -> Vec<Vec<[f64; 2]>> {
        let e = self.extent();
        let jump = 0.5 * (e[2] - e[0]).max(e[3] - e[1]);
        let seam = self.proj.has_seam();
        let mut out = Vec::new();
        let mut cur: Vec<[f64; 2]> = Vec::new();
        // Longitude from the centre (radians) of the last point.
        let mut last_l: Option<f64> = None;
        for [lon, lat] in pts {
            let l = wrap_pi((lon - self.lon0).to_radians());
            match self.forward(lon, lat) {
                Some(p) => {
                    // A step across the seam (more than half way round) is
                    // not drawn: near the poles it is shorter than `jump`
                    // and drew a line straight across the map.
                    let crosses = seam && last_l.is_some_and(|k| (l - k).abs() > PI);
                    if let Some(q) = cur.last()
                        && (crosses || (p[0] - q[0]).abs() > jump || (p[1] - q[1]).abs() > jump)
                    {
                        out.push(std::mem::take(&mut cur));
                    }
                    cur.push(p);
                    last_l = Some(l);
                }
                None => {
                    if cur.len() > 1 {
                        out.push(std::mem::take(&mut cur));
                    } else {
                        cur.clear();
                    }
                }
            }
        }
        if cur.len() > 1 {
            out.push(cur);
        }
        out.retain(|r| r.len() > 1);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coastlines_never_cross_the_seam() {
        // Segments drawn on a world map never span most of its width (the
        // Bering Strait and Antarctic coasts did, near the poles).
        for proj in [
            Projection::Mollweide,
            Projection::EqualEarth,
            Projection::PlateCarree,
        ] {
            let p = ProjParams::new(proj);
            let e = p.extent();
            for line in crate::coast::coastlines(crate::coast::Detail::Coarse) {
                for run in p.project_line(line.iter().copied()) {
                    for w in run.windows(2) {
                        assert!((w[0][0] - w[1][0]).abs() < 0.25 * (e[2] - e[0]), "{proj:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn inverse_undoes_forward() {
        for proj in Projection::ALL {
            for (lon0, lat0) in [
                (0.0, ProjParams::new(proj).lat0),
                (-100.0, 35.0),
                (150.0, -60.0),
            ] {
                let pp = ProjParams {
                    proj,
                    lon0,
                    lat0: if proj.uses_lat0() {
                        lat0
                    } else {
                        ProjParams::new(proj).lat0
                    },
                };
                let mut tested = 0;
                for lat in (-85..=85).step_by(5) {
                    for lon in (-180..180).step_by(7) {
                        let (lon, lat) = (lon as f64 + 0.3, lat as f64 + 0.2);
                        let Some([x, y]) = pp.forward(lon, lat) else {
                            continue;
                        };
                        let e = pp.extent();
                        assert!(
                            x >= e[0] - 1e-9
                                && x <= e[2] + 1e-9
                                && y >= e[1] - 1e-9
                                && y <= e[3] + 1e-9,
                            "{proj:?} ({lon},{lat}) -> ({x},{y}) outside {e:?}"
                        );
                        let [lo, la] = pp
                            .inverse(x, y)
                            .unwrap_or_else(|| panic!("{proj:?} ({lon},{lat})"));
                        let dlon = wrap_pi((lo - lon).to_radians()).to_degrees();
                        assert!(
                            dlon.abs() < 1e-6 && (la - lat).abs() < 1e-6,
                            "{proj:?} {lon0},{lat0}: ({lon},{lat}) -> ({lo},{la})"
                        );
                        tested += 1;
                    }
                }
                assert!(tested > 100, "{proj:?}: only {tested} points");
            }
        }
    }

    #[test]
    fn known_values() {
        let pc = ProjParams::new(Projection::PlateCarree);
        assert_eq!(pc.forward(90.0, 45.0), Some([FRAC_PI_2, FRAC_PI_4]));
        let ortho = ProjParams {
            proj: Projection::Orthographic,
            lon0: 0.0,
            lat0: 0.0,
        };
        assert!(ortho.forward(120.0, 0.0).is_none());
        let p = ortho.forward(90.0, 0.0).unwrap();
        assert!((p[0] - 1.0).abs() < 1e-12 && p[1].abs() < 1e-12);
        assert!(ortho.inverse(0.8, 0.8).is_none());
        // Mollweide's equator spans ±2√2.
        let m = ProjParams::new(Projection::Mollweide);
        let e = m.forward(179.999_999, 0.0).unwrap();
        assert!((e[0] - 2.0 * 2f64.sqrt()).abs() < 1e-6);
        // Equal Earth: the pole line is shorter than the equator.
        let ee = ProjParams::new(Projection::EqualEarth);
        assert!(ee.forward(179.0, 89.0).unwrap()[0] < ee.forward(179.0, 0.0).unwrap()[0]);
    }

    #[test]
    fn lines_split_at_the_antimeridian_and_horizon() {
        let pc = ProjParams::new(Projection::PlateCarree);
        let runs = pc.project_line([[170.0, 0.0], [179.0, 0.0], [-179.0, 0.0], [-170.0, 0.0]]);
        assert_eq!(runs.len(), 2);
        let ortho = ProjParams {
            proj: Projection::Orthographic,
            lon0: 0.0,
            lat0: 0.0,
        };
        let runs = ortho.project_line((-180..=180).map(|l| [l as f64, 0.0]));
        assert_eq!(runs.len(), 1);
        assert!(runs[0].len() > 170 && runs[0].len() < 185);
    }
}

/// Samples per row of a [`CoordLut`].
pub const LUT_N: usize = 4096;

/// Maps longitude and latitude (degrees) to fractional source cells (cell
/// `i` spans `[i, i+1)`, its coordinate value at `i + 0.5`), for 1-D
/// coordinate variables with any monotonic spacing. Row 0 is longitude,
/// row 1 latitude, each sampled at [`LUT_N`] points over the coordinate's
/// extent (half a cell beyond the first and last values).
#[derive(Debug, Clone)]
pub struct CoordLut {
    /// Identifies the contents (re-uploaded only when it changes).
    pub id: u64,
    pub lon_start: f64,
    pub lon_span: f64,
    pub lat_start: f64,
    pub lat_span: f64,
    pub data: std::sync::Arc<[f32]>,
}

impl CoordLut {
    /// `None` unless both coordinates are monotonic with at least one value.
    pub fn build(id: u64, lon: &[f64], lat: &[f64]) -> Option<CoordLut> {
        let (lon_start, lon_span, lon_row) = row(lon)?;
        let (lat_start, lat_span, lat_row) = row(lat)?;
        let mut data = Vec::with_capacity(2 * LUT_N);
        data.extend(lon_row);
        data.extend(lat_row);
        Some(CoordLut {
            id,
            lon_start,
            lon_span: lon_span.min(360.0),
            lat_start,
            lat_span,
            data: data.into(),
        })
    }

    fn lookup(&self, row: usize, t: f64) -> Option<f64> {
        if !(0.0..=1.0).contains(&t) {
            return None;
        }
        let x = t * (LUT_N - 1) as f64;
        let i = (x.floor() as usize).min(LUT_N - 2);
        let f = x - i as f64;
        let r = &self.data[row * LUT_N..(row + 1) * LUT_N];
        Some(r[i] as f64 * (1.0 - f) + r[i + 1] as f64 * f)
    }

    /// Fractional source cell of a longitude (any representation: −170 and
    /// 190 are the same).
    pub fn lon_index(&self, lon: f64) -> Option<f64> {
        let l = self.lon_start + (lon - self.lon_start).rem_euclid(360.0);
        self.lookup(0, (l - self.lon_start) / self.lon_span)
    }

    pub fn lat_index(&self, lat: f64) -> Option<f64> {
        self.lookup(1, (lat - self.lat_start) / self.lat_span)
    }

    /// The longitude (degrees, from `lon_start` on) at fractional source
    /// cell `i`: the inverse of [`CoordLut::lon_index`], clamped to the
    /// coordinate's extent.
    pub fn lon_at(&self, i: f64) -> f64 {
        self.lon_start + self.unlookup(0, i) * self.lon_span
    }

    /// The latitude (degrees) at fractional source cell `i`.
    pub fn lat_at(&self, i: f64) -> f64 {
        self.lat_start + self.unlookup(1, i) * self.lat_span
    }

    /// Where (0–1) along row `row` the cell index `i` is (rows are
    /// monotonic, ascending or descending).
    fn unlookup(&self, row: usize, i: f64) -> f64 {
        let r = &self.data[row * LUT_N..(row + 1) * LUT_N];
        let up = r[LUT_N - 1] >= r[0];
        let at = |k: usize| if up { r[k] as f64 } else { -(r[k] as f64) };
        let x = if up { i } else { -i };
        if x <= at(0) {
            return 0.0;
        }
        if x >= at(LUT_N - 1) {
            return 1.0;
        }
        // Last sample at or below x.
        let (mut lo, mut hi) = (0, LUT_N - 1);
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            if at(mid) <= x {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let (a, b) = (at(lo), at(hi));
        let f = if b > a { (x - a) / (b - a) } else { 0.0 };
        (lo as f64 + f) / (LUT_N - 1) as f64
    }
}

/// The part of a projected paint's callback rect that a tile can reach:
/// `[u0, v0, u1, v1]` as fractions of the rect (x right, y down), or `None`
/// when none of the tile is in view (the far side of a globe, outside the
/// window, beyond Mercator's cut-off). The tile covers source cells
/// `x.0..x.1` × `y.0..y.1`; `window` is the plane window shown (min, max,
/// y up). The box is conservative: the shader still decides each pixel, so
/// a tile drawn in its box looks exactly as drawn over the whole rect.
///
/// The tile is sampled every 2° or so (at least 4 steps a side) and
/// forward-projected. The box of the shown samples grows by the longest
/// step between neighbouring samples, so the tile's edges, curved between
/// samples, stay inside. A tile across the seam of a world map shows on
/// both sides and gets the whole width. On the globe, samples just behind
/// the horizon count as on it, and a tile is skipped only when every
/// sample is further behind than the sampling could miss.
pub fn tile_box(
    p: &ProjParams,
    lut: &CoordLut,
    window: ([f64; 2], [f64; 2]),
    x: (f64, f64),
    y: (f64, f64),
) -> Option<[f32; 4]> {
    let (wmin, wmax) = window;
    if !(wmax[0] > wmin[0] && wmax[1] > wmin[1]) {
        return Some([0.0, 0.0, 1.0, 1.0]);
    }
    // A hair short of the far edges: cells there belong to the next tile.
    let (x1, y1) = (x.1 - 1e-3, y.1 - 1e-3);
    let (lon0, lon1) = (lut.lon_at(x.0), lut.lon_at(x1));
    let (lat0, lat1) = (lut.lat_at(y.0), lut.lat_at(y1));
    let n_for = |deg: f64| ((deg.abs() / 2.0).ceil() as usize).clamp(4, 96);
    let (nx, ny) = (n_for(lon1 - lon0), n_for(lat1 - lat0));
    let ortho = p.proj == Projection::Orthographic;
    let p0 = p.lat0.to_radians();
    // Furthest a point of the tile can be from its nearest sample (radians
    // of arc), from the largest steps in index space mapped to degrees.
    let mut step_lon: f64 = 0.0;
    let mut step_lat: f64 = 0.0;
    let mut lons = Vec::with_capacity(nx + 1);
    for i in 0..=nx {
        lons.push(lut.lon_at(x.0 + (x1 - x.0) * i as f64 / nx as f64));
    }
    let mut lats = Vec::with_capacity(ny + 1);
    for j in 0..=ny {
        lats.push(lut.lat_at(y.0 + (y1 - y.0) * j as f64 / ny as f64));
    }
    for w in lons.windows(2) {
        step_lon = step_lon.max((w[1] - w[0]).abs());
    }
    for w in lats.windows(2) {
        step_lat = step_lat.max((w[1] - w[0]).abs());
    }
    let reach = 0.5 * step_lon.hypot(step_lat).to_radians();
    // Projected samples (None: not shown), and the seam test.
    let mut pts: Vec<Option<[f64; 2]>> = Vec::with_capacity((nx + 1) * (ny + 1));
    let (mut lmin, mut lmax) = (f64::INFINITY, f64::NEG_INFINITY);
    let mut any_near = false;
    for &lat in &lats {
        for &lon in &lons {
            let l = wrap_pi((lon - p.lon0).to_radians());
            lmin = lmin.min(l);
            lmax = lmax.max(l);
            let q = if ortho {
                // On the globe: points a little behind the horizon go onto
                // it (where the shown part of their neighbourhood is).
                let ph = lat.clamp(-90.0, 90.0).to_radians();
                let cosc = p0.sin() * ph.sin() + p0.cos() * ph.cos() * l.cos();
                if cosc >= -reach - 1e-9 {
                    any_near = true;
                    let xy = [
                        ph.cos() * l.sin(),
                        p0.cos() * ph.sin() - p0.sin() * ph.cos() * l.cos(),
                    ];
                    let r = xy[0].hypot(xy[1]);
                    if cosc < 0.0 && r > 1e-12 {
                        Some([xy[0] / r, xy[1] / r])
                    } else {
                        Some(xy)
                    }
                } else {
                    None
                }
            } else {
                p.forward(lon, lat)
            };
            pts.push(q);
        }
    }
    if ortho && !any_near {
        return None;
    }
    let full_width = p.proj.has_seam() && lmax - lmin > PI;
    // Boundary points where samples stop being shown (Mercator's cut-off,
    // the polar views' equator), found by bisection along the grid lines.
    let at = |i: usize, j: usize| pts[j * (nx + 1) + i];
    let ll = |fi: f64, fj: f64| -> [f64; 2] {
        let lon = lons[0] + (lons[nx] - lons[0]) * fi;
        let lat = lats[0] + (lats[ny] - lats[0]) * fj;
        [lon, lat]
    };
    let mut extra: Vec<[f64; 2]> = Vec::new();
    let mut edge = |a: (usize, usize), b: (usize, usize)| {
        let (pa, pb) = (at(a.0, a.1), at(b.0, b.1));
        if pa.is_some() == pb.is_some() || ortho {
            return;
        }
        // t from the shown end (0) towards the hidden one (1).
        let (s, h) = if pa.is_some() { (a, b) } else { (b, a) };
        let (mut lo, mut hi) = (0.0f64, 1.0f64);
        let mut best = None;
        for _ in 0..20 {
            let t = (lo + hi) / 2.0;
            let fi = (s.0 as f64 + (h.0 as f64 - s.0 as f64) * t) / nx as f64;
            let fj = (s.1 as f64 + (h.1 as f64 - s.1 as f64) * t) / ny as f64;
            let [lon, lat] = ll(fi, fj);
            match p.forward(lon, lat) {
                Some(q) => {
                    best = Some(q);
                    lo = t;
                }
                None => hi = t,
            }
        }
        if let Some(q) = best {
            extra.push(q);
        }
    };
    for j in 0..=ny {
        for i in 0..=nx {
            if i < nx {
                edge((i, j), (i + 1, j));
            }
            if j < ny {
                edge((i, j), (i, j + 1));
            }
        }
    }
    // Box of the shown samples, and the longest step between neighbours
    // (leaving out jumps across a world map's seam).
    let e = p.extent();
    let jump = 0.5 * (e[2] - e[0]).max(e[3] - e[1]);
    let seam = p.proj.has_seam();
    let mut b = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    let mut grow = |q: [f64; 2]| {
        b[0] = b[0].min(q[0]);
        b[1] = b[1].min(q[1]);
        b[2] = b[2].max(q[0]);
        b[3] = b[3].max(q[1]);
    };
    let mut step: f64 = 0.0;
    for j in 0..=ny {
        for i in 0..=nx {
            let Some(q) = at(i, j) else { continue };
            grow(q);
            for n in [
                (i < nx).then(|| at(i + 1, j)),
                (j < ny).then(|| at(i, j + 1)),
            ]
            .into_iter()
            .flatten()
            .flatten()
            {
                let d = (n[0] - q[0]).hypot(n[1] - q[1]);
                if !seam || d < jump {
                    step = step.max(d);
                }
            }
        }
    }
    for q in extra {
        grow(q);
    }
    if b[0] > b[2] {
        return None;
    }
    // On the globe a step of arc is at most as long on the plane.
    if ortho {
        step = step.max(2.0 * reach);
    }
    let m = step * 1.5 + 1e-9;
    let (mut x0, mut x1) = (b[0] - m, b[2] + m);
    let (y0, y1) = (b[1] - m, b[3] + m);
    if full_width {
        (x0, x1) = (e[0], e[2]);
    }
    let u0 = (x0 - wmin[0]) / (wmax[0] - wmin[0]);
    let u1 = (x1 - wmin[0]) / (wmax[0] - wmin[0]);
    let v0 = (wmax[1] - y1) / (wmax[1] - wmin[1]);
    let v1 = (wmax[1] - y0) / (wmax[1] - wmin[1]);
    let (u0, v0, u1, v1) = (
        u0.clamp(0.0, 1.0),
        v0.clamp(0.0, 1.0),
        u1.clamp(0.0, 1.0),
        v1.clamp(0.0, 1.0),
    );
    if u1 <= u0 || v1 <= v0 {
        return None;
    }
    Some([u0 as f32, v0 as f32, u1 as f32, v1 as f32])
}

/// Start, span and samples of cell index over a coordinate's extent.
fn row(v: &[f64]) -> Option<(f64, f64, Vec<f32>)> {
    let n = v.len();
    if n == 0 || v.iter().any(|x| !x.is_finite()) {
        return None;
    }
    let step = |i: usize| if n > 1 { v[i + 1] - v[i] } else { 1.0 };
    // Knots: (coordinate value, cell index), cell centres at i + 0.5 and the
    // outer edges half a cell beyond.
    let mut knots: Vec<(f64, f64)> = Vec::with_capacity(n + 2);
    knots.push((v[0] - step(0) / 2.0, 0.0));
    for (i, &x) in v.iter().enumerate() {
        knots.push((x, i as f64 + 0.5));
    }
    knots.push((v[n - 1] + step(n.saturating_sub(2)) / 2.0, n as f64));
    let ascending = knots[knots.len() - 1].0 > knots[0].0;
    if !ascending {
        knots.reverse();
    }
    if knots.windows(2).any(|w| w[1].0 <= w[0].0) {
        return None; // not monotonic
    }
    let (start, end) = (knots[0].0, knots[knots.len() - 1].0);
    let span = end - start;
    let mut out = Vec::with_capacity(LUT_N);
    let mut k = 0;
    for s in 0..LUT_N {
        let x = start + span * s as f64 / (LUT_N - 1) as f64;
        while k + 2 < knots.len() && knots[k + 1].0 < x {
            k += 1;
        }
        let (a, b) = (knots[k], knots[k + 1]);
        let f = ((x - a.0) / (b.0 - a.0)).clamp(0.0, 1.0);
        out.push((a.1 + (b.1 - a.1) * f) as f32);
    }
    Some((start, span, out))
}

#[cfg(test)]
mod lut_tests {
    use super::*;

    #[test]
    fn regular_and_irregular_grids() {
        let lon: Vec<f64> = (0..360).map(|i| i as f64 + 0.5).collect();
        let lat: Vec<f64> = (0..180).map(|j| 89.5 - j as f64).collect(); // north to south
        let lut = CoordLut::build(1, &lon, &lat).unwrap();
        assert!((lut.lon_index(10.5).unwrap() - 10.5).abs() < 1e-3);
        assert!((lut.lon_index(-0.25).unwrap() - 359.75).abs() < 0.1); // wraps
        assert!((lut.lat_index(89.5).unwrap() - 0.5).abs() < 1e-3);
        assert!((lut.lat_index(-89.9).unwrap() - 179.9).abs() < 0.1);
        // Gaussian-like uneven latitudes: centres map to i + 0.5.
        let g: Vec<f64> = (0..32)
            .map(|j| ((j as f64 + 0.5) / 32.0 * 2.0 - 1.0).asin().to_degrees())
            .collect();
        let lut = CoordLut::build(2, &lon, &g).unwrap();
        for (j, &x) in g.iter().enumerate() {
            assert!(
                (lut.lat_index(x).unwrap() - (j as f64 + 0.5)).abs() < 0.02,
                "{j}"
            );
        }
        // A regional grid: outside it there is no index.
        let reg: Vec<f64> = (0..50).map(|i| -100.0 + i as f64 * 0.5).collect();
        let lut = CoordLut::build(3, &reg, &lat).unwrap();
        assert!(lut.lon_index(-90.0).is_some());
        assert!(lut.lon_index(10.0).is_none());
        assert!((lut.lon_index(260.0).unwrap() - 0.5).abs() < 0.01); // 260°E is −100°
    }

    #[test]
    fn lon_and_lat_at_undo_the_lookup() {
        let lon: Vec<f64> = (0..360).map(|i| i as f64 + 0.5).collect();
        let lat: Vec<f64> = (0..180).map(|j| 89.5 - j as f64).collect();
        let lut = CoordLut::build(1, &lon, &lat).unwrap();
        for i in [0.0, 0.5, 10.25, 200.0, 359.9, 360.0] {
            let back = lut.lon_index(lut.lon_at(i)).unwrap_or(360.0);
            assert!((back - i).abs() < 0.05 || (back - i).abs() > 359.0, "{i}");
        }
        for j in [0.0, 0.5, 33.3, 179.5, 180.0] {
            let back = lut.lat_index(lut.lat_at(j)).unwrap();
            assert!((back - j).abs() < 0.05, "{j}");
        }
        assert!((lut.lat_at(0.0) - 90.0).abs() < 1e-3);
    }

    /// Every pixel the shader gives to a tile (the same inverse projection
    /// and lookup, on the CPU) is inside the tile's box, for many
    /// projections, centres, zooms and tile sizes; and the boxes are small.
    #[test]
    fn tile_boxes_hold_every_pixel_of_their_tile() {
        let (w, h) = (240usize, 160usize);
        let grids: [(Vec<f64>, Vec<f64>); 2] = [
            (
                (0..720).map(|i| i as f64 * 0.5 + 0.25).collect(),
                (0..360).map(|j| 89.75 - j as f64 * 0.5).collect(),
            ),
            // Regional, −180–180 convention, south to north.
            (
                (0..300).map(|i| -150.0 + i as f64 * 0.4).collect(),
                (0..200).map(|j| -30.0 + j as f64 * 0.4).collect(),
            ),
        ];
        let mut drawn_px = 0usize;
        let mut full_px = 0usize;
        let mut skipped = 0usize;
        for (g, (lon, lat)) in grids.iter().enumerate() {
            let lut = CoordLut::build(g as u64, lon, lat).unwrap();
            let (nx, ny) = (lon.len(), lat.len());
            for proj in Projection::ALL {
                let def = ProjParams::new(proj);
                for (lon0, lat0, zoom, off) in [
                    (0.0, def.lat0, 1.0, [0.0, 0.0]),
                    (
                        170.0,
                        if proj.uses_lat0() { -35.0 } else { def.lat0 },
                        1.0,
                        [0.0, 0.0],
                    ),
                    (
                        -100.0,
                        if proj.uses_lat0() { 60.0 } else { def.lat0 },
                        6.0,
                        [0.3, 0.2],
                    ),
                    (180.0, def.lat0, 12.0, [-0.05, 0.1]),
                ] {
                    let p = ProjParams { proj, lon0, lat0 };
                    let e = p.extent();
                    let c = [(e[0] + e[2]) / 2.0 + off[0], (e[1] + e[3]) / 2.0 + off[1]];
                    let half = [(e[2] - e[0]) / 2.0 / zoom, (e[3] - e[1]) / 2.0 / zoom];
                    let window = (
                        [c[0] - half[0], c[1] - half[1]],
                        [c[0] + half[0], c[1] + half[1]],
                    );
                    // Source cell under each pixel centre, as the shader finds it.
                    let mut cell = vec![None; w * h];
                    for py in 0..h {
                        for px in 0..w {
                            let u = (px as f64 + 0.5) / w as f64;
                            let v = (py as f64 + 0.5) / h as f64;
                            let x = window.0[0] + (window.1[0] - window.0[0]) * u;
                            let y = window.1[1] - (window.1[1] - window.0[1]) * v;
                            cell[py * w + px] = p.inverse(x, y).and_then(|[lo, la]| {
                                Some([lut.lon_index(lo)?, lut.lat_index(la)?])
                            });
                        }
                    }
                    for t in [32usize, 128, 512] {
                        for ty in (0..ny).step_by(t) {
                            for tx in (0..nx).step_by(t) {
                                let xr = (tx as f64, (tx + t).min(nx) as f64);
                                let yr = (ty as f64, (ty + t).min(ny) as f64);
                                let b = tile_box(&p, &lut, window, xr, yr);
                                full_px += w * h;
                                if let Some(b) = b {
                                    drawn_px +=
                                        ((b[2] - b[0]) * (b[3] - b[1]) * (w * h) as f32) as usize;
                                } else {
                                    skipped += 1;
                                }
                                for (k, c) in cell.iter().enumerate() {
                                    let Some([ix, iy]) = c else { continue };
                                    if *ix < xr.0 || *ix >= xr.1 || *iy < yr.0 || *iy >= yr.1 {
                                        continue;
                                    }
                                    let u = ((k % w) as f64 + 0.5) / w as f64;
                                    let v = ((k / w) as f64 + 0.5) / h as f64;
                                    let inside = b.is_some_and(|b| {
                                        u >= b[0] as f64
                                            && u <= b[2] as f64
                                            && v >= b[1] as f64
                                            && v <= b[3] as f64
                                    });
                                    assert!(
                                        inside,
                                        "{proj:?} lon0 {lon0} lat0 {lat0} zoom {zoom} grid {g}: \
                                         tile {t} at ({tx},{ty}) misses pixel ({},{}) -> {b:?}",
                                        k % w,
                                        k / w
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
        // Far less than a whole-view pass per tile.
        assert!(skipped > 0);
        assert!(drawn_px * 4 < full_px, "{drawn_px} of {full_px}");
    }
}
