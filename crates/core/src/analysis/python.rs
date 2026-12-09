//! Python (netCDF4 + numpy) that computes a derived variable the way
//! FirstLook does: the same finite differences (Fornberg weights, the same
//! one-sided stencils at edges and around missing values), the same metric
//! terms on the sphere, the same reductions and the same alignment of grids.
//!
//! The code defines an object indexed like a netCDF4 variable. Dimensions
//! that no operation works along are read only where indexed, so a map of
//! one time step reads one time step.

use super::geometry::{AxisGeom, AxisPhys};
use super::source::{DerivedSource, Map};
use super::{Component, Method, Op, Reduction};
use crate::cf::VarCf;
use crate::error::{Error, Result};
use crate::source::{DataSource, Location};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Python for one derived variable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PythonCode {
    /// Helper functions, by name (the same name always has the same text).
    pub helpers: Vec<(String, String)>,
    /// Code defining [`Self::object`] from the open dataset.
    pub body: String,
    /// The object: index it like a netCDF4 variable.
    pub object: String,
}

/// A variable as float64, NaN where missing, read along `sel`.
const READ: &str = r#"def _read(var, sel):
    """A variable as float64, NaN where missing, sliced by `sel` (dimension -> slice)."""
    idx = tuple(sel.get(d, slice(None)) for d in var.dimensions)
    return np.ma.filled(np.ma.asarray(var[idx], dtype=np.float64), np.nan)


def _cached(fn):
    """Compute each step once per selection."""
    memo = {}

    def run(sel):
        key = tuple(sorted((d, (s.start, s.stop, s.step)) for d, s in sel.items()))
        if key not in memo:
            memo[key] = fn(sel)
        return memo[key]

    return run


def _sl(pos, sel, dim):
    """Coordinate positions along `dim`, as selected."""
    return pos[sel[dim]] if dim in sel else pos


class Derived:
    """A derived variable: index it like a netCDF4 variable (masked where missing)."""

    def __init__(self, compute, dimensions, shape, free):
        self.compute, self.dimensions, self.shape = compute, dimensions, shape
        # Dimensions no operation works along: read only where indexed.
        self.free = free

    def __getitem__(self, idx):
        if not isinstance(idx, tuple):
            idx = (idx,)
        if Ellipsis in idx:
            k = idx.index(Ellipsis)
            fill = (slice(None),) * (len(self.dimensions) - len(idx) + 1)
            idx = idx[:k] + fill + idx[k + 1:]
        idx = idx + (slice(None),) * (len(self.dimensions) - len(idx))
        sel, rest = {}, []
        for d, i in zip(self.dimensions, idx):
            if d in self.free and isinstance(i, slice):
                sel[d] = i
                rest.append(slice(None))
            elif d in self.free:
                sel[d] = slice(int(i), int(i) + 1)
                rest.append(0)
            else:
                rest.append(i)
        with np.errstate(all="ignore"), warnings.catch_warnings():
            warnings.simplefilter("ignore", RuntimeWarning)
            out = np.broadcast_to(self.compute(sel), _shape(self, sel))
        return np.ma.masked_invalid(out[tuple(rest)])


def _shape(v, sel):
    return tuple(
        len(range(*sel[d].indices(n))) if d in sel else n
        for d, n in zip(v.dimensions, v.shape)
    )
"#;

const FD: &str = r#"def _fornberg(x0, x, m):
    """Weights of the derivatives 0..m at x0 from values at x (Fornberg 1988)."""
    n = len(x)
    c = np.zeros((m + 1, n))
    c[0, 0] = 1.0
    c1, c4 = 1.0, x[0] - x0
    for i in range(1, n):
        mn, c2, c5, c4 = min(i, m), 1.0, c4, x[i] - x0
        for j in range(i):
            c3 = x[i] - x[j]
            c2 *= c3
            if j == i - 1:
                for k in range(mn, 0, -1):
                    c[k, i] = c1 * (k * c[k - 1, i - 1] - c5 * c[k, i - 1]) / c2
                c[0, i] = -c1 * c5 * c[0, i - 1] / c2
            for k in range(mn, 0, -1):
                c[k, j] = (c4 * c[k, j] - k * c[k - 1, j]) / c3
            c[0, j] = c4 * c[0, j] / c3
        c1 = c2
    return c


def _weights(pos, s, at, size, order):
    """Fornberg weights for the stencils pos[s:s+size] at pos[at], one row per
    point, computed once per distinct (scaled) stencil shape."""
    x = pos[s[:, None] + np.arange(size)] - pos[at][:, None]
    scale = np.abs(x).max(axis=1, keepdims=True)
    key = np.round(x / scale, 9)
    uniq, inv = np.unique(key, axis=0, return_inverse=True)
    w = np.array([_fornberg(0.0, u, order)[order] for u in uniq])
    return w[np.reshape(inv, -1)] / scale**order


