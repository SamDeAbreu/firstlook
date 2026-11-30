//! CF grid mappings: from a projected grid's x/y to longitude/latitude, so
//! data on a projected grid can be drawn on a globe or a map projection.
//!
//! Inverse formulas follow Snyder, *Map Projections: A Working Manual*
//! (USGS Professional Paper 1395, 1987). Polar stereographic, Lambert
//! conformal conic, Mercator, transverse Mercator, Lambert azimuthal
//! equal-area and Albers equal-area use the ellipsoid when the mapping
//! gives one (`semi_major_axis` with `inverse_flattening` or
//! `semi_minor_axis`); oblique stereographic and orthographic are
//! spherical, as CF defines the latter.

use crate::model::Variable;
use serde::{Deserialize, Serialize};
use std::f64::consts::{FRAC_PI_2, FRAC_PI_4};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum MappingKind {
    LatitudeLongitude,
    /// `rotated_latitude_longitude`: x/y are rotated longitude/latitude.
    RotatedPole {
        pole_lat: f64,
        pole_lon: f64,
        north_pole_grid_lon: f64,
    },
    PolarStereographic {
        lon0: f64,
        north: bool,
        /// Latitude of true scale, or the scale factor at the pole.
        std_parallel: Option<f64>,
        k0: f64,
    },
    LambertConformal {
        lon0: f64,
        lat0: f64,
        sp1: f64,
        sp2: f64,
    },
    Mercator {
        lon0: f64,
        k0: f64,
    },
    TransverseMercator {
        lon0: f64,
        lat0: f64,
        k0: f64,
    },
    LambertAzimuthalEqualArea {
        lon0: f64,
        lat0: f64,
    },
    AlbersEqualArea {
        lon0: f64,
        lat0: f64,
        sp1: f64,
        sp2: f64,
    },
    Stereographic {
        lon0: f64,
        lat0: f64,
        k0: f64,
    },
    Orthographic {
        lon0: f64,
        lat0: f64,
    },
}

/// A grid mapping with its figure of the Earth and false origin.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GridMapping {
    pub kind: MappingKind,
    /// Semi-major axis (m) and eccentricity.
    pub a: f64,
    pub e: f64,
    pub false_easting: f64,
    pub false_northing: f64,
}

/// CF's default when a mapping names no Earth figure.
const EARTH_RADIUS: f64 = 6_371_229.0;

