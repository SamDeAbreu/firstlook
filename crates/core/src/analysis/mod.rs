//! Derived variables: derivatives, vector calculus, anomalies, differences
//! and unit conversions, computed lazily block by block.
//!
//! A [`DerivedSpec`] says what to compute; [`DerivedSource`] wraps any
//! [`crate::DataSource`] and serves the derived variables next to the
//! original ones, so tiles, series, the block cache and the remote agent
//! treat them like stored variables. See `docs/DERIVATIVES.md` for the
//! numerical choices.

pub mod expr;
pub mod fd;
mod geometry;
mod mesh_ops;
mod python;
mod source;
pub mod spectral;
pub mod units;

pub use geometry::{AxisGeom, AxisPhys, EARTH_RADIUS_M, axes_for};
pub use python::{HELPER_FLAT, HELPER_SPHERE, PythonCode};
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
    /// `range` limits the mean to indices `start..end` (e.g. a base period
    /// or a band of levels).
    Mean {
        var: String,
        dim: String,
        #[serde(default)]
        range: Option<(usize, usize)>,
    },
    /// `var` minus its mean along `dim` (over `range` when given).
    Anomaly {
        var: String,
        dim: String,
        #[serde(default)]
        range: Option<(usize, usize)>,
    },
    /// `a − b`; same shape, possibly from another file.
    Difference { a: Field, b: Field },
    /// Values along a straight line across dimensions `x_dim` and `y_dim`:
    /// those two are replaced by `n` points from `a` to `b` (source index
    /// space, cell `i` spanning `[i, i + 1)`), sampled bilinearly. Other
    /// dimensions stay, so a field with levels gives a vertical section.
    /// Defines its distance coordinate alongside.
    Section {
        var: String,
        x_dim: String,
        y_dim: String,
        a: [f64; 2],
        b: [f64; 2],
        n: usize,
    },
    /// Distance along a section's line from its start: km on longitude/
    /// latitude or length axes, else in cells.
    SectionDistance {
        var: String,
        x_dim: String,
        y_dim: String,
        a: [f64; 2],
        b: [f64; 2],
        n: usize,
    },
    /// Values at a list of cells of an unstructured or curvilinear mesh (a
    /// line drawn across it): the horizontal dimensions `dims` are replaced
    /// by one point per cell, `cells` holding each cell's indices along
    /// `dims`, `km` its distance from the start. Other dimensions stay, so
    /// a field with levels gives a vertical section. `ends` (longitude,
    /// latitude in degrees) name the line. Defines its distance coordinate
    /// alongside.
    CellPath {
        var: String,
        dims: Vec<String>,
        cells: Vec<Vec<usize>>,
        km: Vec<f64>,
        ends: [[f64; 2]; 2],
    },
    /// Distance along a cell path from its start, in km (given).
    CellPathDistance { var: String, km: Vec<f64> },
    /// `scale · var + offset`, labelled with new units.
    Convert {
        var: String,
        scale: f64,
        offset: f64,
        units: String,
    },
    /// A reduction other than the mean along `dim` (missing values
    /// skipped); `dim` keeps length 1.
    Reduce {
        var: String,
        dim: String,
        kind: Reduction,
        range: Option<(usize, usize)>,
    },
    /// An expression over variables (see [`expr`]): `sqrt(u**2 + v**2)`,
    /// several lines with `name = …` definitions, functions for
    /// derivatives and reductions.
    Expr {
        src: String,
        /// Units to label the result with instead of the worked-out ones.
        units: Option<String>,
        /// How to line up inputs whose grids differ, per dimension.
        align: Vec<AlignDim>,
        /// Order of accuracy of the finite differences in its derivatives.
        #[serde(default = "two")]
        accuracy: u8,
        /// The dimensions ddx, ddy, ddz, ddt (and the vector operators) are
        /// taken along.
        #[serde(default)]
        axes: AxisMap,
    },
}

/// What one of the directions x, y, z and t means for the derivative
/// functions of a formula.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Pick {
    /// Guessed from each variable's dimensions (see [`AxisMap::resolve`]).
    #[default]
    Auto,
    /// No dimension: operators using it leave that direction out.
    Off,
    /// This dimension (where a variable has it; else guessed).
    Dim(String),
}

/// The direction a dimension is taken as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    X,
    Y,
    Z,
    T,
}

impl Role {
    pub const ALL: [Role; 4] = [Role::X, Role::Y, Role::Z, Role::T];