def _deriv(f, axis, pos, order, acc, period=None):
    """d^order f / dpos^order along `axis`: centred finite differences of
    accuracy `acc`, one-sided near edges and missing values (the nearest
    stencil with no missing value, then the smallest one)."""
    f = np.moveaxis(np.asarray(f, dtype=np.float64), axis, -1)
    pos = np.asarray(pos, dtype=np.float64)
    n = f.shape[-1]
    m = 2 * ((order + 1) // 2) - 1 + acc
    h = m - 1
    if period is not None:
        k = np.arange(-h, n + h)
        f = f[..., k % n]
        pos = pos[k % n] + (k // n) * period
    big = f.shape[-1]
    out = np.full(f.shape, np.nan)
    done = np.zeros(f.shape, bool)
    i = np.arange(big)
    sizes = [min(m, big)]
    if order + 1 != sizes[0]:
        sizes.append(order + 1)
    # Positions along the axis where some value is still to be found.
    need = np.ones(big, bool)
    passes = [] if sizes[0] < order + 1 else [
        (size, d, shift)
        for size in sizes if size <= big
        for d in range(size)
        for shift in ((0,) if d == 0 else (-d, d))
    ]
    for size, d, shift in passes:
        r = (size - 1) // 2
        s = i - r + shift
        at = np.nonzero(need & (s >= 0) & (s + size <= big) & (s <= i) & (s + size > i))[0]
        if at.size == 0:
            continue
        w = _weights(pos, s[at], at, size, order)
        # Missing values propagate through the sum: a NaN result means the
        # stencil touched one, and the point waits for the next stencil.
        if at[-1] - at[0] + 1 == at.size:  # a run: slices, no copies
            a0, b0 = at[0], s[at[0]]
            val = w[:, 0] * f[..., b0:b0 + at.size]
            for k in range(1, size):
                val += w[:, k] * f[..., b0 + k:b0 + k + at.size]
            o, dn = out[..., a0:a0 + at.size], done[..., a0:a0 + at.size]
            fill = ~dn & ~np.isnan(val)
            np.copyto(o, val, where=fill)
            dn |= fill
        else:
            val = w[:, 0] * f[..., s[at]]
            for k in range(1, size):
                val += w[:, k] * f[..., s[at] + k]
            o, dn = out[..., at], done[..., at]
            fill = ~dn & ~np.isnan(val)
            np.copyto(o, val, where=fill)
            dn |= fill
            out[..., at], done[..., at] = o, dn
        need = ~done.reshape(-1, big).all(axis=0)
        if not need.any():
            break
    if period is not None:
        out = out[..., h:h + n]
    return np.moveaxis(out, -1, axis)


def _along(x, axis, ndim):
    """A 1-D array shaped to multiply along `axis`."""
    shape = [1] * ndim
    shape[axis] = len(x)
    return np.reshape(x, shape)
"#;

/// Derivatives in metres on longitude/latitude (needs `R` and [`FD`]).
const SPHERE: &str = r#"def _inv(x):
    with np.errstate(divide="ignore"):
        return np.where(np.abs(x) < 1e-6, np.nan, 1.0 / x)


def _dphys(f, axis, pos, order, acc, period, kind, lat_axis, lat):
    """A derivative in physical units: metres along longitude and latitude
    (on a sphere of radius R), the coordinate's own units otherwise."""
    out = _deriv(f, axis, pos, order, acc, period)
    if kind == "lon" and lat_axis is not None:
        out = out * _along(_inv(R * np.cos(lat)) ** order, lat_axis, out.ndim)
    elif kind in ("lon", "lat"):
        out = out / R**order
    return out
"#;

const DIVVORT: &str = r#"def _div_vort(fx, fy, x, y, xpos, ypos, acc, xperiod, yperiod, lat, vort):
    """Divergence of (u, v) (fx = u, fy = v) or vorticity (fx = v, fy = u):
    (dfx/dlon -+ d(fy cos lat)/dlat) / (R cos lat) on longitude/latitude."""
    sign = -1.0 if vort else 1.0
    cos = _along(np.cos(lat), y, fy.ndim)
    a = _deriv(fx, x, xpos, 1, acc, xperiod)
    b = _deriv(fy * cos, y, ypos, 1, acc, yperiod)
    return (a + sign * b) * _along(_inv(R * np.cos(lat)), y, a.ndim)
"#;

const REDUCE: &str = r#"def _take(f, axis, a, b):
    """Indices a..b along `axis` (past the end wraps round, on a periodic axis)."""
    return np.take(f, np.arange(a, b) % f.shape[axis], axis=axis)


def _wrapped(pos, a, b, period):
    k = np.arange(a, b)
    return pos[k % len(pos)] + (k // len(pos)) * (period or 0.0)


def _reduce(f, axis, kind, pos=None):
    """A reduction along `axis`, skipping missing values; the axis stays with length 1."""
    valid = ~np.isnan(f)
    some = valid.any(axis=axis, keepdims=True)
    with np.errstate(all="ignore"), warnings.catch_warnings():
        warnings.simplefilter("ignore", RuntimeWarning)
        if kind == "mean":
            r = np.nanmean(f, axis=axis, keepdims=True)
        elif kind == "sum":
            r = np.nansum(f, axis=axis, keepdims=True)
        elif kind == "min":
            r = np.nanmin(f, axis=axis, keepdims=True)
        elif kind == "max":
            r = np.nanmax(f, axis=axis, keepdims=True)
        elif kind == "std":
            r = np.nanstd(f, axis=axis, keepdims=True)
        elif kind == "var":
            r = np.nanvar(f, axis=axis, keepdims=True)
        elif kind == "median":
            r = np.nanmedian(f, axis=axis, keepdims=True)
        else:
            # Trapezoids between neighbouring valid points.
            g = np.moveaxis(f, axis, -1)
            n = g.shape[-1]
            ok = ~np.isnan(g)
            last = np.maximum.accumulate(np.where(ok, np.arange(n), -1), axis=-1)
            prev = np.concatenate([np.full(g.shape[:-1] + (1,), -1), last[..., :-1]], axis=-1)
            use = ok & (prev >= 0)
            p = np.clip(prev, 0, None)
            gp = np.take_along_axis(g, p, axis=-1)
            seg = np.where(use, np.abs(pos - pos[p]) * (g + gp) / 2, 0.0)
            r = np.moveaxis(seg.sum(axis=-1, keepdims=True), -1, axis)
    return np.where(some, r, np.nan)
"#;

const PUT: &str = r#"def _put(x, at, rank):
    """Place an input's axes at positions `at` of the result (None: a length-1
    axis, broadcast)."""
    x = np.asarray(x)
    x = x.reshape([n for n, r in zip(x.shape, at) if r is not None])
    pos = [r for r in at if r is not None]
    x = np.transpose(x, np.argsort(pos))
    shape = [1] * rank
    for r, n in zip(sorted(pos), x.shape):
        shape[r] = n
    return x.reshape(shape)
"#;

const ALIGN: &str = r#"def _align(x, tables):
    """Interpolate an input onto the result's grid: per axis, the two
    neighbours i0, i1 and the weight w of i1 at each result point (none:
    outside). Missing neighbours are left out while half the weight remains."""
    ok = ~np.isnan(x)
    s, wsum = np.where(ok, x, 0.0), ok.astype(np.float64)
    for axis, i0, i1, w, none in tables:
        keep = _along(~np.asarray(none), axis, x.ndim)
        ww = _along(np.asarray(w), axis, x.ndim)
        s = (np.take(s, i0, axis=axis) * (1 - ww) + np.take(s, i1, axis=axis) * ww) * keep
        wsum = (np.take(wsum, i0, axis=axis) * (1 - ww) + np.take(wsum, i1, axis=axis) * ww) * keep
    with np.errstate(all="ignore"):
        return np.where(wsum >= 0.5 - 1e-12, s / np.where(wsum > 0, wsum, 1.0), np.nan)
"#;

const SECTION: &str = r#"def _section(f, x, y, a, b, n):
    """Values along a straight line from a to b (index space, cell i spanning
    [i, i + 1)) across axes x and y, bilinear between the four cells around
    each point (missing cells left out); the line becomes the last axis."""
    nx, ny = f.shape[x], f.shape[y]
    t = np.arange(n) / (n - 1) if n > 1 else np.zeros(1)

    def corner(p, size):
        if size < 2:
            return np.zeros(len(p), int), np.zeros(len(p))
        u = np.clip(p - 0.5, 0, size - 1)
        i0 = np.minimum(np.floor(u).astype(int), size - 2)
        return i0, u - i0

    i0, fx = corner(a[0] + (b[0] - a[0]) * t, nx)
    j0, fy = corner(a[1] + (b[1] - a[1]) * t, ny)
    i1, j1 = np.minimum(i0 + 1, nx - 1), np.minimum(j0 + 1, ny - 1)
    g = np.moveaxis(f, (x, y), (-2, -1))
    s = w = 0.0
    for i, j, wt in ((i0, j0, (1 - fx) * (1 - fy)), (i1, j0, fx * (1 - fy)),
                     (i0, j1, (1 - fx) * fy), (i1, j1, fx * fy)):
        v = g[..., i, j]
        ok = np.isfinite(v) & (wt > 0)
        s = s + np.where(ok, v * wt, 0.0)
        w = w + np.where(ok, wt, 0.0)
    with np.errstate(all="ignore"):
        return np.where(w > 1e-9, s / np.where(w > 1e-9, w, 1.0), np.nan)
"#;

const DISTANCE: &str = r#"def _section_distance(xpos, xkind, ypos, ykind, a, b, n):
    """Distance from the start at each point of a section: km on
    longitude/latitude (great circle) or on lengths in metres, else cells."""
    t = np.arange(n) / (n - 1) if n > 1 else np.zeros(1)
    px, py = a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t

    def at(pos, f):
        if len(pos) == 1:
            return np.full(len(f), pos[0])
        u = np.clip(f - 0.5, 0, len(pos) - 1)
        i = np.minimum(np.floor(u).astype(int), len(pos) - 2)
        return pos[i] * (1 - (u - i)) + pos[i + 1] * (u - i)

    if {xkind, ykind} == {"lon", "lat"}:
        u, v = at(xpos, px), at(ypos, py)
        lon, lat = (u, v) if xkind == "lon" else (v, u)
        h = np.sin(np.diff(lat) / 2) ** 2 + np.cos(lat[:-1]) * np.cos(lat[1:]) * np.sin(np.diff(lon) / 2) ** 2
        step = 2 * R / 1000 * np.arcsin(np.minimum(np.sqrt(h), 1))
    elif xkind == ykind == "length":
        step = np.hypot(np.diff(at(xpos, px)), np.diff(at(ypos, py))) / 1000
    else:
        step = np.hypot(np.diff(px), np.diff(py))
    return np.concatenate([[0.0], np.cumsum(step)])
"#;

const ELEMENTWISE: &str = r#"def _bool(c, *args):
    """1 or 0, NaN where an input is missing."""
    bad = np.zeros(np.shape(c), bool)
    for a in args:
        bad = bad | np.isnan(a)
    return np.where(bad, np.nan, np.asarray(c, dtype=np.float64))


def _where(c, a, b):
    return np.where(np.isnan(c), np.nan, np.where(c != 0, a, b))


def _round(x):
    """Halves away from zero."""
    return np.copysign(np.floor(np.abs(x) + 0.5), x)
"#;

/// The text of a helper by name.
fn helper_text(name: &str) -> &'static str {
    match name {
        "read" => READ,
        "fd" => FD,
        "sphere" => SPHERE,
        "divvort" => DIVVORT,
        "reduce" => REDUCE,
        "put" => PUT,
        "align" => ALIGN,
        "section" => SECTION,
        "distance" => DISTANCE,
        "elementwise" => ELEMENTWISE,
        _ => "",
    }
}

/// Python's text for a string.
fn py_str(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            '"' => o.push_str("\\\""),
            '\n' => o.push_str("\\n"),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// `ds.groups["a"].variables["b"]` for `/a/b`.
fn access(ds: &str, path: &str) -> String {
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let mut s = ds.to_string();
    for g in &parts[..parts.len().saturating_sub(1)] {
        s.push_str(&format!(".groups[{}]", py_str(g)));
    }
    s.push_str(&format!(
        ".variables[{}]",
        py_str(parts.last().unwrap_or(&""))
    ));
    s
}

/// A float as Python reads it back exactly.
fn num(x: f64) -> String {
    if x.is_nan() {
        "np.nan".into()
    } else if x.is_infinite() {
        if x > 0.0 {
            "np.inf".into()
        } else {
            "-np.inf".into()
        }
    } else {
        format!("{x:?}")
    }
}

fn floats(v: &[f64]) -> String {
    let items: Vec<String> = v.iter().map(|x| num(*x)).collect();
    wrap_list(&items)
}

fn wrap_list(items: &[String]) -> String {
    let mut out = String::from("[");
    let mut line = 0;
    for (i, it) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
            line += 2;
        }
        if line + it.len() > 88 {
            out.push_str("\n    ");
            line = 4;
        }
        out.push_str(it);
        line += it.len();
    }
    out.push(']');
    out
}

/// A name usable in Python made from `s`.
fn ident(s: &str) -> String {
    let mut o: String = s
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    while o.contains("__") {
        o = o.replace("__", "_");
    }
    let o = o.trim_matches('_').to_string();
    if o.is_empty() || o.starts_with(|c: char| c.is_ascii_digit()) {
        format!("v_{o}")
    } else {
        o
    }
}

fn kind_of(phys: AxisPhys) -> &'static str {
    match phys {
        AxisPhys::Longitude => "lon",
        AxisPhys::Latitude => "lat",
        AxisPhys::Length => "length",
        _ => "other",
    }
}