impl GridMapping {
    /// Read a grid mapping variable (the one a data variable's
    /// `grid_mapping` attribute names). `None` for mappings not handled.
    pub fn from_var(v: &Variable) -> Option<GridMapping> {
        let num = |name: &str| v.attr(name).and_then(|a| a.as_f64());
        let nums = |name: &str| v.attr(name).map(|a| a.as_f64s()).unwrap_or_default();
        let deg = |name: &str, default: f64| num(name).unwrap_or(default);
        let name = v.attr_str("grid_mapping_name")?.trim().to_ascii_lowercase();
        let sps = nums("standard_parallel");
        let kind = match name.as_str() {
            "latitude_longitude" => MappingKind::LatitudeLongitude,
            "rotated_latitude_longitude" => MappingKind::RotatedPole {
                pole_lat: num("grid_north_pole_latitude")?,
                pole_lon: num("grid_north_pole_longitude")?,
                north_pole_grid_lon: deg("north_pole_grid_longitude", 0.0),
            },
            "polar_stereographic" => MappingKind::PolarStereographic {
                lon0: num("straight_vertical_longitude_from_pole")
                    .or_else(|| num("longitude_of_projection_origin"))?,
                north: deg("latitude_of_projection_origin", 90.0) > 0.0,
                std_parallel: sps.first().copied(),
                k0: deg("scale_factor_at_projection_origin", 1.0),
            },
            "lambert_conformal_conic" => MappingKind::LambertConformal {
                lon0: num("longitude_of_central_meridian")?,
                lat0: deg("latitude_of_projection_origin", 0.0),
                sp1: *sps.first()?,
                sp2: *sps.get(1).or(sps.first())?,
            },
            // With a standard parallel, k0 is set below (it needs e).
            "mercator" => MappingKind::Mercator {
                lon0: deg("longitude_of_projection_origin", 0.0),
                k0: deg("scale_factor_at_projection_origin", 1.0),
            },
            "transverse_mercator" => MappingKind::TransverseMercator {
                lon0: num("longitude_of_central_meridian")?,
                lat0: deg("latitude_of_projection_origin", 0.0),
                k0: deg("scale_factor_at_central_meridian", 1.0),
            },
            "lambert_azimuthal_equal_area" => MappingKind::LambertAzimuthalEqualArea {
                lon0: deg("longitude_of_projection_origin", 0.0),
                lat0: deg("latitude_of_projection_origin", 0.0),
            },
            "albers_conical_equal_area" => MappingKind::AlbersEqualArea {
                lon0: num("longitude_of_central_meridian")?,
                lat0: deg("latitude_of_projection_origin", 0.0),
                sp1: *sps.first()?,
                sp2: *sps.get(1).or(sps.first())?,
            },
            "stereographic" => MappingKind::Stereographic {
                lon0: deg("longitude_of_projection_origin", 0.0),
                lat0: deg("latitude_of_projection_origin", 0.0),
                k0: deg("scale_factor_at_projection_origin", 1.0),
            },
            "orthographic" => MappingKind::Orthographic {
                lon0: deg("longitude_of_projection_origin", 0.0),
                lat0: deg("latitude_of_projection_origin", 0.0),
            },
            _ => return None,
        };
        // Figure of the Earth.
        let a = num("semi_major_axis")
            .or_else(|| num("earth_radius"))
            .unwrap_or(EARTH_RADIUS);
        let e = match (num("inverse_flattening"), num("semi_minor_axis")) {
            (Some(rf), _) if rf > 0.0 => {
                let f = 1.0 / rf;
                (2.0 * f - f * f).sqrt()
            }
            (_, Some(b)) if b > 0.0 && b < a => (1.0 - (b * b) / (a * a)).sqrt(),
            _ => 0.0,
        };
        let mut m = GridMapping {
            kind,
            a,
            e,
            false_easting: deg("false_easting", 0.0),
            false_northing: deg("false_northing", 0.0),
        };
        // Mercator with a standard parallel: its scale factor follows.
        if let (MappingKind::Mercator { lon0, .. }, Some(&p)) = (m.kind, sps.first())
            && name == "mercator"
        {
            m.kind = MappingKind::Mercator {
                lon0,
                k0: msfn(e, p.to_radians()),
            };
        }
        Some(m)
    }

    /// Whether x/y are degrees (rotated or plain latitude/longitude), not
    /// metres.
    pub fn uses_degrees(&self) -> bool {
        matches!(
            self.kind,
            MappingKind::LatitudeLongitude | MappingKind::RotatedPole { .. }
        )
    }