    pub fn letter(self) -> &'static str {
        match self {
            Role::X => "x",
            Role::Y => "y",
            Role::Z => "z",
            Role::T => "t",
        }
    }

    fn kind(self, k: crate::cf::AxisKind) -> bool {
        use crate::cf::AxisKind as K;
        match self {
            Role::X => matches!(k, K::Longitude | K::ProjX),
            Role::Y => matches!(k, K::Latitude | K::ProjY),
            Role::Z => matches!(k, K::Vertical { .. }),
            Role::T => k == K::Time,
        }
    }

    /// Dimension names that usually mean this direction.
    fn named(self, name: &str) -> bool {
        let n = name.to_ascii_lowercase();
        let list: &[&str] = match self {
            Role::X => &[
                "x",
                "lon",
                "long",
                "longitude",
                "nlon",
                "nx",
                "xc",
                "xh",
                "xq",
                "xt",
                "xu",
                "xi_rho",
                "west_east",
                "i",
            ],
            Role::Y => &[
                "y",
                "lat",
                "latitude",
                "nlat",
                "ny",
                "yc",
                "yh",
                "yq",
                "yt",
                "yu",
                "eta_rho",
                "south_north",
                "j",
            ],
            Role::Z => &[
                "z",
                "lev",
                "level",
                "levels",
                "plev",
                "depth",
                "height",
                "altitude",
                "alt",
                "nz",
                "zc",
                "zh",
                "zl",
                "zt",
                "zq",
                "zi",
                "sigma",
                "bottom_top",
                "k",
            ],
            Role::T => &["t", "time", "nt", "times"],
        };
        list.contains(&n.as_str())
    }
}

/// Which dimension each direction (x, y, z, t) is, for ddx, ddy, ddz, ddt,
/// d(f, x), gradmag, laplacian, div, vort and curl.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AxisMap {
    pub x: Pick,
    pub y: Pick,
    pub z: Pick,
    pub t: Pick,
}

impl AxisMap {
    pub fn get(&self, r: Role) -> &Pick {
        match r {
            Role::X => &self.x,
            Role::Y => &self.y,
            Role::Z => &self.z,
            Role::T => &self.t,
        }
    }

    pub fn get_mut(&mut self, r: Role) -> &mut Pick {
        match r {
            Role::X => &mut self.x,
            Role::Y => &mut self.y,
            Role::Z => &mut self.z,
            Role::T => &mut self.t,
        }
    }

    pub fn is_auto(&self) -> bool {
        *self == AxisMap::default()
    }

    /// The index among `dims` (name, kind, length) of each direction's
    /// dimension, or none. A chosen dimension is used as it is; a guess
    /// skips dimensions with one point and takes, in turn, the axis kind
    /// (longitude, projection x, …), the dimension's name (x, lon, nx, …)
    /// and, for x and y, the last and second-last dimensions.
    pub fn resolve(&self, dims: &[(&str, crate::cf::AxisKind, usize)]) -> [Option<usize>; 4] {
        let mut out = [None; 4];
        let mut taken = vec![false; dims.len()];
        let mut auto = [false; 4];
        for (i, r) in Role::ALL.into_iter().enumerate() {
            match self.get(r) {
                Pick::Off => {}
                Pick::Dim(d) => match dims.iter().position(|x| x.0 == d) {
                    Some(j) => {
                        out[i] = Some(j);
                        taken[j] = true;
                    }
                    None => auto[i] = true,
                },
                Pick::Auto => auto[i] = true,
            }
        }
        let free = |j: usize, taken: &[bool]| !taken[j] && dims[j].2 > 1;
        for by_name in [false, true] {
            for (i, r) in Role::ALL.into_iter().enumerate() {
                if !auto[i] || out[i].is_some() {
                    continue;
                }
                let hit = (0..dims.len()).find(|&j| {
                    free(j, &taken)
                        && if by_name {
                            dims[j].1 == crate::cf::AxisKind::Other && r.named(dims[j].0)
                        } else {
                            r.kind(dims[j].1)
                        }
                });
                if let Some(j) = hit {
                    out[i] = Some(j);
                    taken[j] = true;
                }
            }
        }
        let n = dims.len();
        for (i, back) in [(0usize, 1usize), (1, 2)] {
            if auto[i] && out[i].is_none() && n >= back {
                let j = n - back;
                if free(j, &taken) && dims[j].1 == crate::cf::AxisKind::Other {
                    out[i] = Some(j);
                    taken[j] = true;
                }
            }
        }
        out
    }
}

fn two() -> u8 {
    2
}

/// A reduction along a dimension.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Reduction {
    Sum,
    Min,
    Max,
    Std,
    Var,
    Median,
    /// Trapezoidal integral over the coordinate, in physical units (metres
    /// along longitude and latitude, pascals on pressure levels).
    Integral,
}

impl Reduction {
    pub const ALL: [Reduction; 7] = [
        Reduction::Sum,
        Reduction::Min,
        Reduction::Max,
        Reduction::Std,
        Reduction::Var,
        Reduction::Median,
        Reduction::Integral,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Reduction::Sum => "sum",
            Reduction::Min => "min",
            Reduction::Max => "max",
            Reduction::Std => "std",
            Reduction::Var => "var",
            Reduction::Median => "median",
            Reduction::Integral => "integral",
        }
    }
}

