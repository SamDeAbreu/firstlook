//! Python (netCDF4 + numpy) that computes a derived variable the way
//! FirstLook does: the same finite differences (Fornberg weights, the same
//! one-sided stencils at edges and around missing values), the same metric
//! terms on the sphere, the same reductions and the same alignment of grids.
//!
//! The code is a `FirstLook` class (reading at chosen steps, operators on
//! arrays that know their dimensions) and one short function per derived
//! variable written with it. Each read takes only the steps it needs: a map
//! of one time step reads that step, a time derivative the few steps around.

use super::geometry::{AxisGeom, AxisPhys};
use super::source::{DerivedSource, Map};
use super::{Component, Method, Op};
use crate::cf::{AxisKind, VarCf};
use crate::error::{Error, Result};
use crate::source::{DataSource, Location};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Python for one derived variable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PythonCode {
    /// Helper code, by name (the same name always has the same text).
    pub helpers: Vec<(String, String)>,
    /// Code defining the grid and [`Self::object`] from the open dataset.
    pub body: String,
    /// The function computing the variable: `object(FirstLook(ds, grid, time=0))`.
    pub object: String,
    /// The name of the grid [`Self::body`] defines.
    pub grid: String,
    /// The variable's dimensions, in order.
    pub dims: Vec<String>,
}

impl PythonCode {
    /// The variable as an object indexed like a netCDF4 variable, from the
    /// dataset open as `ds`.
    pub fn indexed(&self, ds: &str) -> String {
        format!(
            "FirstLook({ds}, {}).var({}, {})",
            self.grid,
            self.object,
            tuple(&self.dims.iter().map(|d| py_str(d)).collect::<Vec<_>>())
        )
    }
}

/// The helper classes (`firstlook.py`), with the parts for longitude and
/// latitude only when `sphere`.
const CLASS: &str = include_str!("firstlook.py");

/// Name of the helper code: the sphere's version stands in for the other.
pub const HELPER_FLAT: &str = "firstlook";
pub const HELPER_SPHERE: &str = "firstlook+sphere";

fn class_text(sphere: bool) -> String {
    let mut out = String::new();
    let mut keep = true;
    for line in CLASS.lines() {
        match line.trim() {
            "#> sphere" => keep = sphere,
            "#> flat" => keep = !sphere,
            "#> end" => keep = true,
            _ if keep => {
                out.push_str(line);
                out.push('\n');
            }
            _ => {}
        }
    }
    out
}

fn tuple(v: &[String]) -> String {
    if v.len() == 1 {
        format!("({},)", v[0])
    } else {
        format!("({})", v.join(", "))
    }
}

/// How much more than the selection a read takes along a dimension.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum W {
    /// Steps either side.
    Pad(usize),
    Whole,
    /// Indices `a..b` (beyond the ends on a periodic dimension).
    Range(isize, isize),
}

type Wide = BTreeMap<String, W>;

fn pad(w: &Wide, dim: &str, h: usize) -> Wide {
    let mut w = w.clone();
    if h == 0 {
        return w;
    }
    let e = match w.get(dim) {
        None => W::Pad(h),
        Some(W::Pad(k)) => W::Pad(k + h),
        Some(W::Whole) => W::Whole,
        Some(W::Range(a, b)) => W::Range(a - h as isize, b + h as isize),
    };
    w.insert(dim.to_string(), e);
    w
}

fn set(w: &Wide, dim: &str, e: W) -> Wide {
    let mut w = w.clone();
    w.insert(dim.to_string(), e);
    w
}

fn wide_text(w: &Wide) -> String {
    let items: Vec<String> = w
        .iter()
        .map(|(d, e)| {
            let v = match e {
                W::Pad(k) => k.to_string(),
                W::Whole => "None".into(),
                W::Range(a, b) => format!("({a}, {b})"),
            };
            format!("{}: {v}", py_str(d))
        })
        .collect();
    format!("{{{}}}", items.join(", "))
}

/// Steps either side a derivative needs (see `fd::halo`).
fn halo(order: u8, acc: u8) -> usize {
    super::fd::halo(order as usize, acc as usize)
}

