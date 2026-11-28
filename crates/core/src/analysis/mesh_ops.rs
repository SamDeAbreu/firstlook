//! Horizontal derivatives on curvilinear and unstructured grids.
//!
//! Each cell's gradient is a weighted least-squares fit over the cells
//! sharing a corner with it, in the cell's local tangent plane (east, north,
//! in metres). With enough neighbours the fit is quadratic, so the gradient
//! stays second-order accurate on irregular stencils; otherwise it is
//! linear. The fit's weights are computed once per grid.
//!
//! Vector operators treat (u, v) as eastward/northward components, turn them
//! into 3-D vectors, differentiate those, and project back onto the cell's
//! tangent plane. This is the covariant derivative on the sphere: it equals
//! the familiar metric terms (div = ∂u/∂x + ∂v/∂y − v tanφ/a,
//! ζ = ∂v/∂x − ∂u/∂y + u tanφ/a) but stays valid at the poles.

use crate::mesh::{MeshGeometry, to_xyz};

/// Least-squares stencils of one grid.
pub(crate) struct MeshOps {
    /// Sizes of the mesh dimensions (in variable order).
    pub shape: Vec<usize>,
    xyz: Vec<[f64; 3]>,
    nbr_offsets: Vec<u32>,
    neighbors: Vec<u32>,
    /// Per neighbour entry: the gradient weights for f(neighbour) − f(cell)
    /// (NaN where the cell has no usable stencil).
    wx: Vec<f32>,
    wy: Vec<f32>,
    radius: f64,
}

/// Run `f` over `0..n` split into contiguous ranges on all cores, and
/// concatenate the results.
pub(crate) fn par_ranges<T: Send>(
    n: usize,
    f: impl Fn(std::ops::Range<usize>) -> Vec<T> + Sync,
) -> Vec<T> {
    #[cfg(target_arch = "wasm32")]
    let threads = 1;
    #[cfg(not(target_arch = "wasm32"))]
    let threads = if n < 20_000 {
        1
    } else {
        std::thread::available_parallelism()
            .map(|t| t.get())
            .unwrap_or(1)
            .min(32)
    };
    if threads <= 1 {
        return f(0..n);
    }
    let step = n.div_ceil(threads);
    let parts: Vec<Vec<T>> = std::thread::scope(|s| {
        let f = &f;
        let handles: Vec<_> = (0..threads)
            .map(|t| s.spawn(move || f((t * step).min(n)..((t + 1) * step).min(n))))
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("mesh worker panicked"))
            .collect()
    });
    parts.into_iter().flatten().collect()
}

