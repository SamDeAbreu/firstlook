//! The Derive dialog: build a derived variable (an expression, derivative,
//! vector operator, mean, anomaly, difference, unit conversion) from a
//! variable.
//! The variable is computed where the data is: locally, or on the agent for
//! remote files.

use crate::state::DatasetId;
use crate::{FirstLookApp, Msg, Target};
use egui::RichText;
use firstlook_core::DatasetMeta;
use firstlook_core::analysis::expr::{self, Mismatch};
use firstlook_core::analysis::units::conversions_for;
use firstlook_core::analysis::{
    AlignDim, AlignHow, Axes, Component, DerivedSpec, Field, Method, Op, Step, axes_for,
    guess_vector,
};
use firstlook_core::cf::{AxisKind, VarCf};
use firstlook_core::{Location, Variable};
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Expression,
    Derivative,
    GradX,
    GradY,
    GradMag,
    Divergence,
    Vorticity,
    Curl,
    Mean,
    Anomaly,
    Difference,
    Convert,
}

impl Kind {
    const ALL: [Kind; 12] = [
        Kind::Expression,
        Kind::Derivative,
        Kind::GradX,
        Kind::GradY,
        Kind::GradMag,
        Kind::Divergence,
        Kind::Vorticity,
        Kind::Curl,
        Kind::Mean,
        Kind::Anomaly,
        Kind::Difference,
        Kind::Convert,
    ];

    fn label(self) -> &'static str {
        match self {
            Kind::Expression => "Expression: any formula of variables",
            Kind::Derivative => "Derivative ∂/∂… (any order and axis, mixed partials)",
            Kind::GradX => "Gradient: ∂/∂x",
            Kind::GradY => "Gradient: ∂/∂y",
            Kind::GradMag => "Gradient magnitude |∇f|",
            Kind::Divergence => "Divergence ∇·(u, v)",
            Kind::Vorticity => "Vorticity ζ = ∂v/∂x − ∂u/∂y",
            Kind::Curl => "3-D curl ∇×(u, v, w), one component",
            Kind::Mean => "Mean along a dimension",
            Kind::Anomaly => "Anomaly (minus the mean along a dimension)",
            Kind::Difference => "Difference a − b (also between files)",
            Kind::Convert => "Unit conversion",
        }
    }

    fn vector(self) -> bool {
        matches!(self, Kind::Divergence | Kind::Vorticity | Kind::Curl)
    }
}

pub struct DeriveForm {
    pub dataset: DatasetId,
    pub var: String,
    pub kind: Kind,
    pub steps: Vec<(String, u8)>,
    pub spectral: bool,
    pub filter: bool,
    pub accuracy: u8,
    pub u: String,
    pub v: String,
    pub w: String,
    pub x: String,
    pub y: String,
    pub z: String,
    pub component: Component,
    pub dim: String,
    /// Second operand of a difference: dataset and variable path.
    pub other: Option<(DatasetId, String)>,
    pub scale: f64,
    pub offset: f64,
    pub units: String,
    pub name: String,
    /// Dimensions where spectral derivatives are valid (periodic, uniform);
    /// `None` while the coordinates load.
    pub spectral_ok: Option<Vec<String>>,
    /// On a curvilinear or unstructured grid: its name and the dimensions
    /// indexing its cells (horizontal derivatives are taken over the cells).
    pub mesh: Option<(String, Vec<String>)>,
    /// Limit a mean (or an anomaly's mean) to indices `range.0..=range.1`.
    pub range_on: bool,
    pub range: (usize, usize),
    /// Coordinates of the variable's dimensions, when an open pane has
    /// them loaded (to label the range).
    pub coords: Vec<Option<firstlook_core::coords::Coord>>,
    /// The expression's text, and labelled units (empty: worked out).
    pub expr: String,
    pub expr_units: String,
    /// Where the cursor was in the expression (characters), for inserting.
    pub expr_cursor: Option<usize>,
    /// Grids found to differ when creating (coordinates of another file),
    /// for the expression text they were found for.
    pub late_mismatch: Option<(String, Vec<Mismatch>)>,
    /// How to line up each dimension whose grids differ.
    pub align: Vec<AlignDim>,
    /// The user agreed to line the inputs up as chosen.
    pub align_ok: bool,
    pub error: Option<String>,
    pub busy: bool,
    /// Editing this derived variable (its path) instead of making a new one.
    pub editing: Option<String>,
    /// Variables an edited one cannot use: itself and those defined after
    /// it (they may read it).
    pub hide: Vec<String>,
}

impl DeriveForm {
    fn new(app: &FirstLookApp, dataset: DatasetId, var: &str) -> Option<DeriveForm> {
        let ds = app.dataset(dataset)?;
        let v = ds.meta.variable(var)?;
        let cf = VarCf::analyze(&ds.meta, v);
        let dims: Vec<String> = v.dims.iter().map(|d| d.name.clone()).collect();
        let (x, y) = cf
            .suggest_xy()
            .map(|(x, y)| (dims[x].clone(), dims[y].clone()))
            .unwrap_or_else(|| {
                let n = dims.len();
                (dims[n - 1].clone(), dims[n.saturating_sub(2)].clone())
            });
        let z = cf
            .dims
            .iter()
            .find(|d| matches!(d.kind, AxisKind::Vertical { .. }))
            .map(|d| d.dim.clone())
            .unwrap_or_default();
        let time = cf
            .dims
            .iter()
            .find(|d| d.kind == AxisKind::Time)
            .map(|d| d.dim.clone())
            .unwrap_or_else(|| dims[0].clone());
        let (u, vv, w) =
            guess_vector(&ds.meta, var).unwrap_or((var.to_string(), var.to_string(), None));
        let conv = conversions_for(v.units());
        let mesh = firstlook_core::mesh::detect(&ds.meta, v).map(|m| {
            (
                m.kind.label().to_string(),
                m.dims.iter().map(|&d| dims[d].clone()).collect::<Vec<_>>(),
            )
        });
        // On a mesh, x and y are the cells; steps go along the other dims.
        let (x, y) = if mesh.is_some() {
            (String::new(), String::new())
        } else {
            (x, y)
        };
        let first_step = match &mesh {
            Some((_, md)) => dims
                .iter()
                .find(|d| !md.contains(d))
                .cloned()
                .unwrap_or_default(),
            None => x.clone(),
        };
        let vector = guess_vector(&ds.meta, var).is_some();
        Some(DeriveForm {
            dataset,
            var: var.to_string(),
            kind: match (vector, mesh.is_some()) {
                (true, _) => Kind::Vorticity,
                (false, true) => Kind::GradMag,
                (false, false) => Kind::Derivative,
            },
            steps: vec![(first_step, 1)],
            spectral: false,
            filter: false,
            accuracy: 2,
            u,
            v: vv,
            w: w.unwrap_or_else(|| var.to_string()),
            x,
            y,
            z,
            component: Component::Z,
            dim: time,
            other: None,
            scale: conv.first().map(|c| c.1).unwrap_or(1.0),
            offset: conv.first().map(|c| c.2).unwrap_or(0.0),
            units: conv.first().map(|c| c.0.to_string()).unwrap_or_default(),
            name: String::new(),
            spectral_ok: None,
            mesh,
            range_on: false,
            range: (0, 0),
            coords: app.loaded_coords(dataset, var, v.ndim()),
            expr: if v.name.chars().all(|c| c.is_alphanumeric() || c == '_')
                && !v.name.starts_with(|c: char| c.is_ascii_digit())
            {
                v.name.clone()
            } else {
                format!("`{}`", v.path)
            },
            expr_units: String::new(),
            expr_cursor: None,
            late_mismatch: None,
            align: vec![],
            align_ok: false,
            error: None,
            busy: false,
            editing: None,
            hide: vec![],
        })
    }