/// How an input is lined up with the result along one dimension when their
/// coordinates differ.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AlignDim {
    /// The dimension (its name in either input).
    pub dim: String,
    pub how: AlignHow,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AlignHow {
    /// Linear interpolation between neighbouring coordinates.
    Linear,
    /// The nearest coordinate (for masks and categories).
    Nearest,
    /// By position, ignoring coordinate values (same length needed).
    Index,
}

impl AlignHow {
    pub fn label(self) -> &'static str {
        match self {
            AlignHow::Linear => "interpolate (linear)",
            AlignHow::Nearest => "nearest point",
            AlignHow::Index => "by position",
        }
    }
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
            | Op::Section { var, .. }
            | Op::SectionDistance { var, .. }
            | Op::CellPath { var, .. }
            | Op::CellPathDistance { var, .. }
            | Op::Convert { var, .. }
            | Op::Reduce { var, .. } => vec![var],
            // Resolved when defined; see `DerivedSource`.
            Op::Expr { .. } => vec![],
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

/// Set on derived variables whose values change sign around zero
/// (derivatives, anomalies, differences), so plots centre their colormap.
pub const SIGNED_ATTR: &str = "firstlook_signed";

/// Guess the vector a variable belongs to: `(u, v, w)` paths with the same
/// shape, from `standard_name` (`eastward_*`/`northward_*`/`upward_*`) or
/// from names (`u`/`v`/`w`, `u10`/`v10`, `uas`/`vas`, `uo`/`vo`/`wo`,
/// `ugrd`/`vgrd`, `U`/`V`/`W`, `omega` for pressure velocity).
pub fn guess_vector(
    meta: &crate::model::DatasetMeta,
    var_path: &str,
) -> Option<(String, String, Option<String>)> {
    let var = meta.variable(var_path)?;
    let group = meta.group_of(var_path)?;
    let same = |v: &&crate::model::Variable| v.shape() == var.shape() && v.dtype.is_numeric();
    let find_std = |sn: &str| {
        group
            .variables
            .iter()
            .filter(same)
            .find(|v| v.attr_str("standard_name") == Some(sn))
            .map(|v| v.path.clone())
    };
    if let Some(sn) = var.attr_str("standard_name") {
        let stem = sn
            .strip_prefix("eastward_")
            .or_else(|| sn.strip_prefix("northward_"))
            .or_else(|| sn.strip_prefix("upward_"));
        if let Some(stem) = stem {
            let u = find_std(&format!("eastward_{stem}"));
            let v = find_std(&format!("northward_{stem}"));
            if let (Some(u), Some(v)) = (u, v) {
                let w = find_std(&format!("upward_{stem}"))
                    .or_else(|| {
                        (stem == "wind")
                            .then(|| find_std("upward_air_velocity"))
                            .flatten()
                    })
                    .or_else(|| {
                        (stem == "wind")
                            .then(|| find_std("lagrangian_tendency_of_air_pressure"))
                            .flatten()
                    });
                return Some((u, v, w));
            }
        }
    }
    // Names: swap the component letter.
    let name = var.name.as_str();
    let by_name = |n: &str| {
        group
            .variables
            .iter()
            .filter(same)
            .find(|v| v.name == n)
            .map(|v| v.path.clone())
    };
    let first = name.chars().next()?;
    let rest = &name[first.len_utf8()..];
    let swap = |c: char| -> String {
        let c = if first.is_uppercase() {
            c.to_ascii_uppercase()
        } else {
            c
        };
        format!("{c}{rest}")
    };
    if matches!(first.to_ascii_lowercase(), 'u' | 'v' | 'w') {
        let (u, v) = (by_name(&swap('u')), by_name(&swap('v')));
        if let (Some(u), Some(v)) = (u, v) {
            let w = by_name(&swap('w')).or_else(|| by_name("omega"));
            return Some((u, v, w));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::AttrValue;
    use crate::source::{DataSource, MemSource};

    #[test]
    fn pairs_vectors() {
        let d = || vec![("lat", 2), ("lon", 3)];
        let sn = |s: &str| vec![("standard_name", AttrValue::Str(s.into()))];
        let z = || vec![0.0; 6];
        let m = MemSource::new(
            "t",
            vec![
                ("ua", d(), sn("eastward_wind"), z()),
                ("va", d(), sn("northward_wind"), z()),
                ("wap", d(), sn("lagrangian_tendency_of_air_pressure"), z()),
                ("u10", d(), vec![], z()),
                ("v10", d(), vec![], z()),
                ("uo", d(), vec![], z()),
            ],
        );
        let meta = m.metadata();
        assert_eq!(
            guess_vector(&meta, "/va"),
            Some(("/ua".into(), "/va".into(), Some("/wap".into())))
        );
        assert_eq!(
            guess_vector(&meta, "/v10"),
            Some(("/u10".into(), "/v10".into(), None))
        );
        assert_eq!(guess_vector(&meta, "/uo"), None);
    }
}
