//! NaN-aware statistics used for color limits and readouts.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Stats {
    pub min: f64,
    pub max: f64,
    pub mean: f64,
    pub std: f64,
    /// Number of finite values.
    pub valid: usize,
    pub total: usize,
}

impl Stats {
    pub fn of(data: &[f32]) -> Stats {
        let mut min = f64::INFINITY;
        let mut max = f64::NEG_INFINITY;
        // Welford for a stable mean/variance.
        let mut n = 0usize;
        let mut mean = 0.0f64;
        let mut m2 = 0.0f64;
        for &x in data {
            if !x.is_finite() {
                continue;
            }
            let x = x as f64;
            min = min.min(x);
            max = max.max(x);
            n += 1;
            let d = x - mean;
            mean += d / n as f64;
            m2 += d * (x - mean);
        }
        if n == 0 {
            return Stats {
                min: f64::NAN,
                max: f64::NAN,
                mean: f64::NAN,
                std: f64::NAN,
                valid: 0,
                total: data.len(),
            };
        }
        Stats {
            min,
            max,
            mean,
            std: (m2 / n as f64).sqrt(),
            valid: n,
            total: data.len(),
        }
    }

    pub fn has_data(&self) -> bool {
        self.valid > 0
    }
}

/// Approximate `lo`/`hi` quantiles (0..1) of the finite values, from a
/// uniform subsample of at most `max_samples` values.
pub fn quantile_range(data: &[f32], lo: f64, hi: f64, max_samples: usize) -> Option<(f64, f64)> {
    let step = (data.len() / max_samples.max(1)).max(1);
    let mut sample: Vec<f32> = data
        .iter()
        .step_by(step)
        .copied()
        .filter(|x| x.is_finite())
        .collect();
    if sample.is_empty() {
        return None;
    }
    let pick = |sample: &mut Vec<f32>, q: f64| -> f64 {
        let k = ((sample.len() - 1) as f64 * q.clamp(0.0, 1.0)).round() as usize;
        let (_, v, _) = sample.select_nth_unstable_by(k, f32::total_cmp);
        *v as f64
    };
    let a = pick(&mut sample, lo);
    let b = pick(&mut sample, hi);
    Some((a, b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_skip_nan() {
        let s = Stats::of(&[1.0, f32::NAN, 3.0, f32::INFINITY]);
        assert_eq!(s.valid, 2);
        assert_eq!(s.total, 4);
        assert_eq!(s.min, 1.0);
        assert_eq!(s.max, 3.0);
        assert_eq!(s.mean, 2.0);
        assert_eq!(s.std, 1.0);
        assert!(!Stats::of(&[f32::NAN]).has_data());
    }

    #[test]
    fn quantiles() {
        let v: Vec<f32> = (0..=100).map(|i| i as f32).collect();
        let (a, b) = quantile_range(&v, 0.02, 0.98, 1_000_000).unwrap();
        assert_eq!((a, b), (2.0, 98.0));
    }
}