    /// Fill the form from an existing definition. False: the dialog has no
    /// form for it.
    fn load(&mut self, app: &FirstLookApp, spec: &DerivedSpec) -> bool {
        let range = |f: &mut Self, r: &Option<(usize, usize)>| {
            f.range_on = r.is_some();
            if let Some((a, b)) = r {
                f.range = (*a, b.saturating_sub(1).max(*a));
            }
        };
        let axes = |f: &mut Self, a: &Axes| {
            f.x = a.x.clone();
            f.y = a.y.clone();
            f.z = a.z.clone().unwrap_or_default();
        };
        match &spec.op {
            Op::Expr { src, units, align } => {
                self.kind = Kind::Expression;
                self.expr = src.clone();
                self.expr_units = units.clone().unwrap_or_default();
                self.align = align.clone();
                self.align_ok = !align.is_empty();
            }
            Op::Derivative {
                steps,
                method,
                accuracy,
                ..
            } => {
                self.kind = Kind::Derivative;
                self.steps = steps.iter().map(|s| (s.dim.clone(), s.order)).collect();
                (self.spectral, self.filter) = match method {
                    Method::Spectral { filter } => (true, *filter),
                    Method::FiniteDifference => (false, false),
                };
                self.accuracy = *accuracy;
            }
            Op::Gradient {
                axes: a,
                y,
                accuracy,
                ..
            } => {
                self.kind = if *y { Kind::GradY } else { Kind::GradX };
                axes(self, a);
                self.accuracy = *accuracy;
            }
            Op::GradientMagnitude {
                axes: a, accuracy, ..
            } => {
                self.kind = Kind::GradMag;
                axes(self, a);
                self.accuracy = *accuracy;
            }
            Op::Divergence {
                u,
                v,
                axes: a,
                accuracy,
            }
            | Op::Vorticity {
                u,
                v,
                axes: a,
                accuracy,
            } => {
                self.kind = if matches!(spec.op, Op::Divergence { .. }) {
                    Kind::Divergence
                } else {
                    Kind::Vorticity
                };
                (self.u, self.v) = (u.clone(), v.clone());
                axes(self, a);
                self.accuracy = *accuracy;
            }
            Op::Curl {
                u,
                v,
                w,
                axes: a,
                component,
                accuracy,
            } => {
                self.kind = Kind::Curl;
                (self.u, self.v, self.w) = (u.clone(), v.clone(), w.clone());
                axes(self, a);
                self.component = *component;
                self.accuracy = *accuracy;
            }
            Op::Mean { dim, range: r, .. } | Op::Anomaly { dim, range: r, .. } => {
                self.kind = if matches!(spec.op, Op::Mean { .. }) {
                    Kind::Mean
                } else {
                    Kind::Anomaly
                };
                self.dim = dim.clone();
                range(self, r);
            }
            Op::Difference { b, .. } => {
                self.kind = Kind::Difference;
                self.other = match &b.file {
                    None => Some((self.dataset, b.var.clone())),
                    Some(file) => app
                        .datasets
                        .iter()
                        .find(|d| file_path(d.source.location()) == *file)
                        .map(|d| (d.id, b.var.clone())),
                };
            }
            Op::Convert {
                scale,
                offset,
                units,
                ..
            } => {
                self.kind = Kind::Convert;
                (self.scale, self.offset) = (*scale, *offset);
                self.units = units.clone();
            }
            Op::Section { .. } | Op::SectionDistance { .. } | Op::Reduce { .. } => return false,
        }
        self.name = spec.name.clone();
        // An expression that names itself (`speed = …`) keeps its name in
        // its text, so renaming it there works: the field is for overriding.
        if let Op::Expr { src, .. } = &spec.op
            && expr::parse(src).ok().and_then(|p| p.name).as_deref() == Some(spec.name.as_str())
        {
            self.name.clear();
        }
        true
    }

    fn mean_range(&self) -> Option<(usize, usize)> {
        self.range_on.then_some((
            self.range.0.min(self.range.1),
            self.range.0.max(self.range.1) + 1,
        ))
    }

