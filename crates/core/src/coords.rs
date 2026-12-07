//! Reading and formatting coordinate values.

use crate::cf::{CfTime, DimCoord, TimeResolution};
use crate::error::Result;
use crate::model::{DatasetMeta, Variable, format_g};
use crate::selection::Hyperslab;
use crate::source::{CancelToken, DataSource, NdArray};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Decoded values of a 1-D coordinate, or indices when there is none.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Coord {
    pub dim: DimCoord,
    /// Decoded values; `None` means "use the index".
    pub values: Option<Arc<[f64]>>,
    /// Labels for string/char coordinates.
    pub labels: Option<Arc<[String]>>,
}

impl Coord {
    pub fn index_only(dim: DimCoord) -> Coord {
        Coord {
            dim,
            values: None,
            labels: None,
        }
    }

    pub fn len(&self) -> usize {
        self.dim.len
    }

    pub fn is_empty(&self) -> bool {
        self.dim.len == 0
    }

    /// Value at an integer index.
    pub fn value(&self, i: usize) -> f64 {
        match &self.values {
            Some(v) => v.get(i).copied().unwrap_or(i as f64),
            None => i as f64,
        }
    }

    /// Value at a fractional index (linear interpolation between neighbours,
    /// linear extrapolation beyond the ends).
    pub fn value_at(&self, f: f64) -> f64 {
        let Some(v) = &self.values else { return f };
        let n = v.len();
        if n == 0 {
            return f;
        }
        if n == 1 {
            return v[0];
        }
        let i = (f.floor() as isize).clamp(0, n as isize - 2) as usize;
        let t = f - i as f64;
        v[i] + (v[i + 1] - v[i]) * t
    }

    /// Typical spacing between values.
    pub fn step(&self) -> f64 {
        match &self.values {
            Some(v) if v.len() > 1 => (v[v.len() - 1] - v[0]) / (v.len() - 1) as f64,
            _ => 1.0,
        }
    }

    /// Whether values grow with the index.
    pub fn ascending(&self) -> bool {
        self.step() >= 0.0
    }

    /// Fractional index of a coordinate value (inverse of `value_at`), for
    /// monotonic coordinates.
    pub fn index_of(&self, x: f64) -> Option<f64> {
        // Without values the coordinate is the index itself (as in `value_at`).
        let Some(v) = self.values.as_ref() else {
            return Some(x);
        };
        let n = v.len();
        if n < 2 {
            return Some(0.0);
        }
        let asc = v[n - 1] >= v[0];
        // Binary search on the monotonic sequence.
        let (mut lo, mut hi) = (0usize, n - 1);
        let before = |a: f64| if asc { a <= x } else { a >= x };
        if !before(v[0]) {
            return Some((x - v[0]) / (v[1] - v[0]));
        }
        if before(v[n - 1]) {
            return Some((n - 1) as f64 + (x - v[n - 1]) / (v[n - 1] - v[n - 2]));
        }
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            if before(v[mid]) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let d = v[hi] - v[lo];
        Some(lo as f64 + if d == 0.0 { 0.0 } else { (x - v[lo]) / d })
    }

    /// Display a coordinate value: decoded date, label, or number with units.
    pub fn format_value(&self, x: f64, with_units: bool) -> String {
        if let Some(t) = &self.dim.time {
            return format_time(t, x, self.time_resolution());
        }
        if let Some(labels) = &self.labels {
            let i = x.round();
            if i >= 0.0 && (i as usize) < labels.len() {
                return labels[i as usize].clone();
            }
        }
        let s = format_number(x, self.step().abs());
        match (&self.dim.units, with_units) {
            // South and west of zero: 85 °S, not -85 °N.
            (Some(u), true) if x < 0.0 && matches!(short_units(u), "°N" | "°E") => {
                let hemi = if short_units(u) == "°N" {
                    "°S"
                } else {
                    "°W"
                };
                format!("{} {hemi}", format_number(-x, self.step().abs()))
            }
            (Some(u), true) => format!("{s} {}", short_units(u)),
            _ => s,
        }
    }

