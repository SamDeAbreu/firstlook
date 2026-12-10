//! The Derive dialog: a derived variable is a formula of variables
//! (derivatives, vector operators, means, anomalies, differences and unit
//! conversions are functions of formulas).
//! The variable is computed where the data is: locally, or on the agent for
//! remote files.

use crate::state::DatasetId;
use crate::{FirstLookApp, Msg, Target};
use egui::RichText;
use firstlook_core::DatasetMeta;
use firstlook_core::analysis::expr::{self, Mismatch};
use firstlook_core::analysis::{
    AlignDim, AlignHow, AxisMap, Component, DerivedSpec, Field, Method, Op, Pick, Reduction, Role,
};
use firstlook_core::{Location, Variable};
use std::sync::Arc;

pub struct DeriveForm {
    pub dataset: DatasetId,
    pub var: String,
    /// Order of accuracy of the finite differences in the formula.
    pub accuracy: u8,
    /// The dimensions x, y, z and t stand for in ddx, ddy, ddz, ddt and the
    /// vector operators.
    pub axes: AxisMap,
    pub name: String,
    /// On a curvilinear or unstructured grid: its name and the dimensions
    /// indexing its cells (horizontal derivatives are taken over the cells).
    pub mesh: Option<(String, Vec<String>)>,
    /// The formula, and labelled units (empty: worked out).
    pub expr: String,
    pub expr_units: String,
    /// Where the cursor was in the formula (characters), for inserting.
    pub expr_cursor: Option<usize>,
    /// Grids found to differ when creating (coordinates of another file),
    /// for the formula text they were found for.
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
    /// An edited definition made before formulas (or with options a formula
    /// lacks), shown as its formula: kept as it is while the formula,
    /// accuracy and units are left unchanged.
    pub original: Option<Original>,
}

pub struct Original {
    op: Op,
    formula: String,
    units: String,
    accuracy: u8,
    axes: AxisMap,
    /// What changes if the formula is edited.
    note: Option<String>,
}

impl DeriveForm {
    fn new(app: &FirstLookApp, dataset: DatasetId, var: &str) -> Option<DeriveForm> {
        let ds = app.dataset(dataset)?;
        let v = ds.meta.variable(var)?;
        let dims: Vec<String> = v.dims.iter().map(|d| d.name.clone()).collect();
        let mesh = firstlook_core::mesh::detect(&ds.meta, v).map(|m| {
            (
                m.kind.label().to_string(),
                m.dims.iter().map(|&d| dims[d].clone()).collect::<Vec<_>>(),
            )
        });
        Some(DeriveForm {
            dataset,
            var: var.to_string(),
            accuracy: 2,
            axes: file_axes(&ds.source.derived_specs()),
            name: String::new(),
            mesh,
            expr: expr_name(&ds.meta, v),
            expr_units: String::new(),
            expr_cursor: None,
            late_mismatch: None,
            align: vec![],
            align_ok: false,
            error: None,
            busy: false,
            editing: None,
            hide: vec![],
            original: None,
        })
    }

    /// Fill the form from an existing definition. False: it cannot be
    /// written as a formula.
    fn load(&mut self, app: &FirstLookApp, spec: &DerivedSpec) -> bool {
        match &spec.op {
            Op::Expr {
                src,
                units,
                align,
                accuracy,
                axes,
            } => {
                self.expr = src.clone();
                self.expr_units = units.clone().unwrap_or_default();
                self.align = align.clone();
                self.align_ok = !align.is_empty();
                self.accuracy = *accuracy;
                self.axes = axes.clone();
            }
            op => {
                let Some(meta) = app.dataset(self.dataset).map(|d| d.meta.clone()) else {
                    return false;
                };
                let Some((formula, units, accuracy, note)) = formula_of(app, &meta, op) else {
                    return false;
                };
                self.expr = formula.clone();
                self.expr_units = units.clone();
                self.accuracy = accuracy;
                self.original = Some(Original {
                    op: op.clone(),
                    formula,
                    units,
                    accuracy,
                    axes: self.axes.clone(),
                    note,
                });
            }
        }
        self.name = spec.name.clone();
        // A formula that names itself (`speed = …`) keeps its name in its
        // text, so renaming it there works: the field is for overriding.
        if let Op::Expr { src, .. } = &spec.op
            && expr::parse(src).ok().and_then(|p| p.name).as_deref() == Some(spec.name.as_str())
        {
            self.name.clear();
        }
        true
    }