    fn spec(&self, app: &FirstLookApp) -> Result<DerivedSpec, String> {
        let axes = Axes {
            x: self.x.clone(),
            y: self.y.clone(),
            z: (!self.z.is_empty()).then(|| self.z.clone()),
        };
        let var = self.var.clone();
        let acc = self.accuracy;
        let op = match self.kind {
            Kind::Expression => {
                if self.expr.trim().is_empty() {
                    return Err("type an expression".into());
                }
                Op::Expr {
                    src: self.expr.trim().to_string(),
                    units: Some(self.expr_units.trim().to_string()).filter(|u| !u.is_empty()),
                    align: if self.align_ok {
                        self.align.clone()
                    } else {
                        vec![]
                    },
                }
            }
            Kind::Derivative => Op::Derivative {
                var,
                steps: self
                    .steps
                    .iter()
                    .map(|(d, o)| Step {
                        dim: d.clone(),
                        order: *o,
                    })
                    .collect(),
                method: if self.spectral {
                    Method::Spectral {
                        filter: self.filter,
                    }
                } else {
                    Method::FiniteDifference
                },
                accuracy: acc,
            },
            Kind::GradX | Kind::GradY => Op::Gradient {
                var,
                axes,
                y: self.kind == Kind::GradY,
                accuracy: acc,
            },
            Kind::GradMag => Op::GradientMagnitude {
                var,
                axes,
                accuracy: acc,
            },
            Kind::Divergence => Op::Divergence {
                u: self.u.clone(),
                v: self.v.clone(),
                axes,
                accuracy: acc,
            },
            Kind::Vorticity => Op::Vorticity {
                u: self.u.clone(),
                v: self.v.clone(),
                axes,
                accuracy: acc,
            },
            Kind::Curl => {
                if self.z.is_empty() {
                    return Err("choose a vertical dimension".into());
                }
                Op::Curl {
                    u: self.u.clone(),
                    v: self.v.clone(),
                    w: self.w.clone(),
                    axes,
                    component: self.component,
                    accuracy: acc,
                }
            }
            Kind::Mean => Op::Mean {
                var,
                dim: self.dim.clone(),
                range: self.mean_range(),
            },
            Kind::Anomaly => Op::Anomaly {
                var,
                dim: self.dim.clone(),
                range: self.mean_range(),
            },
            Kind::Difference => {
                let (od, ov) = self
                    .other
                    .clone()
                    .ok_or("choose the variable to subtract")?;
                let b = if od == self.dataset {
                    Field::here(ov)
                } else {
                    let ods = app.dataset(od).ok_or("that file is closed")?;
                    Field {
                        file: Some(file_path(ods.source.location())),
                        var: ov,
                    }
                };
                Op::Difference {
                    a: Field::here(var),
                    b,
                }
            }
            Kind::Convert => {
                if self.units.trim().is_empty() {
                    return Err("enter the new units".into());
                }
                Op::Convert {
                    var,
                    scale: self.scale,
                    offset: self.offset,
                    units: self.units.trim().to_string(),
                }
            }
        };
        Ok(DerivedSpec {
            name: self.name.trim().to_string(),
            op,
        })
    }
}

/// Path of a file on the machine that holds it.
fn file_path(loc: &Location) -> String {
    match loc {
        Location::Local(p) => p.to_string_lossy().into_owned(),
        Location::Remote { path, .. } => path.clone(),
    }
}

/// `p` as written in an expression, read from the folder of `base` (a
/// relative path is relative to the file the variable is defined on).
fn beside(base: &str, p: &str) -> String {
    let absolute = p.starts_with(['/', '\\', '~']) || p.get(1..2) == Some(":");
    match base.rfind(['/', '\\']) {
        Some(i) if !absolute => format!("{}{}", &base[..=i], p.trim_start_matches("./")),
        _ => p.to_string(),
    }
}

/// Whether `b` can be read where `a` is computed (same machine).
fn same_machine(a: &Location, b: &Location) -> bool {
    match (a, b) {
        (Location::Local(_), Location::Local(_)) => true,
        (Location::Remote { host: h1, .. }, Location::Remote { host: h2, .. }) => h1 == h2,
        _ => false,
    }
}

impl FirstLookApp {
    /// Open the Derive dialog for a variable.
    pub(crate) fn open_derive(&mut self, dataset: DatasetId, var: &str) {
        self.open_derive_as(dataset, var, None);
    }

    /// Open the Derive dialog on an expression of `var`.
    pub(crate) fn open_expression(&mut self, dataset: DatasetId, var: &str) {
        self.open_derive_as(dataset, var, Some(Kind::Expression));
    }

    /// Open the Derive dialog on an existing derived variable's definition.
    pub(crate) fn open_edit_derived(&mut self, dataset: DatasetId, path: &str) {
        let Some(ds) = self.dataset(dataset) else {
            return;
        };
        let Some(v) = ds.meta.variable(path).cloned() else {
            return;
        };
        // Definitions in order, with their final names; the ones after this
        // variable may read it.
        let specs = ds.source.derived_specs();
        let meta = ds.meta.clone();
        let Some(i) = specs.iter().position(|s| s.name == v.name) else {
            self.notify(
                crate::NoticeKind::Info,
                format!("{} has no definition that can be edited", v.name),
            );
            return;
        };
        let spec = specs[i].clone();
        let later = |s: &DerivedSpec| {
            meta.all_variables()
                .filter(|x| {
                    x.name == s.name && x.attr_str(firstlook_core::analysis::DERIVED_ATTR).is_some()
                })
                .map(|x| x.path.clone())
                .collect::<Vec<_>>()
        };
        let hide: Vec<String> = std::iter::once(path.to_string())
            .chain(specs[i + 1..].iter().flat_map(later))
            .collect();
        // The form is laid out for the variable the definition starts from.
        let base = spec
            .op
            .inputs()
            .first()
            .map(|p| p.to_string())
            .filter(|p| meta.variable(p).is_some())
            .unwrap_or_else(|| path.to_string());
        self.open_derive_as(dataset, &base, None);
        let Some(mut form) = self.derive.take() else {
            return;
        };
        if !form.load(self, &spec) {
            self.notify(
                crate::NoticeKind::Info,
                match spec.op {
                    Op::Section { .. } => {
                        "A section changes when you draw its line again".to_string()
                    }
                    _ => format!("{} has no definition that can be edited", v.name),
                },
            );
            return;
        }
        form.editing = Some(path.to_string());
        form.hide = hide;
        self.derive = Some(form);
    }

    fn open_derive_as(&mut self, dataset: DatasetId, var: &str, kind: Option<Kind>) {
        let Some(mut form) = DeriveForm::new(self, dataset, var) else {
            return;
        };
        if let Some(k) = kind {
            form.kind = k;
        }
        self.derive = Some(form);
        // Which axes allow spectral derivatives needs the coordinates.
        let Some(ds) = self.dataset(dataset) else {
            return;
        };
        let (src, meta) = (ds.source.clone(), ds.meta.clone());
        let Some(v) = meta.variable(var).cloned() else {
            return;
        };
        self.jobs.spawn(move || {
            let result = axes_for(src.as_ref(), &meta, &v)
                .map(|g| {
                    g.into_iter()
                        .filter(|a| a.period.is_some() && a.uniform)
                        .map(|a| a.dim)
                        .collect()
                })
                .map_err(|e| e.to_string());
            Some(Msg::DeriveAxes {
                dataset,
                var: v.path.clone(),
                result,
            })
        });
    }