    pub fn label(&self) -> &'static str {
        match self.kind {
            MappingKind::LatitudeLongitude => "latitude/longitude",
            MappingKind::RotatedPole { .. } => "rotated pole",
            MappingKind::PolarStereographic { .. } => "polar stereographic",
            MappingKind::LambertConformal { .. } => "Lambert conformal conic",
            MappingKind::Mercator { .. } => "Mercator",
            MappingKind::TransverseMercator { .. } => "transverse Mercator",
            MappingKind::LambertAzimuthalEqualArea { .. } => "Lambert azimuthal equal-area",
            MappingKind::AlbersEqualArea { .. } => "Albers equal-area",
            MappingKind::Stereographic { .. } => "stereographic",
            MappingKind::Orthographic { .. } => "orthographic",
        }
    }

    /// Longitude and latitude (degrees) of grid point (x, y): metres from
    /// the false origin, or degrees for rotated / plain grids.
    pub fn inverse(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        let (a, e) = (self.a, self.e);
        let x = x - self.false_easting;
        let y = y - self.false_northing;
        let r = |d: f64| d.to_radians();
        let out = |lam: f64, phi: f64| -> Option<(f64, f64)> {
            (lam.is_finite() && phi.is_finite()).then(|| {
                (
                    wrap180(lam.to_degrees()),
                    phi.to_degrees().clamp(-90.0, 90.0),
                )
            })
        };
        match self.kind {
            MappingKind::LatitudeLongitude => Some((wrap180(x), y)),
            MappingKind::RotatedPole {
                pole_lat,
                pole_lon,
                north_pole_grid_lon,
            } => {
                let (rlon, rlat) = (r(x - north_pole_grid_lon), r(y));
                let (sp, cp) = r(pole_lat).sin_cos();
                let phi = (sp * rlat.sin() + cp * rlat.cos() * rlon.cos())
                    .clamp(-1.0, 1.0)
                    .asin();
                let lam = r(pole_lon + 180.0)
                    + (rlat.cos() * rlon.sin())
                        .atan2(sp * rlat.cos() * rlon.cos() - cp * rlat.sin());
                out(lam, phi)
            }
            MappingKind::PolarStereographic {
                lon0,
                north,
                std_parallel,
                k0,
            } => {
                let rho = x.hypot(y);
                let t = match std_parallel {
                    Some(p) if (p.abs() - 90.0).abs() > 1e-9 => {
                        let pc = r(p.abs());
                        rho * tsfn(e, pc) / (a * msfn(e, pc))
                    }
                    _ => {
                        rho * ((1.0 + e).powf(1.0 + e) * (1.0 - e).powf(1.0 - e)).sqrt()
                            / (2.0 * a * k0)
                    }
                };
                let phi = phi_from_t(e, t);
                if north {
                    out(r(lon0) + x.atan2(-y), phi)
                } else {
                    out(r(lon0) + x.atan2(y), -phi)
                }
            }
            MappingKind::LambertConformal {
                lon0,
                lat0,
                sp1,
                sp2,
            } => {
                let (p1, p2) = (r(sp1), r(sp2));
                let (m1, m2) = (msfn(e, p1), msfn(e, p2));
                let (t1, t2) = (tsfn(e, p1), tsfn(e, p2));
                let n = if (sp1 - sp2).abs() > 1e-10 {
                    (m1.ln() - m2.ln()) / (t1.ln() - t2.ln())
                } else {
                    p1.sin()
                };
                let f = m1 / (n * t1.powf(n));
                let rho0 = a * f * tsfn(e, r(lat0)).powf(n);
                let s = n.signum();
                let rho = s * x.hypot(rho0 - y);
                let theta = (s * x).atan2(s * (rho0 - y));
                if rho == 0.0 {
                    return out(r(lon0), s * FRAC_PI_2);
                }
                let t = (rho / (a * f)).powf(1.0 / n);
                out(theta / n + r(lon0), phi_from_t(e, t))
            }
            MappingKind::Mercator { lon0, k0 } => {
                let t = (-y / (a * k0)).exp();
                out(x / (a * k0) + r(lon0), phi_from_t(e, t))
            }
            MappingKind::TransverseMercator { lon0, lat0, k0 } => {
                let e2 = e * e;
                let ep2 = e2 / (1.0 - e2);
                let m = meridian(a, e, r(lat0)) + y / k0;
                let mu =
                    m / (a * (1.0 - e2 / 4.0 - 3.0 * e2 * e2 / 64.0 - 5.0 * e2.powi(3) / 256.0));
                let e1 = (1.0 - (1.0 - e2).sqrt()) / (1.0 + (1.0 - e2).sqrt());
                let p1 = mu
                    + (1.5 * e1 - 27.0 * e1.powi(3) / 32.0) * (2.0 * mu).sin()
                    + (21.0 * e1 * e1 / 16.0 - 55.0 * e1.powi(4) / 32.0) * (4.0 * mu).sin()
                    + (151.0 * e1.powi(3) / 96.0) * (6.0 * mu).sin()
                    + (1097.0 * e1.powi(4) / 512.0) * (8.0 * mu).sin();
                let (s1, c1) = p1.sin_cos();
                let cc = ep2 * c1 * c1;
                let tt = (s1 / c1).powi(2);
                let n1 = a / (1.0 - e2 * s1 * s1).sqrt();
                let r1 = a * (1.0 - e2) / (1.0 - e2 * s1 * s1).powf(1.5);
                let d = x / (n1 * k0);
                let phi = p1
                    - (n1 * s1 / c1 / r1)
                        * (d * d / 2.0
                            - (5.0 + 3.0 * tt + 10.0 * cc - 4.0 * cc * cc - 9.0 * ep2) * d.powi(4)
                                / 24.0
                            + (61.0 + 90.0 * tt + 298.0 * cc + 45.0 * tt * tt
                                - 252.0 * ep2
                                - 3.0 * cc * cc)
                                * d.powi(6)
                                / 720.0);
                let lam = r(lon0)
                    + (d - (1.0 + 2.0 * tt + cc) * d.powi(3) / 6.0
                        + (5.0 - 2.0 * cc + 28.0 * tt - 3.0 * cc * cc
                            + 8.0 * ep2
                            + 24.0 * tt * tt)
                            * d.powi(5)
                            / 120.0)
                        / c1;
                out(lam, phi)
            }
            MappingKind::LambertAzimuthalEqualArea { lon0, lat0 } => {
                let p0 = r(lat0);
                let qp = qsfn(e, FRAC_PI_2);
                let rho0 = x.hypot(y);
                if rho0 == 0.0 {
                    return out(r(lon0), p0);
                }
                // Polar aspects.
                if (lat0.abs() - 90.0).abs() < 1e-9 {
                    let q = (qp - (rho0 / a).powi(2)) * lat0.signum();
                    let lam = if lat0 > 0.0 { x.atan2(-y) } else { x.atan2(y) };
                    return out(r(lon0) + lam, phi_from_q(e, q));
                }
                let b1 = (qsfn(e, p0) / qp).clamp(-1.0, 1.0).asin();
                let rq = a * (qp / 2.0).sqrt();
                let d = a * msfn(e, p0) / (rq * b1.cos());
                let rho = (x / d).hypot(d * y);
                let ce = 2.0 * (rho / (2.0 * rq)).clamp(-1.0, 1.0).asin();
                let q = qp * (ce.cos() * b1.sin() + d * y * ce.sin() * b1.cos() / rho);
                let lam = r(lon0)
                    + (x * ce.sin())
                        .atan2(d * rho * b1.cos() * ce.cos() - d * d * y * b1.sin() * ce.sin());
                out(lam, phi_from_q(e, q))
            }
            MappingKind::AlbersEqualArea {
                lon0,
                lat0,
                sp1,
                sp2,
            } => {
                let (p1, p2) = (r(sp1), r(sp2));
                let (m1, m2) = (msfn(e, p1), msfn(e, p2));
                let (q1, q2) = (qsfn(e, p1), qsfn(e, p2));
                let n = if (sp1 - sp2).abs() > 1e-10 {
                    (m1 * m1 - m2 * m2) / (q2 - q1)
                } else {
                    p1.sin()
                };
                let c = m1 * m1 + n * q1;
                let rho0 = a * (c - n * qsfn(e, r(lat0))).sqrt() / n;
                let s = n.signum();
                let rho = s * x.hypot(rho0 - y);
                let theta = (s * x).atan2(s * (rho0 - y));
                let q = (c - (rho * n / a).powi(2)) / n;
                out(r(lon0) + theta / n, phi_from_q(e, q))
            }
            MappingKind::Stereographic { lon0, lat0, k0 } => {
                let rho = x.hypot(y);
                let c = 2.0 * (rho / (2.0 * a * k0)).atan();
                oblique_inverse(r(lon0), r(lat0), x, y, rho, c).and_then(|(l, p)| out(l, p))
            }
            MappingKind::Orthographic { lon0, lat0 } => {
                let rho = x.hypot(y);
                if rho > a {
                    return None;
                }
                let c = (rho / a).asin();
                oblique_inverse(r(lon0), r(lat0), x, y, rho, c).and_then(|(l, p)| out(l, p))
            }
        }
    }
}

