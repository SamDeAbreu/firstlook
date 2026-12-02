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
}