    fn submit_derive(&mut self) {
        let Some(form) = &self.derive else { return };
        let spec = match form.spec(self) {
            Ok(s) => s,
            Err(e) => {
                if let Some(f) = &mut self.derive {
                    f.error = Some(e);
                }
                return;
            }
        };
        let dataset = form.dataset;
        let Some(ds) = self.dataset(dataset) else {
            return;
        };
        // A name typed in, or given by the expression's last line, must be
        // free (the variable being edited may keep its own).
        let wanted = match &spec.op {
            Op::Expr { src, .. } if spec.name.is_empty() => expr::parse(src)
                .ok()
                .and_then(|p| p.name)
                .unwrap_or_default(),
            _ => spec.name.clone(),
        };
        if !wanted.is_empty()
            && ds
                .meta
                .all_variables()
                .any(|v| v.name == wanted && form.editing.as_deref() != Some(v.path.as_str()))
        {
            let msg = format!("{wanted} already exists: choose another name");
            if let Some(f) = &mut self.derive {
                f.error = Some(msg);
            }
            return;
        }
        let src = ds.source.clone();
        let editing = form.editing.clone();
        if let Some(f) = &mut self.derive {
            f.busy = true;
            f.error = None;
        }
        self.jobs.spawn(move || {
            Some(match editing.clone() {
                Some(path) => Msg::Redefined {
                    dataset,
                    result: src.redefine(&path, &spec).map_err(|e| e.to_string()),
                    path,
                },
                None => Msg::Defined {
                    dataset,
                    result: src.define(&spec).map_err(|e| e.to_string()),
                },
            })
        });
    }

    /// A derived variable has a new definition: forget its old values and
    /// those of the variables that follow it, and redraw the panes showing
    /// them (with their settings).
    pub(crate) fn on_redefined(
        &mut self,
        dataset: DatasetId,
        path: &str,
        result: Result<(Variable, Vec<String>), String>,
    ) {
        let (var, changed) = match result {
            Ok(r) => r,
            Err(e) => {
                self.on_defined(dataset, Err(e));
                return;
            }
        };
        self.derive = None;
        self.refresh_meta(dataset);
        let Some(ds) = self.dataset(dataset) else {
            return;
        };
        let uid = ds.source.uid();
        if var.path != path {
            let loc = crate::view::location_key(ds.source.location());
            self.rename_in_history(&loc, path, &var.path);
        }
        let mut stale = changed.clone();
        stale.push(path.to_string());
        self.store.drop_vars(uid, &stale);
        let renamed = |p: &str| {
            if p == path {
                var.path.clone()
            } else {
                p.to_string()
            }
        };
        self.rebuild_panes_of(dataset, &stale, &renamed);
        if self
            .selected
            .as_ref()
            .is_some_and(|(d, p)| *d == dataset && p == path)
        {
            self.selected = Some((dataset, var.path.clone()));
        }
        let others = changed
            .iter()
            .filter(|p| **p != var.path && *p != path)
            .count();
        self.notify(
            crate::NoticeKind::Info,
            if others == 0 {
                format!("{} updated", var.name)
            } else {
                format!(
                    "{} updated, and {others} variable{} that follow{} it",
                    var.name,
                    if others == 1 { "" } else { "s" },
                    if others == 1 { "s" } else { "" }
                )
            },
        );
    }

    pub(crate) fn on_defined(&mut self, dataset: DatasetId, result: Result<Variable, String>) {
        match result {
            Ok(var) => {
                self.refresh_meta(dataset);
                self.derive = None;
                self.plot_variable(
                    dataset,
                    &var.path,
                    Target::NewPane(egui_tiles::LinearDir::Horizontal),
                );
            }
            Err(e) => {
                if let Some(f) = &mut self.derive {
                    f.busy = false;
                    // Grids that differ: ask how to line them up.
                    if let Some((_, m)) = expr::parse_mismatch(&e) {
                        f.late_mismatch = Some((f.expr.clone(), m));
                        f.align_ok = false;
                        f.error = None;
                    } else if let Some(why) = e.strip_prefix("connection lost: ") {
                        // Nothing changed on the agent: say so, and that
                        // Apply can be pressed again once reconnected.
                        f.error = Some(format!(
                            "The connection to the remote machine dropped ({why}), so the change was not applied. Press Apply again once it has reconnected (the status bar shows when)."
                        ));
                    } else {
                        f.error = Some(e);
                    }
                }
            }
        }
    }

    pub(crate) fn on_derive_axes(
        &mut self,
        dataset: DatasetId,
        var: &str,
        result: Result<Vec<String>, String>,
    ) {
        if let Some(f) = &mut self.derive
            && f.dataset == dataset
            && f.var == var
        {
            f.spectral_ok = Some(result.unwrap_or_default());
        }
    }

    /// Remove a derived variable (and close the map panes showing it).
    pub(crate) fn remove_derived(&mut self, dataset: DatasetId, path: &str) {
        let Some(ds) = self.dataset(dataset) else {
            return;
        };
        let src = ds.source.clone();
        let path = path.to_string();
        self.jobs.spawn(move || {
            let result = src.remove_derived(&path).map_err(|e| e.to_string());
            Some(Msg::Removed {
                dataset,
                path: path.clone(),
                result,
            })
        });
    }

    pub(crate) fn on_removed(
        &mut self,
        dataset: DatasetId,
        path: &str,
        result: Result<(), String>,
    ) {
        match result {
            Ok(()) => {
                self.refresh_meta(dataset);
                // Panes showing it close; overlays and line series of it go.
                use crate::panes::Pane;
                let mut close = vec![];
                let mut series = vec![];
                for (id, e) in self.panes.iter_mut() {
                    match &mut e.pane {
                        Pane::Map(m) if m.dataset == dataset => {
                            if m.var.path == path {
                                close.push(*id);
                            } else {
                                m.overlays.retain(|o| o.var.path != path);
                            }
                        }
                        Pane::Scene(sc) if sc.dataset == dataset && sc.var.path == path => {
                            close.push(*id)
                        }
                        Pane::Mesh(m) if m.dataset == dataset && m.var.path == path => {
                            close.push(*id)
                        }
                        Pane::Line(l) => series.extend(
                            l.series
                                .iter()
                                .filter(|s| s.dataset == dataset && s.var.path == path)
                                .map(|s| (*id, s.id)),
                        ),
                        _ => {}
                    }
                }
                for (pane, s) in series {
                    self.remove_series(pane, s);
                }
                for p in close {
                    self.close_pane(p);
                }
                if self
                    .selected
                    .as_ref()
                    .is_some_and(|(d, p)| *d == dataset && p == path)
                {
                    self.selected = Some((dataset, String::new()));
                }
            }
            Err(e) => self.notify(crate::NoticeKind::Error, e),
        }
    }

    /// Add `var` as an overlay on the focused map, if it fits its grid.
    pub(crate) fn overlay_on_focused(&mut self, dataset: DatasetId, var: &str) {
        let Some(v) = self
            .dataset(dataset)
            .and_then(|d| d.meta.variable(var).cloned())
        else {
            return;
        };
        let focused = self.focused.and_then(|f| self.panes.get_mut(&f));
        let msg = match focused.map(|e| &mut e.pane) {
            Some(crate::panes::Pane::Map(m)) if m.dataset == dataset => {
                if m.overlays.len() >= crate::panes::MAX_OVERLAYS {
                    Some(format!(
                        "A map holds at most {} overlays",
                        crate::panes::MAX_OVERLAYS
                    ))
                } else if m.add_overlay(&v) {
                    None
                } else {
                    Some(format!(
                        "{} is not on the same x/y grid as {}",
                        v.name, m.var.name
                    ))
                }
            }
            _ => Some("Focus a map of the same file first".to_string()),
        };
        if let Some(m) = msg {
            self.notify(crate::NoticeKind::Info, m);
        }
    }

