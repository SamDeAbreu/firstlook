//! [`DerivedSource`]: a data source with computed variables.
//!
//! Derived variables are evaluated for whatever region is asked for. Each
//! operator asks its inputs for the region it needs (the request plus a halo
//! along differentiated axes, wrapped around on periodic longitude), and
//! inputs are read through the shared block cache, so neighbouring tiles
//! reuse decoded chunks. Inputs may themselves be derived, so operators
//! compose: the anomaly of a vorticity, a unit conversion of a gradient.
//!
//! Derived variables return decoded values (NaN for missing), carry no
//! packing attributes, and keep the chunk shape of their input so blocks
//! line up.

use super::expr::{self, Bound, Compiled, DimSrc, Env, Helper, LeafRef, VarInfo};
use super::fd;
use super::geometry::{AxisGeom, AxisPhys, EARTH_RADIUS_M, axes_for};
use super::mesh_ops::MeshOps;
use super::spectral;
use super::units::{self, Units};
use super::{
    AlignDim, AlignHow, Axes, AxisMap, Component, DERIVED_ATTR, DerivedSpec, Field, Method, Op,
    Reduction, Step,
};
use crate::cf::{AxisKind, VarCf};
use crate::error::{Error, Result};
use crate::mesh::MeshSpec;
use crate::model::{
    AttrValue, Attribute, DType, DatasetMeta, Dimension, Storage, Variable, join_path, parent_path,
};
use crate::selection::Hyperslab;
use crate::source::{CancelToken, DataSource, Location, NdArray, SharedSource};
use crate::tiles::{BlockCache, block_shape, get_block};
use parking_lot::{Mutex, RwLock};
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, OnceLock};

/// Opens another file (by its path on the machine holding the data) for
/// differences between files.
pub type Resolver = Arc<dyn Fn(&str) -> Result<SharedSource> + Send + Sync>;

/// Indices to evaluate, per dimension. Indices along a periodic axis may lie
/// outside `0..len` (they wrap).
type Region = Vec<Vec<isize>>;

struct Derived {
    /// Definition order.
    seq: u64,
    spec: DerivedSpec,
    var: Variable,
    /// Internal helper (the mean behind an anomaly): not listed in metadata.
    hidden: bool,
    /// Hidden helper variables this one reads.
    helpers: Vec<String>,
}

struct State {
    derived: HashMap<String, Arc<Derived>>,
    meta: Arc<DatasetMeta>,
}

/// Wraps a source and adds derived variables to it.
pub struct DerivedSource {
    base: SharedSource,
    cache: Arc<BlockCache>,
    resolver: Option<Resolver>,
    /// Planet radius (m), as `f64` bits: sphere metric terms use it.
    radius: std::sync::atomic::AtomicU64,
    state: RwLock<State>,
    others: Mutex<HashMap<String, SharedSource>>,
    geoms: Mutex<HashMap<String, Arc<Vec<AxisGeom>>>>,
    /// Grid of each variable on a curvilinear or unstructured mesh.
    mesh_specs: Mutex<HashMap<String, Option<MeshSpec>>>,
    /// Least-squares stencils per grid, built once.
    mesh_ops: Mutex<HashMap<String, MeshSlot>>,
    /// Checked expressions, by the path of their variable.
    exprs: Mutex<HashMap<String, Arc<Prepared>>>,
    seq: std::sync::atomic::AtomicU64,
}

/// An expression ready to evaluate: how each leaf lines up with the result.
pub(super) struct Prepared {
    pub(super) c: Compiled,
    pub(super) maps: Vec<Vec<Map>>,
}

/// How one dimension of a leaf reaches the result.
pub(super) enum Map {
    /// The same positions as the result's dimension `r`.
    Direct(usize),
    /// Length 1 (a reduced dimension): broadcast.
    Broadcast,
    /// Interpolated onto the result's dimension `r`: per result index,
    /// `(i0, i1, w)`.
    Interp(usize, Arc<Vec<Option<(usize, usize, f64)>>>),
}

type MeshSlot = Arc<OnceLock<std::result::Result<Arc<MeshOps>, String>>>;

/// Horizontal operators that work on meshes.
#[derive(Clone, Copy)]
enum MeshOp {
    Grad { y: bool },
    GradMag,
    Div,
    Vort,
}

impl std::fmt::Debug for DerivedSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DerivedSource")
            .field("location", self.base.location())
            .finish()
    }
}

