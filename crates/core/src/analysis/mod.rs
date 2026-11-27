//! Derived variables: derivatives, vector calculus, anomalies, differences
//! and unit conversions, computed lazily block by block.
//!
//! A [`DerivedSpec`] says what to compute; [`DerivedSource`] wraps any
//! [`crate::DataSource`] and serves the derived variables next to the
//! original ones, so tiles, series, the block cache and the remote agent
//! treat them like stored variables. See `docs/DERIVATIVES.md` for the
//! numerical choices.

pub mod fd;
mod geometry;
mod source;
pub mod spectral;
pub mod units;

pub use geometry::{AxisGeom, AxisPhys, EARTH_RADIUS_M, axes_for};
pub use source::{DerivedSource, Resolver};

use serde::{Deserialize, Serialize};

/// A variable to compute, named `name` in the group of its (first) input.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DerivedSpec {
    /// Variable name (no slashes). Empty: FirstLook picks one.
    pub name: String,
    pub op: Op,
}

/// A variable used as input: a path in the same file, or in another file
/// on the same machine (for differences between runs).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Field {
    /// Another file (path on the machine holding the data), or `None` for
    /// this one.
    pub file: Option<String>,
    pub var: String,
}

impl Field {
    pub fn here(var: impl Into<String>) -> Field {
        Field {
            file: None,
            var: var.into(),
        }
    }
}

/// One differentiation: `order` times along dimension `dim`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub dim: String,
    pub order: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Method {
    /// Finite differences on the true spacing (default; always valid).
    #[default]
    FiniteDifference,
    /// FFT along a periodic, uniform axis; lines with gaps become missing.
    Spectral { filter: bool },
}

/// Component of the 3-D curl.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Component {
    /// ∂w/∂y − ∂v/∂z
    X,
    /// ∂u/∂z − ∂w/∂x
    Y,
    /// ∂v/∂x − ∂u/∂y (vertical vorticity)
    Z,
}

/// Horizontal (and vertical) dimensions used by vector operators.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Axes {
    pub x: String,
    pub y: String,
    /// Vertical dimension (3-D curl only).
    pub z: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Op {
    /// ∂ⁿ/∂dimⁿ, applied step by step from the first (mixed partials such as
    /// ∂²/∂x∂t are two steps). Spectral applies to steps along periodic
    /// uniform axes; others fall back to finite differences.
    Derivative {
        var: String,
        steps: Vec<Step>,
        method: Method,
        /// 2, 4 or 6.
        accuracy: u8,
    },
    /// |∇f| = √((∂f/∂x)² + (∂f/∂y)²)
    GradientMagnitude {
        var: String,
        axes: Axes,
        accuracy: u8,
    },
    /// One component of ∇f.
    Gradient {
        var: String,
        axes: Axes,
        /// false: ∂f/∂x, true: ∂f/∂y
        y: bool,
        accuracy: u8,
    },
    /// ∇·(u, v), with spherical metric terms on longitude/latitude grids.
    Divergence {
        u: String,
        v: String,
        axes: Axes,
        accuracy: u8,
    },
    /// ζ = ∂v/∂x − ∂u/∂y, with spherical metric terms on lon/lat grids.
    Vorticity {
        u: String,
        v: String,
        axes: Axes,
        accuracy: u8,
    },
    /// A component of ∇×(u, v, w) (shallow-atmosphere approximation on the
    /// sphere; the vertical derivative is taken in the vertical
    /// coordinate's own units, e.g. Pa on pressure levels).
    Curl {
        u: String,
        v: String,
        w: String,
        axes: Axes,
        component: Component,
        accuracy: u8,
    },
    /// Mean along `dim` (missing values skipped); `dim` keeps length 1.
    Mean { var: String, dim: String },
    /// `var` minus its mean along `dim`.
    Anomaly { var: String, dim: String },
    /// `a − b`; same shape, possibly from another file.
    Difference { a: Field, b: Field },
    /// `scale · var + offset`, labelled with new units.
    Convert {
        var: String,
        scale: f64,
        offset: f64,
        units: String,
    },
}

impl Op {
    /// Input variables in this file.
    pub fn inputs(&self) -> Vec<&str> {
        match self {
            Op::Derivative { var, .. }
            | Op::GradientMagnitude { var, .. }
            | Op::Gradient { var, .. }
            | Op::Mean { var, .. }
            | Op::Anomaly { var, .. }
            | Op::Convert { var, .. } => vec![var],
            Op::Divergence { u, v, .. } | Op::Vorticity { u, v, .. } => vec![u, v],
            Op::Curl { u, v, w, .. } => vec![u, v, w],
            Op::Difference { a, b } => [a, b]
                .into_iter()
                .filter(|f| f.file.is_none())
                .map(|f| f.var.as_str())
                .collect(),
        }
    }
}

/// Attribute set on every derived variable (a human description of how it
/// was computed).
pub const DERIVED_ATTR: &str = "firstlook_derived";