    pub(crate) fn refresh_meta(&mut self, dataset: DatasetId) {
        if let Some(ds) = self.datasets.iter_mut().find(|d| d.id == dataset) {
            ds.meta = ds.source.metadata();
        }
        // A variable may have been redefined under the same name: cached 3-D
        // and mesh steps of this file may be stale.
        let prefix = format!("{dataset}|");
        self.scene_cache.remove_where(|k| k.starts_with(&prefix));
        self.mesh_steps.remove_where(|k| k.starts_with(&prefix));
    }
}

/// How to write `v` in an expression: its name, or its path in backticks.
fn expr_name(meta: &DatasetMeta, v: &Variable) -> String {
    let plain = v.name.chars().all(|c| c.is_alphanumeric() || c == '_')
        && !v.name.starts_with(|c: char| c.is_ascii_digit());
    let unique = meta.all_variables().filter(|x| x.name == v.name).count() == 1;
    if plain && unique {
        v.name.clone()
    } else {
        format!("`{}`", v.path)
    }
}

/// Functions of expressions: signature and what it does.
const FUNCTION_HELP: &[(&str, &str)] = &[
    (
        "sqrt(x)",
        "square root (also abs, exp, log, log10, log2, sign, round, floor, ceil)",
    ),
    (
        "sin(x)",
        "sine (also cos, tan, asin, acos, atan, sinh, cosh, tanh); degrees are taken as degrees when the units say so",
    ),
    ("atan2(y, x)", "angle of (x, y) in radians"),
    ("hypot(a, b)", "√(a² + b²)"),
    ("minimum(a, b)", "smaller of two (maximum for the larger)"),
    ("clip(x, lo, hi)", "x limited to lo…hi"),
    ("where(c, a, b)", "a where c is true (non-zero), else b"),
    ("fillnan(x, v)", "missing values of x replaced by v"),
    ("isnan(x)", "1 where x is missing, else 0"),
    ("rad(x)", "degrees to radians (deg for the reverse)"),
    (
        "ddx(f)",
        "∂f/∂x eastward in metres, on the sphere and on meshes (ddy northward)",
    ),
    (
        "ddz(f)",
        "∂f/∂ along the vertical dimension (ddt along time)",
    ),
    ("d(f, dim, n)", "nth derivative along any dimension"),
    ("gradmag(f)", "|∇f|"),
    ("laplacian(f)", "∇²f on the sphere"),
    ("div(u, v)", "divergence (vort for the vertical vorticity)"),
    (
        "curl(u, v, w, x)",
        "one component (x, y or z) of the 3-D curl",
    ),
    (
        "mean(f, dim, from, to)",
        "mean along a dimension, optionally over coordinates from…to (dates in quotes: \"1991\", \"2020-12\")",
    ),
    (
        "sum(f, dim)",
        "also std, var, median, min, max (with a dimension), over a range as for mean",
    ),
    (
        "integrate(f, dim)",
        "trapezoidal integral over the coordinate (metres on the sphere, Pa on pressure)",
    ),
    (
        "anom(f, dim, from, to)",
        "f minus its mean along a dimension",
    ),
];