/// `, n` and `, acc=a` where they are not the defaults.
fn d_args(order: u8, acc: u8) -> String {
    let mut s = String::new();
    if order != 1 {
        s.push_str(&format!(", {order}"));
    }
    if acc != 2 {
        s.push_str(&format!(", acc={acc}"));
    }
    s
}

const RESERVED: &[&str] = &[
    "fl",
    "np",
    "ds",
    "plt",
    "netCDF4",
    "warnings",
    "FirstLook",
    "Field",
    "and",
    "as",
    "assert",
    "async",
    "await",
    "break",
    "class",
    "continue",
    "def",
    "del",
    "elif",
    "else",
    "except",
    "finally",
    "for",
    "from",
    "global",
    "if",
    "import",
    "in",
    "is",
    "lambda",
    "nonlocal",
    "not",
    "or",
    "pass",
    "raise",
    "return",
    "try",
    "while",
    "with",
    "yield",
    "None",
    "True",
    "False",
];

struct Gen<'a> {
    s: &'a DerivedSource,
    ds: String,
    /// Module-level code: other files opened.
    pre: Vec<String>,
    /// Dimension -> `(kind, positions, period)` text.
    grid: Vec<(String, String)>,
    sphere: bool,
    lines: Vec<String>,
    locals: HashSet<String>,
    memo: HashMap<String, String>,
    others: HashMap<String, String>,
    names: HashSet<String>,
    prefix: String,
}

