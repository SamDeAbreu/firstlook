//! Physical positions along each dimension of a variable.

use super::units::Units;
use crate::cf::{AxisKind, VarCf};
use crate::coords::read_coord;
use crate::error::Result;
use crate::model::{DatasetMeta, Variable};
use crate::source::DataSource;
use std::sync::Arc;

/// Mean Earth radius used by CF/UGRID models (m).
pub const EARTH_RADIUS_M: f64 = 6_371_229.0;

/// What one step along an axis measures.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AxisPhys {
    /// Positions in radians; ∂/∂x = 1/(a cos φ) ∂/∂λ.
    Longitude,
    /// Positions in radians; ∂/∂y = 1/a ∂/∂φ.
    Latitude,
    /// Positions in metres.
    Length,
    /// Positions in pascals.
    Pressure,
    /// Positions in `unit` (day, h or s), counted in the file's calendar.
    Time,
    /// Raw coordinate values in the coordinate's own units.
    Other,
    /// No coordinate variable: the index.
    Index,
}

/// One dimension of a variable, ready for differentiation.
#[derive(Debug, Clone)]
pub struct AxisGeom {
    pub dim: String,
    pub phys: AxisPhys,
    pub pos: Arc<[f64]>,
    /// Span of one period in `pos` units, for global longitude on a uniform
    /// grid (and periodic boxes declared as such).
    pub period: Option<f64>,
    pub uniform: bool,
    /// Units of a unit step in physical terms (m for lon/lat).
    pub unit: Units,
}

impl AxisGeom {
    pub fn len(&self) -> usize {
        self.pos.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pos.is_empty()
    }

    /// Position of a virtual index, which may lie outside `0..len` on a
    /// periodic axis.
    pub fn position(&self, v: isize) -> f64 {
        let n = self.len() as isize;
        let (wraps, i) = (v.div_euclid(n), v.rem_euclid(n));
        self.pos[i as usize] + wraps as f64 * self.period.unwrap_or(0.0)
    }

    /// Real index of a virtual one.
    pub fn wrap(&self, v: isize) -> usize {
        v.rem_euclid(self.len() as isize) as usize
    }

    /// The short label used in names and titles: x, y, z, t or the dim.
    pub fn letter(&self) -> String {
        match self.phys {
            AxisPhys::Longitude => "x".into(),
            AxisPhys::Latitude => "y".into(),
            AxisPhys::Time => "t".into(),
            AxisPhys::Pressure => "p".into(),
            _ => self.dim.clone(),
        }
    }
}