/// Draw the dialog (when open).
pub fn dialog(app: &mut FirstLookApp, ctx: &egui::Context) {
    let Some(form) = app.derive.as_ref() else {
        return;
    };
    let Some(ds) = app.dataset(form.dataset) else {
        app.derive = None;
        return;
    };
    let meta = ds.meta.clone();
    let location = ds.source.location().clone();
    let file = ds.display_name();
    let Some(var) = meta.variable(&form.var).cloned() else {
        app.derive = None;
        return;
    };
    // An edited variable cannot use itself, nor what is defined after it.
    let editing = form.editing.clone();
    let meta = if form.hide.is_empty() {
        meta
    } else {
        let mut m = (*meta).clone();
        for p in &form.hide {
            m.remove_variable(p);
        }
        Arc::new(m)
    };
    let dims: Vec<String> = var.dims.iter().map(|d| d.name.clone()).collect();
    let mesh = app.derive.as_ref().and_then(|f| f.mesh.clone());
    // Derivative steps cannot run along the dimensions indexing mesh cells.
    let step_dims: Vec<String> = dims
        .iter()
        .filter(|d| !mesh.as_ref().is_some_and(|(_, md)| md.contains(d)))
        .cloned()
        .collect();
    let same_shape: Vec<String> = meta
        .all_variables()
        .filter(|v| v.shape() == var.shape() && v.dtype.is_numeric())
        .map(|v| v.path.clone())
        .collect();
    // Candidates for the second operand of a difference.
    let others: Vec<(DatasetId, String, String)> = app
        .datasets
        .iter()
        .filter(|d| same_machine(&location, d.source.location()))
        .flat_map(|d| {
            let name = d.display_name();
            d.meta
                .all_variables()
                .filter(|v| v.shape() == var.shape() && v.dtype.is_numeric())
                .filter(|v| !(d.id == form.dataset && v.path == form.var))
                // An edited variable cannot use itself or what follows it.
                .filter(|v| !(d.id == form.dataset && form.hide.contains(&v.path)))
                .map(|v| {
                    (
                        d.id,
                        v.path.clone(),
                        format!("{} — {name}", v.path.trim_start_matches('/')),
                    )
                })
                .collect::<Vec<_>>()
        })
        .collect();
    let conversions = conversions_for(var.units());
    // For expressions: other open files on this machine, and what can be
    // inserted.
    let this_file = file_path(&location);
    let open_files: Vec<(String, Arc<DatasetMeta>)> = app
        .datasets
        .iter()
        .filter(|d| d.id != form.dataset && same_machine(&location, d.source.location()))
        .map(|d| (file_path(d.source.location()), d.meta.clone()))
        .collect();
    let insertable: Vec<(String, String)> = meta
        .all_variables()
        .filter(|v| v.dtype.is_numeric() && !v.name.starts_with("__firstlook"))
        .map(|v| {
            (
                v.path.trim_start_matches('/').to_string(),
                expr_name(&meta, v),
            )
        })
        .chain(
            app.datasets
                .iter()
                .filter(|d| d.id != form.dataset && same_machine(&location, d.source.location()))
                .flat_map(|d| {
                    let file = file_path(d.source.location());
                    let shown = d.display_name();
                    d.meta
                        .all_variables()
                        .filter(|v| v.dtype.is_numeric())
                        .map(|v| {
                            (
                                format!("{} — {shown}", v.name),
                                format!("\"{file}\":{}", expr_name(&d.meta, v)),
                            )
                        })
                        .collect::<Vec<_>>()
                }),
        )
        .collect();
    let mut blocked: Option<&str> = None;
    let mut name_hint: Option<String> = None;

    let mut open = true;
    let mut submit = false;
    let mut cancel = false;
    let Some(f) = app.derive.as_mut() else { return };
    let edited_name = editing
        .as_ref()
        .map(|p| p.rsplit('/').next().unwrap_or(p).to_string());
    egui::Window::new(match &edited_name {
        Some(n) => format!("Edit {n}"),
        None => "Derive a variable".to_string(),
    })
    .id(egui::Id::unique("derive_dialog"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(460.0)
        .anchor(egui::Align2::CENTER_TOP, [0.0, 60.0])
        .show(ctx, |ui| {
            match &edited_name {
                Some(n) => ui.label(RichText::new(format!("{n} in {file}")).strong()),
                None => ui.label(
                    RichText::new(format!("From {} in {file}", var.display_name()))
                        .strong(),
                ),
            };
            if edited_name.is_some() {
                ui.label(RichText::new("Panes showing it, and variables defined from it, follow the change.").weak().small());
            }
            if matches!(location, Location::Remote { .. }) {
                ui.label(RichText::new("Computed on the remote machine; only results cross the network.").weak().small());
            }
            ui.add_space(6.0);
            egui::ComboBox::from_id_salt("derive_kind")
                .width(420.0)
                .selected_text(f.kind.label())
                .show_ui(ui, |ui| {
                    for k in Kind::ALL {
                        if mesh.is_some() && (k == Kind::Curl || (k == Kind::Derivative && step_dims.is_empty())) {
                            continue;
                        }
                        ui.selectable_value(&mut f.kind, k, k.label());
                    }
                });
            ui.add_space(6.0);
            let dim_combo_in = |ui: &mut egui::Ui, id: &str, value: &mut String, allow_none: bool, dims: &[String]| {
                egui::ComboBox::from_id_salt(id)
                    .width(120.0)
                    .selected_text(if value.is_empty() { "—".to_string() } else { value.clone() })
                    .show_ui(ui, |ui| {
                        if allow_none {
                            ui.selectable_value(value, String::new(), "—");
                        }
                        for d in dims {
                            ui.selectable_value(value, d.clone(), d);
                        }
                    });
            };
            let dim_combo = |ui: &mut egui::Ui, id: &str, value: &mut String, allow_none: bool| dim_combo_in(ui, id, value, allow_none, &dims);
            let mesh_note = |ui: &mut egui::Ui| {
                if let Some((label, md)) = &mesh {
                    ui.label(
                        RichText::new(format!(
                            "Over the cells of the {label} ({}): a least-squares fit to each cell's neighbours, east and north in metres.",
                            md.join(", ")
                        ))
                        .weak()
                        .small(),
                    );
                }
            };
            let var_combo = |ui: &mut egui::Ui, id: &str, value: &mut String| {
                egui::ComboBox::from_id_salt(id)
                    .width(220.0)
                    .selected_text(value.trim_start_matches('/').to_string())
                    .show_ui(ui, |ui| {
                        for p in &same_shape {
                            ui.selectable_value(value, p.clone(), p.trim_start_matches('/'));
                        }
                    });
            };
            let needs_acc = match f.kind {
                Kind::Expression => {
                    ui.label(RichText::new("Variables by name, numbers, + − * / % ** (power), comparisons and functions. One definition per line (speed = …); the last line is the result.").weak().small());
                    let out = egui::TextEdit::multiline(&mut f.expr)
                        .id_salt("derive_expr")
                        .code_editor()
                        .desired_rows(4)
                        .desired_width(480.0)
                        .hint_text("sqrt(u**2 + v**2)")
                        .show(ui);
                    if let Some(r) = out.cursor_range {
                        f.expr_cursor = Some(r.primary.index.0);
                    }
                    let mut insert: Option<String> = None;
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt("expr_var")
                            .width(170.0)
                            .selected_text("Insert a variable")
                            .show_ui(ui, |ui| {
                                for (label, text) in &insertable {
                                    if ui.selectable_label(false, label).clicked() {
                                        insert = Some(text.clone());
                                    }
                                }
                            });
                        egui::ComboBox::from_id_salt("expr_fn")
                            .width(170.0)
                            .selected_text("Insert a function")
                            .show_ui(ui, |ui| {
                                for (sig, what) in FUNCTION_HELP {
                                    if ui.selectable_label(false, *sig).on_hover_text(*what).clicked() {
                                        insert = Some(format!("{}(", sig.split('(').next().unwrap_or(sig)));
                                    }
                                }
                            });
                    });
                    if let Some(t) = insert {
                        let at = f
                            .expr_cursor
                            .and_then(|c| f.expr.char_indices().nth(c).map(|(b, _)| b))
                            .unwrap_or(f.expr.len());
                        f.expr.insert_str(at, &t);
                        // Carry on typing after what was inserted.
                        let pos = f.expr[..at].chars().count() + t.chars().count();
                        f.expr_cursor = Some(pos);
                        let id = out.response.id;
                        if let Some(mut st) = egui::TextEdit::load_state(ui.ctx(), id) {
                            st.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(pos))));
                            st.store(ui.ctx(), id);
                        }
                        out.response.request_focus();
                    }
                    // Check as it is typed (against metadata only).
                    let other = |p: &str| {
                        let full = beside(&this_file, p);
                        open_files
                            .iter()
                            .find(|(f, _)| f == p || *f == full)
                            .map(|(_, m)| m.clone())
                    };
                    let plain = expr::check_meta(&f.expr, &meta, &other, &[]);
                    if f.late_mismatch.as_ref().is_some_and(|(src, _)| *src != f.expr) {
                        f.late_mismatch = None;
                    }
                    let mut mism: Vec<Mismatch> = match &plain {
                        Err(e) => e.mismatches.clone(),
                        Ok(_) => vec![],
                    };
                    if let Some((_, m)) = &f.late_mismatch {
                        for x in m {
                            if !mism.iter().any(|y| y.dim == x.dim) {
                                mism.push(x.clone());
                            }
                        }
                    }
                    f.align.retain(|a| mism.iter().any(|m| m.dim == a.dim));
                    for m in &mism {
                        if !f.align.iter().any(|a| a.dim == m.dim) {
                            f.align.push(AlignDim { dim: m.dim.clone(), how: AlignHow::Linear });
                        }
                    }
                    if mism.is_empty() {
                        f.align_ok = false;
                    }
                    let summary = if mism.is_empty() {
                        plain
                    } else {
                        expr::check_meta(&f.expr, &meta, &other, &f.align)
                    };
                    let mut worked_units = None;
                    match &summary {
                        Ok(s) => {
                            let dims = if s.dims.is_empty() {
                                "a single value".to_string()
                            } else {
                                s.dims.iter().map(|(n, l)| format!("{n} {l}")).collect::<Vec<_>>().join(" × ")
                            };
                            ui.label(RichText::new(format!(
                                "Result: {dims}{}",
                                s.units.as_deref().map(|u| format!(" · {u}")).unwrap_or_default()
                            )).small());
                            for n in &s.notes {
                                ui.label(RichText::new(n).weak().small());
                            }
                            name_hint = s.name.clone();
                            worked_units = s.units.clone();
                        }
                        Err(e) if e.mismatches.is_empty() => {
                            let mut text = e.describe(&f.expr);
                            // A variable hidden because it is defined from this one.
                            if let Some(n) = edited_name.as_ref() {
                                for p in &f.hide {
                                    let h = p.rsplit('/').next().unwrap_or(p);
                                    let missing = format!("no variable named {h}");
                                    if text.ends_with(&missing) {
                                        blocked = Some("It uses a variable defined from this one");
                                        text = text.replace(
                                            &missing,
                                            &if h == n {
                                                format!("{n} cannot use itself")
                                            } else {
                                                format!("{h} is defined after {n} (it may use it), so {n} cannot use it")
                                            },
                                        );
                                    }
                                }
                            }
                            ui.colored_label(ui.visuals().error_fg_color, RichText::new(text).small());
                        }
                        Err(_) => {}
                    }
                    if !mism.is_empty() {
                        egui::Frame::group(ui.style()).show(ui, |ui| {
                            ui.label(RichText::new("The inputs are on different grids").strong());
                            for m in &mism {
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(format!("{}:", m.dim));
                                    ui.label(RichText::new(&m.detail).weak());
                                });
                                if let Some(a) = f.align.iter_mut().find(|a| a.dim == m.dim) {
                                    ui.horizontal(|ui| {
                                        ui.add_space(12.0);
                                        for h in [AlignHow::Linear, AlignHow::Nearest, AlignHow::Index] {
                                            if h == AlignHow::Index && !m.same_len {
                                                continue;
                                            }
                                            ui.radio_value(&mut a.how, h, h.label());
                                        }
                                    });
                                }
                            }
                            ui.label(RichText::new("The other inputs are brought onto the grid of the first variable of this file, and are missing where they do not reach. Nearest point suits masks and categories; by position pairs points one to one (two runs over different years).").weak().small());
                            ui.checkbox(&mut f.align_ok, "Line them up as chosen");
                        });
                        if !f.align_ok {
                            blocked = Some("The inputs are on different grids: choose how to line them up and tick “Line them up as chosen”");
                        }
                    }
                    ui.horizontal(|ui| {
                        ui.label("Units");
                        ui.add(
                            egui::TextEdit::singleline(&mut f.expr_units)
                                .hint_text(worked_units.unwrap_or_else(|| "none".into()))
                                .desired_width(160.0),
                        )
                        .on_hover_text("Label the result with these units instead of the worked-out ones");
                    });
                    egui::CollapsingHeader::new("Functions").id_salt("expr_help").show(ui, |ui| {
                        egui::Grid::new("expr_fns").num_columns(2).spacing([10.0, 2.0]).show(ui, |ui| {
                            for (sig, what) in FUNCTION_HELP {
                                ui.label(RichText::new(*sig).monospace().small());
                                ui.label(RichText::new(*what).weak().small());
                                ui.end_row();
                            }
                        });
                        ui.label(RichText::new("Constants pi, nan, inf. Another open file's variable: \"path/to/file.nc\":name. Odd names in backticks: `my var`. Dimensions are matched by name, so tas − mean(tas, time) subtracts the time mean at every time.").weak().small());
                    });
                    false
                }
                Kind::Derivative => {
                    let mut remove = None;
                    let n = f.steps.len();
                    for (i, (d, o)) in f.steps.iter_mut().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label(if i == 0 { "∂ along" } else { "then ∂ along" });
                            dim_combo_in(ui, &format!("step_dim_{i}"), d, false, &step_dims);
                            ui.label("order");
                            ui.add(egui::DragValue::new(o).range(1..=8));
                            if n > 1 && crate::icons::small(ui, crate::icons::Icon::Close, "Remove this step").clicked() {
                                remove = Some(i);
                            }
                        });
                    }
                    if let Some(i) = remove {
                        f.steps.remove(i);
                    }
                    if f.steps.len() < 4
                        && ui
                            .small_button("+ another axis (mixed partial)")
                            .on_hover_text("e.g. ∂²/∂x∂t: one step along x, one along time")
                            .clicked()
                    {
                        let next = step_dims.iter().find(|d| !f.steps.iter().any(|s| &s.0 == *d)).cloned();
                        f.steps.push((next.unwrap_or_else(|| step_dims[0].clone()), 1));
                    }
                    ui.add_space(4.0);
                    let spectral_valid = f
                        .spectral_ok
                        .as_ref()
                        .map(|ok| f.steps.iter().all(|(d, _)| ok.contains(d)));
                    if spectral_valid == Some(false) {
                        f.spectral = false;
                    }
                    ui.horizontal(|ui| {
                        ui.label("Method");
                        ui.radio_value(&mut f.spectral, false, "Finite differences");
                        let why = match spectral_valid {
                            None => "Checking the coordinates…",
                            Some(false) => "Spectral derivatives need a periodic, uniformly spaced axis (such as global longitude on a regular grid) for every step",
                            Some(true) => "FFT along the periodic axis: very accurate on smooth, gap-free fields. Lines with missing values become missing.",
                        };
                        ui.add_enabled_ui(spectral_valid == Some(true), |ui| {
                            ui.radio_value(&mut f.spectral, true, "Spectral").on_hover_text(why).on_disabled_hover_text(why);
                        });
                    });
                    if f.spectral {
                        ui.checkbox(&mut f.filter, "Damp the highest wavenumbers (exponential filter)");
                    }
                    !f.spectral
                }
                Kind::GradX | Kind::GradY | Kind::GradMag => {
                    if mesh.is_some() {
                        mesh_note(ui);
                    } else {
                        ui.horizontal(|ui| {
                            ui.label("x");
                            dim_combo(ui, "gx", &mut f.x, false);
                            ui.label("y");
                            dim_combo(ui, "gy", &mut f.y, false);
                        });
                    }
                    mesh.is_none()
                }
                Kind::Divergence | Kind::Vorticity | Kind::Curl => {
                    egui::Grid::new("vec_grid").num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
                        ui.label("u (eastward / x)");
                        var_combo(ui, "vu", &mut f.u);
                        ui.end_row();
                        ui.label("v (northward / y)");
                        var_combo(ui, "vv", &mut f.v);
                        ui.end_row();
                        if f.kind == Kind::Curl {
                            ui.label("w (vertical)");
                            var_combo(ui, "vw", &mut f.w);
                            ui.end_row();
                        }
                        if mesh.is_none() {
                            ui.label("x, y dimensions");
                            ui.horizontal(|ui| {
                                dim_combo(ui, "vx", &mut f.x, false);
                                dim_combo(ui, "vy", &mut f.y, false);
                            });
                            ui.end_row();
                        }
                        if f.kind == Kind::Curl {
                            ui.label("Vertical dimension");
                            dim_combo(ui, "vz", &mut f.z, true);
                            ui.end_row();
                            ui.label("Component");
                            ui.horizontal(|ui| {
                                ui.radio_value(&mut f.component, Component::X, "x: ∂w/∂y − ∂v/∂z");
                                ui.radio_value(&mut f.component, Component::Y, "y: ∂u/∂z − ∂w/∂x");
                                ui.radio_value(&mut f.component, Component::Z, "z: ζ");
                            });
                            ui.end_row();
                        }
                    });
                    if mesh.is_some() {
                        mesh_note(ui);
                        ui.label(RichText::new("u and v must be eastward and northward components at the cell centres; the spherical metric terms are included.").weak().small());
                    } else if f.kind == Kind::Curl {
                        ui.label(RichText::new("Shallow-atmosphere approximation on the sphere. The vertical derivative is taken in the vertical coordinate's units (Pa on pressure levels).").weak().small());
                    } else {
                        ui.label(RichText::new("On longitude/latitude grids the spherical metric terms are included.").weak().small());
                    }
                    mesh.is_none()
                }
                Kind::Mean | Kind::Anomaly => {
                    ui.horizontal(|ui| {
                        ui.label(if f.kind == Kind::Mean { "Mean along" } else { "Minus the mean along" });
                        dim_combo(ui, "mean_dim", &mut f.dim, false);
                    });
                    if let Some(d) = dims.iter().position(|x| *x == f.dim) {
                        let n = var.dims[d].len.max(1);
                        ui.checkbox(&mut f.range_on, "Only over a range")
                            .on_hover_text("For example a base period, a season of years, or a band of levels");
                        if f.range_on {
                            if f.range.1 == 0 || f.range.1 >= n || f.range.0 >= n {
                                f.range = (0, n - 1);
                            }
                            let label = |i: usize| match f.coords.get(d).and_then(|c| c.as_ref()) {
                                Some(c) => format!("{} (#{i})", c.format_index(i, true)),
                                None => format!("index {i}"),
                            };
                            let (la, lb) = (label(f.range.0), label(f.range.1));
                            ui.horizontal(|ui| {
                                ui.label("From");
                                ui.add(egui::Slider::new(&mut f.range.0, 0..=n - 1).show_value(false));
                                ui.label(la);
                            });
                            ui.horizontal(|ui| {
                                ui.label("To");
                                ui.add(egui::Slider::new(&mut f.range.1, 0..=n - 1).show_value(false));
                                ui.label(lb);
                            });
                        }
                    }
                    ui.label(RichText::new("Missing values are skipped. The mean reads every step once and is cached.").weak().small());
                    false
                }
                Kind::Difference => {
                    ui.horizontal(|ui| {
                        ui.label(format!("{} −", var.name));
                        let current = f
                            .other
                            .as_ref()
                            .and_then(|(d, p)| others.iter().find(|o| o.0 == *d && &o.1 == p))
                            .map(|o| o.2.clone())
                            .unwrap_or_else(|| "choose…".into());
                        egui::ComboBox::from_id_salt("diff_b")
                            .width(320.0)
                            .selected_text(current)
                            .show_ui(ui, |ui| {
                                for (d, p, label) in &others {
                                    let sel = f.other.as_ref() == Some(&(*d, p.clone()));
                                    if ui.selectable_label(sel, label).clicked() {
                                        f.other = Some((*d, p.clone()));
                                    }
                                }
                            });
                    });
                    if others.is_empty() {
                        ui.label(RichText::new("No variable of the same shape is open on this machine. Open another run to compare against.").weak().small());
                    }
                    false
                }
                Kind::Convert => {
                    if !conversions.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            ui.label("Presets");
                            for (to, s, o) in &conversions {
                                if ui.selectable_label(f.units == *to, *to).clicked() {
                                    f.units = to.to_string();
                                    f.scale = *s;
                                    f.offset = *o;
                                }
                            }
                        });
                    }
                    ui.horizontal(|ui| {
                        ui.label("new =");
                        ui.add(egui::DragValue::new(&mut f.scale).speed(0.01).max_decimals(8));
                        ui.label("× value +");
                        ui.add(egui::DragValue::new(&mut f.offset).speed(0.1).max_decimals(6));
                        ui.label("units");
                        ui.add(egui::TextEdit::singleline(&mut f.units).desired_width(90.0));
                    });
                    false
                }
            };
            if needs_acc {
                ui.horizontal(|ui| {
                    ui.label("Accuracy");
                    for a in [2u8, 4, 6] {
                        ui.radio_value(&mut f.accuracy, a, format!("{a}th order").replace("2th", "2nd"));
                    }
                }).response.on_hover_text("Order of the finite-difference stencil on the true grid spacing. Stencils become one-sided at edges and next to missing values.");
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Name");
                ui.add(egui::TextEdit::singleline(&mut f.name).hint_text(name_hint.clone().unwrap_or_else(|| "automatic".into())).desired_width(200.0));
            });
            if let Some(e) = &f.error {
                ui.add_space(4.0);
                ui.colored_label(ui.visuals().error_fg_color, e);
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let label = match (f.busy, f.editing.is_some()) {
                    (true, _) => "Computing…",
                    (false, true) => "Apply",
                    (false, false) => "Create and plot",
                };
                let mut resp = ui
                    .add_enabled(!f.busy && blocked.is_none(), egui::Button::new(RichText::new(label).strong()));
                if let Some(why) = blocked {
                    resp = resp.on_disabled_hover_text(why);
                }
                if resp.clicked() {
                    submit = true;
                }
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
                if f.kind.vector() && f.u == f.v {
                    ui.label(RichText::new("u and v are the same variable").weak().small());
                }
            });
        });
    if !open || cancel {
        app.derive = None;
    } else if submit {
        app.submit_derive();
    }
}