impl Gen<'_> {
    fn local(&mut self, base: &str) -> String {
        let mut b = ident(base);
        if RESERVED.contains(&b.as_str()) {
            b.push('_');
        }
        let mut name = b.clone();
        let mut k = 2;
        while !self.locals.insert(name.clone()) {
            name = format!("{b}_{k}");
            k += 1;
        }
        name
    }

    fn global(&mut self, base: &str) -> String {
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
        let h = self.global(&format!("ds_{}", Self::short(file).replace('.', "_")));
        self.pre
            .push(format!("{h} = netCDF4.Dataset({})", py_str(&full)));
        self.others.insert(file.to_string(), h.clone());
        h
    }

    /// Put `path`'s dimensions in the grid: kind, positions as FirstLook
    /// differentiates along them (radians on longitude and latitude, metres,
    /// pascals, the time unit, …) and period.
    fn axes(&mut self, path: &str) -> Result<()> {
        let Ok(g) = self.s.geom_of(path) else {
            return Ok(());
        };
        let var = self.s.variable_of(path)?;
        let meta = self.s.meta_hidden();
        let cf = VarCf::analyze(&meta, &var);
        let xy = self.s.axes_of(path).ok();
        for (i, ax) in g.iter().enumerate() {
            if self.grid.iter().any(|(d, _)| *d == ax.dim) {
                continue;
            }
            let kind = match ax.phys {
                AxisPhys::Longitude => "lon",
                AxisPhys::Latitude => "lat",
                _ => {
                    let ck = cf.dims.get(i).map(|d| d.kind);
                    match &xy {
                        Some(a) if a.x == ax.dim => "x",
                        Some(a) if a.y == ax.dim => "y",
                        _ if matches!(ck, Some(AxisKind::Vertical { .. })) => "z",
                        _ if matches!(ck, Some(AxisKind::Time)) => "t",
                        _ => "",
                    }
                }
            };
            if matches!(kind, "lon" | "lat") {
                self.sphere = true;
            }
            let pos = self.positions(&meta, &cf, i, ax)?;
            self.grid.push((
                ax.dim.clone(),
                format!(
                    "({}, {pos}, {})",
                    py_str(kind),
                    ax.period.map(num).unwrap_or("None".into())
                ),
            ));
        }
        Ok(())
    }

    /// Positions along dimension `i`: read from the file where they are a
    /// multiple of the coordinate, else written out.
    fn positions(
        &self,
        meta: &crate::DatasetMeta,
        cf: &VarCf,
        i: usize,
        ax: &AxisGeom,
    ) -> Result<String> {
        let dc = cf.dims.get(i);
        Ok(match (ax.phys, dc.and_then(|d| d.var.clone())) {
            (AxisPhys::Index, _) => format!("np.arange({})", ax.len()),
            (_, Some(cpath)) if self.s.derived_entry(&cpath).is_none() => {
                let coord = crate::coords::read_coord(self.s, meta, dc.unwrap())?;
                let raw: Vec<f64> = coord.values.map(|v| v.to_vec()).unwrap_or_default();
                let read = format!("{}[:]", access(&self.ds, &cpath));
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
        })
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

    /// The local holding `path`'s values (read, or computed), reading
    /// `wide` beyond the selection.
    fn value(&mut self, file: Option<&str>, path: &str, wide: &Wide) -> Result<String> {
        let key = format!("{file:?}|{path}|{wide:?}");
        if let Some(n) = self.memo.get(&key) {
            return Ok(n.clone());
        }
        let name = if file.is_some() || self.s.derived_entry(path).is_none() {
            if file.is_none() {
                self.axes(path)?;
            }
            let n = self.local(&Self::short(path));
            let mut args = vec![py_str(path.trim_start_matches('/'))];
            if !wide.is_empty() {
                args.push(format!("wide={}", wide_text(wide)));
            }
            if let Some(f) = file {
                args.push(format!("ds={}", self.other(f)));
            }
            self.lines
                .push(format!("{n} = fl.read({})", args.join(", ")));
            n
        } else {
            self.derived(path, wide)?
        };
        self.memo.insert(key, name.clone());
        Ok(name)
    }

    fn derived(&mut self, path: &str, wide: &Wide) -> Result<String> {
        let (spec, var) = self
            .s
            .derived_entry(path)
            .ok_or_else(|| Error::NoSuchVariable(path.into()))?;
        self.axes(path)?;
        let base = match &spec.op {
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
                format!("d{}_{}", if *y { "y" } else { "x" }, Self::short(var))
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
        let mut lines: Vec<String> = Vec::new();
        let e = match &spec.op {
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
                let mut w = wide.clone();
                for st in steps {
                    w = pad(&w, &st.dim, halo(st.order, *accuracy));
                }
                let mut e = self.value(None, input, &w)?;
                for st in steps {
                    e = format!(
                        "fl.d({e}, {}{})",
                        py_str(&st.dim),
                        d_args(st.order, *accuracy)
                    );
                }
                e
            }
            Op::Gradient {
                var: input,
                axes,
                y,
                accuracy,
            } => {
                self.mesh_check(&[input])?;
                let d = if *y { &axes.y } else { &axes.x };
                let f = self.value(None, input, &pad(wide, d, halo(1, *accuracy)))?;
                format!("fl.d({f}, {}{})", py_str(d), d_args(1, *accuracy))
            }
            Op::GradientMagnitude {
                var: input,
                axes,
                accuracy,
            } => {
                self.mesh_check(&[input])?;
                let h = halo(1, *accuracy);
                let f = self.value(None, input, &pad(&pad(wide, &axes.x, h), &axes.y, h))?;
                format!(
                    "fl.gradmag({f}, {}, {}{})",
                    py_str(&axes.x),
                    py_str(&axes.y),
                    d_args(1, *accuracy)
                )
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
                self.mesh_check(&[u, v])?;
                let h = halo(1, *accuracy);
                let w = pad(&pad(wide, &axes.x, h), &axes.y, h);
                let (fu, fv) = (self.value(None, u, &w)?, self.value(None, v, &w)?);
                format!(
                    "fl.{}({fu}, {fv}, {}, {}{})",
                    if matches!(spec.op, Op::Vorticity { .. }) {
                        "vort"
                    } else {
                        "div"
                    },
                    py_str(&axes.x),
                    py_str(&axes.y),
                    d_args(1, *accuracy)
                )
            }
            Op::Curl {
                u,
                v,
                w,
                axes,
                component,
                accuracy,
            } => {
                self.mesh_check(&[u, v, w])?;
                let (acc, h) = (*accuracy, halo(1, *accuracy));
                let z = axes.z.clone().unwrap_or_default();
                match component {
                    Component::Z => {
                        let wd = pad(&pad(wide, &axes.x, h), &axes.y, h);
                        let (fu, fv) = (self.value(None, u, &wd)?, self.value(None, v, &wd)?);
                        format!(
                            "fl.vort({fu}, {fv}, {}, {}{})",
                            py_str(&axes.x),
                            py_str(&axes.y),
                            d_args(1, acc)
                        )
                    }
                    Component::X | Component::Y => {
                        let (a, ad, b, bd) = if *component == Component::X {
                            (w, &axes.y, v, &z)
                        } else {
                            (u, &z, w, &axes.x)
                        };
                        let fa = self.value(None, a, &pad(wide, ad, h))?;
                        let fb = self.value(None, b, &pad(wide, bd, h))?;
                        format!(
                            "fl.d({fa}, {}{a2}) - fl.d({fb}, {}{a2})",
                            py_str(ad),
                            py_str(bd),
                            a2 = d_args(1, acc)
                        )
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
            }
            | Op::Reduce {
                var: input,
                dim,
                range,
                ..
            } => {
                let (w, r) = match range {
                    Some((a, b)) => (
                        set(wide, dim, W::Range(*a as isize, *b as isize)),
                        format!(", ({a}, {b})"),
                    ),
                    None => (set(wide, dim, W::Whole), String::new()),
                };
                let g = self.value(None, input, &w)?;
                match &spec.op {
                    Op::Mean { .. } => format!("fl.mean({g}, {}{r})", py_str(dim)),
                    Op::Anomaly { .. } => {
                        let f = self.value(None, input, wide)?;
                        format!("{f} - fl.mean({g}, {}{r})", py_str(dim))
                    }
                    Op::Reduce { kind, .. } => format!(
                        "fl.reduce({g}, {}, {}{r})",
                        py_str(dim),
                        py_str(kind.name())
                    ),
                    _ => unreachable!(),
                }
            }
            Op::Difference { a, b } => {
                let va = self.value(a.file.as_deref(), &a.var, wide)?;
                let vb = self.value(b.file.as_deref(), &b.var, wide)?;
                format!("{va} - {vb}")
            }
            Op::Convert {
                var: input,
                scale,
                offset,
                ..
            } => {
                let f = self.value(None, input, wide)?;
                format!("{f} * {} + {}", num(*scale), num(*offset))
            }
            Op::Section {
                var: input,
                x_dim,
                y_dim,
                a,
                b,
                n,
            } => {
                let line = var.dims.last().map(|d| d.name.clone()).unwrap_or_default();
                let mut w = wide.clone();
                w.remove(&line);
                let w = set(&set(&w, x_dim, W::Whole), y_dim, W::Whole);
                let f = self.value(None, input, &w)?;
                format!(
                    "fl.section({f}, {}, {}, ({}, {}), ({}, {}), {n}, {})",
                    py_str(x_dim),
                    py_str(y_dim),
                    num(a[0]),
                    num(a[1]),
                    num(b[0]),
                    num(b[1]),
                    py_str(&line)
                )
            }
            Op::SectionDistance {
                var: input,
                x_dim,
                y_dim,
                a,
                b,
                n,
            } => {
                self.axes(input)?;
                let g = self.s.geom_of(input)?;
                let metres = [x_dim, y_dim].iter().all(|d| {
                    g.iter()
                        .any(|ax| ax.dim == **d && ax.phys == AxisPhys::Length)
                });
                let line = var.dims.first().map(|d| d.name.clone()).unwrap_or_default();
                format!(
                    "fl.distance({}, {}, ({}, {}), ({}, {}), {n}, {}{})",
                    py_str(x_dim),
                    py_str(y_dim),
                    num(a[0]),
                    num(a[1]),
                    num(b[0]),
                    num(b[1]),
                    py_str(&line),
                    if metres { ", metres=True" } else { "" }
                )
            }
            Op::Expr { .. } => self.expr(path, wide, &mut lines)?,
        };
        self.lines.extend(lines);
        let name = self.local(&base);
        self.lines.push(format!("{name} = {e}"));
        Ok(name)
    }

    /// An expression's result, its leaves read into `lines` first.
    fn expr(&mut self, path: &str, wide: &Wide, lines: &mut Vec<String>) -> Result<String> {
        let p = self
            .s
            .prepared(path)
            .ok_or_else(|| Error::Other(format!("{path} is not ready")))?;
        let mut leaves = Vec::new();
        for (l, maps) in p.c.leaves.iter().zip(&p.maps) {
            let mut lw = Wide::new();
            let mut renames = Vec::new();
            let mut tables = Vec::new();
            for (j, m) in maps.iter().enumerate() {
                let ln = &l.dims[j].name;
                match m {
                    Map::Direct(r) => {
                        let rn = &p.c.dims[*r].name;
                        if rn == ln {
                            if let Some(e) = wide.get(rn) {
                                lw.insert(ln.clone(), e.clone());
                            }
                        } else {
                            lw.insert(ln.clone(), W::Whole);
                            renames.push((ln.clone(), rn.clone()));
                        }
                    }
                    Map::Interp(r, t) => {
                        lw.insert(ln.clone(), W::Whole);
                        let i0: Vec<String> =
                            t.iter().map(|e| e.map_or(0, |x| x.0).to_string()).collect();
                        let i1: Vec<String> =
                            t.iter().map(|e| e.map_or(0, |x| x.1).to_string()).collect();
                        let w: Vec<f64> = t.iter().map(|e| e.map_or(0.0, |x| x.2)).collect();
                        let none: Vec<String> = t
                            .iter()
                            .map(|e| if e.is_none() { "True" } else { "False" }.to_string())
                            .collect();
                        tables.push(format!(
                            "({}, {}, {}, {}, {}, {})",
                            py_str(ln),
                            py_str(&p.c.dims[*r].name),
                            wrap_list(&i0),
                            wrap_list(&i1),
                            floats(&w),
                            wrap_list(&none)
                        ));
                    }
                    Map::Broadcast => {}
                }
            }
            let v = self.value(l.file.as_deref(), &l.path, &lw)?;
            if tables.is_empty() && renames.is_empty() {
                leaves.push(v);
                continue;
            }
            let mut e = v.clone();
            if !tables.is_empty() {
                e = format!("fl.align({e}, [{}])", tables.join(", "));
            }
            for (a, b) in renames {
                e = format!("fl.rename({e}, {}, {})", py_str(&a), py_str(&b));
            }
            let n = self.local(&format!("{v}_on_grid"));
            lines.push(format!("{n} = {e}"));
            leaves.push(n);
        }
        Ok(strip_parens(&ir(&p.c.ir, &leaves)))
    }
}

/// `(a + b)` as `a + b`.
fn strip_parens(s: &str) -> String {
    let b = s.as_bytes();
    if b.first() == Some(&b'(') && b.last() == Some(&b')') {
        let mut depth = 0;
        for (i, c) in b.iter().enumerate() {
            match c {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 && i + 1 < b.len() {
                        return s.to_string();
                    }
                }
                _ => {}
            }
        }
        return s[1..s.len() - 1].to_string();
    }
    s.to_string()
}

fn ir(e: &super::expr::Ir, leaves: &[String]) -> String {
    use super::expr::{F, Ir};
    match e {
        Ir::Num(x) => num(*x),
        Ir::Leaf(i) => leaves[*i].clone(),
        Ir::Call(f, args) => {
            let a: Vec<String> = args.iter().map(|x| ir(x, leaves)).collect();
            let bin = |op: &str| format!("({} {op} {})", a[0], a[1]);
            let call = |name: &str| format!("{name}({})", a.join(", "));
            let cmp = |op: &str| format!("fl.boolean({} {op} {}, {}, {})", a[0], a[1], a[0], a[1]);
            match f {
                F::Neg => format!("(-{})", a[0]),
                F::Add => bin("+"),
                F::Sub => bin("-"),
                F::Mul => bin("*"),
                F::Div => bin("/"),
                F::Mod => format!("({0} - {1} * np.floor({0} / {1}))", a[0], a[1]),
                F::Pow => format!("np.power({}, {})", a[0], a[1]),
                F::Eq => cmp("=="),
                F::Ne => cmp("!="),
                F::Lt => cmp("<"),
                F::Le => cmp("<="),
                F::Gt => cmp(">"),
                F::Ge => cmp(">="),
                F::And => format!("fl.boolean(({0} != 0) & ({1} != 0), {0}, {1})", a[0], a[1]),
                F::Or => format!("fl.boolean(({0} != 0) | ({1} != 0), {0}, {1})", a[0], a[1]),
                F::Not => format!("fl.boolean({0} == 0, {0})", a[0]),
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
                F::Where => call("fl.where"),
                F::Floor => call("np.floor"),
                F::Ceil => call("np.ceil"),
                F::Round => call("fl.round"),
                F::Sign => call("np.sign"),
                F::IsNan => format!("(np.isnan({}) * 1.0)", a[0]),
                F::FillNan => call("fl.fillnan"),
                F::Scale(s) => format!("({} * {})", a[0], num(*s)),
            }
        }
    }
}

impl DerivedSource {
    /// Python computing derived variable `path` from the dataset open as
    /// `ds`; names it defines start with `prefix`.
    pub fn derived_python(&self, path: &str, ds: &str, prefix: &str) -> Result<PythonCode> {
        let (spec, var) = self
            .derived_entry(path)
            .ok_or_else(|| Error::Other(format!("{path} is not a derived variable")))?;
        let mut g = Gen {
            s: self,
            ds: ds.to_string(),
            pre: vec![],
            grid: vec![],
            sphere: false,
            lines: vec![],
            locals: HashSet::new(),
            memo: HashMap::new(),
            others: HashMap::new(),
            names: HashSet::new(),
            prefix: prefix.to_string(),
        };
        let r = g.value(None, path, &Wide::new())?;
        let object = g.global(&format!("compute_{}", var.name));
        let grid_name = g.global("grid");
        let dims: Vec<String> = var.dims.iter().map(|d| d.name.clone()).collect();
        let mut body = String::new();
        for l in &g.pre {
            body.push_str(l);
            body.push('\n');
        }
        body.push_str(&format!(
            "{grid_name} = {{  # dimension: (kind, positions, period)\n"
        ));
        if g.sphere {
            body.push_str(&format!(
                "    \"R\": {},  # planet radius (m), as set in FirstLook\n",
                num(self.radius())
            ));
        }
        for (d, e) in &g.grid {
            body.push_str(&format!("    {}: {e},\n", py_str(d)));
        }
        body.push_str("}\n\n\n");
        let doc = var
            .attr(super::DERIVED_ATTR)
            .and_then(|a| a.as_str().map(str::to_string))
            .unwrap_or_else(|| describe(&spec.op));
        let units = var.units().map(|u| format!("  [{u}]")).unwrap_or_default();
        body.push_str(&format!(
            "def {object}(fl):\n    \"\"\"{}{units}\"\"\"\n",
            doc.trim()
                .replace('\\', "\\\\")
                .replace("\"\"\"", "\\\"\\\"\\\"")
                .replace('\n', "\n    ")
        ));
        for l in &g.lines {
            body.push_str("    ");
            body.push_str(l);
            body.push('\n');
        }
        body.push_str(&format!(
            "    return fl.at({r}, {})\n",
            tuple(&dims.iter().map(|d| py_str(d)).collect::<Vec<_>>())
        ));
        let helper = if g.sphere { HELPER_SPHERE } else { HELPER_FLAT };
        Ok(PythonCode {
            helpers: vec![(helper.to_string(), class_text(g.sphere))],
            body,
            object,
            grid: grid_name,
            dims,
        })
    }
}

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

/// `ds.groups["a"]["b"]` for `/a/b`.
fn access(ds: &str, path: &str) -> String {
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let mut s = ds.to_string();
    for g in &parts[..parts.len().saturating_sub(1)] {
        s.push_str(&format!(".groups[{}]", py_str(g)));
    }
    s.push_str(&format!("[{}]", py_str(parts.last().unwrap_or(&""))));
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