/// Geometry of every dimension of `var`.
pub fn axes_for(src: &dyn DataSource, meta: &DatasetMeta, var: &Variable) -> Result<Vec<AxisGeom>> {
    let cf = VarCf::analyze(meta, var);
    let mut out = Vec::with_capacity(cf.dims.len());
    for dc in &cf.dims {
        let coord = read_coord(src, meta, dc)?;
        let raw: Vec<f64> = match &coord.values {
            Some(v) if v.len() == dc.len && v.iter().all(|x| x.is_finite()) => v.to_vec(),
            _ => {
                out.push(index_axis(&dc.dim, dc.len));
                continue;
            }
        };
        let units = dc
            .units
            .as_deref()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let geom = match dc.kind {
            AxisKind::Longitude => {
                let pos: Vec<f64> = raw.iter().map(|d| d.to_radians()).collect();
                let uniform = is_uniform(&raw);
                let period = (uniform && raw.len() > 2 && {
                    let step = raw[1] - raw[0];
                    ((raw.len() as f64 * step).abs() - 360.0).abs() < 0.01 * step.abs()
                })
                .then(|| std::f64::consts::TAU * (raw[1] - raw[0]).signum());
                AxisGeom {
                    dim: dc.dim.clone(),
                    phys: AxisPhys::Longitude,
                    pos: pos.into(),
                    period,
                    uniform,
                    unit: Units::symbol("m", 1),
                }
            }
            AxisKind::Latitude => AxisGeom {
                dim: dc.dim.clone(),
                phys: AxisPhys::Latitude,
                uniform: is_uniform(&raw),
                pos: raw
                    .iter()
                    .map(|d| d.to_radians())
                    .collect::<Vec<_>>()
                    .into(),
                period: None,
                unit: Units::symbol("m", 1),
            },
            AxisKind::Time if dc.time.is_some() => {
                let t = dc.time.unwrap();
                let secs: Option<Vec<f64>> =
                    raw.iter().map(|&v| t.seconds_since_epoch(v)).collect();
                match secs {
                    Some(secs) => {
                        let (scale, name) = time_unit(&secs);
                        let pos: Vec<f64> = secs.iter().map(|s| s / scale).collect();
                        AxisGeom {
                            dim: dc.dim.clone(),
                            phys: AxisPhys::Time,
                            uniform: is_uniform(&pos),
                            pos: pos.into(),
                            period: None,
                            unit: Units::symbol(name, 1),
                        }
                    }
                    None => other_axis(&dc.dim, raw, dc.units.as_deref()),
                }
            }
            _ => {
                if let Some(f) = length_factor(&units) {
                    let pos: Vec<f64> = raw.iter().map(|v| v * f).collect();
                    AxisGeom {
                        dim: dc.dim.clone(),
                        phys: AxisPhys::Length,
                        uniform: is_uniform(&pos),
                        pos: pos.into(),
                        period: None,
                        unit: Units::symbol("m", 1),
                    }
                } else if let Some(f) = pressure_factor(&units) {
                    let pos: Vec<f64> = raw.iter().map(|v| v * f).collect();
                    AxisGeom {
                        dim: dc.dim.clone(),
                        phys: AxisPhys::Pressure,
                        uniform: is_uniform(&pos),
                        pos: pos.into(),
                        period: None,
                        unit: Units::symbol("Pa", 1),
                    }
                } else {
                    other_axis(&dc.dim, raw, dc.units.as_deref())
                }
            }
        };
        out.push(geom);
    }
    Ok(out)
}

fn index_axis(dim: &str, n: usize) -> AxisGeom {
    AxisGeom {
        dim: dim.to_string(),
        phys: AxisPhys::Index,
        pos: (0..n).map(|i| i as f64).collect::<Vec<_>>().into(),
        period: None,
        uniform: true,
        unit: Units::one(),
    }
}

fn other_axis(dim: &str, raw: Vec<f64>, units: Option<&str>) -> AxisGeom {
    AxisGeom {
        dim: dim.to_string(),
        phys: AxisPhys::Other,
        uniform: is_uniform(&raw),
        pos: raw.into(),
        period: None,
        unit: units.and_then(Units::parse).unwrap_or_else(Units::one),
    }
}

/// Seconds per time unit and its name, from the typical step: per day for
/// daily or coarser data, per hour for hourly, else per second.
fn time_unit(secs: &[f64]) -> (f64, &'static str) {
    let mut steps: Vec<f64> = secs.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
    if steps.is_empty() {
        return (1.0, "s");
    }
    steps.sort_by(f64::total_cmp);
    let median = steps[steps.len() / 2];
    if median >= 0.99 * 86400.0 {
        (86400.0, "day")
    } else if median >= 0.99 * 3600.0 {
        (3600.0, "h")
    } else {
        (1.0, "s")
    }
}

fn length_factor(u: &str) -> Option<f64> {
    Some(match u {
        "m" | "meter" | "meters" | "metre" | "metres" => 1.0,
        "km" | "kilometer" | "kilometers" | "kilometre" | "kilometres" => 1000.0,
        "cm" | "centimeter" | "centimeters" => 0.01,
        "mm" => 0.001,
        _ => return None,
    })
}

fn pressure_factor(u: &str) -> Option<f64> {
    Some(match u {
        "pa" | "pascal" | "pascals" => 1.0,
        "hpa" | "mbar" | "millibar" | "millibars" | "mb" => 100.0,
        "kpa" => 1000.0,
        "dbar" | "decibar" | "decibars" => 1.0e4,
        "bar" | "bars" => 1.0e5,
        "atm" => 101_325.0,
        _ => return None,
    })
}

fn is_uniform(v: &[f64]) -> bool {
    if v.len() < 3 {
        return true;
    }
    let h = v[1] - v[0];
    let tol = h.abs() * 1e-6;
    h != 0.0 && v.windows(2).all(|w| ((w[1] - w[0]) - h).abs() <= tol)
}