fn reduction_name(k: Reduction) -> &'static str {
    match k {
        Reduction::Integral => "integral",
        k => k.name(),
    }
}

struct Gen<'a> {
    s: &'a DerivedSource,
    ds: String,
    prefix: String,
    /// Module-level code: positions, other files, then the steps.
    pre: Vec<String>,
    body: Vec<String>,
    helpers: BTreeMap<String, String>,
    /// Derived path -> its function.
    funcs: HashMap<String, String>,
    names: HashSet<String>,
    /// (variable, dimension index) -> the Python name of its positions.
    positions: HashMap<(String, usize), String>,
    others: HashMap<String, String>,
    /// The code uses `R`, the planet radius (only on longitude/latitude).
    uses_r: bool,
}

impl Gen<'_> {
    /// Helpers for derivatives in metres on longitude/latitude.
    fn sphere(&mut self) {
        self.need("fd");
        self.need("sphere");
        self.uses_r = true;
    }

    fn need(&mut self, name: &str) {
        self.helpers
            .entry(name.to_string())
            .or_insert_with(|| helper_text(name).to_string());
    }

    fn fresh(&mut self, base: &str) -> String {
        let base = format!("{}{}", self.prefix, ident(base));
        let mut name = base.clone();
        let mut k = 2;
        while !self.names.insert(name.clone()) {
            name = format!("{base}_{k}");
            k += 1;
        }
        name
    }

    fn short(path: &str) -> String {
        let n = path.rsplit('/').next().unwrap_or(path);
        if n.starts_with("__firstlook") {
            "step".into()
        } else {
            n.to_string()
        }
    }

    /// A handle on another file, opened once.
    fn other(&mut self, file: &str) -> String {
        if let Some(h) = self.others.get(file) {
            return h.clone();
        }
        let full = match self.s.location() {
            Location::Local(p) if !std::path::Path::new(file).is_absolute() => p
                .parent()
                .map(|d| d.join(file).display().to_string())
                .unwrap_or_else(|| file.to_string()),
            _ => file.to_string(),
        };
        let h = self.fresh(&format!("ds_{}", Self::short(file).replace('.', "_")));
        self.pre
            .push(format!("{h} = netCDF4.Dataset({})", py_str(&full)));
        self.others.insert(file.to_string(), h.clone());
        h
    }

    /// Python text evaluating to `path`'s values (NaN for missing) for the
    /// selection `sel`.
    fn value(&mut self, file: Option<&str>, path: &str) -> Result<String> {
        match file {
            Some(f) => {
                let h = self.other(f);
                Ok(format!("_read({}, sel)", access(&h, path)))
            }
            None if self.s.derived_entry(path).is_none() => {
                Ok(format!("_read({}, sel)", access(&self.ds, path)))
            }
            None => Ok(format!("{}(sel)", self.func(path)?)),
        }
    }

    /// Positions along dimension `i` of `path` as FirstLook differentiates
    /// along them (radians on longitude and latitude, metres, pascals,
    /// the time unit, …): read from the file where they are a multiple of
    /// the coordinate, else written out.
    fn pos(&mut self, path: &str, i: usize) -> Result<(String, AxisGeom)> {
        let g = self.s.geom_of(path)?;
        let ax = g
            .get(i)
            .cloned()
            .ok_or_else(|| Error::Other("no such dimension".into()))?;
        if let Some(n) = self.positions.get(&(path.to_string(), i)) {
            return Ok((n.clone(), ax));
        }
        let meta = self.s.meta_hidden();
        let var = self.s.variable_of(path)?;
        let cf = VarCf::analyze(&meta, &var);
        let dc = cf.dims.get(i);
        let text = match (ax.phys, dc.and_then(|d| d.var.clone())) {
            (AxisPhys::Index, _) => format!("np.arange({}, dtype=np.float64)", ax.len()),
            (_, Some(cpath)) if self.s.derived_entry(&cpath).is_none() => {
                let coord = crate::coords::read_coord(self.s, &meta, dc.unwrap())?;
                let raw: Vec<f64> = coord.values.map(|v| v.to_vec()).unwrap_or_default();
                let read = format!(
                    "np.ma.filled(np.ma.asarray({}[:], dtype=np.float64), np.nan)",
                    access(&self.ds, &cpath)
                );
                match ax.phys {
                    AxisPhys::Longitude | AxisPhys::Latitude => format!("np.deg2rad({read})"),
                    _ => match linear_factor(&raw, &ax.pos) {
                        Some(1.0) => read,
                        Some(f) => format!("{read} * {}", num(f)),
                        None => format!("np.array({})", floats(&ax.pos)),
                    },
                }
            }
            _ => format!("np.array({})", floats(&ax.pos)),
        };
        let name = self.fresh(&format!("pos_{}", ax.dim));
        self.pre.push(format!("{name} = {text}"));
        self.positions.insert((path.to_string(), i), name.clone());
        Ok((name, ax))
    }

    fn dim_index(&self, path: &str, dim: &str) -> Result<usize> {
        self.s
            .variable_of(path)?
            .dims
            .iter()
            .position(|d| d.name == dim)
            .ok_or_else(|| Error::Other(format!("no dimension {dim}")))
    }

    /// The latitude axis of `path` (for metric terms), as
    /// `(axis, "_sl(positions, sel, dim)")`.
    fn lat(&mut self, path: &str) -> Result<Option<(usize, String)>> {
        let g = self.s.geom_of(path)?;
        match g.iter().position(|a| a.phys == AxisPhys::Latitude) {
            Some(y) => {
                let (p, ax) = self.pos(path, y)?;
                Ok(Some((y, format!("_sl({p}, sel, {})", py_str(&ax.dim)))))
            }
            None => Ok(None),
        }
    }

    /// `_dphys(...)` of `f` (Python text) along dimension `d` of `path`.
    fn dphys(&mut self, f: &str, path: &str, d: usize, order: u8, acc: u8) -> Result<String> {
        self.need("fd");
        let (p, ax) = self.pos(path, d)?;
        let period = ax.period.map(num).unwrap_or("None".into());
        if !matches!(ax.phys, AxisPhys::Longitude | AxisPhys::Latitude) {
            // Not on the sphere: the coordinate's own units.
            return Ok(format!("_deriv({f}, {d}, {p}, {order}, {acc}, {period})"));
        }
        self.sphere();
        let (lat_axis, lat) = match self.lat(path)? {
            Some((y, l)) => (y.to_string(), l),
            None => ("None".into(), "None".into()),
        };
        Ok(format!(
            "_dphys({f}, {d}, {p}, {order}, {acc}, {period}, {}, {lat_axis}, {lat})",
            py_str(kind_of(ax.phys)),
        ))
    }

    fn mesh_check(&self, inputs: &[&str]) -> Result<()> {
        for i in inputs {
            if self.s.on_mesh(i)? {
                return Err(Error::Other(
                    "derivatives on a curvilinear or unstructured mesh are not in the Python export"
                        .into(),
                ));
            }
        }
        Ok(())
    }

    /// The function computing derived variable `path`.
    fn func(&mut self, path: &str) -> Result<String> {
        if let Some(f) = self.funcs.get(path) {
            return Ok(f.clone());
        }
        let d = self
            .s
            .derived_entry(path)
            .ok_or_else(|| Error::NoSuchVariable(path.into()))?;
        let (spec, var) = d;
        let mut lines: Vec<String> = Vec::new();
        let base_name = match &spec.op {
            _ if !spec.name.starts_with("__firstlook") => spec.name.clone(),
            Op::Derivative { var, steps, .. } => format!(
                "d{}_{}",
                steps
                    .iter()
                    .map(|s| s.dim.as_str())
                    .collect::<Vec<_>>()
                    .join("_"),
                Self::short(var)
            ),
            Op::Gradient { var, y, .. } => {
                format!("grad_{}_{}", if *y { "y" } else { "x" }, Self::short(var))
            }
            Op::GradientMagnitude { var, .. } => format!("gradmag_{}", Self::short(var)),
            Op::Divergence { u, .. } => format!("div_{}", Self::short(u)),
            Op::Vorticity { u, .. } | Op::Curl { u, .. } => format!("vort_{}", Self::short(u)),
            Op::Mean { var, dim, .. } => format!("mean_{}_{dim}", Self::short(var)),
            Op::Reduce { var, dim, kind, .. } => {
                format!("{}_{}_{dim}", kind.name(), Self::short(var))
            }
            Op::Anomaly { var, dim, .. } => format!("anom_{}_{dim}", Self::short(var)),
            _ => "step".into(),
        };
        let name = self.fresh(&format!("compute_{base_name}"));
        // Reserve the name before the inputs (a variable is defined once).
        self.funcs.insert(path.to_string(), name.clone());
        let mesh = |g: &mut Self, v: &[&str]| g.mesh_check(v);
        match &spec.op {
            Op::Derivative {
                var: input,
                steps,
                method,
                accuracy,
            } => {
                if !matches!(method, Method::FiniteDifference) {
                    return Err(Error::Other(
                        "spectral derivatives are not in the Python export".into(),
                    ));
                }
                lines.push(format!("f = {}", self.value(None, input)?));
                for st in steps {
                    let d = self.dim_index(path, &st.dim)?;
                    let e = self.dphys("f", path, d, st.order, *accuracy)?;
                    lines.push(format!("f = {e}"));
                }
                lines.push("return f".into());
            }
            Op::Gradient {
                var: input,
                axes,
                y,
                accuracy,
            } => {
                mesh(self, &[input])?;
                let d = self.dim_index(path, if *y { &axes.y } else { &axes.x })?;
                let v = self.value(None, input)?;
                lines.push(format!("return {}", self.dphys(&v, path, d, 1, *accuracy)?));
            }
            Op::GradientMagnitude {
                var: input,
                axes,
                accuracy,
            } => {
                mesh(self, &[input])?;
                lines.push(format!("f = {}", self.value(None, input)?));
                let x = self.dim_index(path, &axes.x)?;
                let y = self.dim_index(path, &axes.y)?;
                lines.push(format!(
                    "return np.hypot({}, {})",
                    self.dphys("f", path, x, 1, *accuracy)?,
                    self.dphys("f", path, y, 1, *accuracy)?
                ));
            }
            Op::Divergence {
                u,
                v,
                axes,
                accuracy,
            }
            | Op::Vorticity {
                u,
                v,
                axes,
                accuracy,
            } => {
                mesh(self, &[u, v])?;
                let vort = matches!(spec.op, Op::Vorticity { .. });
                let e = self.div_or_vort(path, u, v, &axes.x, &axes.y, vort, *accuracy)?;
                lines.extend(e);
            }
            Op::Curl {
                u,
                v,
                w,
                axes,
                component,
                accuracy,
            } => {
                mesh(self, &[u, v, w])?;
                let acc = *accuracy;
                let z = axes.z.clone().unwrap_or_default();
                match component {
                    Component::Z => {
                        lines.extend(self.div_or_vort(path, u, v, &axes.x, &axes.y, true, acc)?)
                    }
                    Component::X | Component::Y => {
                        let (a, ad, b, bd) = if *component == Component::X {
                            (w, &axes.y, v, &z)
                        } else {
                            (u, &z, w, &axes.x)
                        };
                        let (ai, bi) = (self.dim_index(path, ad)?, self.dim_index(path, bd)?);
                        let fa = self.value(None, a)?;
                        let fb = self.value(None, b)?;
                        lines.push(format!(
                            "return {} - {}",
                            self.dphys(&fa, path, ai, 1, acc)?,
                            self.dphys(&fb, path, bi, 1, acc)?
                        ));
                    }
                }
            }
            Op::Mean {
                var: input,
                dim,
                range,
            }
            | Op::Anomaly {
                var: input,
                dim,
                range,
            } => {
                self.need("reduce");
                let d = self.dim_index(input, dim)?;
                let len = self.s.variable_of(input)?.dims[d].len;
                let (a, b) = range.unwrap_or((0, len));
                lines.push(format!("f = {}", self.value(None, input)?));
                let mean = format!("_reduce(_take(f, {d}, {a}, {b}), {d}, \"mean\")");
                if matches!(spec.op, Op::Mean { .. }) {
                    lines.push(format!("return {mean}"));
                } else {
                    lines.push(format!("return f - {mean}"));
                }
            }
            Op::Reduce {
                var: input,
                dim,
                kind,
                range,
            } => {
                self.need("reduce");
                let d = self.dim_index(input, dim)?;
                let len = self.s.variable_of(input)?.dims[d].len;
                let (a, b) = range.unwrap_or((0, len));
                lines.push(format!(
                    "f = _take({}, {d}, {a}, {b})",
                    self.value(None, input)?
                ));
                if *kind == Reduction::Integral {
                    let (p, ax) = self.pos(input, d)?;
                    lines.push(format!(
                        "r = _reduce(f, {d}, \"integral\", _wrapped({p}, {a}, {b}, {}))",
                        ax.period.map(num).unwrap_or("None".into())
                    ));
                    if matches!(ax.phys, AxisPhys::Longitude | AxisPhys::Latitude) {
                        self.uses_r = true;
                    }
                    match ax.phys {
                        AxisPhys::Latitude => lines.push("r = r * R".into()),
                        AxisPhys::Longitude => match self.lat(input)? {
                            Some((y, lat)) => {
                                self.need("fd");
                                lines
                                    .push(format!("r = r * _along(R * np.cos({lat}), {y}, r.ndim)"))
                            }
                            None => lines.push("r = r * R".into()),
                        },
                        _ => {}
                    }
                    lines.push("return r".into());
                } else {
                    lines.push(format!(
                        "return _reduce(f, {d}, {})",
                        py_str(reduction_name(*kind))
                    ));
                }
            }
            Op::Difference { a, b } => {
                let va = self.value(a.file.as_deref(), &a.var)?;
                let vb = self.value(b.file.as_deref(), &b.var)?;
                lines.push(format!("return {va} - {vb}"));
            }
            Op::Convert {
                var: input,
                scale,
                offset,
                ..
            } => {
                lines.push(format!(
                    "return {} * {} + {}",
                    self.value(None, input)?,
                    num(*scale),
                    num(*offset)
                ));
            }
            Op::Section {
                var: input,
                x_dim,
                y_dim,
                a,
                b,
                n,
            } => {
                self.need("section");
                let (x, y) = (self.dim_index(input, x_dim)?, self.dim_index(input, y_dim)?);
                lines.push(format!(
                    "return _section({}, {x}, {y}, ({}, {}), ({}, {}), {n})",
                    self.value(None, input)?,
                    num(a[0]),
                    num(a[1]),
                    num(b[0]),
                    num(b[1])
                ));
            }
            Op::SectionDistance {
                var: input,
                x_dim,
                y_dim,
                a,
                b,
                n,
            } => {
                self.need("distance");
                let (x, y) = (self.dim_index(input, x_dim)?, self.dim_index(input, y_dim)?);
                let (px, gx) = self.pos(input, x)?;
                let (py, gy) = self.pos(input, y)?;
                if [gx.phys, gy.phys].contains(&AxisPhys::Longitude)
                    && [gx.phys, gy.phys].contains(&AxisPhys::Latitude)
                {
                    self.uses_r = true;
                }
                lines.push(format!(
                    "return _section_distance({px}, {}, {py}, {}, ({}, {}), ({}, {}), {n})",
                    py_str(kind_of(gx.phys)),
                    py_str(kind_of(gy.phys)),
                    num(a[0]),
                    num(a[1]),
                    num(b[0]),
                    num(b[1])
                ));
            }
            Op::Expr { .. } => lines.extend(self.expr(path)?),
        }
        let mut text = String::from("@_cached\n");
        text.push_str(&format!("def {name}(sel):\n"));
        if let Some(src) = var
            .attr(super::DERIVED_ATTR)
            .and_then(|a| a.as_str().map(str::to_string))
        {
            text.push_str("    # FirstLook: ");
            text.push_str(&src.trim().replace('\n', "\n    #   "));
            text.push('\n');
        } else {
            text.push_str(&format!("    # FirstLook: {}\n", describe(&spec.op)));
        }
        for l in lines {
            for part in l.lines() {
                text.push_str("    ");
                text.push_str(part);
                text.push('\n');
            }
        }
        self.body.push(text);
        Ok(name)
    }

    #[allow(clippy::too_many_arguments)]
    fn div_or_vort(
        &mut self,
        path: &str,
        u: &str,
        v: &str,
        xd: &str,
        yd: &str,
        vort: bool,
        acc: u8,
    ) -> Result<Vec<String>> {
        let (x, y) = (self.dim_index(path, xd)?, self.dim_index(path, yd)?);
        let g = self.s.geom_of(path)?;
        let (along_x, along_y) = if vort { (v, u) } else { (u, v) };
        let fx = self.value(None, along_x)?;
        let fy = self.value(None, along_y)?;
        if g[x].phys == AxisPhys::Longitude && g[y].phys == AxisPhys::Latitude {
            self.sphere();
            self.need("divvort");
            let (px, ax) = self.pos(path, x)?;
            let (py, ay) = self.pos(path, y)?;
            Ok(vec![format!(
                "return _div_vort({fx}, {fy}, {x}, {y}, {px}, {py}, {acc}, {}, {}, _sl({py}, sel, {}), {})",
                ax.period.map(num).unwrap_or("None".into()),
                ay.period.map(num).unwrap_or("None".into()),
                py_str(&ay.dim),
                if vort { "True" } else { "False" }
            )])
        } else {
            let a = self.dphys(&fx, path, x, 1, acc)?;
            let b = self.dphys(&fy, path, y, 1, acc)?;
            Ok(vec![format!(
                "return {a} {} {b}",
                if vort { "-" } else { "+" }
            )])
        }
    }

    fn expr(&mut self, path: &str) -> Result<Vec<String>> {
        let p = self
            .s
            .prepared(path)
            .ok_or_else(|| Error::Other(format!("{path} is not ready")))?;
        let rank = p.c.dims.len();
        let mut lines = Vec::new();
        let mut leaf_names = Vec::new();
        for (i, (l, maps)) in p.c.leaves.iter().zip(&p.maps).enumerate() {
            let v = self.value(l.file.as_deref(), &l.path)?;
            let name = {
                let n = ident(&Self::short(&l.path));
                // A step: named after what it computes.
                let n = match v.strip_suffix("(sel)") {
                    Some(f) if n == "step" => f
                        .trim_start_matches(&self.prefix)
                        .trim_start_matches("compute_")
                        .to_string(),
                    _ => n,
                };
                let n = if n == "step" || n.is_empty() {
                    format!("x{i}")
                } else {
                    n
                };
                let mut n = n;
                while leaf_names.contains(&n) || ["f", "r", "sel", "np", "R"].contains(&n.as_str())
                {
                    n = format!("{n}_{i}");
                }
                n
            };
            let at: Vec<String> = maps
                .iter()
                .map(|m| match m {
                    Map::Direct(r) | Map::Interp(r, _) => r.to_string(),
                    Map::Broadcast => "None".into(),
                })
                .collect();
            let tables: Vec<String> = maps
                .iter()
                .enumerate()
                .filter_map(|(j, m)| match m {
                    Map::Interp(_, t) => {
                        let i0: Vec<String> =
                            t.iter().map(|e| e.map_or(0, |x| x.0).to_string()).collect();
                        let i1: Vec<String> =
                            t.iter().map(|e| e.map_or(0, |x| x.1).to_string()).collect();
                        let w: Vec<f64> = t.iter().map(|e| e.map_or(0.0, |x| x.2)).collect();
                        let none: Vec<String> = t
                            .iter()
                            .map(|e| if e.is_none() { "True" } else { "False" }.to_string())
                            .collect();
                        Some(format!(
                            "({j}, {}, {}, {}, {})",
                            wrap_list(&i0),
                            wrap_list(&i1),
                            floats(&w),
                            wrap_list(&none)
                        ))
                    }
                    _ => None,
                })
                .collect();
            self.need("put");
            let v = if tables.is_empty() {
                v
            } else {
                self.need("align");
                self.need("fd");
                format!("_align({v}, [{}])", tables.join(", "))
            };
            lines.push(format!("{name} = _put({v}, [{}], {rank})", at.join(", ")));
            leaf_names.push(name);
        }
        let e = self.ir(&p.c.ir, &leaf_names);
        lines.push(format!("return {e}"));
        Ok(lines)
    }

    fn ir(&mut self, ir: &super::expr::Ir, leaves: &[String]) -> String {
        use super::expr::{F, Ir};
        match ir {
            Ir::Num(x) => num(*x),
            Ir::Leaf(i) => leaves[*i].clone(),
            Ir::Call(f, args) => {
                let a: Vec<String> = args.iter().map(|x| self.ir(x, leaves)).collect();
                let bin = |op: &str| format!("({} {op} {})", a[0], a[1]);
                let call = |name: &str| format!("{name}({})", a.join(", "));
                let cmp = |g: &mut Self, op: &str| {
                    g.need("elementwise");
                    format!("_bool({} {op} {}, {}, {})", a[0], a[1], a[0], a[1])
                };
                match f {
                    F::Neg => format!("(-{})", a[0]),
                    F::Add => bin("+"),
                    F::Sub => bin("-"),
                    F::Mul => bin("*"),
                    F::Div => bin("/"),
                    F::Mod => format!("({0} - {1} * np.floor({0} / {1}))", a[0], a[1]),
                    F::Pow => format!("np.power({}, {})", a[0], a[1]),
                    F::Eq => cmp(self, "=="),
                    F::Ne => cmp(self, "!="),
                    F::Lt => cmp(self, "<"),
                    F::Le => cmp(self, "<="),
                    F::Gt => cmp(self, ">"),
                    F::Ge => cmp(self, ">="),
                    F::And => {
                        self.need("elementwise");
                        format!("_bool(({0} != 0) & ({1} != 0), {0}, {1})", a[0], a[1])
                    }
                    F::Or => {
                        self.need("elementwise");
                        format!("_bool(({0} != 0) | ({1} != 0), {0}, {1})", a[0], a[1])
                    }
                    F::Not => {
                        self.need("elementwise");
                        format!("_bool({0} == 0, {0})", a[0])
                    }
                    F::Abs => call("np.abs"),
                    F::Sqrt => call("np.sqrt"),
                    F::Exp => call("np.exp"),
                    F::Log => call("np.log"),
                    F::Log10 => call("np.log10"),
                    F::Log2 => call("np.log2"),
                    F::Sin => call("np.sin"),
                    F::Cos => call("np.cos"),
                    F::Tan => call("np.tan"),
                    F::Asin => call("np.arcsin"),
                    F::Acos => call("np.arccos"),
                    F::Atan => call("np.arctan"),
                    F::Sinh => call("np.sinh"),
                    F::Cosh => call("np.cosh"),
                    F::Tanh => call("np.tanh"),
                    F::Atan2 => call("np.arctan2"),
                    F::Hypot => call("np.hypot"),
                    F::Min => call("np.minimum"),
                    F::Max => call("np.maximum"),
                    F::Clip => format!("np.minimum(np.maximum({}, {}), {})", a[0], a[1], a[2]),
                    F::Where => {
                        self.need("elementwise");
                        call("_where")
                    }
                    F::Floor => call("np.floor"),
                    F::Ceil => call("np.ceil"),
                    F::Round => {
                        self.need("elementwise");
                        call("_round")
                    }
                    F::Sign => call("np.sign"),
                    F::IsNan => format!("np.isnan({}).astype(np.float64)", a[0]),
                    F::FillNan => format!("np.where(np.isnan({0}), {1}, {0})", a[0], a[1]),
                    F::Scale(s) => format!("({} * {})", a[0], num(*s)),
                }
            }
        }
    }
}

