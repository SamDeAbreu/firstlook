//! Finite differences on arbitrary (non-uniform) grids.
//!
//! Weights come from Fornberg's algorithm (B. Fornberg, "Generation of
//! finite difference formulas on arbitrarily spaced grids", Math. Comp. 51,
//! 1988), so every stencil uses the true coordinate spacing. A derivative of
//! order `n` with accuracy `p` uses the centred stencil of
//! `2⌊(n+1)/2⌋ − 1 + p` points. Near the edge of the data, or next to missing
//! values, the stencil slides to one side (keeping its size); if no window of
//! that size fits, a minimal `n + 1`-point stencil is tried; otherwise the
//! result is missing (NaN).
//!
//! The choice of stencil for a point depends only on the data within
//! `halo(n, p)` cells of it, so evaluating a field block by block gives the
//! same values as evaluating it whole.

/// Weights `c[k][j]` for the k-th derivative (k ≤ `m`) at `x0` from values at
/// nodes `x[j]`.
pub fn fornberg(x0: f64, x: &[f64], m: usize) -> Vec<Vec<f64>> {
    let n = x.len();
    let mut c = vec![vec![0.0; n]; m + 1];
    if n == 0 {
        return c;
    }
    c[0][0] = 1.0;
    let mut c1 = 1.0;
    let mut c4 = x[0] - x0;
    for i in 1..n {
        let mn = i.min(m);
        let mut c2 = 1.0;
        let c5 = c4;
        c4 = x[i] - x0;
        for j in 0..i {
            let c3 = x[i] - x[j];
            c2 *= c3;
            if j == i - 1 {
                for k in (1..=mn).rev() {
                    c[k][i] = c1 * (k as f64 * c[k - 1][i - 1] - c5 * c[k][i - 1]) / c2;
                }
                c[0][i] = -c1 * c5 * c[0][i - 1] / c2;
            }
            for k in (1..=mn).rev() {
                c[k][j] = (c4 * c[k][j] - k as f64 * c[k - 1][j]) / c3;
            }
            c[0][j] = c4 * c[0][j] / c3;
        }
        c1 = c2;
    }
    c
}

/// Points in the centred stencil for derivative `order` at `accuracy`.
pub fn stencil_size(order: usize, accuracy: usize) -> usize {
    2 * order.div_ceil(2) - 1 + accuracy
}

/// Cells needed on each side of a point so its stencil choice (including
/// sliding away from gaps) is fully determined.
pub fn halo(order: usize, accuracy: usize) -> usize {
    stencil_size(order, accuracy) - 1
}