impl DerivedSource {
    pub fn new(base: SharedSource, cache: Arc<BlockCache>, resolver: Option<Resolver>) -> Self {
        let meta = base.metadata();
        DerivedSource {
            base,
            cache,
            resolver,
            radius: std::sync::atomic::AtomicU64::new(EARTH_RADIUS_M.to_bits()),
            state: RwLock::new(State {
                derived: HashMap::new(),
                meta,
            }),
            others: Mutex::new(HashMap::new()),
            geoms: Mutex::new(HashMap::new()),
            mesh_specs: Mutex::new(HashMap::new()),
            mesh_ops: Mutex::new(HashMap::new()),
            exprs: Mutex::new(HashMap::new()),
            seq: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// The mesh a variable lives on, if it is not a rectilinear grid.
    fn mesh_spec(&self, var: &Variable) -> Option<MeshSpec> {
        if let Some(m) = self.mesh_specs.lock().get(&var.path) {
            return m.clone();
        }
        let m = crate::mesh::detect(&self.meta_with_hidden(), var);
        self.mesh_specs.lock().insert(var.path.clone(), m.clone());
        m
    }

    fn mesh_ops(&self, spec: &MeshSpec, cancel: &CancelToken) -> Result<Arc<MeshOps>> {
        let key = format!("{spec:?}");
        let slot = self.mesh_ops.lock().entry(key).or_default().clone();
        slot.get_or_init(|| {
            let meta = self.base.metadata();
            crate::mesh::load(self.base.as_ref(), &meta, spec, usize::MAX, cancel)
                .map(|g| Arc::new(MeshOps::new(&g, self.radius())))
                .map_err(|e| e.to_string())
        })
        .clone()
        .map_err(Error::Other)
    }

    pub fn base(&self) -> &SharedSource {
        &self.base
    }

    /// Specs of the visible derived variables, in definition order, with
    /// the names they were given; companions defined automatically (a
    /// section's distance) are left out, since replaying their owner
    /// recreates them.
    pub fn specs(&self) -> Vec<DerivedSpec> {
        self.listed(0).into_iter().map(|(_, s)| s).collect()
    }

    /// Paths and specs (with their final names) of the visible derived
    /// variables defined at or after `seq`, in definition order.
    fn listed(&self, seq: u64) -> Vec<(String, DerivedSpec)> {
        let st = self.state.read();
        let mut v: Vec<_> = st
            .derived
            .values()
            .filter(|d| {
                !d.hidden && d.seq >= seq && !matches!(d.spec.op, Op::SectionDistance { .. })
            })
            .map(|d| {
                let mut s = d.spec.clone();
                s.name = d.var.name.clone();
                (d.seq, d.var.path.clone(), s)
            })
            .collect();
        v.sort_by_key(|(k, _, _)| *k);
        v.into_iter().map(|(_, p, s)| (p, s)).collect()
    }

    /// Change the definition of derived variable `path`. It keeps its name
    /// unless `spec` gives another. The variables defined after it are
    /// defined again, so those that read it follow the change. If anything
    /// fails, the previous definitions are restored and the error returned.
    /// Returns the variable and the paths whose values may have changed.
    pub fn redefine(&self, path: &str, spec: &DerivedSpec) -> Result<(Variable, Vec<String>)> {
        let seq = match self.derived(path) {
            Some(d) if !d.hidden && !matches!(d.spec.op, Op::SectionDistance { .. }) => d.seq,
            Some(_) => {
                return Err(Error::Other(format!(
                    "{path} follows the variable it belongs to and cannot be edited"
                )));
            }
            None => return Err(Error::NoSuchVariable(path.to_string())),
        };
        let tail = self.listed(seq);
        let mut new = spec.clone();
        // No name keeps the old one, unless an expression names itself
        // (`speed = …`): then that is the name.
        let names_itself = match &new.op {
            Op::Expr { src, .. } => expr::parse(src).is_ok_and(|p| p.name.is_some()),
            _ => false,
        };
        if new.name.trim().is_empty() && !names_itself {
            new.name = tail[0].1.name.clone();
        }
        // Later variables first: they may read earlier ones.
        let mut removed = vec![];
        for (p, s) in tail.iter().rev() {
            if let Err(e) = self.remove(p) {
                for s in removed.iter().rev() {
                    let _ = self.define(s);
                }
                return Err(e);
            }
            removed.push(s.clone());
        }
        let mut done: Vec<String> = vec![];
        let own = tail[0].1.name.clone();
        let mut attempt = || -> Result<Variable> {
            let v = self.define(&new).map_err(|e| match e {
                Error::NoSuchVariable(p) if p == path => {
                    Error::Other(format!("{own} cannot be defined from itself"))
                }
                e => e,
            })?;
            done.push(v.path.clone());
            for (_, s) in &tail[1..] {
                let w = self.define(s).map_err(|e| {
                    Error::Other(format!("{} could not follow the change: {e}", s.name))
                })?;
                done.push(w.path.clone());
                if w.name != s.name {
                    return Err(Error::Other(format!(
                        "{} would be renamed {}: choose another name",
                        s.name, w.name
                    )));
                }
            }
            Ok(v)
        };
        match attempt() {
            Ok(v) => {
                // The variable and those that read it, directly or through
                // others (later ones are defined again but do not change).
                let mut changed = vec![path.to_string()];
                if v.path != path {
                    changed.push(v.path.clone());
                }
                for p in &done[1..] {
                    if self.reads(p).iter().any(|i| changed.contains(i)) {
                        changed.push(p.clone());
                    }
                }
                Ok((v, changed))
            }
            Err(e) => {
                for p in done.iter().rev() {
                    let _ = self.remove(p);
                }
                for (_, s) in &tail {
                    if let Err(e) = self.define(s) {
                        log::warn!("could not restore {}: {e}", s.name);
                    }
                }
                Err(e)
            }
        }
    }

    /// Variables of this file that the derived variable `path` reads.
    fn reads(&self, path: &str) -> Vec<String> {
        let Some(d) = self.derived(path) else {
            return vec![];
        };
        let mut out: Vec<String> = d.spec.op.inputs().iter().map(|p| p.to_string()).collect();
        if let Some(c) = self.exprs.lock().get(path) {
            out.extend(c.c.inputs.iter().cloned());
        }
        out
    }

    pub fn is_derived(&self, path: &str) -> bool {
        self.state.read().derived.contains_key(path)
    }

    fn derived(&self, path: &str) -> Option<Arc<Derived>> {
        self.state.read().derived.get(path).cloned()
    }

    fn meta(&self) -> Arc<DatasetMeta> {
        self.state.read().meta.clone()
    }

    fn variable(&self, path: &str) -> Result<Variable> {
        if let Some(d) = self.derived(path) {
            return Ok(d.var.clone());
        }
        self.meta()
            .variable(path)
            .cloned()
            .ok_or_else(|| Error::NoSuchVariable(path.to_string()))
    }

    // ---- after saving into the file (see `crate::save`) ----

    /// Derived variables (hidden helpers too) that read `path`.
    pub fn dependents(&self, path: &str) -> Vec<String> {
        let st = self.state.read();
        let exprs = self.exprs.lock();
        let mut out: Vec<String> = st
            .derived
            .values()
            .filter(|o| {
                o.var.path != path
                    && (o.spec.op.inputs().contains(&path)
                        || exprs
                            .get(&o.var.path)
                            .is_some_and(|c| c.c.inputs.iter().any(|i| i == path)))
            })
            .map(|o| o.var.name.clone())
            .collect();
        out.sort();
        out
    }

    /// Take the base's metadata again, after variables were added to its
    /// file. The derived variables in `renames` (path, new name) are
    /// renamed first, keeping their definitions, so the file's new
    /// variables can take their paths; variables reading them read the
    /// stored values from then on. A derived variable whose path the file
    /// now uses as well hides the stored one. Returns (old path, new path).
    pub fn rebase(&self, renames: &[(String, String)]) -> Vec<(String, String)> {
        let mut done = vec![];
        let mut st = self.state.write();
        for (old, name) in renames {
            let Some(d) = st.derived.remove(old) else {
                continue;
            };
            let path = join_path(&parent_path(old), name);
            let mut var = d.var.clone();
            var.name = name.clone();
            var.path = path.clone();
            let mut spec = d.spec.clone();
            spec.name = name.clone();
            st.derived.insert(
                path.clone(),
                Arc::new(Derived {
                    seq: d.seq,
                    spec,
                    var,
                    hidden: d.hidden,
                    helpers: d.helpers.clone(),
                }),
            );
            let mut exprs = self.exprs.lock();
            if let Some(e) = exprs.remove(old) {
                exprs.insert(path.clone(), e);
            }
            drop(exprs);
            let mut geoms = self.geoms.lock();
            if let Some(g) = geoms.remove(old) {
                geoms.insert(path.clone(), g);
            }
            drop(geoms);
            let mut specs = self.mesh_specs.lock();
            if let Some(m) = specs.remove(old) {
                specs.insert(path.clone(), m);
            }
            drop(specs);
            done.push((old.clone(), path));
        }
        let mut meta = (*self.base.metadata()).clone();
        let mut visible: Vec<&Arc<Derived>> = st.derived.values().filter(|d| !d.hidden).collect();
        visible.sort_by_key(|d| d.seq);
        for d in visible {
            insert_var(&mut meta, d.var.clone());
        }
        st.meta = Arc::new(meta);
        drop(st);
        // Values cached under the old paths are now the file's.
        let uid = self.uid();
        self.cache
            .retain(|k| !(k.source == uid && done.iter().any(|(o, _)| **o == *k.var)));
        // The file's variables are found from the new metadata.
        self.geoms
            .lock()
            .retain(|p, _| !done.iter().any(|(o, _)| o == p));
        done
    }

    // ---- for the Python export ----

    /// A derived variable's spec and metadata (hidden helpers too).
    pub(super) fn derived_entry(&self, path: &str) -> Option<(DerivedSpec, Variable)> {
        self.derived(path).map(|d| (d.spec.clone(), d.var.clone()))
    }

    pub(super) fn geom_of(&self, path: &str) -> Result<Arc<Vec<AxisGeom>>> {
        self.geom(path)
    }

    pub(super) fn meta_hidden(&self) -> DatasetMeta {
        self.meta_with_hidden()
    }

    pub(super) fn variable_of(&self, path: &str) -> Result<Variable> {
        self.variable(path)
    }

    pub(super) fn on_mesh(&self, path: &str) -> Result<bool> {
        Ok(self.mesh_spec(&self.variable(path)?).is_some())
    }

    pub(super) fn prepared(&self, path: &str) -> Option<Arc<Prepared>> {
        self.exprs.lock().get(path).cloned()
    }

    /// Radius of the planet (m) used for distances on longitude/latitude
    /// grids and meshes.
    pub fn radius(&self) -> f64 {
        f64::from_bits(self.radius.load(std::sync::atomic::Ordering::Relaxed))
    }

    /// Change the planet radius (m). Values of derived variables computed
    /// with the old one are forgotten, so they are computed again.
    pub fn set_radius(&self, radius: f64) -> Result<()> {
        if !(radius.is_finite() && radius > 0.0) {
            return Err(Error::Other(format!(
                "the radius must be a positive number of metres, not {radius}"
            )));
        }
        let old = self
            .radius
            .swap(radius.to_bits(), std::sync::atomic::Ordering::Relaxed);
        if old == radius.to_bits() {
            return Ok(());
        }
        let uid = self.uid();
        let derived: Vec<String> = self.state.read().derived.keys().cloned().collect();
        self.cache
            .retain(|k| !(k.source == uid && derived.iter().any(|g| **g == *k.var)));
        self.mesh_ops.lock().clear();
        // A section's distance coordinate depends on it too.
        self.geoms.lock().clear();
        Ok(())
    }

    fn geom(&self, path: &str) -> Result<Arc<Vec<AxisGeom>>> {
        if let Some(g) = self.geoms.lock().get(path) {
            return Ok(g.clone());
        }
        let var = self.variable(path)?;
        let meta = self.meta_with_hidden();
        let g = Arc::new(axes_for(self, &meta, &var)?);
        self.geoms.lock().insert(path.to_string(), g.clone());
        Ok(g)
    }

    /// Metadata including hidden helpers (for coordinate lookups).
    fn meta_with_hidden(&self) -> DatasetMeta {
        let st = self.state.read();
        let mut meta = (*st.meta).clone();
        for d in st.derived.values().filter(|d| d.hidden) {
            insert_var(&mut meta, d.var.clone());
        }
        meta
    }

    /// The persistent-cache identity of derived variable `path`: the base
    /// file plus every definition up to and including this one (a
    /// redefinition re-defines everything after it, so these are all it
    /// can depend on), the planet radius, and the size and modification
    /// time of any other file they read. `None` when the base is not one
    /// local file or another file cannot be checked.
    fn derived_identity(&self, path: &str) -> Option<(std::path::PathBuf, String)> {
        let (file, base_extra) = self.base.cache_identity(path)?;
        let (defs, exprs) = {
            let st = self.state.read();
            let seq = st.derived.get(path)?.seq;
            let mut defs: Vec<(&String, &Arc<Derived>)> =
                st.derived.iter().filter(|(_, d)| d.seq <= seq).collect();
            defs.sort_by_key(|(_, d)| d.seq);
            let exprs: Vec<String> = defs.iter().map(|(n, _)| (*n).clone()).collect();
            let defs = serde_json::to_string(
                &defs
                    .iter()
                    .map(|(n, d)| (n, &d.spec, d.hidden))
                    .collect::<Vec<_>>(),
            )
            .ok()?;
            (defs, exprs)
        };
        // Other files read: inputs of operators and leaves of expressions.
        let mut files = std::collections::BTreeSet::new();
        fn walk(v: &serde_json::Value, out: &mut std::collections::BTreeSet<String>) {
            match v {
                serde_json::Value::Object(m) => {
                    for (k, x) in m {
                        if let ("file", serde_json::Value::String(f)) = (k.as_str(), x) {
                            out.insert(f.clone());
                        }
                        walk(x, out);
                    }
                }
                serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
                _ => {}
            }
        }
        walk(&serde_json::from_str(&defs).ok()?, &mut files);
        for n in &exprs {
            if let Some(p) = self.prepared(n) {
                files.extend(p.c.leaves.iter().filter_map(|l| l.file.clone()));
            }
        }
        let mut others = String::new();
        for f in &files {
            let src = self.other(f).ok()?;
            let var = src.metadata().all_variables().next()?.path.clone();
            let (p, _) = src.cache_identity(&var)?;
            let m = std::fs::metadata(&p).ok()?;
            let t = m
                .modified()
                .ok()?
                .duration_since(std::time::UNIX_EPOCH)
                .ok()?
                .as_nanos();
            others.push_str(&format!("\n{f} {} {} {t}", p.display(), m.len()));
        }
        Some((
            file,
            format!(
                "derived {:016x}{base_extra}\n{defs}{others}",
                self.radius().to_bits()
            ),
        ))
    }

    fn other(&self, file: &str) -> Result<SharedSource> {
        if let Some(s) = self.others.lock().get(file) {
            return Ok(s.clone());
        }
        let r = self.resolver.as_ref().ok_or_else(|| {
            Error::Other("differences between files are not available here".into())
        })?;
        let s = r(file)?;
        self.others.lock().insert(file.to_string(), s.clone());
        Ok(s)
    }

    // ---- defining ----

    /// Add a derived variable; returns its metadata.
    pub fn define(&self, spec: &DerivedSpec) -> Result<Variable> {
        if let Op::Expr { .. } = &spec.op {
            return self.define_expr(spec);
        }
        let meta = self.meta();
        let mut spec = spec.clone();
        let inputs: Vec<Variable> = spec
            .op
            .inputs()
            .iter()
            .map(|p| self.variable(p))
            .collect::<Result<_>>()?;
        for v in &inputs {
            if !v.dtype.is_numeric() {
                return Err(Error::NotNumeric(v.path.clone()));
            }
        }
        let primary = match &spec.op {
            Op::Difference { a, .. } if a.file.is_some() => {
                return Err(Error::Other(
                    "the first operand of a difference must be in this file".into(),
                ));
            }
            _ => inputs
                .first()
                .cloned()
                .ok_or_else(|| Error::Other("no input variable".into()))?,
        };
        let g = self.geom(&primary.path)?;
        let periodic = |_: &str, d: usize| g[d].period.is_some();
        let dim_index = |name: &str| -> Result<usize> {
            primary
                .dims
                .iter()
                .position(|d| d.name == name)
                .ok_or_else(|| Error::Other(format!("{} has no dimension {name}", primary.name)))
        };
        // x, or y where there is no x (an empty name: no such direction).
        let first_xy = |axes: &Axes| -> Result<usize> {
            let x = (!axes.x.is_empty())
                .then(|| dim_index(&axes.x))
                .transpose()?;
            let y = (!axes.y.is_empty())
                .then(|| dim_index(&axes.y))
                .transpose()?;
            x.or(y)
                .ok_or_else(|| Error::Other(format!("{} has no x or y dimension", primary.name)))
        };
        // Inputs of vector operators and differences must line up.
        for v in &inputs[1..] {
            if v.shape() != primary.shape() {
                return Err(Error::Other(format!(
                    "{} and {} have different shapes",
                    primary.name, v.name
                )));
            }
        }
        // On curvilinear and unstructured grids, horizontal derivatives are
        // taken over the cells, not along index dimensions.
        let mesh = self.mesh_spec(&primary);
        let mesh_dims: Vec<String> = mesh
            .as_ref()
            .map(|m| {
                m.dims
                    .iter()
                    .map(|&d| primary.dims[d].name.clone())
                    .collect()
            })
            .unwrap_or_default();
        let on_mesh = |name: &str| mesh_dims.iter().any(|d| d == name);
        let mesh_axes = |axes: &super::Axes| -> Result<()> {
            for n in [&axes.x, &axes.y] {
                if !n.is_empty() && !on_mesh(n) {
                    return Err(Error::Other(format!(
                        "{} is on a {}: horizontal derivatives are taken over its cells ({}), and {n} is not one of them",
                        primary.name,
                        mesh.as_ref().map(|m| m.kind.label()).unwrap_or_default(),
                        mesh_dims.join(", ")
                    )));
                }
            }
            Ok(())
        };
        let metre_inv = Units::symbol("m", -1);
        let check_acc = |a: u8| -> Result<()> {
            if matches!(a, 2 | 4 | 6) {
                Ok(())
            } else {
                Err(Error::Other("accuracy must be 2, 4 or 6".into()))
            }
        };

        let in_units = primary.units().map(str::to_string);
        let short = |p: &str| p.rsplit('/').next().unwrap_or(p).to_string();
        let mut dims = primary.dims.clone();
        let mut chunks = primary.storage.chunks.clone();
        let mut helpers = Vec::new();
        let (auto_name, long_name, units): (String, String, String) = match &spec.op {
            Op::Derivative {
                var,
                steps,
                method,
                accuracy,
            } => {
                check_acc(*accuracy)?;
                if steps.is_empty() {
                    return Err(Error::Other("no derivative steps".into()));
                }
                let mut per = Units::one();
                let mut letters = Vec::new();
                for s in steps {
                    let d = dim_index(&s.dim)?;
                    if on_mesh(&s.dim) {
                        return Err(Error::Other(format!(
                            "{} indexes the cells of a {}, so ∂/∂{} has no meaning; use the gradient, divergence or vorticity, which work on the cells",
                            s.dim,
                            mesh.as_ref().map(|m| m.kind.label()).unwrap_or_default(),
                            s.dim
                        )));
                    }
                    if !(1..=8).contains(&s.order) {
                        return Err(Error::Other("derivative order must be 1 to 8".into()));
                    }
                    if g[d].len() < s.order as usize + 1 {
                        return Err(Error::Other(format!("{} is too short", s.dim)));
                    }
                    if let Method::Spectral { .. } = method
                        && !(g[d].period.is_some() && g[d].uniform)
                    {
                        return Err(Error::Other(format!(
                            "spectral derivatives need a periodic, uniformly spaced axis; {} is not",
                            s.dim
                        )));
                    }
                    per = per.combine(&g[d].unit.clone().pow(-(s.order as i32)));
                    letters.push((g[d].letter(), s.order));
                }
                let total: u8 = steps.iter().map(|s| s.order).sum();
                let n = short(var);
                let lname = format!(
                    "∂{}{n}/{}",
                    sup(total),
                    letters
                        .iter()
                        .map(|(l, o)| format!("∂{l}{}", sup(*o)))
                        .collect::<String>()
                );
                let name = format!(
                    "d{}{n}_d{}",
                    if total > 1 {
                        total.to_string()
                    } else {
                        String::new()
                    },
                    letters
                        .iter()
                        .map(|(l, o)| if *o > 1 { format!("{l}{o}") } else { l.clone() })
                        .collect::<String>()
                );
                let mut lname = lname;
                if let Method::Spectral { .. } = method {
                    lname.push_str(" (spectral)");
                }
                (name, lname, units::times(in_units.as_deref(), &per))
            }
            Op::GradientMagnitude {
                var,
                axes,
                accuracy,
            }
            | Op::Gradient {
                var,
                axes,
                accuracy,
                ..
            } => {
                check_acc(*accuracy)?;
                let (per, lx, ly) = if mesh.is_some() {
                    mesh_axes(axes)?;
                    (metre_inv.clone(), "x".to_string(), "y".to_string())
                } else {
                    let a = first_xy(axes)?;
                    let letter = |n: &str| match dim_index(n) {
                        Ok(i) => g[i].letter(),
                        Err(_) => String::new(),
                    };
                    let along = match &spec.op {
                        Op::Gradient { y: true, .. } => dim_index(&axes.y)?,
                        Op::Gradient { .. } => dim_index(&axes.x)?,
                        _ => a,
                    };
                    (
                        g[along].unit.clone().inverse(),
                        letter(&axes.x),
                        letter(&axes.y),
                    )
                };
                let n = short(var);
                let (name, lname) = match &spec.op {
                    Op::Gradient { y: true, .. } => (format!("d{n}_d{ly}"), format!("∂{n}/∂{ly}")),
                    Op::Gradient { .. } => (format!("d{n}_d{lx}"), format!("∂{n}/∂{lx}")),
                    _ => (format!("grad_{n}"), format!("|∇{n}|")),
                };
                (name, lname, units::times(in_units.as_deref(), &per))
            }
            Op::Divergence {
                u,
                v,
                axes,
                accuracy,
            } => {
                check_acc(*accuracy)?;
                let per = if mesh.is_some() {
                    mesh_axes(axes)?;
                    metre_inv.clone()
                } else {
                    g[first_xy(axes)?].unit.clone().inverse()
                };
                (
                    format!("div_{}_{}", short(u), short(v)),
                    format!("∇·({}, {})", short(u), short(v)),
                    units::times(in_units.as_deref(), &per),
                )
            }
            Op::Vorticity {
                u,
                v,
                axes,
                accuracy,
            } => {
                check_acc(*accuracy)?;
                let per = if mesh.is_some() {
                    mesh_axes(axes)?;
                    metre_inv.clone()
                } else {
                    g[first_xy(axes)?].unit.clone().inverse()
                };
                (
                    format!("vort_{}_{}", short(u), short(v)),
                    format!("ζ = ∂{}/∂x − ∂{}/∂y", short(v), short(u)),
                    units::times(in_units.as_deref(), &per),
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
                check_acc(*accuracy)?;
                let (xper, zper) = if mesh.is_some() {
                    mesh_axes(axes)?;
                    if *component != Component::Z {
                        return Err(Error::Other(format!(
                            "on a {}, only the vertical component of the curl (the vorticity) is available",
                            mesh.as_ref().map(|m| m.kind.label()).unwrap_or_default()
                        )));
                    }
                    (metre_inv.clone(), Units::one())
                } else {
                    let x = first_xy(axes)?;
                    let z = dim_index(axes.z.as_deref().ok_or_else(|| {
                        Error::Other("the 3-D curl needs a vertical dimension".into())
                    })?)?;
                    (g[x].unit.clone().inverse(), g[z].unit.clone().inverse())
                };
                let (u, v, w) = (short(u), short(v), short(w));
                let (c, lname, base, per) = match component {
                    Component::X => (
                        "x",
                        format!("(∇×V)_x = ∂{w}/∂y − ∂{v}/∂z"),
                        inputs[2].units(),
                        xper.clone(),
                    ),
                    Component::Y => (
                        "y",
                        format!("(∇×V)_y = ∂{u}/∂z − ∂{w}/∂x"),
                        inputs[0].units(),
                        zper.clone(),
                    ),
                    Component::Z => (
                        "z",
                        format!("(∇×V)_z = ∂{v}/∂x − ∂{u}/∂y"),
                        inputs[0].units(),
                        xper.clone(),
                    ),
                };
                (
                    format!("curl{c}_{u}_{v}_{w}"),
                    lname,
                    units::times(base, &per),
                )
            }
            Op::Mean { var, dim, range } => {
                let d = dim_index(dim)?;
                check_range(*range, primary.dims[d].len, periodic(var, d))?;
                dims[d] = Dimension {
                    name: format!("{dim}_mean"),
                    len: 1,
                    unlimited: false,
                };
                if let Some(c) = &mut chunks {
                    c[d] = 1;
                }
                (
                    format!("{}_mean_{dim}{}", short(var), range_suffix(*range)),
                    format!("{}, mean over {dim}{}", short(var), range_text(*range)),
                    in_units.clone().unwrap_or_default(),
                )
            }
            Op::Reduce {
                var,
                dim,
                kind,
                range,
            } => {
                let d = dim_index(dim)?;
                check_range(*range, primary.dims[d].len, periodic(var, d))?;
                let k = kind.name();
                dims[d] = Dimension {
                    name: format!("{dim}_{k}"),
                    len: 1,
                    unlimited: false,
                };
                if let Some(c) = &mut chunks {
                    c[d] = 1;
                }
                let units = match kind {
                    Reduction::Var => in_units
                        .as_deref()
                        .and_then(Units::parse)
                        .map(|u| u.pow(2).to_string())
                        .unwrap_or_default(),
                    Reduction::Integral => units::times(in_units.as_deref(), &integral_unit(&g[d])),
                    _ => in_units.clone().unwrap_or_default(),
                };
                (
                    format!("{}_{k}_{dim}{}", short(var), range_suffix(*range)),
                    format!("{}, {k} over {dim}{}", short(var), range_text(*range)),
                    units,
                )
            }
            Op::Expr { .. } => unreachable!("defined by define_expr"),
            Op::Anomaly { var, dim, range } => {
                let d = dim_index(dim)?;
                check_range(*range, primary.dims[d].len, periodic(var, d))?;
                (
                    format!("{}_anom_{dim}{}", short(var), range_suffix(*range)),
                    format!("{} − mean over {dim}{}", short(var), range_text(*range)),
                    in_units.clone().unwrap_or_default(),
                )
            }
            Op::Difference { a, b } => {
                let bvar = match &b.file {
                    None => self.variable(&b.var)?,
                    Some(f) => {
                        let src = self.other(f)?;
                        src.metadata()
                            .variable(&b.var)
                            .cloned()
                            .ok_or_else(|| Error::NoSuchVariable(format!("{f}:{}", b.var)))?
                    }
                };
                if bvar.shape() != primary.shape() {
                    return Err(Error::Other(format!(
                        "{} and {} have different shapes",
                        primary.name, bvar.name
                    )));
                }
                let bname = match &b.file {
                    Some(f) => format!("{} ({})", short(&b.var), short(f)),
                    None => short(&b.var),
                };
                (
                    format!("{}_minus_{}", short(&a.var), short(&b.var)),
                    format!("{} − {bname}", short(&a.var)),
                    in_units.clone().unwrap_or_default(),
                )
            }
            Op::Convert { var, units, .. } => (
                format!("{}_{}", short(var), sanitize(units)),
                format!("{} in {units}", short(var)),
                units.clone(),
            ),
            Op::Section {
                var,
                x_dim,
                y_dim,
                a,
                b,
                n,
            } => {
                let (x, y) = (dim_index(x_dim)?, dim_index(y_dim)?);
                check_section(x, y, *n)?;
                let keep: Vec<usize> = (0..dims.len()).filter(|&d| d != x && d != y).collect();
                // The distance dimension is named after the variable below.
                dims = keep.iter().map(|&d| primary.dims[d].clone()).collect();
                dims.push(Dimension {
                    name: String::new(),
                    len: *n,
                    unlimited: false,
                });
                chunks = chunks.map(|c| {
                    let mut v: Vec<usize> = keep.iter().map(|&d| c[d]).collect();
                    v.push((*n).min(4096));
                    v
                });
                let ends = format!(
                    "from {} to {}",
                    point_text(&g, x, y, *a),
                    point_text(&g, x, y, *b)
                );
                (
                    format!("{}_section", short(var)),
                    format!("{} along a line {ends}", short(var)),
                    in_units.clone().unwrap_or_default(),
                )
            }
            Op::CellPath {
                var,
                dims: names,
                cells,
                km,
                ends,
            } => {
                let hd: Vec<usize> = names.iter().map(|n| dim_index(n)).collect::<Result<_>>()?;
                check_cells(&primary, &hd, cells)?;
                if km.len() != cells.len() {
                    return Err(Error::Other("a section needs a distance per cell".into()));
                }
                let keep: Vec<usize> = (0..dims.len()).filter(|d| !hd.contains(d)).collect();
                dims = keep.iter().map(|&d| primary.dims[d].clone()).collect();
                dims.push(Dimension {
                    name: String::new(),
                    len: cells.len(),
                    unlimited: false,
                });
                chunks = chunks.map(|c| {
                    let mut v: Vec<usize> = keep.iter().map(|&d| c[d]).collect();
                    v.push(cells.len().min(4096));
                    v
                });
                let ll = |p: [f64; 2]| {
                    format!(
                        "{:.2}°{}, {:.2}°{}",
                        p[1].abs(),
                        if p[1] < 0.0 { "S" } else { "N" },
                        p[0].abs(),
                        if p[0] < 0.0 { "W" } else { "E" }
                    )
                };
                (
                    format!("{}_section", short(var)),
                    format!(
                        "{} along a line from {} to {}",
                        short(var),
                        ll(ends[0]),
                        ll(ends[1])
                    ),
                    in_units.clone().unwrap_or_default(),
                )
            }
            Op::CellPathDistance { km, .. } => {
                if km.is_empty() {
                    return Err(Error::Other("a section needs points".into()));
                }
                dims = vec![Dimension {
                    name: spec.name.clone(),
                    len: km.len(),
                    unlimited: false,
                }];
                chunks = Some(vec![km.len().min(4096)]);
                (
                    spec.name.clone(),
                    "distance along the line".to_string(),
                    "km".to_string(),
                )
            }
            Op::SectionDistance {
                x_dim, y_dim, n, ..
            } => {
                let (x, y) = (dim_index(x_dim)?, dim_index(y_dim)?);
                check_section(x, y, *n)?;
                // Named exactly as its section's distance dimension.
                dims = vec![Dimension {
                    name: spec.name.clone(),
                    len: *n,
                    unlimited: false,
                }];
                chunks = Some(vec![(*n).min(4096)]);
                (
                    spec.name.clone(),
                    "distance along the line".to_string(),
                    distance_units(&g, x, y).to_string(),
                )
            }
        };

        // Anomalies subtract a cached mean, defined as a hidden helper.
        if let Op::Anomaly { var, dim, range } = &spec.op {
            let helper = DerivedSpec {
                name: format!(
                    "__firstlook_mean_{}_{dim}{}",
                    short(var),
                    range_suffix(*range)
                ),
                op: Op::Mean {
                    var: var.clone(),
                    dim: dim.clone(),
                    range: *range,
                },
            };
            let path = join_path(&parent_path(&primary.path), &helper.name);
            if !self.is_derived(&path) {
                self.define_inner(&helper, true)?;
            }
            helpers.push(path);
        }

        if spec.name.trim().is_empty() {
            spec.name = auto_name;
        }
        let name = sanitize(&spec.name);
        let group = parent_path(&primary.path);
        let name = unique_name(&meta, &group, &name);
        spec.name = name.clone();
        // A section's distance dimension and its coordinate variable.
        if let Op::Section {
            var,
            x_dim,
            y_dim,
            a,
            b,
            n,
        } = &spec.op
        {
            let dist = format!("{name}_distance");
            if let Some(last) = dims.last_mut() {
                last.name = dist.clone();
            }
            let coord = DerivedSpec {
                name: dist.clone(),
                op: Op::SectionDistance {
                    var: var.clone(),
                    x_dim: x_dim.clone(),
                    y_dim: y_dim.clone(),
                    a: *a,
                    b: *b,
                    n: *n,
                },
            };
            let v = self.define(&coord)?;
            if v.name != dist {
                let _ = self.remove(&v.path);
                return Err(Error::Other(format!("{dist} already exists")));
            }
            helpers.push(v.path);
        }
        if let Op::CellPath { var, km, .. } = &spec.op {
            let dist = format!("{name}_distance");
            if let Some(last) = dims.last_mut() {
                last.name = dist.clone();
            }
            let km = km.clone();
            let coord = DerivedSpec {
                name: dist.clone(),
                op: Op::CellPathDistance {
                    var: var.clone(),
                    km,
                },
            };
            let v = self.define(&coord)?;
            if v.name != dist {
                let _ = self.remove(&v.path);
                return Err(Error::Other(format!("{dist} already exists")));
            }
            helpers.push(v.path);
        }
        let mut attrs = vec![
            Attribute {
                name: "long_name".into(),
                value: AttrValue::Str(long_name.clone()),
            },
            Attribute {
                name: DERIVED_ATTR.into(),
                value: AttrValue::Str(long_name),
            },
        ];
        if !units.is_empty() {
            attrs.push(Attribute {
                name: "units".into(),
                value: AttrValue::Str(units),
            });
        }
        // Fields that change sign around zero get a diverging colormap.
        if matches!(
            spec.op,
            Op::Derivative { .. }
                | Op::Gradient { .. }
                | Op::Divergence { .. }
                | Op::Vorticity { .. }
                | Op::Curl { .. }
                | Op::Anomaly { .. }
                | Op::Difference { .. }
        ) {
            attrs.push(Attribute {
                name: super::SIGNED_ATTR.into(),
                value: AttrValue::Str("true".into()),
            });
        }
        let section = matches!(
            spec.op,
            Op::Section { .. }
                | Op::SectionDistance { .. }
                | Op::CellPath { .. }
                | Op::CellPathDistance { .. }
        );
        for keep in [
            "coordinates",
            "grid_mapping",
            "standard_name_of_input",
            "mesh",
            "location",
        ] {
            if section {
                break;
            }
            if let Some(a) = primary.attr(keep) {
                attrs.push(Attribute {
                    name: keep.into(),
                    value: a.clone(),
                });
            }
        }
        let var = Variable {
            name: name.clone(),
            path: join_path(&group, &name),
            dims,
            dtype: DType::F32,
            attrs,
            storage: Storage {
                chunks,
                filters: vec![],
            },
        };
        self.insert(spec, var.clone(), false, helpers);
        Ok(var)
    }

    fn define_inner(&self, spec: &DerivedSpec, hidden: bool) -> Result<Variable> {
        let v = self.define(spec)?;
        if hidden {
            let mut st = self.state.write();
            if let Some(d) = st.derived.get(&v.path).cloned() {
                st.derived.insert(
                    v.path.clone(),
                    Arc::new(Derived {
                        seq: d.seq,
                        spec: d.spec.clone(),
                        var: d.var.clone(),
                        hidden: true,
                        helpers: d.helpers.clone(),
                    }),
                );
                let mut meta = (*st.meta).clone();
                remove_var(&mut meta, &v.path);
                st.meta = Arc::new(meta);
            }
        }
        Ok(v)
    }

    fn insert(&self, spec: DerivedSpec, var: Variable, hidden: bool, helpers: Vec<String>) {
        let mut st = self.state.write();
        let mut meta = (*st.meta).clone();
        if !hidden {
            insert_var(&mut meta, var.clone());
        }
        st.meta = Arc::new(meta);
        st.derived.insert(
            var.path.clone(),
            Arc::new(Derived {
                seq: self.seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                spec,
                var,
                hidden,
                helpers,
            }),
        );
    }

    /// Remove a derived variable (and helpers nothing else uses). Fails if
    /// another derived variable reads it.
    pub fn remove(&self, path: &str) -> Result<()> {
        let mut st = self.state.write();
        let Some(d) = st.derived.get(path).cloned() else {
            return Err(Error::NoSuchVariable(path.to_string()));
        };
        let exprs = self.exprs.lock();
        let users: Vec<String> = st
            .derived
            .values()
            .filter(|o| {
                o.var.path != path
                    && !o.hidden
                    && (o.spec.op.inputs().contains(&path)
                        || exprs
                            .get(&o.var.path)
                            .is_some_and(|c| c.c.inputs.iter().any(|i| i == path)))
            })
            .map(|o| o.var.name.clone())
            .collect();
        drop(exprs);
        if !users.is_empty() {
            return Err(Error::Other(format!(
                "{} is used by {}",
                d.var.name,
                users.join(", ")
            )));
        }
        st.derived.remove(path);
        let mut meta = (*st.meta).clone();
        // Helpers nothing else uses go too, and theirs in turn.
        let mut gone = vec![path.to_string()];
        let mut queue = d.helpers.clone();
        while let Some(h) = queue.pop() {
            let Some(hd) = st.derived.get(&h).cloned() else {
                continue;
            };
            if st.derived.values().any(|o| o.helpers.contains(&h)) {
                continue;
            }
            st.derived.remove(&h);
            remove_var(&mut meta, &h);
            queue.extend(hd.helpers.iter().cloned());
            gone.push(h);
        }
        remove_var(&mut meta, path);
        st.meta = Arc::new(meta);
        drop(st);
        let uid = self.uid();
        self.cache
            .retain(|k| !(k.source == uid && gone.iter().any(|g| **g == *k.var)));
        let mut geoms = self.geoms.lock();
        let mut exprs = self.exprs.lock();
        let mut meshes = self.mesh_specs.lock();
        for g in &gone {
            geoms.remove(g);
            exprs.remove(g);
            meshes.remove(g);
        }
        Ok(())
    }

    // ---- evaluating ----

    /// Values of variable `path` (derived or stored, decoded) at `region`.
    fn input(&self, path: &str, region: &Region, cancel: &CancelToken) -> Result<Vec<f64>> {
        let var = self.variable(path)?;
        let g = self.geom(path)?;
        let idx = real_indices(&g, region)?;
        gather(self, &self.cache, &var, &idx, cancel)
    }

    /// The mean (`kind` `None`) or another reduction of `var` along `d` over
    /// `r` (whose `d` entry lists the indices to reduce); the result has
    /// length 1 along `d`.
    ///
    /// The values along `d` are not held at once: a long time axis times a
    /// large block would not fit in memory. They are read in pieces along
    /// `d` of at most `budget` bytes (aligned to the storage chunks), into
    /// running sums, counts, extremes and (for the variance) Welford's
    /// updates. A median needs every value of a cell, so it is taken over
    /// parts of the region along the other dimensions instead.
    #[allow(clippy::too_many_arguments)]
    fn reduce(
        &self,
        var: &str,
        r: &Region,
        d: usize,
        kind: Option<Reduction>,
        g: &AxisGeom,
        budget: usize,
        cancel: &CancelToken,
    ) -> Result<Vec<f64>> {
        let shape = shape_of(r);
        let len = shape[d];
        let cells: usize = shape
            .iter()
            .enumerate()
            .filter(|&(e, _)| e != d)
            .map(|(_, &n)| n)
            .product();
        let whole = |vals: &[f64], shape: &[usize], idx: &[isize]| match kind {
            None => mean_along(vals, shape, d),
            Some(k) => reduce_along(vals, shape, d, k, g, idx),
        };
        if len.saturating_mul(cells).saturating_mul(8) <= budget {
            let vals = self.input(var, r, cancel)?;
            return Ok(whole(&vals, &shape, &r[d]));
        }
        if kind == Some(Reduction::Median) {
            return self.reduce_split(var, r, d, MEDIAN_BYTES.max(budget), cancel, &|v, s, sub| {
                whole(v, s, &sub[d])
            });
        }

        // Pieces along d: as many steps as the budget allows, a whole number
        // of storage chunks where that is at least one chunk.
        let mut piece = (budget / (8 * cells.max(1))).max(1);
        let chunk = self
            .variable(var)?
            .storage
            .chunks
            .as_ref()
            .and_then(|c| c.get(d).copied())
            .unwrap_or(1)
            .max(1);
        if piece >= chunk {
            piece -= piece % chunk;
        }
        let inner: usize = shape[d + 1..].iter().product();
        let outer: usize = shape[..d].iter().product();
        let mut acc = Accum::new(kind, outer * inner);
        let mut s = 0;
        while s < len {
            cancel.check()?;
            // End on a chunk boundary of the (virtual) index.
            let k0 = r[d][s];
            let mut e = s + piece;
            if piece >= chunk {
                e -= k0.rem_euclid(chunk as isize) as usize;
            }
            let e = e.clamp(s + 1, len);
            let mut sub = r.clone();
            sub[d] = r[d][s..e].to_vec();
            let vals = self.input(var, &sub, cancel)?;
            let pos: Vec<f64> = match kind {
                Some(Reduction::Integral) => sub[d].iter().map(|&k| g.position(k)).collect(),
                _ => vec![],
            };
            acc.add(&vals, outer, e - s, inner, &pos);
            s = e;
        }
        Ok(acc.finish())
    }

    /// Apply `f` (a reduction along `d` of the values of a region, given
    /// with their shape and the region) to parts of `r` split along the
    /// other dimensions, each at most `budget` bytes, and put the results
    /// together.
    #[allow(clippy::type_complexity)]
    fn reduce_split(
        &self,
        var: &str,
        r: &Region,
        d: usize,
        budget: usize,
        cancel: &CancelToken,
        f: &dyn Fn(&[f64], &[usize], &Region) -> Vec<f64>,
    ) -> Result<Vec<f64>> {
        cancel.check()?;
        let shape = shape_of(r);
        let total: usize = shape.iter().product();
        if total.saturating_mul(8) <= budget {
            let vals = self.input(var, r, cancel)?;
            return Ok(f(&vals, &shape, r));
        }
        let Some(e) = (0..shape.len()).find(|&e| e != d && shape[e] > 1) else {
            return Err(Error::TooLarge(format!(
                "a median along {} steps needs more than {} MB per point",
                shape[d],
                budget >> 20
            )));
        };
        let rest = total / shape[e];
        let n = (budget / (8 * rest).max(1)).max(1);
        let mut oshape = shape.clone();
        oshape[d] = 1;
        let mut out = vec![f64::NAN; oshape.iter().product()];
        let outer: usize = oshape[..e].iter().product();
        let inner: usize = oshape[e + 1..].iter().product();
        let mut s = 0;
        while s < shape[e] {
            let m = n.min(shape[e] - s);
            let mut sub = r.clone();
            sub[e] = r[e][s..s + m].to_vec();
            let part = self.reduce_split(var, &sub, d, budget, cancel, f)?;
            for o in 0..outer {
                for i in 0..m {
                    let from = (o * m + i) * inner;
                    let to = (o * shape[e] + s + i) * inner;
                    out[to..to + inner].copy_from_slice(&part[from..from + inner]);
                }
            }
            s += m;
        }
        Ok(out)
    }

    fn eval(&self, d: &Derived, region: &Region, cancel: &CancelToken) -> Result<Vec<f64>> {
        cancel.check()?;
        // A section's distance is its own dimension's coordinate: evaluate it
        // before looking up this variable's geometry (which would read it).
        if let Op::SectionDistance {
            var,
            x_dim,
            y_dim,
            a,
            b,
            n,
        } = &d.spec.op
        {
            let ig = self.geom(var)?;
            let v = self.variable(var)?;
            let pos = |name: &str| {
                v.dims
                    .iter()
                    .position(|d| d.name == *name)
                    .ok_or_else(|| Error::Other(format!("no dimension {name}")))
            };
            let all = section_distances(&ig, pos(x_dim)?, pos(y_dim)?, *a, *b, *n, self.radius());
            return Ok(region[0]
                .iter()
                .map(|&k| all.get(k.max(0) as usize).copied().unwrap_or(f64::NAN))
                .collect());
        }
        if let Op::CellPathDistance { km, .. } = &d.spec.op {
            return Ok(region[0]
                .iter()
                .map(|&k| km.get(k.max(0) as usize).copied().unwrap_or(f64::NAN))
                .collect());
        }
        if let Op::CellPath {
            var, dims, cells, ..
        } = &d.spec.op
        {
            return self.eval_cells(var, dims, cells, region, cancel);
        }
        let g = self.geom(&d.var.path)?;
        let shape = shape_of(region);
        let dim = |name: &str| -> Result<usize> {
            d.var
                .dims
                .iter()
                .position(|x| x.name == name)
                .ok_or_else(|| Error::Other(format!("no dimension {name}")))
        };
        let mesh_op = match &d.spec.op {
            Op::Gradient { var, y, .. } => Some((MeshOp::Grad { y: *y }, vec![var.as_str()])),
            Op::GradientMagnitude { var, .. } => Some((MeshOp::GradMag, vec![var.as_str()])),
            Op::Divergence { u, v, .. } => Some((MeshOp::Div, vec![u.as_str(), v.as_str()])),
            Op::Vorticity { u, v, .. } => Some((MeshOp::Vort, vec![u.as_str(), v.as_str()])),
            Op::Curl {
                u,
                v,
                component: Component::Z,
                ..
            } => Some((MeshOp::Vort, vec![u.as_str(), v.as_str()])),
            _ => None,
        };
        if let Some((op, inputs)) = mesh_op
            && let Some(spec) = self.mesh_spec(&self.variable(inputs[0])?)
        {
            return self.eval_mesh(&spec, op, &inputs, region, cancel);
        }
        // A direction without a dimension (x or y empty) is left out.
        let opt = |name: &str| -> Result<Option<usize>> {
            if name.is_empty() {
                Ok(None)
            } else {
                dim(name).map(Some)
            }
        };
        match &d.spec.op {
            Op::Derivative {
                var,
                steps,
                method,
                accuracy,
            } => self.steps(var, steps, *method, *accuracy as usize, &g, region, cancel),
            Op::Gradient {
                var,
                axes,
                y,
                accuracy,
            } => {
                let name = if *y { &axes.y } else { &axes.x };
                if name.is_empty() {
                    return Err(Error::Other(format!(
                        "no {} dimension with more than one point",
                        if *y { "y" } else { "x" }
                    )));
                }
                let a = dim(name)?;
                let f = |r: &Region| self.input(var, r, cancel);
                self.deriv_phys(
                    &f,
                    region,
                    &g,
                    a,
                    1,
                    Method::FiniteDifference,
                    *accuracy as usize,
                )
            }
            Op::GradientMagnitude {
                var,
                axes,
                accuracy,
            } => {
                let f = |r: &Region| self.input(var, r, cancel);
                let acc = *accuracy as usize;
                let mut out: Option<Vec<f64>> = None;
                for a in [opt(&axes.x)?, opt(&axes.y)?].into_iter().flatten() {
                    let ga =
                        self.deriv_phys(&f, region, &g, a, 1, Method::FiniteDifference, acc)?;
                    out = Some(match out {
                        None => ga.iter().map(|v| v.abs()).collect(),
                        Some(o) => o.iter().zip(&ga).map(|(a, b)| a.hypot(*b)).collect(),
                    });
                }
                out.ok_or_else(|| Error::Other("no x or y dimension".into()))
            }
            Op::Divergence {
                u,
                v,
                axes,
                accuracy,
            } => {
                let (x, y) = (opt(&axes.x)?, opt(&axes.y)?);
                self.div_or_vort(u, v, x, y, false, &g, region, *accuracy as usize, cancel)
            }
            Op::Vorticity {
                u,
                v,
                axes,
                accuracy,
            } => {
                let (x, y) = (opt(&axes.x)?, opt(&axes.y)?);
                self.div_or_vort(u, v, x, y, true, &g, region, *accuracy as usize, cancel)
            }
            Op::Curl {
                u,
                v,
                w,
                axes,
                component,
                accuracy,
            } => {
                let (xo, yo) = (opt(&axes.x)?, opt(&axes.y)?);
                let acc = *accuracy as usize;
                let need = |a: Option<usize>, what: &str| {
                    a.ok_or_else(|| {
                        Error::Other(format!("this curl component needs a {what} dimension"))
                    })
                };
                let fd = Method::FiniteDifference;
                let fu = |r: &Region| self.input(u, r, cancel);
                let fv = |r: &Region| self.input(v, r, cancel);
                let fw = |r: &Region| self.input(w, r, cancel);
                match component {
                    Component::X => {
                        let (y, z) = (
                            need(yo, "y")?,
                            need(opt(axes.z.as_deref().unwrap_or(""))?, "z")?,
                        );
                        let a = self.deriv_phys(&fw, region, &g, y, 1, fd, acc)?;
                        let b = self.deriv_phys(&fv, region, &g, z, 1, fd, acc)?;
                        Ok(a.iter().zip(&b).map(|(a, b)| a - b).collect())
                    }
                    Component::Y => {
                        let (x, z) = (
                            need(xo, "x")?,
                            need(opt(axes.z.as_deref().unwrap_or(""))?, "z")?,
                        );
                        let a = self.deriv_phys(&fu, region, &g, z, 1, fd, acc)?;
                        let b = self.deriv_phys(&fw, region, &g, x, 1, fd, acc)?;
                        Ok(a.iter().zip(&b).map(|(a, b)| a - b).collect())
                    }
                    Component::Z => self.div_or_vort(u, v, xo, yo, true, &g, region, acc, cancel),
                }
            }
            Op::Mean {
                var,
                dim: name,
                range,
            } => {
                let ig = self.geom(var)?;
                let d = self
                    .variable(var)?
                    .dims
                    .iter()
                    .position(|x| x.name == *name)
                    .ok_or_else(|| Error::Other(format!("no dimension {name}")))?;
                let mut r = region.clone();
                // A range may run past the end of a periodic axis (wraps).
                let (a, b) = range.unwrap_or((0, ig[d].len()));
                r[d] = (a as isize..b as isize).collect();
                self.reduce(var, &r, d, None, &ig[d], REDUCE_PIECE_BYTES, cancel)
            }
            Op::Anomaly { var, dim: name, .. } => {
                let di = dim(name)?;
                let vals = self.input(var, region, cancel)?;
                let mean_path = self
                    .derived(&d.var.path)
                    .and_then(|x| x.helpers.first().cloned())
                    .ok_or_else(|| Error::Other("anomaly without its mean".into()))?;
                let mut mr = region.clone();
                mr[di] = vec![0];
                let mean = self.input(&mean_path, &mr, cancel)?;
                Ok(broadcast_sub(&vals, &shape, di, &mean))
            }
            Op::Difference { a, b } => {
                let va = self.input(&a.var, region, cancel)?;
                let vb = self.field(b, &g, region, cancel)?;
                Ok(va.iter().zip(&vb).map(|(a, b)| a - b).collect())
            }
            Op::Section {
                var,
                x_dim,
                y_dim,
                a,
                b,
                n,
            } => self.eval_section(var, x_dim, y_dim, *a, *b, *n, region, cancel),
            Op::SectionDistance { .. } | Op::CellPathDistance { .. } | Op::CellPath { .. } => {
                unreachable!("evaluated above")
            }
            Op::Reduce {
                var,
                dim: name,
                kind,
                range,
            } => {
                let ig = self.geom(var)?;
                let d = self
                    .variable(var)?
                    .dims
                    .iter()
                    .position(|x| x.name == *name)
                    .ok_or_else(|| Error::Other(format!("no dimension {name}")))?;
                let mut r = region.clone();
                // A range may run past the end of a periodic axis (wraps).
                let (a, b) = range.unwrap_or((0, ig[d].len()));
                r[d] = (a as isize..b as isize).collect();
                let rshape = shape_of(&r);
                let mut out =
                    self.reduce(var, &r, d, Some(*kind), &ig[d], REDUCE_PIECE_BYTES, cancel)?;
                if *kind == Reduction::Integral {
                    let a = self.radius();
                    match ig[d].phys {
                        AxisPhys::Latitude => out.iter_mut().for_each(|x| *x *= a),
                        AxisPhys::Longitude => match lat_dim(&ig) {
                            Some(y) => {
                                let f: Vec<f64> =
                                    r[y].iter().map(|&k| a * ig[y].position(k).cos()).collect();
                                let mut oshape = rshape.clone();
                                oshape[d] = 1;
                                scale_along(&mut out, &oshape, y, &f);
                            }
                            None => out.iter_mut().for_each(|x| *x *= a),
                        },
                        _ => {}
                    }
                }
                Ok(out)
            }
            Op::Expr { .. } => self.eval_expr(d, region, cancel),
            Op::Convert {
                var, scale, offset, ..
            } => Ok(self
                .input(var, region, cancel)?
                .into_iter()
                .map(|x| x * scale + offset)
                .collect()),
        }
    }

    /// Values of `var` at the listed cells (indices along `dims`), which
    /// become the last dimension; the region's other dims are kept.
    fn eval_cells(
        &self,
        var: &str,
        dims: &[String],
        cells: &[Vec<usize>],
        region: &Region,
        cancel: &CancelToken,
    ) -> Result<Vec<f64>> {
        let v = self.variable(var)?;
        let hd: Vec<usize> = dims
            .iter()
            .map(|n| {
                v.dims
                    .iter()
                    .position(|d| d.name == *n)
                    .ok_or_else(|| Error::Other(format!("no dimension {n}")))
            })
            .collect::<Result<_>>()?;
        let along = region.len() - 1;
        let ks: Vec<usize> = region[along].iter().map(|&k| k.max(0) as usize).collect();
        // The indices needed along each horizontal dim.
        let mut need: Vec<Vec<usize>> = vec![vec![]; hd.len()];
        for &k in &ks {
            if let Some(c) = cells.get(k) {
                for (j, n) in need.iter_mut().enumerate() {
                    n.push(c[j]);
                }
            }
        }
        for n in &mut need {
            n.sort_unstable();
            n.dedup();
            if n.is_empty() {
                n.push(0);
            }
        }
        let mut rin: Region = Vec::with_capacity(v.ndim());
        let mut o = 0;
        for d in 0..v.ndim() {
            if let Some(j) = hd.iter().position(|&h| h == d) {
                rin.push(need[j].iter().map(|&i| i as isize).collect());
            } else {
                rin.push(region[o].clone());
                o += 1;
            }
        }
        let vals = self.input(var, &rin, cancel)?;
        let sin = shape_of(&rin);
        let mut sstride = vec![1usize; sin.len()];
        for d in (0..sin.len().saturating_sub(1)).rev() {
            sstride[d] = sstride[d + 1] * sin[d + 1];
        }
        let shape = shape_of(region);
        let total: usize = shape.iter().product();
        let mut out = vec![f64::NAN; total];
        let mut idx = vec![0usize; shape.len()];
        for (flat, slot) in out.iter_mut().enumerate() {
            let mut r = flat;
            for d in (0..shape.len()).rev() {
                idx[d] = r % shape[d];
                r /= shape[d];
            }
            let Some(c) = cells.get(ks[idx[along]]) else {
                continue;
            };
            let mut off = 0;
            let mut o = 0;
            for (d, stride) in sstride.iter().enumerate() {
                let p = match hd.iter().position(|&h| h == d) {
                    Some(j) => need[j].binary_search(&c[j]).unwrap_or(0),
                    None => {
                        let p = idx[o];
                        o += 1;
                        p
                    }
                };
                off += p * stride;
            }
            *slot = vals[off];
        }
        Ok(out)
    }

    /// Values along a section's line, bilinear between the four cells
    /// around each point (missing cells left out of the weights).
    #[allow(clippy::too_many_arguments)]
    fn eval_section(
        &self,
        var: &str,
        x_dim: &str,
        y_dim: &str,
        a: [f64; 2],
        b: [f64; 2],
        n: usize,
        region: &Region,
        cancel: &CancelToken,
    ) -> Result<Vec<f64>> {
        let v = self.variable(var)?;
        let pos = |name: &str| {
            v.dims
                .iter()
                .position(|d| d.name == *name)
                .ok_or_else(|| Error::Other(format!("no dimension {name}")))
        };
        let (x, y) = (pos(x_dim)?, pos(y_dim)?);
        let (nx, ny) = (v.dims[x].len, v.dims[y].len);
        let along = region.len() - 1;
        let ks: Vec<usize> = region[along].iter().map(|&k| k.max(0) as usize).collect();
        // Corner cells and weights of each point.
        let corner = |f: f64, len: usize| -> (usize, f64) {
            if len < 2 {
                return (0, 0.0);
            }
            let u = (f - 0.5).clamp(0.0, (len - 1) as f64);
            let i0 = (u.floor() as usize).min(len - 2);
            (i0, u - i0 as f64)
        };
        let pts: Vec<((usize, f64), (usize, f64))> = ks
            .iter()
            .map(|&k| {
                let t = if n > 1 {
                    k as f64 / (n - 1) as f64
                } else {
                    0.0
                };
                let p = [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
                (corner(p[0], nx), corner(p[1], ny))
            })
            .collect();
        let mut xs: Vec<usize> = pts
            .iter()
            .flat_map(|p| [p.0.0, (p.0.0 + 1).min(nx - 1)])
            .collect();
        let mut ys: Vec<usize> = pts
            .iter()
            .flat_map(|p| [p.1.0, (p.1.0 + 1).min(ny - 1)])
            .collect();
        xs.sort_unstable();
        xs.dedup();
        ys.sort_unstable();
        ys.dedup();
        // Input region: the output's other dims, and the cells needed.
        let mut rin: Region = Vec::with_capacity(v.ndim());
        let mut o = 0;
        for d in 0..v.ndim() {
            if d == x {
                rin.push(xs.iter().map(|&i| i as isize).collect());
            } else if d == y {
                rin.push(ys.iter().map(|&i| i as isize).collect());
            } else {
                rin.push(region[o].clone());
                o += 1;
            }
        }
        let vals = self.input(var, &rin, cancel)?;
        let sin = shape_of(&rin);
        let mut sstride = vec![1usize; sin.len()];
        for d in (0..sin.len().saturating_sub(1)).rev() {
            sstride[d] = sstride[d + 1] * sin[d + 1];
        }
        let xpos = |i: usize| xs.binary_search(&i).unwrap_or(0);
        let ypos = |i: usize| ys.binary_search(&i).unwrap_or(0);
        let shape = shape_of(region);
        let total: usize = shape.iter().product();
        let mut out = vec![f64::NAN; total];
        let mut idx = vec![0usize; shape.len()];
        for (flat, slot) in out.iter_mut().enumerate() {
            let mut r = flat;
            for d in (0..shape.len()).rev() {
                idx[d] = r % shape[d];
                r /= shape[d];
            }
            // Offset of the other dims in the input block.
            let base: usize = sstride
                .iter()
                .enumerate()
                .filter(|(d, _)| *d != x && *d != y)
                .zip(&idx)
                .map(|((_, st), i)| st * i)
                .sum();
            let ((i0, fx), (j0, fy)) = pts[idx[along]];
            let (i1, j1) = ((i0 + 1).min(nx - 1), (j0 + 1).min(ny - 1));
            let (mut s, mut w) = (0.0, 0.0);
            for (i, j, wt) in [
                (i0, j0, (1.0 - fx) * (1.0 - fy)),
                (i1, j0, fx * (1.0 - fy)),
                (i0, j1, (1.0 - fx) * fy),
                (i1, j1, fx * fy),
            ] {
                let val = vals[base + xpos(i) * sstride[x] + ypos(j) * sstride[y]];
                if val.is_finite() && wt > 0.0 {
                    s += val * wt;
                    w += wt;
                }
            }
            // A point exactly on a missing cell's corner region stays NaN.
            *slot = if w > 1e-9 { s / w } else { f64::NAN };
        }
        cancel.check()?;
        Ok(out)
    }

    /// A horizontal operator on a curvilinear or unstructured grid: read the
    /// requested cells and their neighbours, then apply the least-squares
    /// stencils.
    fn eval_mesh(
        &self,
        spec: &MeshSpec,
        op: MeshOp,
        inputs: &[&str],
        region: &Region,
        cancel: &CancelToken,
    ) -> Result<Vec<f64>> {
        let ops = self.mesh_ops(spec, cancel)?;
        let md = &spec.dims;
        let req: Vec<Vec<usize>> = md
            .iter()
            .map(|&d| region[d].iter().map(|&i| i.max(0) as usize).collect())
            .collect();
        let need = ops.needed(&req);
        let mut r2 = region.clone();
        for (k, &d) in md.iter().enumerate() {
            r2[d] = need[k].iter().map(|&i| i as isize).collect();
        }
        let vals: Vec<Vec<f64>> = inputs
            .iter()
            .map(|p| self.input(p, &r2, cancel))
            .collect::<Result<_>>()?;
        cancel.check()?;
        // Strides of the read block, and each needed cell's offset in it.
        let s2 = shape_of(&r2);
        let mut stride2 = vec![1usize; s2.len()];
        for d in (0..s2.len().saturating_sub(1)).rev() {
            stride2[d] = stride2[d + 1] * s2[d + 1];
        }
        let mut pos: Vec<Vec<u32>> = ops.shape.iter().map(|&n| vec![u32::MAX; n]).collect();
        for (k, list) in need.iter().enumerate() {
            for (p, &i) in list.iter().enumerate() {
                pos[k][i] = p as u32;
            }
        }
        let cell_offset = |c: usize| -> Option<usize> {
            let mut off = 0;
            for (k, i) in ops.dims_of(c).into_iter().enumerate() {
                let p = pos[k][i];
                if p == u32::MAX {
                    return None;
                }
                off += p as usize * stride2[md[k]];
            }
            Some(off)
        };
        let shape = shape_of(region);
        let total: usize = shape.iter().product();
        let rank = shape.len();
        let out = super::mesh_ops::par_ranges(total, |range| {
            let mut out = Vec::with_capacity(range.len());
            let mut idx = vec![0usize; rank];
            let mut cell_idx = vec![0usize; md.len()];
            for flat in range {
                if flat % 4096 == 0 && cancel.is_cancelled() {
                    out.push(f64::NAN);
                    continue;
                }
                let mut r = flat;
                for d in (0..rank).rev() {
                    idx[d] = r % shape[d];
                    r /= shape[d];
                }
                // Offset of the non-mesh position in the read block (same
                // indices: only mesh dimensions were widened).
                let mut base = 0;
                for d in 0..rank {
                    if !md.contains(&d) {
                        base += idx[d] * stride2[d];
                    }
                }
                for (k, &d) in md.iter().enumerate() {
                    cell_idx[k] = req[k][idx[d]];
                }
                let c = ops.cell_of(&cell_idx);
                let at = |which: usize, c: usize| -> Option<f64> {
                    let v = vals[which][base + cell_offset(c)?];
                    v.is_finite().then_some(v)
                };
                out.push(
                    match op {
                        MeshOp::Grad { y } => ops
                            .grad::<1>(c, &|n| at(0, n).map(|v| [v]))
                            .map(|g| g[y as usize][0]),
                        MeshOp::GradMag => ops
                            .grad::<1>(c, &|n| at(0, n).map(|v| [v]))
                            .map(|g| g[0][0].hypot(g[1][0])),
                        MeshOp::Div | MeshOp::Vort => ops
                            .grad::<3>(c, &|n| Some(ops.to_vector(n, at(0, n)?, at(1, n)?)))
                            .map(|g| ops.div_or_vort(c, g, matches!(op, MeshOp::Vort))),
                    }
                    .unwrap_or(f64::NAN),
                );
            }
            out
        });
        cancel.check()?;
        Ok(out)
    }

    fn field(
        &self,
        f: &Field,
        g: &[AxisGeom],
        region: &Region,
        cancel: &CancelToken,
    ) -> Result<Vec<f64>> {
        match &f.file {
            None => self.input(&f.var, region, cancel),
            Some(file) => {
                let src = self.other(file)?;
                let var = src
                    .metadata()
                    .variable(&f.var)
                    .cloned()
                    .ok_or_else(|| Error::NoSuchVariable(f.var.clone()))?;
                let idx = real_indices(g, region)?;
                gather(src.as_ref(), &self.cache, &var, &idx, cancel)
            }
        }
    }

    /// Apply derivative steps in order: the last step is outermost.
    #[allow(clippy::too_many_arguments)]
    fn steps(
        &self,
        var: &str,
        steps: &[Step],
        method: Method,
        acc: usize,
        g: &[AxisGeom],
        region: &Region,
        cancel: &CancelToken,
    ) -> Result<Vec<f64>> {
        let Some((last, rest)) = steps.split_last() else {
            return self.input(var, region, cancel);
        };
        let vars = self.variable(var)?;
        let d = vars
            .dims
            .iter()
            .position(|x| x.name == last.dim)
            .ok_or_else(|| Error::Other(format!("no dimension {}", last.dim)))?;
        let inner = |r: &Region| self.steps(var, rest, method, acc, g, r, cancel);
        self.deriv_phys(&inner, region, g, d, last.order as usize, method, acc)
    }

    /// Derivative along `dim` in physical units (metric terms applied).
    #[allow(clippy::too_many_arguments)]
    fn deriv_phys(
        &self,
        f: &dyn Fn(&Region) -> Result<Vec<f64>>,
        region: &Region,
        g: &[AxisGeom],
        dim: usize,
        order: usize,
        method: Method,
        acc: usize,
    ) -> Result<Vec<f64>> {
        let mut out = deriv_raw(f, region, g, dim, order, method, acc)?;
        let shape = shape_of(region);
        let a = self.radius();
        match g[dim].phys {
            AxisPhys::Longitude => match lat_dim(g) {
                Some(y) => {
                    let factors: Vec<f64> = region[y]
                        .iter()
                        .map(|&v| inv_or_nan(a * g[y].position(v).cos()).powi(order as i32))
                        .collect();
                    scale_along(&mut out, &shape, y, &factors);
                }
                None => out.iter_mut().for_each(|x| *x /= a.powi(order as i32)),
            },
            AxisPhys::Latitude => out.iter_mut().for_each(|x| *x /= a.powi(order as i32)),
            _ => {}
        }
        Ok(out)
    }

    /// Divergence (`vort` false) or vertical vorticity of (u, v). On a
    /// longitude/latitude grid:
    /// div = (∂u/∂λ + ∂(v cos φ)/∂φ) / (a cos φ),
    /// ζ = (∂v/∂λ − ∂(u cos φ)/∂φ) / (a cos φ).
    #[allow(clippy::too_many_arguments)]
    fn div_or_vort(
        &self,
        u: &str,
        v: &str,
        x: Option<usize>,
        y: Option<usize>,
        vort: bool,
        g: &[AxisGeom],
        region: &Region,
        acc: usize,
        cancel: &CancelToken,
    ) -> Result<Vec<f64>> {
        let fd = Method::FiniteDifference;
        let (along_x, along_y) = if vort { (v, u) } else { (u, v) };
        let sign = if vort { -1.0 } else { 1.0 };
        let fx = |r: &Region| self.input(along_x, r, cancel);
        let fy = |r: &Region| self.input(along_y, r, cancel);
        let (x, y) = match (x, y) {
            // One direction: its term alone (the other has no dimension).
            (Some(x), None) => return self.deriv_phys(&fx, region, g, x, 1, fd, acc),
            (None, Some(y)) if g[y].phys != AxisPhys::Latitude => {
                let b = self.deriv_phys(&fy, region, g, y, 1, fd, acc)?;
                return Ok(b.iter().map(|b| sign * b).collect());
            }
            (x, Some(y)) => (x, y),
            (None, None) => return Err(Error::Other("no x or y dimension".into())),
        };
        let spherical =
            g[y].phys == AxisPhys::Latitude && x.is_none_or(|x| g[x].phys == AxisPhys::Longitude);
        if !spherical {
            let x = x.expect("x without latitude");
            let a = self.deriv_phys(&fx, region, g, x, 1, fd, acc)?;
            let b = self.deriv_phys(&fy, region, g, y, 1, fd, acc)?;
            return Ok(a.iter().zip(&b).map(|(a, b)| a + sign * b).collect());
        }
        // On the sphere: (∂a/∂λ ± ∂(b cos φ)/∂φ) / (R cos φ).
        let fy_cos = |r: &Region| -> Result<Vec<f64>> {
            let mut vals = self.input(along_y, r, cancel)?;
            let cos: Vec<f64> = r[y].iter().map(|&k| g[y].position(k).cos()).collect();
            scale_along(&mut vals, &shape_of(r), y, &cos);
            Ok(vals)
        };
        let b = deriv_raw(&fy_cos, region, g, y, 1, fd, acc)?;
        let mut out: Vec<f64> = match x {
            Some(x) => {
                let a = deriv_raw(&fx, region, g, x, 1, fd, acc)?;
                a.iter().zip(&b).map(|(a, b)| a + sign * b).collect()
            }
            None => b.iter().map(|b| sign * b).collect(),
        };
        let factors: Vec<f64> = region[y]
            .iter()
            .map(|&k| inv_or_nan(self.radius() * g[y].position(k).cos()))
            .collect();
        scale_along(&mut out, &shape_of(region), y, &factors);
        Ok(out)
    }

    // ---- expressions ----

    fn define_expr(&self, spec: &DerivedSpec) -> Result<Variable> {
        let Op::Expr {
            src,
            units,
            align,
            accuracy,
            axes,
        } = &spec.op
        else {
            unreachable!()
        };
        if ![2, 4, 6].contains(accuracy) {
            return Err(Error::Other("accuracy must be 2, 4 or 6".into()));
        }
        let mut env = DefEnv {
            s: self,
            align: align.clone(),
            accuracy: *accuracy,
            axes: axes.clone(),
            used: vec![],
            created: vec![],
        };
        let compiled = expr::compile(src, &mut env, align);
        let (used, created) = (env.used, env.created);
        let undo = || {
            for p in created.iter().rev() {
                let _ = self.remove(p);
            }
        };
        let c = match compiled {
            Ok(c) => c,
            Err(e) => {
                undo();
                return Err(Error::Other(e.describe(src)));
            }
        };
        let r = &c.leaves[c.reference];
        let rvar = match self.variable(&r.path) {
            Ok(v) => v,
            Err(e) => {
                undo();
                return Err(e);
            }
        };
        let dims: Vec<Dimension> = c
            .dims
            .iter()
            .map(|d| Dimension {
                name: d.name.clone(),
                len: d.len,
                unlimited: false,
            })
            .collect();
        let chunks = rvar.storage.chunks.as_ref().map(|ch| {
            c.dims
                .iter()
                .map(|d| {
                    rvar.dims
                        .iter()
                        .position(|x| x.name == d.name)
                        .map(|i| ch[i])
                        .unwrap_or(d.len.clamp(1, 4096))
                })
                .collect()
        });
        let mut spec = spec.clone();
        let name = if !spec.name.trim().is_empty() {
            spec.name.clone()
        } else {
            c.name.clone().unwrap_or_else(|| formula_name(src))
        };
        let name = sanitize(&name);
        let group = parent_path(&rvar.path);
        let name = unique_name(&self.meta(), &group, &name);
        spec.name = name.clone();
        let one_line: String = src
            .lines()
            .map(|l| l.split('#').next().unwrap_or("").trim())
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join("; ");
        // Other files by their name only.
        let one_line = short_paths(&one_line);
        let long_name = if one_line.chars().count() > 100 {
            format!("{}…", one_line.chars().take(99).collect::<String>())
        } else {
            one_line
        };
        let mut attrs = vec![
            Attribute {
                name: "long_name".into(),
                value: AttrValue::Str(long_name),
            },
            Attribute {
                name: DERIVED_ATTR.into(),
                value: AttrValue::Str(src.trim().to_string()),
            },
        ];
        let units = units
            .clone()
            .filter(|u| !u.trim().is_empty())
            .or(c.units.clone());
        if let Some(u) = units.filter(|u| !u.is_empty()) {
            attrs.push(Attribute {
                name: "units".into(),
                value: AttrValue::Str(u),
            });
        }
        if c.signed {
            attrs.push(Attribute {
                name: super::SIGNED_ATTR.into(),
                value: AttrValue::Str("true".into()),
            });
        }
        // On the reference's grid: keep how to place it.
        let same_grid = r.drop.iter().all(|d| !*d)
            && rvar.dims.len() == c.dims.len()
            && rvar.dims.iter().zip(&c.dims).all(|(a, b)| a.name == b.name);
        if same_grid {
            for keep in ["coordinates", "grid_mapping", "mesh", "location"] {
                if let Some(a) = rvar.attr(keep) {
                    attrs.push(Attribute {
                        name: keep.into(),
                        value: a.clone(),
                    });
                }
            }
        }
        let var = Variable {
            name: name.clone(),
            path: join_path(&group, &name),
            dims,
            dtype: DType::F32,
            attrs,
            storage: Storage {
                chunks,
                filters: vec![],
            },
        };
        let prepared = match self.prepare(c, align) {
            Ok(p) => p,
            Err(e) => {
                undo();
                return Err(e);
            }
        };
        self.exprs
            .lock()
            .insert(var.path.clone(), Arc::new(prepared));
        self.insert(spec, var.clone(), false, used);
        Ok(var)
    }

    /// Work out how each leaf lines up with the result.
    fn prepare(&self, c: Compiled, align: &[AlignDim]) -> Result<Prepared> {
        let how = |a: &str, b: &str| {
            align
                .iter()
                .find(|x| x.dim == a || x.dim == b)
                .map(|x| x.how)
        };
        let mut maps = Vec::with_capacity(c.leaves.len());
        for l in &c.leaves {
            let mut m = Vec::with_capacity(l.dims.len());
            for (j, ld) in l.dims.iter().enumerate() {
                if l.drop[j] {
                    m.push(Map::Broadcast);
                    continue;
                }
                let r = c.dims.iter().position(|d| d.name == ld.name).or_else(|| {
                    c.dims.iter().position(|d| {
                        ld.kind != AxisKind::Other
                            && std::mem::discriminant(&d.kind) == std::mem::discriminant(&ld.kind)
                            && how(&d.name, &ld.name).is_some()
                    })
                });
                let Some(r) = r else {
                    if ld.len == 1 {
                        m.push(Map::Broadcast);
                        continue;
                    }
                    return Err(Error::Other(format!(
                        "{} has no place in the result",
                        ld.name
                    )));
                };
                let rd = &c.dims[r];
                if ld.src.file == rd.src.file && ld.name == rd.name && ld.len == rd.len {
                    m.push(Map::Direct(r));
                    continue;
                }
                match how(&rd.name, &ld.name) {
                    Some(AlignHow::Index) | None if ld.len == rd.len => m.push(Map::Direct(r)),
                    Some(AlignHow::Index) => {
                        return Err(Error::Other(format!(
                            "{} cannot be matched by position: {} points against {}",
                            rd.name, ld.len, rd.len
                        )));
                    }
                    None => {
                        return Err(Error::Other(format!(
                            "{} differs between the inputs",
                            rd.name
                        )));
                    }
                    Some(h) => {
                        let (from, phys, period) = self.comparable(&ld.src)?;
                        let (mut to, _, _) = self.comparable(&rd.src)?;
                        if phys == AxisPhys::Longitude && period.is_none() {
                            // Bring each target within reach of the source's
                            // longitudes (−180…180 against 0…360).
                            let lo = from.iter().copied().fold(f64::INFINITY, f64::min);
                            let hi = from.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                            let tau = std::f64::consts::TAU;
                            for t in &mut to {
                                for c in [*t, *t - tau, *t + tau] {
                                    if c >= lo - 1e-9 && c <= hi + 1e-9 {
                                        *t = c;
                                        break;
                                    }
                                }
                            }
                        }
                        let table = expr::align_table(&from, &to, period, h);
                        m.push(Map::Interp(r, Arc::new(table)));
                    }
                }
            }
            maps.push(m);
        }
        Ok(Prepared { c, maps })
    }

    /// Positions along a dimension that compare across files: radians on
    /// longitude and latitude, seconds from 1970 on time (by date), metres
    /// or pascals on levels, raw values otherwise. Also the physical kind and
    /// the period of a global longitude.
    fn comparable(&self, d: &DimSrc) -> Result<(Vec<f64>, AxisPhys, Option<f64>)> {
        let (src, meta, var): (SharedSource, Arc<DatasetMeta>, Variable) = match &d.file {
            None => {
                let meta = Arc::new(self.meta_with_hidden());
                let var = self.variable(&d.var)?;
                let g = self.geom(&d.var)?;
                let ax = g
                    .get(d.index)
                    .ok_or_else(|| Error::Other("no such dimension".into()))?;
                if ax.phys != AxisPhys::Time {
                    return Ok((ax.pos.to_vec(), ax.phys, ax.period));
                }
                (self.base.clone(), meta, var)
            }
            Some(f) => {
                let src = self.other(f)?;
                let meta = src.metadata();
                let var = meta
                    .variable(&d.var)
                    .cloned()
                    .ok_or_else(|| Error::NoSuchVariable(d.var.clone()))?;
                (src, meta, var)
            }
        };
        let g = axes_for(src.as_ref(), &meta, &var)?;
        let ax = g
            .get(d.index)
            .ok_or_else(|| Error::Other("no such dimension".into()))?;
        if ax.phys == AxisPhys::Time {
            let cf = VarCf::analyze(&meta, &var);
            let dc = &cf.dims[d.index];
            if let Some(t) = dc.time {
                let coord = crate::coords::read_coord(src.as_ref(), &meta, dc)?;
                if let Some(v) = coord.values {
                    let secs: Vec<f64> = v
                        .iter()
                        .map(|&x| t.absolute_seconds(x).unwrap_or(f64::NAN))
                        .collect();
                    return Ok((secs, AxisPhys::Time, None));
                }
            }
        }
        Ok((ax.pos.to_vec(), ax.phys, ax.period))
    }

    fn same_coords(&self, a: &DimSrc, b: &DimSrc) -> Option<bool> {
        let (x, px, _) = self.comparable(a).ok()?;
        let (y, py, _) = self.comparable(b).ok()?;
        if px == AxisPhys::Index || py == AxisPhys::Index {
            return Some(x.len() == y.len());
        }
        Some(
            x.len() == y.len()
                && x.iter()
                    .zip(&y)
                    .all(|(a, b)| (a - b).abs() <= 1e-6 * a.abs().max(b.abs()).max(1.0)),
        )
    }

    /// Horizontal (and vertical) dimensions of a variable for vector
    /// operators, as `map` says (see [`AxisMap::resolve`]); on meshes the
    /// cells. x or y is empty where there is no such dimension (or it has
    /// one point): operators leave that direction out.
    pub(super) fn axes_of(&self, path: &str, map: &AxisMap) -> Result<Axes> {
        let var = self.variable(path)?;
        let meta = self.meta_with_hidden();
        let cf = VarCf::analyze(&meta, &var);
        let dims: Vec<(&str, AxisKind, usize)> = cf
            .dims
            .iter()
            .map(|d| (d.dim.as_str(), d.kind, d.len))
            .collect();
        let [x, y, z, _] = map.resolve(&dims);
        let name = |i: Option<usize>| i.filter(|&i| dims[i].2 > 1).map(|i| dims[i].0.to_string());
        let z = name(z);
        if self.mesh_spec(&var).is_some() {
            return Ok(Axes {
                x: String::new(),
                y: String::new(),
                z,
            });
        }
        match (name(x), name(y)) {
            (None, None) => Err(Error::Other(format!(
                "{} has no x or y dimension with more than one point \
                 (choose them under Dimensions)",
                var.name
            ))),
            (x, y) => Ok(Axes {
                x: x.unwrap_or_default(),
                y: y.unwrap_or_default(),
                z,
            }),
        }
    }

    /// The index range `a..b` of the coordinates of `dim` between two bounds
    /// (values in the coordinate's units, or dates).
    fn index_range(&self, path: &str, dim: &str, lo: &Bound, hi: &Bound) -> Result<(usize, usize)> {
        let var = self.variable(path)?;
        let meta = self.meta_with_hidden();
        let cf = VarCf::analyze(&meta, &var);
        let dc = cf
            .dims
            .iter()
            .find(|d| d.dim == dim)
            .ok_or_else(|| Error::Other(format!("no dimension {dim}")))?;
        let coord = crate::coords::read_coord(self, &meta, dc)?;
        let values: Vec<f64> = match &coord.values {
            Some(v) => v.to_vec(),
            None => (0..dc.len).map(|i| i as f64).collect(),
        };
        let (a, b, inclusive) = match (lo, hi) {
            (Bound::Value(a), Bound::Value(b)) => (a.min(*b), a.max(*b), true),
            (Bound::Date(a), Bound::Date(b)) => {
                let t = dc
                    .time
                    .ok_or_else(|| Error::Other(format!("{dim} has no dates (no time units)")))?;
                let (a0, _) = expr::date_bounds(a)
                    .ok_or_else(|| Error::Other(format!("\"{a}\" is not a date")))?;
                let (b0, b1) = expr::date_bounds(b)
                    .ok_or_else(|| Error::Other(format!("\"{b}\" is not a date")))?;
                let (x, y) = (t.encode(&a0), t.encode(&b1));
                if b0 == b1 {
                    (x, y, true)
                } else {
                    (x, y, false)
                }
            }
            _ => {
                return Err(Error::Other(
                    "give both ends of a range as dates, or both as numbers".into(),
                ));
            }
        };
        let tol = 1e-9 * a.abs().max(b.abs()).max(1.0);
        // Around a periodic axis (longitude) a range runs eastward from the
        // first bound to the second, across the seam if need be: 350 to 10
        // is 20 degrees. Indices past the end wrap.
        if let (Bound::Value(lo), Bound::Value(hi)) = (lo, hi)
            && let Some(d) = var.dims.iter().position(|x| x.name == dim)
            && let Some(period) = self.geom(path)?[d].period
            && values.len() > 1
            && values.windows(2).all(|w| w[1] > w[0])
        {
            let g = self.geom(path)?;
            let n = values.len();
            let (p0, p1) = (g[d].pos[0], g[d].pos[n - 1]);
            // The period in the coordinate's own units.
            let p = period * (values[n - 1] - values[0]) / (p1 - p0);
            let (mut a, mut b) = (*lo, *hi);
            if b < a {
                b += p;
            }
            let k = ((a - values[0]) / p).floor();
            (a, b) = (a - k * p, b - k * p);
            let inside = |v: f64| v >= a - tol && v <= b + tol;
            let first: Vec<usize> = (0..n).filter(|&i| inside(values[i])).collect();
            let wrapped: Vec<usize> = (0..n)
                .filter(|&i| !first.contains(&i) && inside(values[i] + p))
                .collect();
            let start = match (first.first(), wrapped.first()) {
                (Some(&f), _) => f,
                (None, Some(&w)) => w,
                (None, None) => {
                    return Err(Error::Other(format!(
                        "no {dim} in that range ({lo} to {hi})"
                    )));
                }
            };
            return Ok((start, start + first.len() + wrapped.len()));
        }
        let hits: Vec<usize> = values
            .iter()
            .enumerate()
            .filter(|(_, v)| {
                **v >= a - tol
                    && if inclusive {
                        **v <= b + tol
                    } else {
                        **v < b - tol
                    }
            })
            .map(|(i, _)| i)
            .collect();
        match (hits.first(), hits.last()) {
            (Some(&f), Some(&l)) => Ok((f, l + 1)),
            _ => Err(Error::Other(format!(
                "no {dim} in that range ({} to {})",
                bound_text(lo),
                bound_text(hi)
            ))),
        }
    }

    fn eval_expr(&self, d: &Derived, region: &Region, cancel: &CancelToken) -> Result<Vec<f64>> {
        let p = self
            .exprs
            .lock()
            .get(&d.var.path)
            .cloned()
            .ok_or_else(|| Error::Other(format!("{} is not ready", d.var.name)))?;
        let g = self.geom(&d.var.path)?;
        let ridx = real_indices(&g, region)?;
        let shape = shape_of(region);
        let n: usize = shape.iter().product();
        let mut vals = Vec::with_capacity(p.c.leaves.len());
        for (l, m) in p.c.leaves.iter().zip(&p.maps) {
            vals.push(self.leaf_values(l, m, &ridx, &shape, cancel)?);
        }
        Ok(expr::eval(&p.c.ir, vals, n))
    }

    /// A leaf's values at every point of the result's region (broadcast,
    /// and interpolated where its grid differs).
    fn leaf_values(
        &self,
        l: &LeafRef,
        maps: &[Map],
        ridx: &[Vec<usize>],
        shape: &[usize],
        cancel: &CancelToken,
    ) -> Result<Vec<f64>> {
        let lists: Vec<Vec<usize>> = maps
            .iter()
            .map(|m| match m {
                Map::Direct(r) => ridx[*r].clone(),
                Map::Broadcast => vec![0],
                Map::Interp(r, t) => {
                    let mut s: Vec<usize> = ridx[*r]
                        .iter()
                        .filter_map(|&k| t[k])
                        .flat_map(|(a, b, _)| [a, b])
                        .collect();
                    s.sort_unstable();
                    s.dedup();
                    if s.is_empty() {
                        s.push(0);
                    }
                    s
                }
            })
            .collect();
        let data = match &l.file {
            None => {
                let var = self.variable(&l.path)?;
                gather(self, &self.cache, &var, &lists, cancel)?
            }
            Some(f) => {
                let src = self.other(f)?;
                let var = src
                    .metadata()
                    .variable(&l.path)
                    .cloned()
                    .ok_or_else(|| Error::NoSuchVariable(format!("{f}:{}", l.path)))?;
                gather(src.as_ref(), &self.cache, &var, &lists, cancel)?
            }
        };
        // The leaf on the result's grid, dimension for dimension: as read.
        if maps.len() == shape.len()
            && maps
                .iter()
                .enumerate()
                .all(|(j, m)| matches!(m, Map::Direct(r) if *r == j))
        {
            return Ok(data);
        }
        let rank = lists.len();
        let mut lstride = vec![1usize; rank];
        for j in (0..rank.saturating_sub(1)).rev() {
            lstride[j] = lstride[j + 1] * lists[j + 1].len();
        }
        // Per result dimension and position: (offset in `data`, weight).
        let mut per: Vec<Vec<Vec<(usize, f64)>>> =
            shape.iter().map(|&s| vec![vec![(0, 1.0)]; s]).collect();
        let mut interp = false;
        for (j, m) in maps.iter().enumerate() {
            match m {
                Map::Direct(r) => {
                    for (p, slot) in per[*r].iter_mut().enumerate() {
                        *slot = vec![(p * lstride[j], 1.0)];
                    }
                }
                Map::Broadcast => {}
                Map::Interp(r, t) => {
                    interp = true;
                    let at = |i: usize| lists[j].binary_search(&i).unwrap_or(0) * lstride[j];
                    for (p, slot) in per[*r].iter_mut().enumerate() {
                        *slot = match t[ridx[*r][p]] {
                            None => vec![],
                            Some((a, _, 0.0)) => vec![(at(a), 1.0)],
                            Some((a, b, w)) => vec![(at(a), 1.0 - w), (at(b), w)],
                        };
                    }
                }
            }
        }
        let n: usize = shape.iter().product();
        let mut out = vec![f64::NAN; n];
        if shape.is_empty() {
            out.fill(data.first().copied().unwrap_or(f64::NAN));
            return Ok(out);
        }
        let rr = shape.len();
        let mut idx = vec![0usize; rr];
        for o in out.iter_mut() {
            if !interp {
                let off: usize = (0..rr).map(|r| per[r][idx[r]][0].0).sum();
                *o = data[off];
            } else {
                // Every combination of the corners along each dimension.
                let lists: Vec<&Vec<(usize, f64)>> = (0..rr).map(|r| &per[r][idx[r]]).collect();
                if lists.iter().all(|l| !l.is_empty()) {
                    let mut c = vec![0usize; rr];
                    let (mut sum, mut wsum) = (0.0, 0.0);
                    'corners: loop {
                        let (mut off, mut w) = (0usize, 1.0);
                        for r in 0..rr {
                            let (dof, dw) = lists[r][c[r]];
                            off += dof;
                            w *= dw;
                        }
                        let v = data[off];
                        if w > 0.0 && !v.is_nan() {
                            sum += w * v;
                            wsum += w;
                        }
                        let mut r = rr;
                        loop {
                            if r == 0 {
                                break 'corners;
                            }
                            r -= 1;
                            c[r] += 1;
                            if c[r] < lists[r].len() {
                                break;
                            }
                            c[r] = 0;
                        }
                    }
                    // Missing neighbours are left out while at least half
                    // the weight remains.
                    if wsum >= 0.5 - 1e-12 {
                        *o = sum / wsum;
                    }
                }
            }
            let mut r = rr;
            while r > 0 {
                r -= 1;
                idx[r] += 1;
                if idx[r] < shape[r] {
                    break;
                }
                idx[r] = 0;
            }
        }
        Ok(out)
    }

    fn read_derived(
        &self,
        d: &Derived,
        slab: &Hyperslab,
        cancel: &CancelToken,
    ) -> Result<(Vec<usize>, Vec<f64>)> {
        let shape = d.var.shape();
        slab.validate(&shape)?;
        let region: Region = slab
            .0
            .iter()
            .map(|s| (0..s.count).map(|i| s.source_index(i) as isize).collect())
            .collect();
        let vals = if region.iter().any(Vec::is_empty) {
            vec![]
        } else {
            self.eval(d, &region, cancel)?
        };
        Ok((slab.shape(), vals))
    }
}

impl DataSource for DerivedSource {
    fn location(&self) -> &Location {
        self.base.location()
    }

    fn cache_file(&self, var: &str) -> Option<std::path::PathBuf> {
        // Derived values depend on definitions and settings: not cached.
        if self.is_derived(var) {
            None
        } else {
            self.base.cache_file(var)
        }
    }

    fn cache_identity(&self, var: &str) -> Option<(std::path::PathBuf, String)> {
        if self.is_derived(var) {
            self.derived_identity(var)
        } else {
            self.base.cache_identity(var)
        }
    }

    fn uid(&self) -> u64 {
        self.base.uid()
    }

    fn metadata(&self) -> Arc<DatasetMeta> {
        self.meta()
    }

    fn read_f32(&self, var: &str, slab: &Hyperslab, cancel: &CancelToken) -> Result<NdArray<f32>> {
        match self.derived(var) {
            Some(d) => {
                let (shape, v) = self.read_derived(&d, slab, cancel)?;
                Ok(NdArray::new(
                    shape,
                    v.into_iter().map(|x| x as f32).collect::<Vec<_>>(),
                ))
            }
            None => self.base.read_f32(var, slab, cancel),
        }
    }

    fn read_f64(&self, var: &str, slab: &Hyperslab, cancel: &CancelToken) -> Result<NdArray<f64>> {
        match self.derived(var) {
            Some(d) => {
                let (shape, v) = self.read_derived(&d, slab, cancel)?;
                Ok(NdArray::new(shape, v))
            }
            None => self.base.read_f64(var, slab, cancel),
        }
    }

    fn read_strings(&self, var: &str) -> Result<Vec<String>> {
        self.base.read_strings(var)
    }

    fn define(&self, spec: &DerivedSpec) -> Result<Variable> {
        DerivedSource::define(self, spec)
    }

    fn remove_derived(&self, path: &str) -> Result<()> {
        self.remove(path)
    }

    fn redefine(&self, path: &str, spec: &DerivedSpec) -> Result<(Variable, Vec<String>)> {
        DerivedSource::redefine(self, path, spec)
    }

    fn derived_specs(&self) -> Vec<DerivedSpec> {
        self.specs()
    }

    fn radius(&self) -> Option<f64> {
        Some(DerivedSource::radius(self))
    }

    fn set_radius(&self, radius: f64) -> Result<()> {
        DerivedSource::set_radius(self, radius)
    }

    fn python_code(&self, path: &str, ds: &str, prefix: &str) -> Result<super::PythonCode> {
        self.derived_python(path, ds, prefix)
    }

    fn save_target(&self) -> std::result::Result<crate::save::SaveTarget, String> {
        self.base.save_target()
    }

    fn save_derived(
        &self,
        var: &str,
        name: &str,
        cancel: &CancelToken,
        progress: &dyn Fn(f32),
    ) -> Result<crate::save::SavedVar> {
        crate::save::save_derived(self, var, name, cancel, progress)
    }
}

// ---- helpers ----

/// Derivative along `dim` in coordinate units (radians on lon/lat).
fn deriv_raw(
    f: &dyn Fn(&Region) -> Result<Vec<f64>>,
    region: &Region,
    g: &[AxisGeom],
    dim: usize,
    order: usize,
    method: Method,
    acc: usize,
) -> Result<Vec<f64>> {
    let ax = &g[dim];
    let want = &region[dim];
    let n = ax.len() as isize;
    if let (Method::Spectral { filter }, Some(period)) = (method, ax.period)
        && ax.uniform
    {
        let mut full = region.clone();
        full[dim] = (0..n).collect();
        let vals = f(&full)?;
        let shape = shape_of(&full);
        let d = spectral::derivative(&vals, &shape, dim, period.abs(), order, filter);
        // Positions decrease along a descending axis: flip the sign of odd
        // orders.
        let d = if period < 0.0 && order % 2 == 1 {
            d.into_iter().map(|x| -x).collect()
        } else {
            d
        };
        let picks: Vec<usize> = want.iter().map(|&v| ax.wrap(v)).collect();
        return Ok(select_along(&d, &shape, dim, &picks));
    }
    let h = fd::halo(order, acc) as isize;
    let lo = *want.iter().min().unwrap_or(&0);
    let hi = *want.iter().max().unwrap_or(&0);
    let (start, end) = if ax.period.is_some() {
        (lo - h, hi + h)
    } else {
        ((lo - h).max(0), (hi + h).min(n - 1))
    };
    let mut ext = region.clone();
    ext[dim] = (start..=end).collect();
    let vals = f(&ext)?;
    let shape = shape_of(&ext);
    let pos: Vec<f64> = ext[dim].iter().map(|&v| ax.position(v)).collect();
    let d = fd::derivative(&vals, &shape, dim, &pos, order, acc);
    let picks: Vec<usize> = want.iter().map(|&v| (v - start) as usize).collect();
    Ok(select_along(&d, &shape, dim, &picks))
}

fn check_cells(v: &Variable, dims: &[usize], cells: &[Vec<usize>]) -> Result<()> {
    if dims.is_empty() {
        return Err(Error::Other("a section needs the mesh's dimensions".into()));
    }
    if !(1..=100_000).contains(&cells.len()) {
        return Err(Error::Other("a section needs 1 to 100000 cells".into()));
    }
    for c in cells {
        if c.len() != dims.len() || c.iter().zip(dims).any(|(&i, &d)| i >= v.dims[d].len) {
            return Err(Error::Other("a section's cell is outside the mesh".into()));
        }
    }
    Ok(())
}

fn check_section(x: usize, y: usize, n: usize) -> Result<()> {
    if x == y {
        return Err(Error::Other(
            "a section needs two different dimensions".into(),
        ));
    }
    if !(2..=100_000).contains(&n) {
        return Err(Error::Other("a section needs 2 to 100000 points".into()));
    }
    Ok(())
}

/// Position (in the axis's units) at a fractional index-space coordinate
/// (cell `i` spans `[i, i + 1)`, its centre at `i + 0.5`).
fn axis_at(g: &AxisGeom, f: f64) -> f64 {
    let n = g.len();
    if n == 0 {
        return f;
    }
    if n == 1 {
        return g.pos[0];
    }
    let u = (f - 0.5).clamp(0.0, (n - 1) as f64);
    let i = (u.floor() as usize).min(n - 2);
    let t = u - i as f64;
    g.pos[i] * (1.0 - t) + g.pos[i + 1] * t
}

fn distance_units(g: &[AxisGeom], x: usize, y: usize) -> &'static str {
    match (g[x].phys, g[y].phys) {
        (AxisPhys::Longitude, AxisPhys::Latitude)
        | (AxisPhys::Latitude, AxisPhys::Longitude)
        | (AxisPhys::Length, AxisPhys::Length) => "km",
        _ => "1",
    }
}

/// Cumulative distance from the start at each of a section's points.
fn section_distances(
    g: &[AxisGeom],
    x: usize,
    y: usize,
    a: [f64; 2],
    b: [f64; 2],
    n: usize,
    radius: f64,
) -> Vec<f64> {
    let at = |k: usize| {
        let t = if n > 1 {
            k as f64 / (n - 1) as f64
        } else {
            0.0
        };
        [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
    };
    let (gx, gy) = (&g[x], &g[y]);
    let step = |p: [f64; 2], q: [f64; 2]| -> f64 {
        match (gx.phys, gy.phys) {
            (AxisPhys::Longitude, AxisPhys::Latitude)
            | (AxisPhys::Latitude, AxisPhys::Longitude) => {
                let ll = |p: [f64; 2]| {
                    let (u, v) = (axis_at(gx, p[0]), axis_at(gy, p[1]));
                    if gx.phys == AxisPhys::Longitude {
                        (u, v)
                    } else {
                        (v, u)
                    }
                };
                let ((l1, f1), (l2, f2)) = (ll(p), ll(q));
                let h = ((f2 - f1) / 2.0).sin().powi(2)
                    + f1.cos() * f2.cos() * ((l2 - l1) / 2.0).sin().powi(2);
                2.0 * radius / 1000.0 * h.sqrt().min(1.0).asin()
            }
            (AxisPhys::Length, AxisPhys::Length) => {
                let dx = axis_at(gx, q[0]) - axis_at(gx, p[0]);
                let dy = axis_at(gy, q[1]) - axis_at(gy, p[1]);
                dx.hypot(dy) / 1000.0
            }
            _ => (q[0] - p[0]).hypot(q[1] - p[1]),
        }
    };
    let mut out = Vec::with_capacity(n);
    let mut d = 0.0;
    for k in 0..n {
        if k > 0 {
            d += step(at(k - 1), at(k));
        }
        out.push(d);
    }
    out
}

/// A point of a section for its long name: coordinates where known.
fn point_text(g: &[AxisGeom], x: usize, y: usize, p: [f64; 2]) -> String {
    let fmt = |ax: &AxisGeom, f: f64| match ax.phys {
        AxisPhys::Longitude => {
            let l = (axis_at(ax, f).to_degrees() + 180.0).rem_euclid(360.0) - 180.0;
            format!("{:.2}°{}", l.abs(), if l < 0.0 { "W" } else { "E" })
        }
        AxisPhys::Latitude => {
            let l = axis_at(ax, f).to_degrees();
            format!("{:.2}°{}", l.abs(), if l < 0.0 { "S" } else { "N" })
        }
        AxisPhys::Index => format!("{} {:.1}", ax.dim, f - 0.5),
        _ => format!(
            "{} {}",
            ax.dim,
            crate::coords::format_data_value(axis_at(ax, f))
        ),
    };
    if g[y].phys == AxisPhys::Latitude {
        format!("({}, {})", fmt(&g[y], p[1]), fmt(&g[x], p[0]))
    } else {
        format!("({}, {})", fmt(&g[x], p[0]), fmt(&g[y], p[1]))
    }
}

/// A mean's index range must be non-empty and inside the dimension; on a
/// periodic axis it may run past the end (it wraps), once round at most.
fn check_range(range: Option<(usize, usize)>, len: usize, periodic: bool) -> Result<()> {
    match range {
        Some((a, b)) if a >= b || a >= len || b > if periodic { a + len } else { len } => {
            Err(Error::Other(format!(
                "the range {a}..{b} is empty or outside the dimension (0..{len})"
            )))
        }
        _ => Ok(()),
    }
}

fn range_suffix(range: Option<(usize, usize)>) -> String {
    range
        .map(|(a, b)| format!("_{a}_{}", b - 1))
        .unwrap_or_default()
}

fn range_text(range: Option<(usize, usize)>) -> String {
    range
        .map(|(a, b)| format!(" (indices {a}–{})", b - 1))
        .unwrap_or_default()
}

fn lat_dim(g: &[AxisGeom]) -> Option<usize> {
    g.iter().position(|a| a.phys == AxisPhys::Latitude)
}

fn inv_or_nan(x: f64) -> f64 {
    if x.abs() < 1e-6 { f64::NAN } else { 1.0 / x }
}

fn shape_of(r: &Region) -> Vec<usize> {
    r.iter().map(Vec::len).collect()
}

fn real_indices(g: &[AxisGeom], region: &Region) -> Result<Vec<Vec<usize>>> {
    region
        .iter()
        .zip(g)
        .map(|(idx, ax)| {
            idx.iter()
                .map(|&v| {
                    if ax.period.is_some() {
                        Ok(ax.wrap(v))
                    } else if v >= 0 && (v as usize) < ax.len() {
                        Ok(v as usize)
                    } else {
                        Err(Error::InvalidSelection(format!(
                            "index {v} outside {}",
                            ax.dim
                        )))
                    }
                })
                .collect()
        })
        .collect()
}

/// Multiply every element by `f[index along dim]`.
fn scale_along(vals: &mut [f64], shape: &[usize], dim: usize, f: &[f64]) {
    let inner: usize = shape[dim + 1..].iter().product();
    let len = shape[dim];
    if vals.is_empty() || inner == 0 || len == 0 {
        return;
    }
    for block in vals.chunks_mut(inner * len) {
        for (row, s) in block.chunks_mut(inner).zip(f) {
            row.iter_mut().for_each(|x| *x *= s);
        }
    }
}

/// Keep positions `picks` along `dim`.
fn select_along(vals: &[f64], shape: &[usize], dim: usize, picks: &[usize]) -> Vec<f64> {
    let inner: usize = shape[dim + 1..].iter().product();
    let len = shape[dim];
    let outer: usize = shape[..dim].iter().product();
    let mut out = Vec::with_capacity(outer * picks.len() * inner);
    if let Some(&p0) = picks.first()
        && picks.windows(2).all(|w| w[1] == w[0] + 1)
    {
        // One run per outer index.
        let run = picks.len() * inner;
        for o in 0..outer {
            let s = (o * len + p0) * inner;
            out.extend_from_slice(&vals[s..s + run]);
        }
        return out;
    }
    for o in 0..outer {
        for &p in picks {
            let s = (o * len + p) * inner;
            out.extend_from_slice(&vals[s..s + inner]);
        }
    }
    out
}

/// NaN-skipping mean along `dim` (result has length 1 there).
fn mean_along(vals: &[f64], shape: &[usize], dim: usize) -> Vec<f64> {
    let inner: usize = shape[dim + 1..].iter().product();
    let len = shape[dim];
    let outer: usize = shape[..dim].iter().product();
    let mut out = vec![f64::NAN; outer * inner];
    if inner == 0 {
        return out;
    }
    // Row by row (contiguous), adding in the same order per cell. The sums
    // start at +0, so adding 0 for a missing value changes nothing.
    let mut sum = vec![0.0f64; inner];
    let mut cnt = vec![0u32; inner];
    for (o, dst) in out.chunks_mut(inner).enumerate() {
        sum.fill(0.0);
        cnt.fill(0);
        for i in 0..len {
            let row = &vals[(o * len + i) * inner..(o * len + i + 1) * inner];
            for ((s, c), &v) in sum.iter_mut().zip(cnt.iter_mut()).zip(row) {
                let ok = !v.is_nan();
                *s += if ok { v } else { 0.0 };
                *c += ok as u32;
            }
        }
        for ((d, &s), &c) in dst.iter_mut().zip(&sum).zip(&cnt) {
            if c > 0 {
                *d = s / c as f64;
            }
        }
    }
    out
}

/// Bytes of input a mean or reduction reads at once along its dimension.
const REDUCE_PIECE_BYTES: usize = 64 << 20;
/// Bytes of input a median may hold (it needs every value of a cell).
const MEDIAN_BYTES: usize = 256 << 20;

/// Running state of a mean or reduction along a dimension, per output cell,
/// fed piece by piece. Values arrive in order along the dimension, so sums
/// and integrals add up in the same order as over the whole range.
struct Accum {
    kind: Option<Reduction>,
    n: Vec<u32>,
    /// Sum, extreme, Welford mean or integral so far.
    a: Vec<f64>,
    /// Welford's sum of squared deviations, or the last valid value.
    b: Vec<f64>,
    /// Position of the last valid value (integrals).
    p: Vec<f64>,
}

impl Accum {
    fn new(kind: Option<Reduction>, cells: usize) -> Accum {
        let start = match kind {
            Some(Reduction::Min) => f64::INFINITY,
            Some(Reduction::Max) => f64::NEG_INFINITY,
            _ => 0.0,
        };
        let two = matches!(
            kind,
            Some(Reduction::Var | Reduction::Std | Reduction::Integral)
        );
        Accum {
            kind,
            n: vec![0; cells],
            a: vec![start; cells],
            b: if two { vec![0.0; cells] } else { vec![] },
            p: if kind == Some(Reduction::Integral) {
                vec![0.0; cells]
            } else {
                vec![]
            },
        }
    }

    /// Add a piece of shape `outer × len × inner`; `pos` are the positions
    /// along the dimension (integrals only).
    fn add(&mut self, vals: &[f64], outer: usize, len: usize, inner: usize, pos: &[f64]) {
        for o in 0..outer {
            for i in 0..len {
                let row = &vals[(o * len + i) * inner..(o * len + i + 1) * inner];
                for (j, &v) in row.iter().enumerate() {
                    if v.is_nan() {
                        continue;
                    }
                    let c = o * inner + j;
                    self.n[c] += 1;
                    match self.kind {
                        None | Some(Reduction::Sum) => self.a[c] += v,
                        Some(Reduction::Min) => self.a[c] = self.a[c].min(v),
                        Some(Reduction::Max) => self.a[c] = self.a[c].max(v),
                        Some(Reduction::Var | Reduction::Std) => {
                            let delta = v - self.a[c];
                            self.a[c] += delta / self.n[c] as f64;
                            self.b[c] += delta * (v - self.a[c]);
                        }
                        Some(Reduction::Integral) => {
                            if self.n[c] > 1 {
                                self.a[c] += (pos[i] - self.p[c]).abs() * (self.b[c] + v) / 2.0;
                            }
                            self.b[c] = v;
                            self.p[c] = pos[i];
                        }
                        Some(Reduction::Median) => unreachable!("medians are not streamed"),
                    }
                }
            }
        }
    }

    fn finish(self) -> Vec<f64> {
        (0..self.n.len())
            .map(|c| {
                let n = self.n[c];
                if n == 0 {
                    return f64::NAN;
                }
                match self.kind {
                    None => self.a[c] / n as f64,
                    Some(Reduction::Var) => self.b[c] / n as f64,
                    Some(Reduction::Std) => (self.b[c] / n as f64).sqrt(),
                    _ => self.a[c],
                }
            })
            .collect()
    }
}

/// `vals − mean`, `mean` having length 1 along `dim`.
fn broadcast_sub(vals: &[f64], shape: &[usize], dim: usize, mean: &[f64]) -> Vec<f64> {
    let inner: usize = shape[dim + 1..].iter().product();
    let len = shape[dim];
    let mut out = vals.to_vec();
    if inner == 0 || len == 0 {
        return out;
    }
    for (blk, m) in out.chunks_mut(len * inner).zip(mean.chunks(inner)) {
        for row in blk.chunks_mut(inner) {
            row.iter_mut().zip(m).for_each(|(x, &m)| *x -= m);
        }
    }
    out
}

/// Per dimension: (block index, [(output position, offset in block)]).
type BlockGroups = Vec<(usize, Vec<(usize, usize)>)>;

/// Read the elements at `idx` (per-dimension index lists) of `var` from
/// `src`, decoded, through the block cache.
fn gather(
    src: &dyn DataSource,
    cache: &BlockCache,
    var: &Variable,
    idx: &[Vec<usize>],
    cancel: &CancelToken,
) -> Result<Vec<f64>> {
    let shape: Vec<usize> = idx.iter().map(Vec::len).collect();
    let total: usize = shape.iter().product();
    let mut out = vec![f64::NAN; total];
    if total == 0 {
        return Ok(out);
    }
    let rank = idx.len();
    if rank == 0 {
        let a = crate::coords::read_decoded_f64(src, var, &Hyperslab(vec![]), cancel)?;
        out[0] = a.data.first().copied().unwrap_or(f64::NAN);
        return Ok(out);
    }
    let bshape = block_shape(var);
    // Per dimension: blocks touched, each with (output position, offset in block).
    let groups: Vec<BlockGroups> = idx
        .iter()
        .zip(&bshape)
        .map(|(list, &b)| {
            let mut m: BTreeMap<usize, Vec<(usize, usize)>> = BTreeMap::new();
            for (o, &i) in list.iter().enumerate() {
                m.entry(i / b).or_default().push((o, i % b));
            }
            m.into_iter().collect()
        })
        .collect();
    let mut ostride = vec![1usize; rank];
    for d in (0..rank - 1).rev() {
        ostride[d] = ostride[d + 1] * shape[d + 1];
    }
    // Per block along the last dimension: whether its positions are one
    // run in both the output and the block (the usual case), to copy as such.
    let contiguous: Vec<bool> = groups[rank - 1]
        .iter()
        .map(|(_, l)| {
            l.windows(2)
                .all(|w| w[1].0 == w[0].0 + 1 && w[1].1 == w[0].1 + 1)
        })
        .collect();
    let mut gi = vec![0usize; rank];
    loop {
        cancel.check()?;
        let index: Vec<usize> = (0..rank).map(|d| groups[d][gi[d]].0).collect();
        let block = get_block(src, cache, var, &bshape, &index, cancel)?;
        let mut bstride = vec![1usize; rank];
        for d in (0..rank - 1).rev() {
            bstride[d] = bstride[d + 1] * block.count[d + 1];
        }
        let lists: Vec<&Vec<(usize, usize)>> = (0..rank).map(|d| &groups[d][gi[d]].1).collect();
        let mut pi = vec![0usize; rank];
        'inner: loop {
            let (mut o, mut b) = (0, 0);
            for d in 0..rank - 1 {
                let (op, bp) = lists[d][pi[d]];
                o += op * ostride[d];
                b += bp * bstride[d];
            }
            let last = lists[rank - 1];
            let (op0, bp0) = last[0];
            let run = last.len();
            if contiguous[gi[rank - 1]] {
                out[o + op0..o + op0 + run]
                    .iter_mut()
                    .zip(&block.data[b + bp0..b + bp0 + run])
                    .for_each(|(d, &v)| *d = v as f64);
            } else {
                for &(op, bp) in last {
                    out[o + op] = block.data[b + bp] as f64;
                }
            }
            let mut d = rank - 1;
            loop {
                if d == 0 {
                    break 'inner;
                }
                d -= 1;
                pi[d] += 1;
                if pi[d] < lists[d].len() {
                    break;
                }
                pi[d] = 0;
            }
        }
        // Next block combination.
        let mut d = rank;
        loop {
            if d == 0 {
                return Ok(out);
            }
            d -= 1;
            gi[d] += 1;
            if gi[d] < groups[d].len() {
                break;
            }
            gi[d] = 0;
        }
    }
}

fn insert_var(meta: &mut DatasetMeta, var: Variable) {
    meta.insert_variable(var);
}

fn remove_var(meta: &mut DatasetMeta, path: &str) {
    meta.remove_variable(path);
}

fn unique_name(meta: &DatasetMeta, group: &str, name: &str) -> String {
    let taken = |n: &str| meta.variable(&join_path(group, n)).is_some();
    if !taken(name) {
        return name.to_string();
    }
    (2..)
        .map(|i| format!("{name}_{i}"))
        .find(|n| !taken(n))
        .unwrap()
}

/// A name for an unnamed formula: a short one-liner spelled out
/// (`vort(u, v)` → `vort_u_v`), else `expr`.
fn formula_name(src: &str) -> String {
    let lines: Vec<&str> = src
        .lines()
        .map(|l| l.split('#').next().unwrap_or("").trim())
        .filter(|l| !l.is_empty())
        .collect();
    let [line] = lines[..] else {
        return "expr".into();
    };
    // Other files by their name only, without the extension.
    let line = short_paths(line).replace(".nc\"", "\"");
    let name = sanitize(&line);
    if name.len() > 40 || name == "derived" || name.starts_with(|c: char| c.is_ascii_digit()) {
        "expr".into()
    } else {
        name
    }
}

/// A variable name: letters, digits and `_` only.
fn sanitize(s: &str) -> String {
    let mut out: String = s
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    while out.contains("__") && !out.starts_with("__firstlook") {
        out = out.replace("__", "_");
    }
    let out = out.trim_matches('_').to_string();
    if s.trim().starts_with("__firstlook") {
        return s.trim().to_string();
    }
    if out.is_empty() {
        "derived".into()
    } else {
        out
    }
}

fn sup(n: u8) -> String {
    if n <= 1 {
        return String::new();
    }
    n.to_string()
        .chars()
        .map(|c| match c {
            '0' => '⁰',
            '1' => '¹',
            '2' => '²',
            '3' => '³',
            '4' => '⁴',
            '5' => '⁵',
            '6' => '⁶',
            '7' => '⁷',
            '8' => '⁸',
            _ => '⁹',
        })
        .collect()
}

/// The checker's view of a [`DerivedSource`]: helpers are defined as hidden
/// derived variables (and reused when they exist).
struct DefEnv<'a> {
    s: &'a DerivedSource,
    align: Vec<AlignDim>,
    accuracy: u8,
    axes: AxisMap,
    /// Hidden helpers the expression reads directly.
    used: Vec<String>,
    /// Hidden helpers defined for it (removed again if it fails).
    created: Vec<String>,
}

impl DefEnv<'_> {
    fn hidden(&mut self, spec: DerivedSpec) -> std::result::Result<VarInfo, String> {
        let existing = self
            .s
            .state
            .read()
            .derived
            .values()
            .find(|d| d.hidden && d.spec.name == spec.name)
            .map(|d| d.var.clone());
        let var = match existing {
            Some(v) => v,
            None => {
                let v = self
                    .s
                    .define_inner(&spec, true)
                    .map_err(|e| e.to_string())?;
                self.created.push(v.path.clone());
                v
            }
        };
        if !self.used.contains(&var.path) {
            self.used.push(var.path.clone());
        }
        let meta = self.s.meta_with_hidden();
        let mut info = VarInfo::of(&meta, &var, None);
        // A reduction's dimension (length 1, renamed) is broadcast.
        if let Op::Mean { .. } | Op::Reduce { .. } = spec.op {
            for (i, d) in var.dims.iter().enumerate() {
                if d.len == 1
                    && (d.name.ends_with("_mean")
                        || Reduction::ALL
                            .iter()
                            .any(|k| d.name.ends_with(&format!("_{}", k.name()))))
                {
                    info.drop[i] = true;
                }
            }
        }
        Ok(info)
    }
}