/// `pos ≈ f · raw + c`: the factor, when it holds everywhere.
fn linear_factor(raw: &[f64], pos: &[f64]) -> Option<f64> {
    let n = raw.len();
    if n != pos.len() || n == 0 {
        return None;
    }
    if n == 1 {
        return Some(1.0);
    }
    let dr = raw[n - 1] - raw[0];
    if dr == 0.0 {
        return None;
    }
    let f = (pos[n - 1] - pos[0]) / dr;
    // A round factor (1, 1000, 100, 86400 / 3600, …) as written.
    let f = [
        1.0,
        0.001,
        0.01,
        1000.0,
        100.0,
        10000.0,
        1e5,
        101325.0,
        24.0,
        1.0 / 24.0,
    ]
    .into_iter()
    .chain([
        60.0,
        3600.0,
        86400.0,
        1.0 / 60.0,
        1.0 / 3600.0,
        1.0 / 86400.0,
    ])
    .find(|c| (c - f).abs() <= 1e-12 * f.abs())
    .unwrap_or(f);
    let scale = pos.iter().fold(0.0f64, |m, x| m.max(x.abs())).max(1e-300);
    let ok = raw
        .iter()
        .zip(pos)
        .all(|(r, p)| ((p - pos[0]) - f * (r - raw[0])).abs() <= 1e-9 * scale);
    ok.then_some(f)
}