/// Derivative of `order` along `axis` of the row-major array `data` with
/// shape `shape`, at positions `pos` (one per index along `axis`). NaN marks
/// missing values in and out.
pub fn derivative(
    data: &[f64],
    shape: &[usize],
    axis: usize,
    pos: &[f64],
    order: usize,
    accuracy: usize,
) -> Vec<f64> {
    let len = shape[axis];
    debug_assert_eq!(pos.len(), len);
    let inner: usize = shape[axis + 1..].iter().product();
    let outer: usize = shape[..axis].iter().product();
    let mut out = vec![f64::NAN; data.len()];
    if len == 0 || order == 0 {
        out.copy_from_slice(data);
        return out;
    }
    let m = stencil_size(order, accuracy).min(len);
    if m < order + 1 {
        return out; // too few points for this derivative
    }
    let r = (m - 1) / 2;
    // Centred weights per position (shared by every line). With uniform
    // spacing they are all the same.
    let uniform = is_uniform(pos);
    let centred: Vec<Option<(usize, Vec<f64>)>> = (0..len)
        .map(|i| {
            if i < r || i + m - r > len {
                return None;
            }
            let s = i - r;
            if uniform && i > r {
                return None; // filled below from the first one
            }
            Some((s, fornberg(pos[i], &pos[s..s + m], order)[order].clone()))
        })
        .collect();
    let first_centred = centred.iter().flatten().next().map(|(_, w)| w.clone());
    let weights_at = |i: usize| -> Option<(usize, std::borrow::Cow<'_, [f64]>)> {
        if i < r || i + m - r > len {
            return None;
        }
        if uniform {
            first_centred
                .as_ref()
                .map(|w| (i - r, std::borrow::Cow::Borrowed(w.as_slice())))
        } else {
            centred[i]
                .as_ref()
                .map(|(s, w)| (*s, std::borrow::Cow::Borrowed(w.as_slice())))
        }
    };

    // Centred stencils wherever they fit (a loop the compiler vectorizes).
    // A missing input makes the sum NaN, so only non-finite results and the
    // edges need the careful pass below.
    let (lo_i, hi_i) = (r, len + r + 1 - m);
    let wts: Vec<Option<(usize, &[f64])>> = (0..len)
        .map(|i| {
            weights_at(i).map(|(s, w)| match w {
                std::borrow::Cow::Borrowed(w) => (s, w),
                std::borrow::Cow::Owned(_) => unreachable!("weights are borrowed"),
            })
        })
        .collect();
    for o in 0..outer {
        let base = o * len * inner;
        let src = &data[base..base + len * inner];
        let dst = &mut out[base..base + len * inner];
        if inner == 1 && uniform && hi_i > lo_i {
            // Along the contiguous axis: one pass per weight over the row.
            let w = wts[lo_i].expect("centred weights").1;
            let n = hi_i - lo_i;
            let d = &mut dst[lo_i..hi_i];
            d.iter_mut().zip(&src[..n]).for_each(|(a, b)| *a = w[0] * b);
            for (k, wk) in w.iter().enumerate().skip(1) {
                d.iter_mut()
                    .zip(&src[k..k + n])
                    .for_each(|(a, b)| *a += wk * b);
            }
        } else {
            for (i, wi) in wts.iter().enumerate().take(hi_i).skip(lo_i) {
                let Some((s, w)) = wi else {
                    continue;
                };
                let d = &mut dst[i * inner..(i + 1) * inner];
                let x0 = &src[s * inner..(s + 1) * inner];
                d.iter_mut().zip(x0).for_each(|(a, b)| *a = w[0] * b);
                for (k, wk) in w.iter().enumerate().skip(1) {
                    let xk = &src[(s + k) * inner..(s + k + 1) * inner];
                    d.iter_mut().zip(xk).for_each(|(a, b)| *a += wk * b);
                }
            }
        }
        for (i, wi) in wts.iter().enumerate() {
            for j in 0..inner {
                let dst_i = i * inner + j;
                let at = |k: usize| src[k * inner + j];
                if let Some((s, _)) = wi
                    && (dst[dst_i].is_finite() || (0..m).all(|k| !at(s + k).is_nan()))
                {
                    continue;
                }
                dst[dst_i] = slid(&at, pos, i, len, m, order)
                    .or_else(|| slid(&at, pos, i, len, order + 1, order))
                    .unwrap_or(f64::NAN);
            }
        }
    }
    out
}

/// Derivative at `i` from the window of `m` valid points containing `i`
/// that is closest to centred, if any.
fn slid(
    at: &dyn Fn(usize) -> f64,
    pos: &[f64],
    i: usize,
    len: usize,
    m: usize,
    order: usize,
) -> Option<f64> {
    if m > len {
        return None;
    }
    let r = (m - 1) / 2;
    let centre = i as isize - r as isize;
    // Offsets 0, -1, +1, -2, +2, … keep i inside the window.
    for d in 0..m as isize {
        for s in [centre - d, centre + d] {
            if d == 0 && s != centre {
                continue;
            }
            if s < 0 || s as usize + m > len || (s as usize) > i || s as usize + m <= i {
                continue;
            }
            let s = s as usize;
            if (s..s + m).all(|k| !at(k).is_nan()) {
                let w = &fornberg(pos[i], &pos[s..s + m], order)[order];
                return Some((0..m).map(|k| w[k] * at(s + k)).sum());
            }
            if d == 0 {
                break;
            }
        }
    }
    None
}