/// Azimuthal inverse shared by stereographic and orthographic (sphere).
fn oblique_inverse(lam0: f64, phi0: f64, x: f64, y: f64, rho: f64, c: f64) -> Option<(f64, f64)> {
    if rho == 0.0 {
        return Some((lam0, phi0));
    }
    let (sc, cc) = c.sin_cos();
    let phi = (cc * phi0.sin() + y * sc * phi0.cos() / rho)
        .clamp(-1.0, 1.0)
        .asin();
    let lam = lam0 + (x * sc).atan2(rho * phi0.cos() * cc - y * phi0.sin() * sc);
    Some((lam, phi))
}

fn wrap180(l: f64) -> f64 {
    (l + 180.0).rem_euclid(360.0) - 180.0
}

/// Snyder's m: cos φ over the radius-of-curvature factor.
fn msfn(e: f64, phi: f64) -> f64 {
    phi.cos() / (1.0 - (e * phi.sin()).powi(2)).sqrt()
}

/// Snyder's t (conformal latitude function).
fn tsfn(e: f64, phi: f64) -> f64 {
    let s = e * phi.sin();
    (FRAC_PI_4 - phi / 2.0).tan() / ((1.0 - s) / (1.0 + s)).powf(e / 2.0)
}

fn phi_from_t(e: f64, t: f64) -> f64 {
    let mut phi = FRAC_PI_2 - 2.0 * t.atan();
    for _ in 0..15 {
        let s = e * phi.sin();
        let next = FRAC_PI_2 - 2.0 * (t * ((1.0 - s) / (1.0 + s)).powf(e / 2.0)).atan();
        if (next - phi).abs() < 1e-12 {
            return next;
        }
        phi = next;
    }
    phi
}