fn describe(op: &Op) -> String {
    match op {
        Op::Derivative { var, steps, .. } => format!(
            "derivative of {var} along {}",
            steps
                .iter()
                .map(|s| format!("{} (order {})", s.dim, s.order))
                .collect::<Vec<_>>()
                .join(", then ")
        ),
        Op::Gradient { var, y, .. } => {
            format!(
                "gradient of {var}, {} component",
                if *y { "y" } else { "x" }
            )
        }
        Op::GradientMagnitude { var, .. } => format!("|gradient| of {var}"),
        Op::Divergence { u, v, .. } => format!("divergence of ({u}, {v})"),
        Op::Vorticity { u, v, .. } => format!("vorticity of ({u}, {v})"),
        Op::Curl {
            u, v, w, component, ..
        } => {
            format!("curl of ({u}, {v}, {w}), {component:?} component")
        }
        Op::Mean { var, dim, range } => format!("mean of {var} along {dim}{}", rng(*range)),
        Op::Anomaly { var, dim, range } => {
            format!("{var} minus its mean along {dim}{}", rng(*range))
        }
        Op::Reduce {
            var,
            dim,
            kind,
            range,
        } => format!("{} of {var} along {dim}{}", kind.name(), rng(*range)),
        Op::Difference { a, b } => format!("{} minus {}", a.var, b.var),
        Op::Convert { var, units, .. } => format!("{var} in {units}"),
        Op::Section { var, .. } => format!("{var} along a section"),
        Op::SectionDistance { .. } => "distance along a section".into(),
        Op::Expr { src, .. } => src.clone(),
    }
}

