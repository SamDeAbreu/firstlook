//! Spectral (FFT) derivatives along a periodic, uniformly spaced axis.
//!
//! Only valid for gap-free data on a periodic uniform axis (global
//! longitude on a regular grid, periodic simulation boxes). The caller
//! checks the axis; lines containing missing values come back missing.
//! An optional exponential filter (σ(η) = exp(−36 η³⁶), η = |k|/k_max)
//! damps the highest wavenumbers, which order-n differentiation amplifies
//! by kⁿ.

use rustfft::FftPlanner;
use rustfft::num_complex::Complex64;

/// `order`-th derivative of every line along `axis` of `data` (row-major,
/// shape `shape`), the axis having period `period` in its physical units
/// and `shape[axis]` uniformly spaced points.
pub fn derivative(
    data: &[f64],
    shape: &[usize],
    axis: usize,
    period: f64,
    order: usize,
    filter: bool,
) -> Vec<f64> {
    let n = shape[axis];
    let inner: usize = shape[axis + 1..].iter().product();
    let outer: usize = shape[..axis].iter().product();
    let mut out = vec![f64::NAN; data.len()];
    if n < 2 {
        return out;
    }
    let mut planner = FftPlanner::<f64>::new();
    let fwd = planner.plan_fft_forward(n);
    let inv = planner.plan_fft_inverse(n);
    // Multiplier (i k)^order per mode, with the filter folded in.
    let half = n / 2;
    let mult: Vec<Complex64> = (0..n)
        .map(|m| {
            let kk = if m <= half {
                m as i64
            } else {
                m as i64 - n as i64
            };
            // The Nyquist mode of an even-length line has no sign: drop it
            // for odd orders (its derivative is not real).
            if n.is_multiple_of(2) && m == half && order % 2 == 1 {
                return Complex64::new(0.0, 0.0);
            }
            let k = 2.0 * std::f64::consts::PI * kk as f64 / period;
            let mut z = Complex64::new(0.0, k).powu(order as u32);
            if filter {
                let eta = kk.unsigned_abs() as f64 / half.max(1) as f64;
                z *= (-36.0 * eta.powi(36)).exp();
            }
            z / n as f64
        })
        .collect();
    let mut line = vec![Complex64::new(0.0, 0.0); n];
    for o in 0..outer {
        let base = o * n * inner;
        for j in 0..inner {
            let mut gap = false;
            for (i, c) in line.iter_mut().enumerate() {
                let v = data[base + i * inner + j];
                gap |= v.is_nan();
                *c = Complex64::new(v, 0.0);
            }
            if gap {
                continue;
            }
            fwd.process(&mut line);
            for (c, m) in line.iter_mut().zip(&mult) {
                *c *= m;
            }
            inv.process(&mut line);
            for (i, c) in line.iter().enumerate() {
                out[base + i * inner + j] = c.re;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_for_resolved_waves() {
        let n = 64;
        let period = 2.0 * std::f64::consts::PI;
        let x: Vec<f64> = (0..n).map(|i| i as f64 * period / n as f64).collect();
        let f: Vec<f64> = x
            .iter()
            .map(|&x| (3.0 * x).sin() + 0.5 * (7.0 * x).cos())
            .collect();
        let d1 = derivative(&f, &[n], 0, period, 1, false);
        let d2 = derivative(&f, &[n], 0, period, 2, false);
        for (i, &x) in x.iter().enumerate() {
            let e1 = 3.0 * (3.0 * x).cos() - 3.5 * (7.0 * x).sin();
            let e2 = -9.0 * (3.0 * x).sin() - 24.5 * (7.0 * x).cos();
            assert!((d1[i] - e1).abs() < 1e-10, "{} {}", d1[i], e1);
            assert!((d2[i] - e2).abs() < 1e-9);
        }
        // The filter leaves low wavenumbers alone.
        let df = derivative(&f, &[n], 0, period, 1, true);
        assert!(df.iter().zip(&d1).all(|(a, b)| (a - b).abs() < 1e-8));
    }

    #[test]
    fn lines_with_gaps_are_missing_and_axis_can_be_inner() {
        // Shape [2, 8]: axis 0 has length 2 here, so use axis 1.
        let mut f: Vec<f64> = (0..16)
            .map(|k| ((k % 8) as f64 * std::f64::consts::PI / 4.0).sin())
            .collect();
        f[3] = f64::NAN;
        let d = derivative(&f, &[2, 8], 1, 2.0 * std::f64::consts::PI, 1, false);
        assert!(d[..8].iter().all(|v| v.is_nan()));
        for (k, dk) in d.iter().enumerate().skip(8) {
            let x = (k % 8) as f64 * std::f64::consts::PI / 4.0;
            assert!((dk - x.cos()).abs() < 1e-12);
        }
    }
}