/// East and north unit vectors at a unit position.
fn frame(p: [f64; 3]) -> ([f64; 3], [f64; 3]) {
    let h = (p[0] * p[0] + p[1] * p[1]).sqrt();
    if h < 1e-12 {
        // At a pole: any frame; use the λ = 0 one.
        let s = p[2].signum();
        return ([0.0, 1.0, 0.0], [-s, 0.0, 0.0]);
    }
    let (cl, sl) = (p[0] / h, p[1] / h);
    ([-sl, cl, 0.0], [-p[2] * cl, -p[2] * sl, h])
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// Solve the normal equations of a weighted fit with `m` unknowns; returns
/// the first two rows of (AᵀWA)⁻¹AᵀW, or `None` when ill-conditioned.
fn fit(rows: &[[f64; 5]], w: &[f64], m: usize) -> Option<(Vec<f64>, Vec<f64>)> {
    let n = rows.len();
    if n < m {
        return None;
    }
    // Scale columns for conditioning: offsets are ~1e5 m, squares ~1e10.
    let mut scale = [0.0f64; 5];
    for r in rows {
        for c in 0..m {
            scale[c] = scale[c].max(r[c].abs());
        }
    }
    if scale[..m].iter().any(|&s| s <= 0.0) {
        return None;
    }
    // Normal matrix augmented with the identity to get the inverse.
    let mut a = vec![[0.0f64; 10]; m];
    for (r, &wk) in rows.iter().zip(w) {
        for i in 0..m {
            for j in 0..m {
                a[i][j] += wk * r[i] / scale[i] * r[j] / scale[j];
            }
        }
    }
    let norm = (0..m).map(|i| a[i][i].abs()).fold(0.0, f64::max);
    for (i, row) in a.iter_mut().enumerate() {
        row[m + i] = 1.0;
    }
    for col in 0..m {
        let p = (col..m).max_by(|&x, &y| a[x][col].abs().total_cmp(&a[y][col].abs()))?;
        if a[p][col].abs() < 1e-10 * norm {
            return None;
        }
        a.swap(col, p);
        let d = a[col][col];
        for v in a[col].iter_mut() {
            *v /= d;
        }
        for r in 0..m {
            if r != col {
                let f = a[r][col];
                if f != 0.0 {
                    let src = a[col];
                    for (v, s) in a[r].iter_mut().zip(src) {
                        *v -= f * s;
                    }
                }
            }
        }
    }
    // Rows 0 and 1 of inv(N) · Aᵀ W, undoing the column scaling.
    let mut gx = vec![0.0; n];
    let mut gy = vec![0.0; n];
    for (k, (r, &wk)) in rows.iter().zip(w).enumerate() {
        let (mut sx, mut sy) = (0.0, 0.0);
        for j in 0..m {
            let rj = r[j] / scale[j];
            sx += a[0][m + j] * rj;
            sy += a[1][m + j] * rj;
        }
        gx[k] = wk * sx / scale[0];
        gy[k] = wk * sy / scale[1];
    }
    Some((gx, gy))
}

/// Smallest ratio of the neighbours' spread across and along their main
/// direction (1 for a symmetric stencil).
const MIN_SPREAD: f64 = 0.05;

/// Position of cell `n` in the tangent plane at cell `c` (metres east,
/// north), by gnomonic projection.
fn offset(xyz: &[[f64; 3]], c: usize, n: usize, radius: f64) -> [f64; 2] {
    let (p, q) = (xyz[c], xyz[n]);
    let (e, nn) = frame(p);
    let s = dot(q, p).max(1e-6);
    let t = [q[0] / s - p[0], q[1] / s - p[1], q[2] / s - p[2]];
    [radius * dot(t, e), radius * dot(t, nn)]
}

/// Gradient weights for offsets `d` (metres): quadratic when there are
/// enough neighbours, linear otherwise.
fn weights(d: &[[f64; 2]]) -> Option<(Vec<f64>, Vec<f64>)> {
    let w: Vec<f64> = d
        .iter()
        .map(|p| 1.0 / (p[0] * p[0] + p[1] * p[1]).max(1e-6))
        .collect();
    // The neighbours must spread in both directions: along a one-cell
    // channel (all neighbours in a line) the gradient across it is unknown.
    let (mut sxx, mut sxy, mut syy) = (0.0, 0.0, 0.0);
    for (p, wk) in d.iter().zip(&w) {
        sxx += wk * p[0] * p[0];
        sxy += wk * p[0] * p[1];
        syy += wk * p[1] * p[1];
    }
    let (tr, det) = (sxx + syy, sxx * syy - sxy * sxy);
    let disc = (tr * tr / 4.0 - det).max(0.0).sqrt();
    let (lmax, lmin) = (tr / 2.0 + disc, tr / 2.0 - disc);
    if lmax.is_nan() || lmax <= 0.0 || lmin < MIN_SPREAD * lmax {
        return None;
    }
    let rows: Vec<[f64; 5]> = d
        .iter()
        .map(|p| [p[0], p[1], p[0] * p[0], p[0] * p[1], p[1] * p[1]])
        .collect();
    if d.len() >= 6
        && let Some(r) = fit(&rows, &w, 5)
    {
        return Some(r);
    }
    fit(&rows, &w, 2)
}

impl MeshOps {
    pub fn new(g: &MeshGeometry, radius: f64) -> MeshOps {
        let xyz: Vec<[f64; 3]> = g.centers.iter().map(|c| to_xyz(c[0], c[1])).collect();
        let w: Vec<(f32, f32)> = par_ranges(g.ncells, |cells| {
            let mut out = Vec::new();
            for c in cells {
                let nb = &g.neighbors[g.nbr_offsets[c] as usize..g.nbr_offsets[c + 1] as usize];
                let offs: Vec<[f64; 2]> = nb
                    .iter()
                    .map(|&n| offset(&xyz, c, n as usize, radius))
                    .collect();
                match weights(&offs) {
                    Some((x, y)) => {
                        out.extend(x.iter().zip(&y).map(|(a, b)| (*a as f32, *b as f32)))
                    }
                    None => out.extend(std::iter::repeat_n((f32::NAN, f32::NAN), nb.len())),
                }
            }
            out
        });
        let (wx, wy) = w.into_iter().unzip();
        MeshOps {
            shape: g.shape.clone(),
            xyz,
            nbr_offsets: g.nbr_offsets.clone(),
            neighbors: g.neighbors.clone(),
            wx,
            wy,
            radius,
        }
    }

    pub fn cell_of(&self, idx: &[usize]) -> usize {
        idx.iter()
            .zip(&self.shape)
            .fold(0, |acc, (&i, &n)| acc * n + i)
    }

    pub fn dims_of(&self, mut c: usize) -> Vec<usize> {
        let mut out = vec![0; self.shape.len()];
        for k in (0..self.shape.len()).rev() {
            out[k] = c % self.shape[k];
            c /= self.shape[k];
        }
        out
    }

    pub fn neighbors(&self, c: usize) -> &[u32] {
        &self.neighbors[self.nbr_offsets[c] as usize..self.nbr_offsets[c + 1] as usize]
    }

    /// Indices along each mesh dimension needed to differentiate at the
    /// cells `req` (outer product of per-dimension indices).
    pub fn needed(&self, req: &[Vec<usize>]) -> Vec<Vec<usize>> {
        let mut keep: Vec<Vec<bool>> = self.shape.iter().map(|&n| vec![false; n]).collect();
        let total: usize = req.iter().map(Vec::len).product();
        let mut idx = vec![0usize; req.len()];
        for flat in 0..total {
            let mut r = flat;
            for k in (0..req.len()).rev() {
                idx[k] = req[k][r % req[k].len()];
                r /= req[k].len();
            }
            let c = self.cell_of(&idx);
            for (k, &i) in idx.iter().enumerate() {
                keep[k][i] = true;
            }
            for &n in self.neighbors(c) {
                for (k, i) in self.dims_of(n as usize).into_iter().enumerate() {
                    keep[k][i] = true;
                }
            }
        }
        keep.iter()
            .map(|k| {
                k.iter()
                    .enumerate()
                    .filter(|(_, b)| **b)
                    .map(|(i, _)| i)
                    .collect()
            })
            .collect()
    }

    /// ∂/∂x and ∂/∂y (per metre, east and north) of `N` fields at cell `c`;
    /// `get` returns the fields at a cell, `None` where missing. Missing
    /// neighbours are left out of a fresh linear fit.
    pub fn grad<const N: usize>(
        &self,
        c: usize,
        get: &dyn Fn(usize) -> Option<[f64; N]>,
    ) -> Option<[[f64; N]; 2]> {
        let fc = get(c)?;
        let (a, b) = (
            self.nbr_offsets[c] as usize,
            self.nbr_offsets[c + 1] as usize,
        );
        if a == b {
            return None;
        }
        let vals: Vec<Option<[f64; N]>> = (a..b).map(|k| get(self.neighbors[k] as usize)).collect();
        let mut out = [[0.0; N]; 2];
        if vals.iter().all(Option::is_some) && self.wx[a].is_finite() {
            for (k, v) in (a..b).zip(&vals) {
                let v = v.unwrap();
                for i in 0..N {
                    let d = v[i] - fc[i];
                    out[0][i] += self.wx[k] as f64 * d;
                    out[1][i] += self.wy[k] as f64 * d;
                }
            }
            return Some(out);
        }
        // Refit over the neighbours that have values.
        let (mut offs, mut diffs) = (Vec::new(), Vec::new());
        for (k, v) in (a..b).zip(&vals) {
            if let Some(v) = v {
                offs.push(offset(
                    &self.xyz,
                    c,
                    self.neighbors[k] as usize,
                    self.radius,
                ));
                diffs.push(std::array::from_fn::<f64, N, _>(|i| v[i] - fc[i]));
            }
        }
        let (wx, wy) = weights(&offs)?;
        for (k, d) in diffs.iter().enumerate() {
            for i in 0..N {
                out[0][i] += wx[k] * d[i];
                out[1][i] += wy[k] * d[i];
            }
        }
        Some(out)
    }

    /// The 3-D vector of eastward/northward components at cell `c`.
    pub fn to_vector(&self, c: usize, u: f64, v: f64) -> [f64; 3] {
        let (e, n) = frame(self.xyz[c]);
        [0, 1, 2].map(|i| u * e[i] + v * n[i])
    }

    /// Divergence (`vort` false) or vertical vorticity at `c` from the
    /// gradients of the 3-D vector field.
    pub fn div_or_vort(&self, c: usize, g: [[f64; 3]; 2], vort: bool) -> f64 {
        let (e, n) = frame(self.xyz[c]);
        if vort {
            dot(n, g[0]) - dot(e, g[1])
        } else {
            dot(e, g[0]) + dot(n, g[1])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_for_quadratics_on_irregular_stencils() {
        // f = 3x − 2y + 0.5x² + xy on 7 scattered points: the quadratic fit
        // recovers the gradient at the origin exactly.
        let d = [
            [1.0, 0.1],
            [-0.8, 0.3],
            [0.2, 1.1],
            [0.1, -0.9],
            [0.9, 0.8],
            [-0.7, -0.6],
            [0.5, -0.4],
        ];
        let f = |p: [f64; 2]| 3.0 * p[0] - 2.0 * p[1] + 0.5 * p[0] * p[0] + p[0] * p[1];
        let (wx, wy) = weights(&d).unwrap();
        let gx: f64 = d.iter().zip(&wx).map(|(p, w)| w * f(*p)).sum();
        let gy: f64 = d.iter().zip(&wy).map(|(p, w)| w * f(*p)).sum();
        assert!(
            (gx - 3.0).abs() < 1e-9 && (gy + 2.0).abs() < 1e-9,
            "{gx} {gy}"
        );
        // Three points: linear fit, exact for linear functions.
        let d3 = [[1.0, 0.0], [0.0, 1.0], [-1.0, -1.0]];
        let (wx, wy) = weights(&d3).unwrap();
        let lin = |p: [f64; 2]| 3.0 * p[0] - 2.0 * p[1];
        let gx: f64 = d3.iter().zip(&wx).map(|(p, w)| w * lin(*p)).sum();
        let gy: f64 = d3.iter().zip(&wy).map(|(p, w)| w * lin(*p)).sum();
        assert!((gx - 3.0).abs() < 1e-9 && (gy + 2.0).abs() < 1e-9);
        // Collinear points cannot give a gradient, nor can nearly collinear
        // ones (a one-cell channel on a curved grid).
        assert!(weights(&[[1.0, 0.0], [2.0, 0.0], [-1.0, 0.0]]).is_none());
        assert!(weights(&[[1.0, 0.02], [-1.0, 0.01], [0.0, 0.0001]]).is_none());
    }

    #[test]
    fn frames_are_orthonormal() {
        for (lon, lat) in [(0.0, 0.0), (120.0, 45.0), (-75.0, -89.9), (10.0, 90.0)] {
            let p = to_xyz(lon, lat);
            let (e, n) = frame(p);
            assert!(dot(e, n).abs() < 1e-12 && dot(e, p).abs() < 1e-12 && dot(n, p).abs() < 1e-12);
            assert!((dot(e, e) - 1.0).abs() < 1e-12 && (dot(n, n) - 1.0).abs() < 1e-12);
        }
    }
}