fn rng(r: Option<(usize, usize)>) -> String {
    r.map(|(a, b)| format!(" (indices {a} to {})", b - 1))
        .unwrap_or_default()
}

impl DerivedSource {
    /// Python computing derived variable `path` from the dataset open as
    /// `ds`; names it defines start with `prefix`.
    pub fn derived_python(&self, path: &str, ds: &str, prefix: &str) -> Result<PythonCode> {
        let (_, var) = self
            .derived_entry(path)
            .ok_or_else(|| Error::Other(format!("{path} is not a derived variable")))?;
        let mut g = Gen {
            s: self,
            ds: ds.to_string(),
            prefix: prefix.to_string(),
            pre: vec![],
            body: vec![],
            helpers: BTreeMap::new(),
            funcs: HashMap::new(),
            names: HashSet::new(),
            positions: HashMap::new(),
            others: HashMap::new(),
            uses_r: false,
        };
        g.need("read");
        let f = g.func(path)?;
        let free = self.free_dims(path)?;
        let object = g.fresh(&var.name);
        let dims: Vec<String> = var.dims.iter().map(|d| py_str(&d.name)).collect();
        let shape: Vec<String> = var.dims.iter().map(|d| d.len.to_string()).collect();
        let tuple = |v: &[String]| {
            if v.len() == 1 {
                format!("({},)", v[0])
            } else {
                format!("({})", v.join(", "))
            }
        };
        let free_text = if free.is_empty() {
            "set()".to_string()
        } else {
            format!(
                "{{{}}}",
                free.iter()
                    .map(|d| py_str(d))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        if g.uses_r {
            g.pre.insert(
                0,
                format!(
                    "R = {}  # planet radius (m), as set in FirstLook",
                    num(self.radius())
                ),
            );
        }
        let mut body = g.pre.join("\n");
        body.push_str("\n\n\n");
        body.push_str(&g.body.join("\n\n"));
        body.push_str(&format!(
            "\n\n{object} = Derived({f}, {}, {}, {free_text})\n",
            tuple(&dims),
            tuple(&shape)
        ));
        Ok(PythonCode {
            helpers: g.helpers.into_iter().collect(),
            body,
            object,
        })
    }

    /// Dimensions of `path` that no step works along (read only where
    /// indexed).
    fn free_dims(&self, path: &str) -> Result<Vec<String>> {
        let top = self.variable_of(path)?;
        let len: HashMap<String, usize> =
            top.dims.iter().map(|d| (d.name.clone(), d.len)).collect();
        let mut busy: HashSet<String> = HashSet::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut stack = vec![(None::<String>, path.to_string())];
        let mut far: Vec<(String, String)> = Vec::new();
        while let Some((file, p)) = stack.pop() {
            if !seen.insert(format!("{file:?}{p}")) {
                continue;
            }
            // Same name, different length: not the same dimension.
            let dims: Vec<(String, usize)> = match &file {
                None => self
                    .variable_of(&p)?
                    .dims
                    .iter()
                    .map(|d| (d.name.clone(), d.len))
                    .collect(),
                Some(_) => vec![],
            };
            for (n, l) in &dims {
                if len.get(n).is_some_and(|x| x != l) {
                    busy.insert(n.clone());
                }
            }
            if file.is_some() {
                continue;
            }
            let Some((spec, var)) = self.derived_entry(&p) else {
                continue;
            };
            let mut next: Vec<String> = Vec::new();
            let mut push = |v: &str| next.push(v.to_string());
            match &spec.op {
                Op::Derivative { var: i, steps, .. } => {
                    busy.extend(steps.iter().map(|s| s.dim.clone()));
                    push(i);
                }
                Op::Gradient {
                    var: i, axes, y, ..
                } => {
                    busy.insert(if *y { axes.y.clone() } else { axes.x.clone() });
                    push(i);
                }
                Op::GradientMagnitude { var: i, axes, .. } => {
                    busy.extend([axes.x.clone(), axes.y.clone()]);
                    push(i);
                }
                Op::Divergence { u, v, axes, .. } | Op::Vorticity { u, v, axes, .. } => {
                    busy.extend([axes.x.clone(), axes.y.clone()]);
                    push(u);
                    push(v);
                }
                Op::Curl { u, v, w, axes, .. } => {
                    busy.extend([axes.x.clone(), axes.y.clone()]);
                    busy.extend(axes.z.clone());
                    push(u);
                    push(v);
                    push(w);
                }
                Op::Mean { var: i, dim, .. }
                | Op::Anomaly { var: i, dim, .. }
                | Op::Reduce { var: i, dim, .. } => {
                    busy.insert(dim.clone());
                    push(i);
                }
                Op::Convert { var: i, .. } => push(i),
                Op::Difference { a, b } => {
                    for f in [a, b] {
                        match &f.file {
                            None => push(&f.var),
                            Some(file) => far.push((file.clone(), f.var.clone())),
                        }
                    }
                }
                Op::Section {
                    var: i,
                    x_dim,
                    y_dim,
                    ..
                }
                | Op::SectionDistance {
                    var: i,
                    x_dim,
                    y_dim,
                    ..
                } => {
                    busy.extend([x_dim.clone(), y_dim.clone()]);
                    busy.extend(var.dims.last().map(|d| d.name.clone()));
                    push(i);
                }
                Op::Expr { .. } => {
                    let prepared = self
                        .prepared(&p)
                        .ok_or_else(|| Error::Other(format!("{p} is not ready")))?;
                    for (l, maps) in prepared.c.leaves.iter().zip(&prepared.maps) {
                        for (j, m) in maps.iter().enumerate() {
                            let ln = &l.dims[j].name;
                            match m {
                                Map::Direct(r) if prepared.c.dims[*r].name == *ln => {}
                                Map::Direct(r) | Map::Interp(r, _) => {
                                    busy.insert(ln.clone());
                                    busy.insert(prepared.c.dims[*r].name.clone());
                                }
                                Map::Broadcast => {}
                            }
                        }
                        match &l.file {
                            None => push(&l.path),
                            Some(f) => far.push((f.clone(), l.path.clone())),
                        }
                    }
                }
            }
            stack.extend(next.into_iter().map(|p| (None, p)));
            stack.extend(far.drain(..).map(|(f, p)| (Some(f), p)));
        }
        Ok(top
            .dims
            .iter()
            .map(|d| d.name.clone())
            .filter(|n| !busy.contains(n))
            .collect())
    }
}