/// Snyder's q (authalic latitude function).
fn qsfn(e: f64, phi: f64) -> f64 {
    let s = phi.sin();
    if e < 1e-12 {
        return 2.0 * s;
    }
    let es = e * s;
    (1.0 - e * e) * (s / (1.0 - es * es) - (1.0 / (2.0 * e)) * ((1.0 - es) / (1.0 + es)).ln())
}

fn phi_from_q(e: f64, q: f64) -> f64 {
    let mut phi = (q / 2.0).clamp(-1.0, 1.0).asin();
    if e < 1e-12 {
        return phi;
    }
    // Beyond the poles (rounding): clamp.
    let qp = qsfn(e, FRAC_PI_2);
    if q.abs() >= qp {
        return FRAC_PI_2.copysign(q);
    }
    for _ in 0..20 {
        let (s, c) = phi.sin_cos();
        let es = e * s;
        let one = 1.0 - es * es;
        let d = one * one / (2.0 * c)
            * (q / (1.0 - e * e) - s / one + (1.0 / (2.0 * e)) * ((1.0 - es) / (1.0 + es)).ln());
        phi += d;
        if d.abs() < 1e-12 {
            break;
        }
    }
    phi
}

/// Distance along the meridian from the equator to latitude φ.
fn meridian(a: f64, e: f64, phi: f64) -> f64 {
    let e2 = e * e;
    a * ((1.0 - e2 / 4.0 - 3.0 * e2 * e2 / 64.0 - 5.0 * e2.powi(3) / 256.0) * phi
        - (3.0 * e2 / 8.0 + 3.0 * e2 * e2 / 32.0 + 45.0 * e2.powi(3) / 1024.0) * (2.0 * phi).sin()
        + (15.0 * e2 * e2 / 256.0 + 45.0 * e2.powi(3) / 1024.0) * (4.0 * phi).sin()
        - (35.0 * e2.powi(3) / 3072.0) * (6.0 * phi).sin())
}