    /// Whether the edited definition is shown unchanged.
    fn unchanged(&self) -> Option<&Original> {
        self.original.as_ref().filter(|o| {
            self.expr.trim() == o.formula.trim()
                && self.accuracy == o.accuracy
                && self.axes == o.axes
                && self.expr_units.trim() == o.units.trim()
        })
    }

    fn spec(&self) -> Result<DerivedSpec, String> {
        let name = self.name.trim().to_string();
        if let Some(o) = self.unchanged() {
            return Ok(DerivedSpec {
                name,
                op: o.op.clone(),
            });
        }
        if self.expr.trim().is_empty() {
            return Err("type a formula".into());
        }
        Ok(DerivedSpec {
            name,
            op: Op::Expr {
                src: self.expr.trim().to_string(),
                units: Some(self.expr_units.trim().to_string()).filter(|u| !u.is_empty()),
                align: if self.align_ok {
                    self.align.clone()
                } else {
                    vec![]
                },
                accuracy: self.accuracy,
                axes: self.axes.clone(),
            },
        })
    }
}

/// Drop-downs choosing the dimension x, y, z and t stand for (x and y not
/// on a mesh, whose cells are the horizontal). True if two directions share
/// one dimension.
fn axis_choices(
    ui: &mut egui::Ui,
    f: &mut DeriveForm,
    meta: &DatasetMeta,
    var: &Variable,
    mesh: bool,
) -> bool {
    use firstlook_core::cf::{AxisKind, VarCf};
    let cf = VarCf::analyze(meta, var);
    let vdims: Vec<(&str, AxisKind, usize)> = cf
        .dims
        .iter()
        .map(|d| (d.dim.as_str(), d.kind, d.len))
        .collect();
    let guess = f.axes.resolve(&vdims);
    // This variable's dimensions first, then the file's others.
    let mut all: Vec<(String, usize)> = var.dims.iter().map(|d| (d.name.clone(), d.len)).collect();
    for v in meta.all_variables() {
        if v.name.starts_with("__firstlook") {
            continue;
        }
        for d in &v.dims {
            if !all.iter().any(|(n, _)| *n == d.name) {
                all.push((d.name.clone(), d.len));
            }
        }
    }
    let roles: &[Role] = if mesh {
        &[Role::Z, Role::T]
    } else {
        &Role::ALL
    };
    let mut one_point = vec![];
    ui.horizontal_wrapped(|ui| {
        ui.label("Dimensions").on_hover_text(
            "The dimension each direction is: ddx, ddy, ddz, ddt, d(f, x) and the vector operators \
             (gradmag, laplacian, div, vort, curl) differentiate along it. Auto guesses from the \
             axis kind, then the name, then the position, and skips dimensions with one point. \
             A direction set to none, or with one point, is left out of gradmag, laplacian, div \
             and vort (for an x–z plane, choose z for y).",
        );
        for &r in roles {
            let i = Role::ALL.iter().position(|x| *x == r).unwrap_or(0);
            let auto = match guess[i] {
                Some(j) if matches!(f.axes.get(r), Pick::Auto) => format!("auto: {}", vdims[j].0),
                _ if matches!(f.axes.get(r), Pick::Auto) => "auto: none".to_string(),
                _ => "auto".to_string(),
            };
            let pick = f.axes.get_mut(r);
            let shown = match &*pick {
                Pick::Auto => auto.clone(),
                Pick::Off => "none".to_string(),
                Pick::Dim(d) => d.clone(),
            };
            if let Pick::Dim(d) = &*pick
                && all.iter().any(|(n, len)| n == d && *len < 2)
            {
                one_point.push((r.letter(), d.clone()));
            }
            ui.label(format!("{} =", r.letter()));
            egui::ComboBox::from_id_salt(("derive_axis", i))
                .selected_text(shown)
                .show_ui(ui, |ui| {
                    ui.selectable_value(pick, Pick::Auto, auto);
                    ui.selectable_value(pick, Pick::Off, "none");
                    for (d, n) in &all {
                        let label = if *n == 1 {
                            format!("{d}  (1 point)")
                        } else {
                            format!("{d}  ({n})")
                        };
                        ui.selectable_value(pick, Pick::Dim(d.clone()), label);
                    }
                });
        }
    });
    for (r, d) in one_point {
        ui.label(
            RichText::new(format!(
                "{d} has one point: dd{r} is not defined, and gradmag, laplacian, div and vort leave {r} out"
            ))
            .weak()
            .small(),
        );
    }
    let chosen: Vec<&String> = Role::ALL
        .iter()
        .filter_map(|r| match f.axes.get(*r) {
            Pick::Dim(d) => Some(d),
            _ => None,
        })
        .collect();
    chosen
        .iter()
        .enumerate()
        .any(|(i, d)| chosen[..i].contains(d))
}

