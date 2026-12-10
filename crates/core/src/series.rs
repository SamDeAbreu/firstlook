//! 1-D series: values along one dimension at a point, or averaged over a
//! box in two other dimensions. Reads are split so progress is reported and
//! cancellation is honoured between pieces, and memory stays bounded.

use crate::cf::Decoder;
use crate::error::{Error, Result};
use crate::model::Variable;
use crate::selection::{DimSlice, Hyperslab};
use crate::source::{CancelToken, DataSource};

/// Largest number of values read per piece.
const PIECE_ELEMS: usize = 1 << 22;

fn checked(var: &Variable, along: usize, fixed: &[usize]) -> Result<Vec<usize>> {
    let shape = var.shape();
    if along >= shape.len() || fixed.len() != shape.len() {
        return Err(Error::InvalidSelection(format!(
            "bad series request for {}",
            var.path
        )));
    }
    if !var.dtype.is_numeric() {
        return Err(Error::NotNumeric(var.path.clone()));
    }
    Ok(shape)
}

/// Values along `along` with every other dimension at `fixed[d]`.
/// `progress` receives the fraction done (0..1).
pub fn point_series(
    src: &dyn DataSource,
    var: &Variable,
    along: usize,
    fixed: &[usize],
    cancel: &CancelToken,
    progress: &dyn Fn(f32),
) -> Result<Vec<f32>> {
    let shape = checked(var, along, fixed)?;
    let n = shape[along];
    // Split into ~50 pieces for progress, but give each read several chunks
    // along `along` so that chunked files decode them in parallel.
    let chunk_along = var
        .storage
        .chunks
        .as_ref()
        .and_then(|c| c.get(along).copied())
        .unwrap_or(1);
    let piece = n.div_ceil(50).max(chunk_along * 8).max(1);
    let decoder = Decoder::for_variable(var);
    let mut out = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        cancel.check()?;
        let c = piece.min(n - i);
        let slab = Hyperslab(
            (0..shape.len())
                .map(|d| {
                    if d == along {
                        DimSlice {
                            start: i,
                            count: c,
                            stride: 1,
                        }
                    } else {
                        DimSlice::index(fixed[d].min(shape[d] - 1))
                    }
                })
                .collect(),
        );
        let arr = src.read_f32(&var.path, &slab, cancel)?;
        let mut v = arr.data.to_vec();
        decoder.apply_f32(&mut v);
        out.extend_from_slice(&v);
        i += c;
        progress(i as f32 / n as f32);
    }
    Ok(out)
}

/// Area mean along `along` over `[x0, x1) × [y0, y1)` in dims `x_dim`, `y_dim`
/// (other dims at `fixed`). Weights are either one per row (`y_weights[j]`
/// weights row `y0 + j`, e.g. cos(latitude)) or one per cell
/// (`y_weights[j * (x1 - x0) + i]`, e.g. zero outside a polygon); missing
/// cells are skipped. NaN where a step has no data.
#[allow(clippy::too_many_arguments)]
pub fn area_mean_series(
    src: &dyn DataSource,
    var: &Variable,
    along: usize,
    (x_dim, x0, x1): (usize, usize, usize),
    (y_dim, y0, y1): (usize, usize, usize),
    fixed: &[usize],
    y_weights: Option<&[f64]>,
    cancel: &CancelToken,
    progress: &dyn Fn(f32),
) -> Result<Vec<f32>> {
    let shape = checked(var, along, fixed)?;
    if along == x_dim
        || along == y_dim
        || x_dim == y_dim
        || x1 > shape[x_dim]
        || y1 > shape[y_dim]
        || x0 >= x1
        || y0 >= y1
    {
        return Err(Error::InvalidSelection("bad area for the mean".into()));
    }
    let n = shape[along];
    let (w, h) = (x1 - x0, y1 - y0);
    let per_step = w * h;
    let piece = (PIECE_ELEMS / per_step.max(1)).clamp(1, n);
    let decoder = Decoder::for_variable(var);
    let mut out = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        cancel.check()?;
        let c = piece.min(n - i);
        let slab: Vec<DimSlice> = (0..shape.len())
            .map(|d| {
                if d == along {
                    DimSlice {
                        start: i,
                        count: c,
                        stride: 1,
                    }
                } else if d == x_dim {
                    DimSlice::range(x0, x1)
                } else if d == y_dim {
                    DimSlice::range(y0, y1)
                } else {
                    DimSlice::index(fixed[d].min(shape[d] - 1))
                }
            })
            .collect();
        let arr = src.read_f32(&var.path, &Hyperslab(slab.clone()), cancel)?;
        let mut v = arr.data.to_vec();
        decoder.apply_f32(&mut v);
        // Strides of the result (row-major over the selected counts).
        let counts: Vec<usize> = slab.iter().map(|s| s.count).collect();
        let mut strides = vec![1usize; counts.len()];
        for d in (0..counts.len().saturating_sub(1)).rev() {
            strides[d] = strides[d + 1] * counts[d + 1];
        }
        for k in 0..c {
            let (mut s, mut ws) = (0f64, 0f64);
            let per_cell = y_weights.is_some_and(|ww| ww.len() == w * h);
            for j in 0..h {
                let wy = y_weights.and_then(|ww| ww.get(j).copied()).unwrap_or(1.0);
                for x in 0..w {
                    let wy = if per_cell {
                        y_weights.map(|ww| ww[j * w + x]).unwrap_or(1.0)
                    } else {
                        wy
                    };
                    if wy == 0.0 {
                        continue;
                    }
                    let val = v[k * strides[along] + j * strides[y_dim] + x * strides[x_dim]];
                    if val.is_finite() {
                        s += val as f64 * wy;
                        ws += wy;
                    }
                }
            }
            out.push(if ws > 0.0 { (s / ws) as f32 } else { f32::NAN });
        }
        i += c;
        progress(i as f32 / n as f32);
    }
    Ok(out)
}