/// Metres per unit of a projected coordinate's units (km, m, …).
pub fn metres_per_unit(units: Option<&str>) -> f64 {
    match units.map(|u| u.trim().to_ascii_lowercase()).as_deref() {
        Some("km" | "kilometer" | "kilometers" | "kilometre" | "kilometres") => 1000.0,
        Some("100 km") => 100_000.0,
        Some("cm") => 0.01,
        _ => 1.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AttrValue, Attribute, DType};

    fn mapping(attrs: &[(&str, AttrValue)]) -> GridMapping {
        let v = Variable {
            name: "crs".into(),
            path: "/crs".into(),
            dims: vec![],
            dtype: DType::Other,
            attrs: attrs
                .iter()
                .map(|(n, v)| Attribute {
                    name: n.to_string(),
                    value: v.clone(),
                })
                .collect(),
            storage: Default::default(),
        };
        GridMapping::from_var(&v).expect("handled")
    }

    fn s(v: &str) -> AttrValue {
        AttrValue::Str(v.into())
    }

    fn f(v: &[f64]) -> AttrValue {
        AttrValue::Floats(v.to_vec())
    }

    fn close(got: (f64, f64), want: (f64, f64), tol: f64) {
        assert!(
            (got.0 - want.0).abs() < tol && (got.1 - want.1).abs() < tol,
            "{got:?} vs {want:?}"
        );
    }

    #[test]
    fn rotated_pole_like_cordex_europe() {
        // EUR-11: the rotated origin is at 18°E, 50.75°N; the rotated pole
        // at the grid's north pole.
        let m = mapping(&[
            ("grid_mapping_name", s("rotated_latitude_longitude")),
            ("grid_north_pole_latitude", f(&[39.25])),
            ("grid_north_pole_longitude", f(&[-162.0])),
        ]);
        close(m.inverse(0.0, 0.0).unwrap(), (18.0, 50.75), 1e-9);
        close(m.inverse(0.0, 90.0).unwrap(), (-162.0, 39.25), 1e-9);
        // Rotated east is geographic east near the origin.
        assert!(m.inverse(1.0, 0.0).unwrap().0 > 18.0);
    }

    #[test]
    fn polar_stereographic_nsidc_north() {
        // NSIDC sea-ice grid (EPSG:3411-like Hughes ellipsoid): (0, 0) is
        // the pole and points on the y axis below it lie on 45°W.
        let m = mapping(&[
            ("grid_mapping_name", s("polar_stereographic")),
            ("straight_vertical_longitude_from_pole", f(&[-45.0])),
            ("latitude_of_projection_origin", f(&[90.0])),
            ("standard_parallel", f(&[70.0])),
            ("semi_major_axis", f(&[6378273.0])),
            ("semi_minor_axis", f(&[6356889.449])),
        ]);
        // At the pole itself any longitude is right.
        assert!((m.inverse(0.0, 0.0).unwrap().1 - 90.0).abs() < 1e-9);
        let (lon, lat) = m.inverse(0.0, -1_000_000.0).unwrap();
        close((lon, 0.0), (-45.0, 0.0), 1e-9);
        // About 1000 km from the pole (scale is true at 70°N): ~81°N.
        assert!(lat > 80.0 && lat < 82.0, "{lat}");
        // Round trip against the forward formula at 70°N, 0°E.
        let e = m.e;
        let t = tsfn(e, 70f64.to_radians());
        let tc = tsfn(e, 70f64.to_radians());
        let rho = m.a * msfn(e, 70f64.to_radians()) * t / tc;
        let lam = (0.0f64 - -45.0).to_radians();
        let (x, y) = (rho * lam.sin(), -rho * lam.cos());
        close(m.inverse(x, y).unwrap(), (0.0, 70.0), 1e-7);
    }

    #[test]
    fn lambert_conformal_round_trip() {
        // A typical WRF/NARR grid on a sphere: forward by hand, then back.
        let m = mapping(&[
            ("grid_mapping_name", s("lambert_conformal_conic")),
            ("standard_parallel", f(&[30.0, 60.0])),
            ("longitude_of_central_meridian", f(&[-97.0])),
            ("latitude_of_projection_origin", f(&[40.0])),
            ("earth_radius", f(&[6370000.0])),
        ]);
        close(m.inverse(0.0, 0.0).unwrap(), (-97.0, 40.0), 1e-9);
        let (p1, p2) = (30f64.to_radians(), 60f64.to_radians());
        let n = (p1.cos() / p2.cos()).ln()
            / ((FRAC_PI_4 + p2 / 2.0).tan() / (FRAC_PI_4 + p1 / 2.0).tan()).ln();
        let ff = p1.cos() * (FRAC_PI_4 + p1 / 2.0).tan().powf(n) / n;
        let rho = |phi: f64| 6370000.0 * ff / (FRAC_PI_4 + phi / 2.0).tan().powf(n);
        let (lon, lat) = (-80.0f64, 50.0f64);
        let th = n * (lon + 97.0).to_radians();
        let x = rho(lat.to_radians()) * th.sin();
        let y = rho(40f64.to_radians()) - rho(lat.to_radians()) * th.cos();
        close(m.inverse(x, y).unwrap(), (lon, lat), 1e-7);
    }

    #[test]
    fn equal_area_and_transverse_mercator_origins() {
        let laea = mapping(&[
            ("grid_mapping_name", s("lambert_azimuthal_equal_area")),
            ("longitude_of_projection_origin", f(&[10.0])),
            ("latitude_of_projection_origin", f(&[52.0])),
            ("false_easting", f(&[4321000.0])),
            ("false_northing", f(&[3210000.0])),
            ("semi_major_axis", f(&[6378137.0])),
            ("inverse_flattening", f(&[298.257222101])),
        ]);
        // EPSG:3035 (ETRS89-LAEA): its false origin is 10°E, 52°N.
        close(
            laea.inverse(4321000.0, 3210000.0).unwrap(),
            (10.0, 52.0),
            1e-9,
        );
        // A point 100 km north is ~0.9° north on the same meridian.
        let (lon, lat) = laea.inverse(4321000.0, 3310000.0).unwrap();
        assert!(
            (lon - 10.0).abs() < 1e-9 && (lat - 52.9).abs() < 0.02,
            "{lon} {lat}"
        );
        let tm = mapping(&[
            ("grid_mapping_name", s("transverse_mercator")),
            ("longitude_of_central_meridian", f(&[-2.0])),
            ("latitude_of_projection_origin", f(&[49.0])),
            ("scale_factor_at_central_meridian", f(&[0.9996012717])),
            ("false_easting", f(&[400000.0])),
            ("false_northing", f(&[-100000.0])),
            ("semi_major_axis", f(&[6377563.396])),
            ("inverse_flattening", f(&[299.3249646])),
        ]);
        // British National Grid: its true origin.
        // (The series is good to ~1e-8 degrees, under a millimetre.)
        close(tm.inverse(400000.0, -100000.0).unwrap(), (-2.0, 49.0), 1e-7);
        // A published point (OS guide): 651409.903 E, 313177.270 N is
        // 52°39'27.2531"N, 1°43'4.5177"E (OSGB36).
        close(
            tm.inverse(651409.903, 313177.270).unwrap(),
            (
                1.0 + 43.0 / 60.0 + 4.5177 / 3600.0,
                52.0 + 39.0 / 60.0 + 27.2531 / 3600.0,
            ),
            1e-5,
        );
    }
}