fn is_uniform(pos: &[f64]) -> bool {
    if pos.len() < 3 {
        return true;
    }
    let h = pos[1] - pos[0];
    let tol = h.abs() * 1e-9;
    pos.windows(2).all(|w| ((w[1] - w[0]) - h).abs() <= tol)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol * (1.0 + b.abs())
    }

    /// The straightforward per-element form of [`derivative`].
    fn reference(
        data: &[f64],
        shape: &[usize],
        axis: usize,
        pos: &[f64],
        order: usize,
        acc: usize,
    ) -> Vec<f64> {
        let len = shape[axis];
        let inner: usize = shape[axis + 1..].iter().product();
        let outer: usize = shape[..axis].iter().product();
        let m = stencil_size(order, acc).min(len);
        let r = (m - 1) / 2;
        let mut out = vec![f64::NAN; data.len()];
        if m < order + 1 {
            return out;
        }
        for o in 0..outer {
            let base = o * len * inner;
            for i in 0..len {
                for j in 0..inner {
                    let at = |k: usize| data[base + k * inner + j];
                    let dst = base + i * inner + j;
                    if i >= r && i + m - r <= len {
                        let s = i - r;
                        let w = &fornberg(pos[i], &pos[s..s + m], order)[order];
                        if (0..m).all(|k| !at(s + k).is_nan()) {
                            out[dst] = (0..m).map(|k| w[k] * at(s + k)).sum();
                            continue;
                        }
                    }
                    out[dst] = slid(&at, pos, i, len, m, order)
                        .or_else(|| slid(&at, pos, i, len, order + 1, order))
                        .unwrap_or(f64::NAN);
                }
            }
        }
        out
    }

    #[test]
    fn fast_paths_match_the_per_element_form() {
        let shape = [3usize, 17, 23];
        let n: usize = shape.iter().product();
        // Smooth values with gaps (single cells and a run).
        let mut data: Vec<f64> = (0..n).map(|k| ((k as f64) * 0.37).sin() * 5.0).collect();
        for k in [5, 40, 41, 42, 43, 300, 301, 700, 1000, n - 1] {
            data[k] = f64::NAN;
        }
        for axis in 0..3 {
            let len = shape[axis];
            let uniform: Vec<f64> = (0..len).map(|i| 0.5 * i as f64).collect();
            let stretched: Vec<f64> = (0..len).map(|i| (i as f64).powf(1.3)).collect();
            for pos in [&uniform, &stretched] {
                for (order, acc) in [(1, 2), (1, 4), (2, 2), (3, 2)] {
                    let a = derivative(&data, &shape, axis, pos, order, acc);
                    let b = reference(&data, &shape, axis, pos, order, acc);
                    for (k, (x, y)) in a.iter().zip(&b).enumerate() {
                        assert!(
                            (x.is_nan() && y.is_nan()) || close(*x, *y, 1e-12),
                            "axis {axis} order {order} acc {acc} at {k}: {x} vs {y}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn classic_weights() {
        let w = fornberg(0.0, &[-1.0, 0.0, 1.0], 2);
        assert_eq!(w[1], vec![-0.5, 0.0, 0.5]);
        assert_eq!(w[2], vec![1.0, -2.0, 1.0]);
        let w = fornberg(0.0, &[-2.0, -1.0, 0.0, 1.0, 2.0], 1);
        let want = [1.0 / 12.0, -2.0 / 3.0, 0.0, 2.0 / 3.0, -1.0 / 12.0];
        for (a, b) in w[1].iter().zip(want) {
            assert!(close(*a, b, 1e-12), "{:?}", w[1]);
        }
    }

    #[test]
    fn exact_on_polynomials_with_uneven_spacing() {
        // A p-accurate stencil is exact on polynomials of degree < order + p.
        let pos: Vec<f64> = (0..20).map(|i| (i as f64).powf(1.3) * 0.1).collect();
        let q: Vec<f64> = pos.iter().map(|&x| 1.0 + 2.0 * x - 4.0 * x * x).collect();
        let d1 = derivative(&q, &[20], 0, &pos, 1, 2);
        let d2 = derivative(&q, &[20], 0, &pos, 2, 2);
        for (i, &x) in pos.iter().enumerate() {
            assert!(
                close(d1[i], 2.0 - 8.0 * x, 1e-8),
                "i={i} {} vs {}",
                d1[i],
                2.0 - 8.0 * x
            );
            assert!(close(d2[i], -8.0, 1e-6), "i={i} {}", d2[i]);
        }
    }

    /// Observed order of accuracy from errors at two resolutions.
    fn observed_order(order: usize, accuracy: usize) -> f64 {
        let err = |n: usize| {
            let h = 1.0 / n as f64;
            let pos: Vec<f64> = (0..=n).map(|i| i as f64 * h).collect();
            let f: Vec<f64> = pos.iter().map(|&x| (3.0 * x).sin()).collect();
            let d = derivative(&f, &[n + 1], 0, &pos, order, accuracy);
            let exact = |x: f64| {
                let s = (3.0f64).powi(order as i32);
                match order % 4 {
                    0 => s * (3.0 * x).sin(),
                    1 => s * (3.0 * x).cos(),
                    2 => -s * (3.0 * x).sin(),
                    _ => -s * (3.0 * x).cos(),
                }
            };
            // Interior points only: edges use one-sided stencils.
            let k = halo(order, accuracy);
            (k..=n - k)
                .map(|i| (d[i] - exact(pos[i])).abs())
                .fold(0.0, f64::max)
        };
        (err(40) / err(80)).log2()
    }

    #[test]
    fn convergence_orders() {
        for (order, acc) in [(1, 2), (1, 4), (2, 2), (2, 4), (3, 2), (4, 2), (1, 6)] {
            let p = observed_order(order, acc);
            assert!(
                (p - acc as f64).abs() < 0.3,
                "order {order}, accuracy {acc}: observed {p}"
            );
        }
    }

    #[test]
    fn gaps_and_edges_use_one_sided_stencils() {
        let pos: Vec<f64> = (0..10).map(|i| i as f64).collect();
        let mut f: Vec<f64> = pos.iter().map(|&x| 3.0 * x + 1.0).collect();
        f[5] = f64::NAN;
        let d = derivative(&f, &[10], 0, &pos, 1, 2);
        for (i, v) in d.iter().enumerate() {
            if i == 5 {
                assert!(v.is_nan());
            } else {
                assert!(close(*v, 3.0, 1e-12), "i={i} {v}");
            }
        }
        // An isolated valid point between gaps has no derivative.
        let g = [f64::NAN, 1.0, f64::NAN, 2.0, 3.0];
        let d = derivative(&g, &[5], 0, &[0., 1., 2., 3., 4.], 1, 2);
        assert!(d[1].is_nan());
        assert!(close(d[3], 1.0, 1e-12) && close(d[4], 1.0, 1e-12));
    }

    #[test]
    fn along_any_axis() {
        // f(i, j) = 2i + 5j on a 4×6 grid: ∂/∂i = 2, ∂/∂j = 5.
        let (ni, nj) = (4, 6);
        let f: Vec<f64> = (0..ni * nj)
            .map(|k| 2.0 * (k / nj) as f64 + 5.0 * (k % nj) as f64)
            .collect();
        let pi: Vec<f64> = (0..ni).map(|i| i as f64).collect();
        let pj: Vec<f64> = (0..nj).map(|j| j as f64).collect();
        let di = derivative(&f, &[ni, nj], 0, &pi, 1, 2);
        let dj = derivative(&f, &[ni, nj], 1, &pj, 1, 2);
        assert!(di.iter().all(|&v| close(v, 2.0, 1e-12)));
        assert!(dj.iter().all(|&v| close(v, 5.0, 1e-12)));
    }

    #[test]
    fn block_results_match_whole_field() {
        // Values computed on a window with `halo` cells of context equal the
        // values computed on the whole line, even next to gaps.
        let n = 60;
        let pos: Vec<f64> = (0..n).map(|i| (i as f64 * 0.37).sin() + i as f64).collect();
        let mut f: Vec<f64> = pos.iter().map(|&x| (x * 0.2).cos()).collect();
        for k in [7, 8, 30, 44] {
            f[k] = f64::NAN;
        }
        for (order, acc) in [(1, 2), (2, 4), (3, 2)] {
            let whole = derivative(&f, &[n], 0, &pos, order, acc);
            let h = halo(order, acc);
            for start in [10usize, 25, 38] {
                let (lo, hi) = (start - h, start + 10 + h);
                let part = derivative(&f[lo..hi], &[hi - lo], 0, &pos[lo..hi], order, acc);
                for i in start..start + 10 {
                    let (a, b) = (part[i - lo], whole[i]);
                    assert!(
                        a.is_nan() && b.is_nan() || close(a, b, 1e-9),
                        "order {order} i {i}: {a} vs {b}"
                    );
                }
            }
        }
    }
}