impl Env for DefEnv<'_> {
    fn var(&mut self, file: Option<&str>, name: &str) -> std::result::Result<VarInfo, String> {
        match file {
            None => {
                let meta = self.s.meta_with_hidden();
                let v = expr::find_var(&meta, name)?;
                Ok(VarInfo::of(&meta, v, None))
            }
            Some(f) => {
                let src = self.s.other(f).map_err(|e| e.to_string())?;
                let meta = src.metadata();
                let v = expr::find_var(&meta, name)?;
                Ok(VarInfo::of(&meta, v, Some(f)))
            }
        }
    }

    fn same_coords(&mut self, a: &DimSrc, b: &DimSrc) -> Option<bool> {
        self.s.same_coords(a, b)
    }

    fn materialize(&mut self, src: &str, _like: &VarInfo) -> std::result::Result<VarInfo, String> {
        let key = if self.axes.is_auto() {
            format!("{src}{:?}{}", self.align, self.accuracy)
        } else {
            format!("{src}{:?}{}{:?}", self.align, self.accuracy, self.axes)
        };
        self.hidden(DerivedSpec {
            name: format!("__firstlook_e_{:016x}", fnv(&key)),
            op: Op::Expr {
                src: src.to_string(),
                units: None,
                align: self.align.clone(),
                accuracy: self.accuracy,
                axes: self.axes.clone(),
            },
        })
    }

    fn axis_map(&self) -> AxisMap {
        self.axes.clone()
    }

    fn helper(&mut self, h: &Helper) -> std::result::Result<VarInfo, String> {
        let s = self.s;
        let err = |e: Error| e.to_string();
        let acc = self.accuracy;
        let op = match h {
            Helper::Deriv { var, dim, order } => Op::Derivative {
                var: var.path.clone(),
                steps: vec![Step {
                    dim: dim.clone(),
                    order: *order,
                }],
                method: Method::FiniteDifference,
                accuracy: acc,
            },
            Helper::Grad { var, y } => {
                let axes = s.axes_of(&var.path, &self.axes).map_err(err)?;
                if (if *y { &axes.y } else { &axes.x }).is_empty()
                    && !s.on_mesh(&var.path).map_err(err)?
                {
                    let r = if *y { "y" } else { "x" };
                    return Err(format!(
                        "{} has no {r} dimension with more than one point \
                         (choose one for {r} under Dimensions)",
                        var.path.rsplit('/').next().unwrap_or(&var.path)
                    ));
                }
                Op::Gradient {
                    var: var.path.clone(),
                    axes,
                    y: *y,
                    accuracy: acc,
                }
            }
            Helper::GradMag { var } => Op::GradientMagnitude {
                var: var.path.clone(),
                axes: s.axes_of(&var.path, &self.axes).map_err(err)?,
                accuracy: acc,
            },
            Helper::Div { u, v } => Op::Divergence {
                u: u.path.clone(),
                v: v.path.clone(),
                axes: s.axes_of(&u.path, &self.axes).map_err(err)?,
                accuracy: acc,
            },
            Helper::Vort { u, v } => Op::Vorticity {
                u: u.path.clone(),
                v: v.path.clone(),
                axes: s.axes_of(&u.path, &self.axes).map_err(err)?,
                accuracy: acc,
            },
            Helper::Curl { u, v, w, component } => Op::Curl {
                u: u.path.clone(),
                v: v.path.clone(),
                w: w.path.clone(),
                axes: s.axes_of(&u.path, &self.axes).map_err(err)?,
                component: *component,
                accuracy: acc,
            },
            Helper::Reduce {
                var,
                dim,
                kind,
                range,
            } => {
                let range = match range {
                    None => None,
                    Some((a, b)) => Some(s.index_range(&var.path, dim, a, b).map_err(err)?),
                };
                match kind {
                    None => Op::Mean {
                        var: var.path.clone(),
                        dim: dim.clone(),
                        range,
                    },
                    Some(k) => Op::Reduce {
                        var: var.path.clone(),
                        dim: dim.clone(),
                        kind: *k,
                        range,
                    },
                }
            }
        };
        self.hidden(DerivedSpec {
            name: format!("__firstlook_h_{:016x}", fnv(&format!("{op:?}"))),
            op,
        })
    }
}

