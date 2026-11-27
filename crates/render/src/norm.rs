//! Value → [0, 1] normalization. The shader (`heatmap.wgsl`, `normalize`)
//! implements the same formulas; tests here pin them down.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum NormKind {
    #[default]
    Linear,
    /// Logarithmic; values ≤ 0 show the low end color.
    Log,
    /// Symmetric log: linear within ±linthresh, logarithmic outside.
    SymLog,
}

impl NormKind {
    pub fn as_u32(self) -> u32 {
        match self {
            NormKind::Linear => 0,
            NormKind::Log => 1,
            NormKind::SymLog => 2,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            NormKind::Linear => "Linear",
            NormKind::Log => "Log",
            NormKind::SymLog => "Symmetric log",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Norm {
    pub kind: NormKind,
    pub vmin: f64,
    pub vmax: f64,
    pub linthresh: f64,
    /// Number of discrete color levels; 0 = continuous.
    pub levels: u32,
}

impl Norm {
    pub fn linear(vmin: f64, vmax: f64) -> Self {
        Norm {
            kind: NormKind::Linear,
            vmin,
            vmax,
            linthresh: 1.0,
            levels: 0,
        }
    }

    fn fwd(&self, v: f64) -> f64 {
        match self.kind {
            NormKind::Linear => v,
            NormKind::Log => v.max(f64::MIN_POSITIVE).ln(),
            NormKind::SymLog => {
                let c = self.linthresh.max(f64::MIN_POSITIVE);
                v.signum() * (v.abs() / c).ln_1p()
            }
        }
    }

    fn inv(&self, f: f64) -> f64 {
        match self.kind {
            NormKind::Linear => f,
            NormKind::Log => f.exp(),
            NormKind::SymLog => {
                let c = self.linthresh.max(f64::MIN_POSITIVE);
                f.signum() * c * f.abs().exp_m1()
            }
        }
    }

    /// Position of `v` in [0, 1] (unclamped), before level quantization.
    pub fn raw(&self, v: f64) -> f64 {
        let (a, b) = (self.fwd(self.effective_vmin()), self.fwd(self.vmax));
        if b == a {
            return 0.5;
        }
        (self.fwd(v) - a) / (b - a)
    }

    /// Normalized and clamped position, quantized to `levels` if set.
    pub fn apply(&self, v: f64) -> f64 {
        let t = self.raw(v).clamp(0.0, 1.0);
        if self.levels > 1 {
            let n = self.levels as f64;
            ((t * n).floor().min(n - 1.0) + 0.5) / n
        } else {
            t
        }
    }

    /// Value at normalized position `t` (for colorbar ticks).
    pub fn value_at(&self, t: f64) -> f64 {
        let (a, b) = (self.fwd(self.effective_vmin()), self.fwd(self.vmax));
        self.inv(a + (b - a) * t)
    }

    /// Log scales need a positive lower bound.
    pub fn effective_vmin(&self) -> f64 {
        if self.kind == NormKind::Log && self.vmin <= 0.0 {
            (self.vmax.abs() * 1e-6).max(f64::MIN_POSITIVE)
        } else {
            self.vmin
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linear() {
        let n = Norm::linear(10.0, 20.0);
        assert_eq!(n.apply(15.0), 0.5);
        assert_eq!(n.apply(30.0), 1.0);
        assert_eq!(n.value_at(0.25), 12.5);
    }

    #[test]
    fn log() {
        let n = Norm {
            kind: NormKind::Log,
            ..Norm::linear(1.0, 100.0)
        };
        assert!((n.apply(10.0) - 0.5).abs() < 1e-12);
        assert!((n.value_at(0.5) - 10.0).abs() < 1e-9);
        assert_eq!(n.apply(-5.0), 0.0);
    }

    #[test]
    fn symlog_is_symmetric() {
        let n = Norm {
            kind: NormKind::SymLog,
            linthresh: 1.0,
            ..Norm::linear(-100.0, 100.0)
        };
        assert!((n.apply(0.0) - 0.5).abs() < 1e-12);
        assert!((n.apply(10.0) + n.apply(-10.0) - 1.0).abs() < 1e-12);
        assert!((n.value_at(n.raw(42.0)) - 42.0).abs() < 1e-9);
    }

    #[test]
    fn levels() {
        let n = Norm {
            levels: 4,
            ..Norm::linear(0.0, 1.0)
        };
        assert_eq!(n.apply(0.1), 0.125);
        assert_eq!(n.apply(0.99), 0.875);
        assert_eq!(n.apply(1.0), 0.875);
    }
}