    /// Display the coordinate at an index.
    pub fn format_index(&self, i: usize, with_units: bool) -> String {
        self.format_value(self.value(i), with_units)
    }

    pub fn time_resolution(&self) -> TimeResolution {
        match &self.dim.time {
            Some(t) => {
                // Pick the resolution that separates neighbouring steps and
                // still shows any sub-day offset of the values themselves.
                let step_res = t.resolution_for_step(self.step());
                let first = self
                    .values
                    .as_ref()
                    .and_then(|v| v.first().copied())
                    .and_then(|x| t.decode(x))
                    .map(|d| d.natural_resolution())
                    .unwrap_or(TimeResolution::Day);
                step_res.max(first.min(TimeResolution::Second))
            }
            None => TimeResolution::Day,
        }
    }
}

/// Short forms of common CF units for compact labels.
pub fn short_units(u: &str) -> &str {
    match u {
        "degrees_north" | "degree_north" | "degrees_N" | "degree_N" => "°N",
        "degrees_east" | "degree_east" | "degrees_E" | "degree_E" => "°E",
        "degrees" | "degree" => "°",
        _ => u,
    }
}

pub fn format_time(t: &CfTime, x: f64, res: TimeResolution) -> String {
    match t.decode(x) {
        Some(d) => d.format(res),
        None => {
            if x.is_nan() {
                "—".into()
            } else {
                format_g(x)
            }
        }
    }
}

/// Format a number with precision suited to `step` (the spacing between
/// neighbouring values).
pub fn format_number(x: f64, step: f64) -> String {
    // Never print "-0".
    let x = if x == 0.0 { 0.0 } else { x };
    if x.is_nan() {
        return "NaN".into();
    }
    if !x.is_finite() {
        return format_g(x);
    }
    let ax = x.abs();
    if ax != 0.0 && !(1e-3..1e6).contains(&ax) {
        return format!("{x:.3e}");
    }
    let mut decimals = if step > 0.0 && step.is_finite() {
        (-(step.log10().floor()) as i32).clamp(0, 6) as usize
    } else {
        2
    };
    // Never round away the value's own digits (-89.5 on a 1° grid).
    let tol = 1e-9 * ax.max(1.0);
    while decimals < 4 {
        let p = 10f64.powi(decimals as i32);
        if ((x * p).round() / p - x).abs() <= tol {
            break;
        }
        decimals += 1;
    }
    let s = format!("{x:.decimals$}");
    let s = if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    };
    if s == "-0" { "0".into() } else { s }
}

/// Format a data value for readouts: 4 significant digits.
pub fn format_data_value(x: f64) -> String {
    if x.is_nan() {
        return "missing".into();
    }
    let ax = x.abs();
    if ax == 0.0 {
        return "0".into();
    }
    if !(1e-3..1e6).contains(&ax) {
        return format!("{x:.4e}");
    }
    let digits = (4 - ax.log10().floor() as i32 - 1).clamp(0, 6) as usize;
    let s = format!("{x:.digits$}");
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    }
}

/// Read and decode a 1-D coordinate variable.
pub fn read_coord(src: &dyn DataSource, meta: &DatasetMeta, dim: &DimCoord) -> Result<Coord> {
    let Some(path) = &dim.var else {
        return Ok(Coord::index_only(dim.clone()));
    };
    let Some(var) = meta.variable(path) else {
        return Ok(Coord::index_only(dim.clone()));
    };
    if !var.dtype.is_numeric() {
        let labels = src.read_strings(path).ok().map(Arc::from);
        return Ok(Coord {
            dim: dim.clone(),
            values: None,
            labels,
        });
    }
    let arr = read_decoded_f64(
        src,
        var,
        &Hyperslab::full(&var.shape()),
        &CancelToken::new(),
    )?;
    Ok(Coord {
        dim: dim.clone(),
        values: Some(arr.data),
        labels: None,
    })
}