/// Weighted mean over listed cells along `along`: `cells` holds each cell's
/// indices along the horizontal dimensions `dims` and its weight (an area).
/// Reads the box around the cells a few steps at a time. Missing values are
/// left out of the mean.
#[allow(clippy::too_many_arguments)]
pub fn cells_mean_series(
    src: &dyn DataSource,
    var: &Variable,
    along: usize,
    dims: &[usize],
    cells: &[(Vec<usize>, f64)],
    fixed: &[usize],
    cancel: &CancelToken,
    progress: &dyn Fn(f32),
) -> Result<Vec<f32>> {
    let shape = checked(var, along, fixed)?;
    if dims.is_empty()
        || dims.contains(&along)
        || dims.iter().any(|&d| d >= shape.len())
        || cells.is_empty()
        || cells
            .iter()
            .any(|(c, _)| c.len() != dims.len() || c.iter().zip(dims).any(|(&i, &d)| i >= shape[d]))
    {
        return Err(Error::InvalidSelection("bad cells for the mean".into()));
    }
    // The box around the cells.
    let lo: Vec<usize> = (0..dims.len())
        .map(|j| cells.iter().map(|(c, _)| c[j]).min().unwrap_or(0))
        .collect();
    let hi: Vec<usize> = (0..dims.len())
        .map(|j| cells.iter().map(|(c, _)| c[j]).max().unwrap_or(0) + 1)
        .collect();
    let n = shape[along];
    let per_step: usize = lo.iter().zip(&hi).map(|(a, b)| b - a).product();
    let piece = (PIECE_ELEMS / per_step.max(1)).clamp(1, n);
    let decoder = Decoder::for_variable(var);
    let mut out = Vec::with_capacity(n);
    let mut i = 0;
    while i < n {
        cancel.check()?;
        let c = piece.min(n - i);
        let slab: Vec<DimSlice> = (0..shape.len())
            .map(|d| {
                if d == along {
                    DimSlice {
                        start: i,
                        count: c,
                        stride: 1,
                    }
                } else if let Some(j) = dims.iter().position(|&h| h == d) {
                    DimSlice::range(lo[j], hi[j])
                } else {
                    DimSlice::index(fixed[d].min(shape[d] - 1))
                }
            })
            .collect();
        let arr = src.read_f32(&var.path, &Hyperslab(slab.clone()), cancel)?;
        let mut v = arr.data.to_vec();
        decoder.apply_f32(&mut v);
        let counts: Vec<usize> = slab.iter().map(|s| s.count).collect();
        let mut strides = vec![1usize; counts.len()];
        for d in (0..counts.len().saturating_sub(1)).rev() {
            strides[d] = strides[d + 1] * counts[d + 1];
        }
        let offs: Vec<usize> = cells
            .iter()
            .map(|(cell, _)| {
                cell.iter()
                    .zip(dims)
                    .enumerate()
                    .map(|(j, (&i, &d))| (i - lo[j]) * strides[d])
                    .sum()
            })
            .collect();
        for k in 0..c {
            let (mut s, mut ws) = (0f64, 0f64);
            for ((_, w), off) in cells.iter().zip(&offs) {
                let val = v[k * strides[along] + off];
                if *w > 0.0 && val.is_finite() {
                    s += val as f64 * w;
                    ws += w;
                }
            }
            out.push(if ws > 0.0 { (s / ws) as f32 } else { f32::NAN });
        }
        i += c;
        progress(i as f32 / n as f32);
    }
    Ok(out)
}