/// The file's choice of dimensions for x, y, z and t: that of its latest
/// formula choosing any (else guessed).
fn file_axes(specs: &[DerivedSpec]) -> AxisMap {
    specs
        .iter()
        .rev()
        .find_map(|s| match &s.op {
            Op::Expr { axes, .. } if !axes.is_auto() => Some(axes.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

/// A dimension as written in a formula.
fn dim_text(d: &str) -> String {
    if is_plain(d) {
        d.to_string()
    } else {
        format!("`{d}`")
    }
}

fn is_plain(s: &str) -> bool {
    !s.is_empty()
        && s.chars().all(|c| c.is_alphanumeric() || c == '_')
        && !s.starts_with(|c: char| c.is_ascii_digit())
}

/// A number as written in a formula (no exponent surprises).
fn num_text(x: f64) -> String {
    let s = format!("{x}");
    if s.contains('e') { format!("{x:e}") } else { s }
}

/// `var * scale + offset`, leaving out what does nothing.
fn linear_text(var: &str, scale: f64, offset: f64) -> String {
    let mut f = var.to_string();
    if scale != 1.0 {
        f = format!("{f} * {}", num_text(scale));
    }
    if offset > 0.0 {
        f = format!("{f} + {}", num_text(offset));
    } else if offset < 0.0 {
        f = format!("{f} - {}", num_text(-offset));
    }
    f
}

/// The formula of a definition made with an operator: formula, units,
/// accuracy, and what editing it changes. `None` for sections.
fn formula_of(
    app: &FirstLookApp,
    meta: &DatasetMeta,
    op: &Op,
) -> Option<(String, String, u8, Option<String>)> {
    let name = |p: &str| {
        meta.variable(p)
            .map(|v| expr_name(meta, v))
            .unwrap_or_else(|| format!("`{p}`"))
    };
    let range_note = |r: &Option<(usize, usize)>, dim: &str| {
        r.map(|(a, b)| {
            format!(
                "Averaged over steps {a}–{} of {dim}: kept while the formula is unchanged. To change it, give the range as coordinate values: mean(f, {dim}, from, to).",
                b.saturating_sub(1)
            )
        })
    };
    let out = |f: String, acc: u8, note: Option<String>| Some((f, String::new(), acc, note));
    match op {
        Op::Derivative {
            var,
            steps,
            method,
            accuracy,
        } => {
            let mut f = name(var);
            for s in steps {
                f = match s.order {
                    1 => format!("d({f}, {})", dim_text(&s.dim)),
                    n => format!("d({f}, {}, {n})", dim_text(&s.dim)),
                };
            }
            let note = matches!(method, Method::Spectral { .. }).then(|| {
                "Made with spectral (FFT) derivatives: kept while the formula is unchanged; an edited formula uses finite differences.".to_string()
            });
            out(f, *accuracy, note)
        }
        Op::Gradient {
            var, y, accuracy, ..
        } => out(
            format!("{}({})", if *y { "ddy" } else { "ddx" }, name(var)),
            *accuracy,
            None,
        ),
        Op::GradientMagnitude { var, accuracy, .. } => {
            out(format!("gradmag({})", name(var)), *accuracy, None)
        }
        Op::Divergence { u, v, accuracy, .. } => {
            out(format!("div({}, {})", name(u), name(v)), *accuracy, None)
        }
        Op::Vorticity { u, v, accuracy, .. } => {
            out(format!("vort({}, {})", name(u), name(v)), *accuracy, None)
        }
        Op::Curl {
            u,
            v,
            w,
            component,
            accuracy,
            ..
        } => {
            let c = match component {
                Component::X => "x",
                Component::Y => "y",
                Component::Z => "z",
            };
            out(
                format!("curl({}, {}, {}, {c})", name(u), name(v), name(w)),
                *accuracy,
                None,
            )
        }
        Op::Mean { var, dim, range } => out(
            format!("mean({}, {})", name(var), dim_text(dim)),
            2,
            range_note(range, dim),
        ),
        Op::Anomaly { var, dim, range } => out(
            format!("anom({}, {})", name(var), dim_text(dim)),
            2,
            range_note(range, dim),
        ),
        Op::Reduce {
            var,
            dim,
            kind,
            range,
        } => {
            let f = match kind {
                Reduction::Integral => "integrate",
                k => k.name(),
            };
            out(
                format!("{f}({}, {})", name(var), dim_text(dim)),
                2,
                range_note(range, dim),
            )
        }
        Op::Difference { a, b } => {
            let field = |x: &Field| match &x.file {
                None => name(&x.var),
                Some(file) => {
                    let other = app
                        .datasets
                        .iter()
                        .find(|d| file_path(d.source.location()) == *file)
                        .and_then(|d| d.meta.variable(&x.var).map(|v| expr_name(&d.meta, v)));
                    format!(
                        "\"{file}\":{}",
                        other.unwrap_or_else(|| format!("`{}`", x.var))
                    )
                }
            };
            out(format!("{} - {}", field(a), field(b)), 2, None)
        }
        Op::Convert {
            var,
            scale,
            offset,
            units,
        } => Some((
            linear_text(&name(var), *scale, *offset),
            units.clone(),
            2,
            None,
        )),
        Op::Expr { .. }
        | Op::Section { .. }
        | Op::SectionDistance { .. }
        | Op::CellPath { .. }
        | Op::CellPathDistance { .. } => None,
    }
}

/// Functions of formulas that take derivatives (finite differences).
const DERIVATIVES: &[&str] = &[
    "ddx",
    "ddy",
    "ddz",
    "ddt",
    "d",
    "deriv",
    "gradmag",
    "laplacian",
    "div",
    "vort",
    "curl",
];

/// Whether a formula calls a derivative (outside comments, quotes and
/// backticks).
fn has_derivative(src: &str) -> bool {
    for line in src.lines() {
        let mut chars = line.char_indices().peekable();
        let mut word = String::new();
        while let Some((_, c)) = chars.next() {
            match c {
                '#' => break,
                '"' | '`' => {
                    word.clear();
                    for (_, x) in chars.by_ref() {
                        if x == c {
                            break;
                        }
                    }
                }
                c if c.is_alphanumeric() || c == '_' => word.push(c),
                _ => {
                    if !word.is_empty() {
                        let called = c == '('
                            || (c.is_whitespace()
                                && line[chars.peek().map(|x| x.0).unwrap_or(line.len())..]
                                    .trim_start()
                                    .starts_with('('));
                        if called && DERIVATIVES.contains(&word.as_str()) {
                            return true;
                        }
                    }
                    word.clear();
                }
            }
        }
    }
    false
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
        self.derive = DeriveForm::new(self, dataset, var);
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
        self.open_derive(dataset, &base);
        let Some(mut form) = self.derive.take() else {
            return;
        };
        if !form.load(self, &spec) {
            self.notify(
                crate::NoticeKind::Info,
                match spec.op {
                    Op::Section { .. } | Op::CellPath { .. } => {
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

    fn submit_derive(&mut self) {
        let Some(form) = &self.derive else { return };
        let spec = match form.spec() {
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

    /// Set the planet radius (m) of a file's derived variables.
    pub(crate) fn set_radius(&mut self, dataset: DatasetId, radius: f64) {
        let Some(ds) = self.dataset(dataset) else {
            return;
        };
        let src = ds.source.clone();
        self.jobs.spawn(move || {
            Some(Msg::RadiusSet {
                dataset,
                result: src.set_radius(radius).map_err(|e| e.to_string()),
            })
        });
    }

    /// The radius changed: every derived variable of the file is read
    /// again, in the panes showing it.
    pub(crate) fn on_radius_set(&mut self, dataset: DatasetId, result: Result<(), String>) {
        if let Err(e) = result {
            self.notify(
                crate::NoticeKind::Error,
                format!("Could not set the planet radius: {e}"),
            );
            return;
        }
        // Cached 3-D and mesh steps hold values for the old radius.
        self.refresh_meta(dataset);
        let Some(ds) = self.dataset(dataset) else {
            return;
        };
        let uid = ds.source.uid();
        let stale: Vec<String> = ds
            .source
            .metadata()
            .all_variables()
            .filter(|v| v.attr_str(firstlook_core::analysis::DERIVED_ATTR).is_some())
            .map(|v| v.path.clone())
            .collect();
        self.python_cache.clear();
        if stale.is_empty() {
            return;
        }
        self.store.drop_vars(uid, &stale);
        self.rebuild_panes_of(dataset, &stale, &|p: &str| p.to_string());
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
                // Its tiles go too: a variable defined again under this
                // name must not show them.
                if let Some(uid) = self.dataset(dataset).map(|d| d.source.uid()) {
                    self.store.drop_vars(uid, &[path.to_string()]);
                }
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
    let mesh = form.mesh.clone();
    // Other open files on this machine, and what can be inserted.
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
    .default_width(500.0)
    .anchor(egui::Align2::CENTER_TOP, [0.0, 60.0])
    .show(ctx, |ui| {
        match &edited_name {
            Some(n) => ui.label(RichText::new(format!("{n} in {file}")).strong()),
            None => ui.label(
                RichText::new(format!("From {} in {file}", var.display_name())).strong(),
            ),
        };
        if edited_name.is_some() {
            ui.label(
                RichText::new(
                    "Panes showing it, and variables defined from it, follow the change.",
                )
                .weak()
                .small(),
            );
        }
        if matches!(location, Location::Remote { .. }) {
            ui.label(
                RichText::new("Computed on the remote machine; only results cross the network.")
                    .weak()
                    .small(),
            );
        }

        // ---- the formula ----
        ui.add_space(8.0);
        ui.label(RichText::new("Formula").strong());
        ui.label(
            RichText::new(
                "Variables by name, numbers, + − * / % ** (power), comparisons and functions. One definition per line (speed = …); the last line is the result.",
            )
            .weak()
            .small(),
        );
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
        let set_cursor = |ui: &egui::Ui, pos: usize| {
            let id = out.response.id;
            if let Some(mut st) = egui::TextEdit::load_state(ui.ctx(), id) {
                st.cursor.set_char_range(Some(egui::text::CCursorRange::one(
                    egui::text::CCursor::new(pos),
                )));
                st.store(ui.ctx(), id);
            }
        };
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
            set_cursor(ui, pos);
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
        let plain = expr::check_meta(&f.expr, &meta, &other, &[], &f.axes);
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
                f.align.push(AlignDim {
                    dim: m.dim.clone(),
                    how: AlignHow::Linear,
                });
            }
        }
        if mism.is_empty() {
            f.align_ok = false;
        }
        let summary = if mism.is_empty() {
            plain
        } else {
            expr::check_meta(&f.expr, &meta, &other, &f.align, &f.axes)
        };
        let mut worked_units = None;
        match &summary {
            Ok(s) => {
                let dims = if s.dims.is_empty() {
                    "a single value".to_string()
                } else {
                    s.dims
                        .iter()
                        .map(|(n, l)| format!("{n} {l}"))
                        .collect::<Vec<_>>()
                        .join(" × ")
                };
                ui.label(
                    RichText::new(format!(
                        "Result: {dims}{}",
                        s.units.as_deref().map(|u| format!(" · {u}")).unwrap_or_default()
                    ))
                    .small(),
                );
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
                                    format!(
                                        "{h} is defined after {n} (it may use it), so {n} cannot use it"
                                    )
                                },
                            );
                        }
                    }
                }
                ui.colored_label(ui.visuals().error_fg_color, RichText::new(text).small());
            }
            Err(_) => {}
        }
        if let Some(note) = f.original.as_ref().and_then(|o| o.note.clone()) {
            ui.label(RichText::new(note).weak().small());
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
        // Finite-difference accuracy, for formulas with derivatives.
        if has_derivative(&f.expr) {
            ui.horizontal(|ui| {
                ui.label("Accuracy");
                ui.radio_value(&mut f.accuracy, 2, "2nd order");
                ui.radio_value(&mut f.accuracy, 4, "4th order");
                if f.accuracy == 6 {
                    ui.radio_value(&mut f.accuracy, 6, "6th order");
                }
            })
            .response
            .on_hover_text(match &mesh {
                Some((label, _)) => format!("Order of the finite-difference stencils along grid dimensions (true spacing), for every derivative in the formula. Horizontal derivatives over the cells of the {label} use a least-squares fit to each cell's neighbours instead."),
                None => "Order of the finite-difference stencils on the true grid spacing, for every derivative in the formula. Stencils become one-sided at edges and next to missing values.".to_string(),
            });
            if axis_choices(ui, f, &meta, &var, mesh.is_some()) {
                blocked = Some("Two directions use the same dimension: choose another for one of them");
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
        egui::CollapsingHeader::new("Functions")
            .id_salt("expr_help")
            .show(ui, |ui| {
                egui::Grid::new("expr_fns")
                    .num_columns(2)
                    .spacing([10.0, 2.0])
                    .show(ui, |ui| {
                        for (sig, what) in FUNCTION_HELP {
                            ui.label(RichText::new(*sig).monospace().small());
                            ui.label(RichText::new(*what).weak().small());
                            ui.end_row();
                        }
                    });
                ui.label(RichText::new("Constants pi, nan, inf. Another open file's variable: \"path/to/file.nc\":name. Odd names in backticks: `my var`. Dimensions are matched by name, so tas − mean(tas, time) subtracts the time mean at every time.").weak().small());
            });

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label("Name");
            ui.add(
                egui::TextEdit::singleline(&mut f.name)
                    .hint_text(name_hint.clone().unwrap_or_else(|| "automatic".into()))
                    .desired_width(200.0),
            );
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
            let mut resp = ui.add_enabled(
                !f.busy && blocked.is_none(),
                egui::Button::new(RichText::new(label).strong()),
            );
            if let Some(why) = blocked {
                resp = resp.on_disabled_hover_text(why);
            }
            if resp.clicked() {
                submit = true;
            }
            if ui.button("Cancel").clicked() {
                cancel = true;
            }
        });
    });
    if !open || cancel {
        app.derive = None;
    } else if submit {
        app.submit_derive();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_derivatives_in_formulas() {
        assert!(has_derivative("ddx(T)"));
        assert!(has_derivative("a = 2 * T\nlaplacian (a)"));
        assert!(has_derivative("d(T, time, 2) + 1"));
        assert!(has_derivative("vort(u, v)"));
        assert!(!has_derivative("mean(T, time)"));
        assert!(!has_derivative("ddx + d"));
        assert!(!has_derivative("T # ddx(T)"));
        assert!(!has_derivative("`ddx(odd)` * 2"));
        assert!(!has_derivative("\"ddx(run).nc\":T"));
        assert!(!has_derivative("sqrt(u**2 + v**2)"));
    }

    #[test]
    fn numbers_and_conversions_read_back() {
        assert_eq!(linear_text("T", 1.0, -273.15), "T - 273.15");
        assert_eq!(linear_text("p", 0.01, 0.0), "p * 0.01");
        assert_eq!(linear_text("x", 1.0, 0.0), "x");
        assert_eq!(dim_text("time"), "time");
        assert_eq!(dim_text("lev 2"), "`lev 2`");
    }
}