/// Read a hyperslab with CF decoding applied (NaN for missing).
pub fn read_decoded_f32(
    src: &dyn DataSource,
    var: &Variable,
    slab: &Hyperslab,
    cancel: &CancelToken,
) -> Result<NdArray<f32>> {
    let arr = src.read_f32(&var.path, slab, cancel)?;
    let decoder = crate::cf::Decoder::for_variable(var);
    if decoder.is_identity() {
        return Ok(arr);
    }
    let mut data = arr.data.to_vec();
    decoder.apply_f32(&mut data);
    Ok(NdArray::new(arr.shape, data))
}

/// CF-decoded values for display (3-D views): compact half floats from
/// sources that offer them (remote data), else exact as
/// [`read_decoded_f32`]. Half floats keep each value within 1/2048 of the
/// range of the values read, the precision the GPU keeps anyway.
pub fn read_display_f32(
    src: &dyn DataSource,
    var: &Variable,
    slab: &Hyperslab,
    cancel: &CancelToken,
) -> Result<NdArray<f32>> {
    match src.read_display(&var.path, slab, cancel) {
        Some(r) => r,
        None => read_decoded_f32(src, var, slab, cancel),
    }
}

pub fn read_decoded_f64(
    src: &dyn DataSource,
    var: &Variable,
    slab: &Hyperslab,
    cancel: &CancelToken,
) -> Result<NdArray<f64>> {
    let arr = src.read_f64(&var.path, slab, cancel)?;
    let decoder = crate::cf::Decoder::for_variable(var);
    // Coordinates rarely have fill values but are often packed in GRIB-
    // converted files; NaN-masking is still correct.
    if decoder.is_identity() {
        return Ok(arr);
    }
    let mut data = arr.data.to_vec();
    decoder.apply_f64(&mut data);
    Ok(NdArray::new(arr.shape, data))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cf::AxisKind;

    fn coord(values: Vec<f64>) -> Coord {
        Coord {
            dim: DimCoord {
                dim: "x".into(),
                len: values.len(),
                var: None,
                kind: AxisKind::Other,
                units: Some("degrees_north".into()),
                long_name: None,
                time: None,
                bounds: None,
            },
            values: Some(values.into()),
            labels: None,
        }
    }

    #[test]
    fn index_of_roundtrip() {
        let c = coord(vec![0.0, 1.0, 2.0, 4.0]);
        assert_eq!(c.index_of(3.0), Some(2.5));
        assert_eq!(c.value_at(2.5), 3.0);
        let d = coord(vec![90.0, 45.0, 0.0, -45.0]);
        assert_eq!(d.index_of(22.5), Some(1.5));
        assert!(!d.ascending());
        assert_eq!(d.index_of(100.0), Some(-10.0 / 45.0));
    }

    #[test]
    fn formatting() {
        assert_eq!(format_number(12.3456, 0.5), "12.3456");
        assert_eq!(format_number(12.30000001, 0.5), "12.3");
        assert_eq!(format_number(-89.5, 1.0), "-89.5");
        assert_eq!(format_number(100.0, 10.0), "100");
        assert_eq!(format_number(-0.0, 1.0), "0");
        assert_eq!(format_data_value(273.1534), "273.2");
        assert_eq!(format_data_value(0.012345), "0.01235");
        assert_eq!(format_data_value(f64::NAN), "missing");
        assert_eq!(format_data_value(1.5e-7), "1.5000e-7");
        let c = coord(vec![-10.0, 0.0, 10.0]);
        assert_eq!(c.format_index(0, true), "10 °S");
        assert_eq!(c.format_index(2, true), "10 °N");
        assert_eq!(c.format_index(0, false), "-10");
    }
}