/// `"/long/path/run2.nc":tas` → `"run2.nc":tas`.
fn short_paths(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(a) = rest.find('"') {
        out.push_str(&rest[..=a]);
        rest = &rest[a + 1..];
        match rest.find('"') {
            Some(b) => {
                let q = &rest[..b];
                out.push_str(q.rsplit(['/', '\\']).next().unwrap_or(q));
                out.push('"');
                rest = &rest[b + 1..];
            }
            None => break,
        }
    }
    out.push_str(rest);
    out
}

/// A stable 64-bit hash (FNV-1a) for helper names.
fn fnv(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn bound_text(b: &Bound) -> String {
    match b {
        Bound::Value(v) => crate::model::format_g(*v),
        Bound::Date(d) => d.clone(),
    }
}

/// Units of one step along an axis for an integral over it.
fn integral_unit(g: &AxisGeom) -> Units {
    g.unit.clone()
}

/// A reduction along `dim` (missing values skipped; the result has length 1
/// there). `idx` are the indices taken along `dim`, for integrals.
fn reduce_along(
    vals: &[f64],
    shape: &[usize],
    dim: usize,
    kind: Reduction,
    g: &AxisGeom,
    idx: &[isize],
) -> Vec<f64> {
    let inner: usize = shape[dim + 1..].iter().product();
    let len = shape[dim];
    let outer: usize = shape[..dim].iter().product();
    let pos: Vec<f64> = idx.iter().map(|&k| g.position(k)).collect();
    let mut out = vec![f64::NAN; outer * inner];
    let mut buf: Vec<(f64, f64)> = Vec::with_capacity(len);
    for o in 0..outer {
        for j in 0..inner {
            buf.clear();
            for i in 0..len {
                let v = vals[(o * len + i) * inner + j];
                if !v.is_nan() {
                    buf.push((pos[i], v));
                }
            }
            if buf.is_empty() {
                continue;
            }
            let n = buf.len() as f64;
            let mean = buf.iter().map(|x| x.1).sum::<f64>() / n;
            out[o * inner + j] = match kind {
                Reduction::Sum => buf.iter().map(|x| x.1).sum(),
                Reduction::Min => buf.iter().map(|x| x.1).fold(f64::INFINITY, f64::min),
                Reduction::Max => buf.iter().map(|x| x.1).fold(f64::NEG_INFINITY, f64::max),
                Reduction::Var | Reduction::Std => {
                    let v = buf.iter().map(|x| (x.1 - mean).powi(2)).sum::<f64>() / n;
                    if kind == Reduction::Std { v.sqrt() } else { v }
                }
                Reduction::Median => {
                    let mut v: Vec<f64> = buf.iter().map(|x| x.1).collect();
                    v.sort_by(f64::total_cmp);
                    let m = v.len() / 2;
                    if v.len() % 2 == 1 {
                        v[m]
                    } else {
                        (v[m - 1] + v[m]) / 2.0
                    }
                }
                // Trapezoids between neighbouring valid points; a single
                // point has no extent.
                Reduction::Integral => buf
                    .windows(2)
                    .map(|w| (w[1].0 - w[0].0).abs() * (w[0].1 + w[1].1) / 2.0)
                    .sum(),
            };
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::MemSource;
    use crate::tiles::new_block_cache;

    /// 9 times × 3 latitudes × 12 longitudes (30°, periodic), with gaps.
    fn source() -> DerivedSource {
        let s = |v: &str| AttrValue::Str(v.into());
        let (nt, ny, nx) = (9, 3, 12);
        let mut f = Vec::with_capacity(nt * ny * nx);
        for t in 0..nt {
            for y in 0..ny {
                for x in 0..nx {
                    let v = ((t * 7 + y * 3 + x * 5) % 11) as f64 * 1.3 + 100.0;
                    // Missing values, and one cell missing at every time.
                    let gap = (t + x) % 4 == 0 || (y == 1 && x == 2);
                    f.push(if gap { f64::NAN } else { v });
                }
            }
        }
        let mem = MemSource::new(
            "m",
            vec![
                (
                    "time",
                    vec![("time", nt)],
                    vec![("units", s("days since 2000-01-01"))],
                    (0..nt).map(|t| (t * t) as f64).collect(),
                ),
                (
                    "lat",
                    vec![("lat", ny)],
                    vec![("units", s("degrees_north"))],
                    vec![-10.0, 0.0, 10.0],
                ),
                (
                    "lon",
                    vec![("lon", nx)],
                    vec![("units", s("degrees_east"))],
                    (0..nx).map(|i| i as f64 * 30.0).collect(),
                ),
                (
                    "t",
                    vec![("time", nt), ("lat", ny), ("lon", nx)],
                    vec![("units", s("K"))],
                    f,
                ),
            ],
        );
        DerivedSource::new(Arc::new(mem), new_block_cache(1 << 20), None)
    }

    fn close(a: &[f64], b: &[f64]) {
        assert_eq!(a.len(), b.len());
        for (x, y) in a.iter().zip(b) {
            assert!(
                x.is_nan() && y.is_nan() || (x - y).abs() <= 1e-9 * y.abs().max(1.0),
                "{x} vs {y}"
            );
        }
    }

    #[test]
    fn streamed_reductions_match_whole_range() {
        let src = source();
        let c = CancelToken::new();
        let g = src.geom("/t").unwrap();
        assert!(g[2].period.is_some(), "longitude should wrap");
        let full = |n: usize| (0..n as isize).collect::<Vec<_>>();
        // Along time (all, part), and along longitude over the seam.
        let cases: Vec<(usize, Region)> = vec![
            (0, vec![full(9), full(3), full(12)]),
            (0, vec![(2..7).collect(), vec![1, 2], (3..9).collect()]),
            (2, vec![full(9), full(3), (9..17).collect()]),
            (2, vec![vec![4], vec![0, 1], (-2..5).collect()]),
        ];
        let mut kinds = vec![None];
        kinds.extend(Reduction::ALL.iter().map(|&k| Some(k)));
        for (d, r) in &cases {
            let cells: usize = shape_of(r)
                .iter()
                .enumerate()
                .filter(|&(e, _)| e != *d)
                .map(|(_, n)| n)
                .product();
            for &kind in &kinds {
                let whole = src
                    .reduce("/t", r, *d, kind, &g[*d], usize::MAX, &c)
                    .unwrap();
                // One step per piece, and three.
                for steps in [1, 3] {
                    let budget = 8 * cells * steps;
                    let got = src.reduce("/t", r, *d, kind, &g[*d], budget, &c).unwrap();
                    close(&got, &whole);
                }
                if kind == Some(Reduction::Median) {
                    // Medians split the other dimensions instead.
                    let f = |v: &[f64], s: &[usize], sub: &Region| {
                        reduce_along(v, s, *d, Reduction::Median, &g[*d], &sub[*d])
                    };
                    let len = r[*d].len();
                    for budget in [8 * len, 8 * len * 2 + 8] {
                        let got = src.reduce_split("/t", r, *d, budget, &c, &f).unwrap();
                        close(&got, &whole);
                    }
                    assert!(src.reduce_split("/t", r, *d, 8, &c, &f).is_err());
                }
            }
        }
    }
}
