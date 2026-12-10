//! "Copy as Python": a short script that reads what a pane shows with the
//! netCDF4 package (the same variable, steps and region) and plots it with
//! matplotlib, to carry on in a notebook or script.
//!
//! netCDF4 applies `scale_factor`/`add_offset` and masks fill values, as
//! FirstLook does, so the arrays hold the values shown.

use crate::FirstLookApp;
use crate::mesh_pane::MeshPane;
use crate::panes::{LinePane, MapPane, Pane, PaneId, Series, SeriesKind};
use crate::scene::ScenePane;
use firstlook_core::Variable;
use firstlook_core::analysis::PythonCode;
use firstlook_core::cf::AxisKind;
use firstlook_core::coords::Coord;
use firstlook_core::source::Location;
use std::fmt::Write;

/// A Python string literal.
pub(crate) fn py_str(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A Python name for a variable (letters, digits, `_`; not a keyword).
pub(crate) fn py_name(s: &str) -> String {
    let mut n: String = s
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    if n.is_empty() || n.starts_with(|c: char| c.is_ascii_digit()) {
        n.insert(0, 'v');
    }
    const KEYWORDS: &[&str] = &[
        "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class",
        "continue", "def", "del", "elif", "else", "except", "finally", "for", "from", "global",
        "if", "import", "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return",
        "try", "while", "with", "yield", "ds", "np", "plt", "netCDF4", "fig", "ax", "im",
    ];
    if KEYWORDS.contains(&n.as_str()) {
        n.push('_');
    }
    n
}

/// `ds.groups["a"].variables["b"]` for the variable at `path` (`/a/b`).
pub(crate) fn access(ds: &str, path: &str) -> String {
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let mut out = ds.to_string();
    if let Some((name, groups)) = parts.split_last() {
        for g in groups {
            let _ = write!(out, ".groups[{}]", py_str(g));
        }
        let _ = write!(out, ".variables[{}]", py_str(name));
    }
    out
}

/// One index of a slice: a step, everything, or a range.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Idx {
    At(usize),
    All,
    Range(usize, usize),
}

impl Idx {
    fn text(&self) -> String {
        match self {
            Idx::At(i) => i.to_string(),
            Idx::All => ":".into(),
            Idx::Range(a, b) => format!("{a}:{b}"),
        }
    }
}

/// `[0, :, 3:10]`.
pub(crate) fn index_text(idx: &[Idx]) -> String {
    let parts: Vec<String> = idx.iter().map(Idx::text).collect();
    format!("[{}]", parts.join(", "))
}

/// Opening a dataset as `name`: one file, or several joined (a pattern or
/// a folder), with where it is for remote files.
fn open_text(name: &str, loc: &Location) -> String {
    let (path, remote) = match loc {
        Location::Local(p) => (p.display().to_string(), None),
        Location::Remote { host, path } => (path.clone(), Some(host.as_str())),
    };
    let mut out = String::new();
    if let Some(h) = remote {
        let _ = writeln!(out, "# The file is on {h}: run this there.");
    }
    let p = std::path::Path::new(&path);
    let joined = firstlook_core::multi::is_pattern(p) || (remote.is_none() && p.is_dir());
    if joined {
        let pattern = if firstlook_core::multi::is_pattern(p) {
            path.clone()
        } else {
            p.join("*.nc").display().to_string()
        };
        let _ = writeln!(
            out,
            "# Several files joined along their unlimited dimension (netCDF4.MFDataset\n# needs NETCDF3 or NETCDF4_CLASSIC files; xarray.open_mfdataset reads any).\n{name} = netCDF4.MFDataset({})",
            py_str(&pattern)
        );
    } else {
        let _ = writeln!(out, "{name} = netCDF4.Dataset({})", py_str(&path));
    }
    out
}

/// The step a fixed index stands for (`time = 2000-01-01`).
fn step_note(c: &Coord, i: usize) -> String {
    format!(
        "{} = {}",
        c.dim.dim,
        crate::ui::axes::format_coord(c, c.value(i), true)
    )
}

/// Reading the coordinate of dimension `d` over `idx` into `name`, or a
/// plain index range where the dimension has no coordinate variable.
fn coord_text(var: Option<&str>, name: &str, c: &Coord, idx: &Idx) -> String {
    match var {
        Some(v) => {
            let read = format!("{v}{}", index_text(std::slice::from_ref(idx)));
            if let Some(t) = &c.dim.time {
                let cal = t.calendar.name();
                let dates = format!(
                    "netCDF4.num2date({read}, {v}.units, getattr({v}, \"calendar\", \"standard\"))"
                );
                // Model calendars give cftime dates, which matplotlib plots
                // only with nc-time-axis: decimal years instead.
                let days = match cal {
                    "standard" | "proleptic_gregorian" => None,
                    "noleap" => Some("365"),
                    "all_leap" => Some("366"),
                    "360_day" => Some("360"),
                    _ => Some("(366 if d.year % 4 == 0 else 365)"),
                };
                match days {
                    None => format!(
                        "{name} = netCDF4.num2date({read}, {v}.units, getattr({v}, \"calendar\", \"standard\"),\n    only_use_cftime_datetimes=False, only_use_python_datetimes=True)\n"
                    ),
                    Some(n) => format!(
                        "# {cal} calendar: cftime dates; matplotlib needs nc-time-axis to plot them\n# (pip install nc-time-axis; import nc_time_axis), so here they are decimal years.\n{name}_dates = {dates}\n{name} = np.array([d.year + (d.dayofyr - 1 + d.hour / 24) / {n} for d in {name}_dates])\n"
                    ),
                }
            } else {
                format!("{name} = {read}\n")
            }
        }
        None => {
            let (a, b) = match idx {
                Idx::Range(a, b) => (*a, *b),
                _ => (0, c.len()),
            };
            format!("{name} = np.arange({a}, {b})  # no coordinate variable: indices\n")
        }
    }
}

/// A matplotlib name for a FirstLook colormap, when matplotlib (or
/// cmocean) has it.
fn mpl_cmap(name: &str, reversed: bool) -> Option<(String, bool)> {
    const MPL: &[&str] = &[
        "viridis",
        "plasma",
        "inferno",
        "magma",
        "cividis",
        "turbo",
        "Greys",
        "Purples",
        "Blues",
        "Greens",
        "Oranges",
        "Reds",
        "YlOrBr",
        "YlOrRd",
        "OrRd",
        "PuRd",
        "RdPu",
        "BuPu",
        "GnBu",
        "PuBu",
        "YlGnBu",
        "PuBuGn",
        "BuGn",
        "YlGn",
        "PiYG",
        "PRGn",
        "BrBG",
        "PuOr",
        "RdGy",
        "RdBu",
        "RdYlBu",
        "RdYlGn",
        "Spectral",
        "Pastel1",
        "Pastel2",
        "Paired",
        "Accent",
        "Dark2",
        "Set1",
        "Set2",
        "Set3",
        "binary",
        "gist_yarg",
        "gist_gray",
        "gray",
        "bone",
        "pink",
        "spring",
        "summer",
        "autumn",
        "winter",
        "cool",
        "Wistia",
        "hot",
        "afmhot",
        "gist_heat",
        "copper",
        "coolwarm",
        "bwr",
        "seismic",
        "twilight",
        "twilight_shifted",
        "hsv",
        "tab10",
        "tab20",
        "tab20b",
        "tab20c",
        "flag",
        "prism",
        "ocean",
        "gist_earth",
        "terrain",
        "gist_stern",
        "gnuplot",
        "gnuplot2",
        "CMRmap",
        "cubehelix",
        "brg",
        "gist_rainbow",
        "rainbow",
        "jet",
        "nipy_spectral",
        "gist_ncar",
    ];
    const CMOCEAN: &[&str] = &[
        "algae", "amp", "balance", "curl", "deep", "delta", "dense", "diff", "haline", "ice",
        "matter", "oxy", "phase", "rain", "solar", "speed", "tarn", "tempo", "thermal", "topo",
        "turbid",
    ];
    let r = if reversed { "_r" } else { "" };
    if MPL.contains(&name) {
        Some((format!("{name}{r}"), false))
    } else if CMOCEAN.contains(&name) {
        Some((format!("cmo.{name}{r}"), true))
    } else {
        None
    }
}

/// A number as Python reads it, without float noise from f32 sources.
fn num(v: f64) -> String {
    let f = v as f32;
    if f as f64 == v || ((f as f64 - v) / v).abs() < 1e-7 {
        format!("{f:?}")
    } else {
        format!("{v:?}")
    }
}

fn units_of(v: &Variable) -> String {
    v.units().map(|u| format!(" [{u}]")).unwrap_or_default()
}

fn header(uses_cmocean: bool) -> String {
    let mut h = String::from(
        "# From FirstLook: read what the pane shows with netCDF4 and plot it.\n\
         import netCDF4\nimport numpy as np\nimport matplotlib.pyplot as plt\n",
    );
    if uses_cmocean {
        h.push_str("import cmocean  # registers the cmo.* colormaps (pip install cmocean)\n");
    }
    h.push('\n');
    h
}

/// A derived variable's code: its dataset and path, the dataset's Python
/// name and the prefix of the names it defines.
pub(crate) type CodeKey = (crate::state::DatasetId, String, String, String);

/// The variables a script reads: from the file, or computed as FirstLook
/// computes them (derived variables), with the code that does it.
struct Reads<'a> {
    app: &'a FirstLookApp,
    helpers: Vec<(String, String)>,
    defs: String,
    objects: Vec<((crate::state::DatasetId, String), String)>,
    codes: Vec<((crate::state::DatasetId, String), PythonCode)>,
    /// Ask the sources directly (blocking), or only use fetched code and
    /// list what is missing.
    blocking: bool,
    missing: Vec<(CodeKey, firstlook_core::SharedSource)>,
}

impl<'a> Reads<'a> {
    fn new(app: &'a FirstLookApp) -> Self {
        Reads {
            app,
            helpers: vec![],
            defs: String::new(),
            objects: vec![],
            codes: vec![],
            blocking: app.python_blocking,
            missing: vec![],
        }
    }

    /// Python text for variable `path` of dataset `d` (open as `ds`), to
    /// index like a netCDF4 variable.
    fn var(&mut self, d: crate::state::DatasetId, ds: &str, path: &str) -> Result<String, String> {
        let open = self
            .app
            .datasets
            .iter()
            .find(|x| x.id == d)
            .ok_or("its file is no longer open")?;
        let derived = open
            .meta
            .variable(path)
            .is_some_and(|v| v.attr_str(firstlook_core::analysis::DERIVED_ATTR).is_some());
        if !derived {
            return Ok(access(ds, path));
        }
        let key = (d, path.to_string());
        if let Some((_, o)) = self.objects.iter().find(|(k, _)| *k == key) {
            return Ok(o.clone());
        }
        let prefix = if self.objects.is_empty() {
            String::new()
        } else {
            format!("d{}_", self.objects.len() + 1)
        };
        let ckey: CodeKey = (d, path.to_string(), ds.to_string(), prefix.clone());
        let code = if self.blocking {
            open.source
                .python_code(path, ds, &prefix)
                .map_err(|e| format!("{path}: {e}"))?
        } else if let Some(c) = self.app.python_cache.get(&ckey) {
            c.clone()
        } else {
            // Fetched in the background; a placeholder meanwhile.
            self.missing.push((ckey, open.source.clone()));
            let name = format!("{prefix}pending_{}", self.objects.len());
            self.objects.push((key, name.clone()));
            return Ok(name);
        };
        use firstlook_core::analysis::{HELPER_FLAT, HELPER_SPHERE};
        for h in code.helpers.clone() {
            // The sphere's version of the class does all the other does.
            if h.0 == HELPER_SPHERE {
                self.helpers.retain(|x| x.0 != HELPER_FLAT);
            }
            let covered = h.0 == HELPER_FLAT && self.helpers.iter().any(|x| x.0 == HELPER_SPHERE);
            if !covered && !self.helpers.iter().any(|x| x.0 == h.0) {
                self.helpers.push(h);
            }
        }
        if !self.defs.is_empty() {
            self.defs.push_str("\n\n");
        }
        self.defs.push_str(&code.body);
        let text = code.indexed(ds);
        self.codes.push((key.clone(), code));
        self.objects.push((key, text.clone()));
        Ok(text)
    }

    /// The code of derived variable `path` of dataset `d`, once [`Self::var`]
    /// has asked for it.
    fn code(&self, d: crate::state::DatasetId, path: &str) -> Option<&PythonCode> {
        self.codes
            .iter()
            .find(|(k, _)| k.0 == d && k.1 == path)
            .map(|(_, c)| c)
    }

    /// A coordinate's variable, if it has one.
    fn coord(
        &mut self,
        d: crate::state::DatasetId,
        ds: &str,
        c: &Coord,
    ) -> Result<Option<String>, String> {
        c.dim.var.as_deref().map(|p| self.var(d, ds, p)).transpose()
    }

    /// Put the helpers and derived variables in `out` at `at` (after the
    /// files are opened).
    fn place(self, out: &mut String, at: usize) {
        if !self.missing.is_empty() {
            self.app.python_missing.borrow_mut().extend(self.missing);
            return;
        }
        if self.defs.is_empty() {
            return;
        }
        let mut block = String::from(
            "\n# ---- Derived variables, computed as FirstLook computes them ----\nimport warnings\n\n\n",
        );
        for (_, h) in &self.helpers {
            block.push_str(h);
            block.push_str("\n\n");
        }
        block.push_str(&self.defs);
        block.push_str("# ---- end of the derived variables ----\n\n");
        out.insert_str(at, &block);
    }
}

impl FirstLookApp {
    /// Python (netCDF4 + matplotlib) that reads and plots what pane `id`
    /// shows.
    #[doc(hidden)]
    pub fn python_for_pane(&self, id: PaneId) -> Result<String, String> {
        let entry = self.panes.get(&id).ok_or("no such pane")?;
        match &entry.pane {
            Pane::Map(m) => self.python_map(m),
            Pane::Line(l) => self.python_line(l),
            Pane::Scene(s) => self.python_scene(s),
            Pane::Mesh(m) => self.python_mesh(m),
            Pane::Empty => Err("the pane is empty".into()),
        }
    }

    /// Where a map or mesh pane was last drawn (for tests).
    #[doc(hidden)]
    pub fn map_rect(&self, id: PaneId) -> Option<egui::Rect> {
        match self.panes.get(&id).map(|e| &e.pane) {
            Some(Pane::Map(m)) => m.last_rect,
            Some(Pane::Mesh(m)) => m.last_rect,
            _ => None,
        }
    }

    /// The panes (for tests).
    #[doc(hidden)]
    pub fn pane_ids(&self) -> Vec<PaneId> {
        let mut ids: Vec<PaneId> = self.panes.keys().copied().collect();
        ids.sort();
        ids
    }

    /// The values of each series of a line pane, once read (for tests).
    #[doc(hidden)]
    pub fn series_values(&self, id: PaneId) -> Vec<Option<Vec<f32>>> {
        match self.panes.get(&id).map(|e| &e.pane) {
            Some(Pane::Line(l)) => l
                .series
                .iter()
                .map(|s| s.values().map(|v| v.to_vec()))
                .collect(),
            _ => vec![],
        }
    }

    /// Queue an action as a click or drag would (for tests).
    #[doc(hidden)]
    pub fn act(&mut self, a: crate::Action) {
        self.actions.push(a);
    }

    /// The first open file (for tests).
    #[doc(hidden)]
    pub fn first_dataset(&self) -> Option<crate::DatasetId> {
        self.datasets.first().map(|d| d.id)
    }

    /// The focused pane (for tests).
    #[doc(hidden)]
    pub fn focused_id(&self) -> Option<PaneId> {
        self.focused
    }

    /// Define a formula on the first open file and show it in a new pane,
    /// as the Derive dialog does (for tests).
    #[doc(hidden)]
    pub fn define_formula(&mut self, src: &str) -> Result<String, String> {
        use firstlook_core::analysis::{DerivedSpec, Op};
        let ds = self.datasets.first().ok_or("no file is open")?;
        let (id, source) = (ds.id, ds.source.clone());
        let var = source
            .define(&DerivedSpec {
                name: String::new(),
                op: Op::Expr {
                    src: src.into(),
                    units: None,
                    align: vec![],
                    accuracy: 2,
                    axes: Default::default(),
                },
            })
            .map_err(|e| e.to_string())?;
        let path = var.path.clone();
        self.on_defined(id, Ok(var));
        Ok(path)
    }

    /// Remove a derived variable of the first open file at once, as the
    /// Data panel does (for tests).
    #[doc(hidden)]
    pub fn remove_derived_now(&mut self, path: &str) -> Result<(), String> {
        let ds = self.datasets.first().ok_or("no file is open")?;
        let (id, source) = (ds.id, ds.source.clone());
        let r = source.remove_derived(path).map_err(|e| e.to_string());
        self.on_removed(id, path, r.clone());
        r
    }

    /// The values of the first overview tile of a map pane, once loaded
    /// (for tests).
    #[doc(hidden)]
    pub fn overview_tile(&mut self, id: PaneId) -> Option<Vec<f32>> {
        let Some(Pane::Map(m)) = self.panes.get(&id).map(|e| &e.pane) else {
            return None;
        };
        let k = firstlook_core::tiles::TileKey {
            plane: m.plane(),
            level: m.overview_level,
            tx: 0,
            ty: 0,
        };
        self.store.get(&k).map(|t| t.data.to_vec())
    }

    /// The notices on screen (for tests).
    #[doc(hidden)]
    pub fn notice_texts(&self) -> Vec<String> {
        self.notices.iter().map(|n| n.text.clone()).collect()
    }

    /// [`Self::python_for_pane`] for the focused pane.
    #[doc(hidden)]
    pub fn python_for_focused(&self) -> Result<String, String> {
        self.python_for_pane(self.focused.ok_or("no pane is focused")?)
    }

    /// Copy a pane's Python to the clipboard, saying so. The code of
    /// derived variables is fetched first, in the background (a remote
    /// agent writes it).
    pub(crate) fn copy_python(&mut self, id: PaneId) {
        self.python_blocking = false;
        self.python_missing.borrow_mut().clear();
        let res = self.python_for_pane(id);
        self.python_blocking = true;
        let missing = std::mem::take(&mut *self.python_missing.borrow_mut());
        if res.is_ok() && !missing.is_empty() {
            self.jobs.spawn(move || {
                let codes = missing
                    .iter()
                    .map(|(k, src)| {
                        let r = src
                            .python_code(&k.1, &k.2, &k.3)
                            .map_err(|e| format!("{}: {e}", k.1));
                        (k.clone(), r)
                    })
                    .collect();
                Some(crate::Msg::PythonCode { pane: id, codes })
            });
            return;
        }
        match res {
            Ok(code) => {
                self.egui_ctx.copy_text(code);
                self.notify(
                    crate::NoticeKind::Info,
                    "Python code copied: it reads this pane's data with netCDF4 and plots it",
                );
            }
            Err(e) => self.notify(crate::NoticeKind::Error, format!("Copy as Python: {e}")),
        }
    }

    /// Fetched code for derived variables: copy again with it.
    pub(crate) fn on_python_code(
        &mut self,
        pane: PaneId,
        codes: Vec<(
            CodeKey,
            Result<firstlook_core::analysis::PythonCode, String>,
        )>,
    ) {
        for (k, r) in codes {
            match r {
                Ok(c) => {
                    self.python_cache.insert(k, c);
                }
                Err(e) => {
                    self.notify(crate::NoticeKind::Error, format!("Copy as Python: {e}"));
                    return;
                }
            }
        }
        self.copy_python(pane);
    }

    fn location(&self, d: crate::state::DatasetId) -> Result<Location, String> {
        self.datasets
            .iter()
            .find(|x| x.id == d)
            .map(|x| x.source.location().clone())
            .ok_or_else(|| "its file is no longer open".into())
    }

    fn python_map(&self, m: &MapPane) -> Result<String, String> {
        let mut reads = Reads::new(self);
        let loc = self.location(m.dataset)?;
        // The part on screen, for a flat map; projected maps read it all.
        let (nx, ny) = m.extent();
        let shown = if m.projection.is_none() {
            m.last_rect.and_then(|r| Some((m.mapping(r)?, r)))
        } else {
            None
        };
        let shown = shown.map(|(mp, r)| {
            let a = mp.to_index(r.left_top());
            let b = mp.to_index(r.right_bottom());
            let span = |a: f64, b: f64, n: usize| {
                let lo = a.min(b).floor().max(0.0) as usize;
                let hi = (a.max(b).ceil().max(0.0) as usize).min(n);
                if (lo == 0 && hi == n) || hi <= lo {
                    Idx::All
                } else {
                    Idx::Range(lo, hi)
                }
            };
            (span(a[0], b[0], nx), span(a[1], b[1], ny))
        });
        let (xi, yi) = shown.unwrap_or((Idx::All, Idx::All));
        let name = py_name(&m.var.name);
        let mut idx = Vec::new();
        let mut notes = Vec::new();
        for d in 0..m.var.ndim() {
            idx.push(if d == m.x_dim {
                xi.clone()
            } else if d == m.y_dim {
                yi.clone()
            } else {
                let i = m.indices.get(d).copied().unwrap_or(0);
                notes.push(step_note(&m.coords[d], i));
                Idx::At(i)
            });
        }
        let cmap = mpl_cmap(&m.color.cmap, m.color.reversed);
        let mut out = header(cmap.as_ref().is_some_and(|c| c.1));
        out.push_str(&open_text("ds", &loc));
        let split = out.len();
        let var = reads.var(m.dataset, "ds", &m.var.path)?;
        let region = if matches!((&xi, &yi), (Idx::All, Idx::All)) {
            ""
        } else {
            "  # the part on screen"
        };
        if let Some(code) = reads.code(m.dataset, &m.var.path) {
            // A derived variable: computed at the steps shown.
            let steps: Vec<String> = m
                .var
                .dims
                .iter()
                .zip(&idx)
                .filter_map(|(d, i)| {
                    let v = match i {
                        Idx::At(k) => k.to_string(),
                        Idx::Range(a, b) => format!("range({a}, {b})"),
                        Idx::All => return None,
                    };
                    Some(if is_ident(&d.name) {
                        format!("{}={v}", d.name)
                    } else {
                        format!("**{{{}: {v}}}", py_str(&d.name))
                    })
                })
                .collect();
            let mut args = vec!["ds".to_string(), code.grid.clone()];
            args.extend(steps);
            let mut note: Vec<String> = Vec::new();
            if !notes.is_empty() {
                note.push(format!("{}: change the step here", notes.join(", ")));
            }
            let derivs = ["fl.d(", "fl.gradmag(", "fl.div(", "fl.vort("];
            if derivs.iter().any(|d| code.body.contains(d)) {
                args.push("acc=2".into());
                note.push("acc: accuracy of derivatives (2: second order)".into());
            }
            let note = if note.is_empty() {
                String::new()
            } else {
                format!("  # {}", note.join("; "))
            };
            let _ = writeln!(out, "fl = FirstLook({}){note}", args.join(", "));
            let shown: Vec<&str> = m
                .var
                .dims
                .iter()
                .zip(&idx)
                .filter(|(_, i)| !matches!(i, Idx::At(_)))
                .map(|(d, _)| d.name.as_str())
                .collect();
            let _ = writeln!(
                out,
                "{name} = fl.at({}(fl), {}){region}  # {}{}, NaN where missing",
                code.object,
                py_tuple(&shown),
                m.var.display_name(),
                units_of(&m.var)
            );
        } else {
            let _ = writeln!(
                out,
                "var = {var}  # {}{}",
                m.var.display_name(),
                units_of(&m.var)
            );
            if !notes.is_empty() {
                let _ = writeln!(out, "# {}", notes.join(", "));
            }
            let _ = writeln!(
                out,
                "{name} = var{}{region}  # masked where missing",
                index_text(&idx)
            );
        }
        let (xc, yc) = (&m.coords[m.x_dim], &m.coords[m.y_dim]);
        let (xn, yn) = (py_name(&xc.dim.dim), py_name(&yc.dim.dim));
        let (xv, yv) = (
            reads.coord(m.dataset, "ds", xc)?,
            reads.coord(m.dataset, "ds", yc)?,
        );
        out.push_str(&coord_text(xv.as_deref(), &xn, xc, &xi));
        out.push_str(&coord_text(yv.as_deref(), &yn, yc, &yi));
        // Rows are y when y comes first in the variable.
        let data = if m.x_dim < m.y_dim {
            format!("{name}.T")
        } else {
            name.clone()
        };
        let cm = match &cmap {
            Some((c, _)) => format!("cmap={}, ", py_str(c)),
            None => String::new(),
        };
        let _ = write!(
            out,
            "\nfig, ax = plt.subplots()\nim = ax.pcolormesh({xn}, {yn}, {data}, shading=\"nearest\", {cm}vmin={}, vmax={})\n",
            num(m.range.0),
            num(m.range.1)
        );
        if cmap.is_none() {
            let _ = writeln!(
                out,
                "# FirstLook's colormap {} is not in matplotlib: pass cmap= to change it",
                py_str(&m.color.cmap)
            );
        }
        let _ = writeln!(
            out,
            "fig.colorbar(im, ax=ax, label={})",
            py_str(&format!("{}{}", m.var.name, units_of(&m.var)))
        );
        let _ = writeln!(
            out,
            "ax.set_xlabel({})\nax.set_ylabel({})",
            py_str(&axis_label(xc)),
            py_str(&axis_label(yc))
        );
        if !notes.is_empty() {
            let _ = writeln!(out, "ax.set_title({})", py_str(&notes.join(", ")));
        }
        out.push_str("plt.show()\n");
        reads.place(&mut out, split);
        Ok(out)
    }

    fn python_line(&self, l: &LinePane) -> Result<String, String> {
        let series: Vec<&Series> = l.series.iter().filter(|s| s.visible).collect();
        if series.is_empty() {
            return Err("the line plot has no series shown".into());
        }
        let mut reads = Reads::new(self);
        // One dataset handle per file.
        let mut files: Vec<crate::state::DatasetId> = Vec::new();
        for s in &series {
            if !files.contains(&s.dataset) {
                files.push(s.dataset);
            }
        }
        let ds_name = |d: crate::state::DatasetId| {
            let k = files.iter().position(|&f| f == d).unwrap_or(0);
            if files.len() == 1 {
                "ds".to_string()
            } else {
                format!("ds{}", k + 1)
            }
        };
        let mut out = header(false);
        for &f in &files {
            out.push_str(&open_text(&ds_name(f), &self.location(f)?));
        }
        let split = out.len();
        out.push_str("\nfig, ax = plt.subplots()\n");
        for (k, s) in series.iter().enumerate() {
            let ds = ds_name(s.dataset);
            let n = k + 1;
            let _ = writeln!(out, "\n# {}", s.label);
            let x = &s.coords[s.along];
            let mut idx = Vec::new();
            let mut notes = Vec::new();
            for d in 0..s.var.ndim() {
                let fixed = s.fixed.get(d).copied().unwrap_or(0);
                idx.push(match &s.kind {
                    _ if d == s.along => Idx::All,
                    SeriesKind::Area {
                        x_dim, x: (a, b), ..
                    } if d == *x_dim => Idx::Range(*a, *b),
                    SeriesKind::Area {
                        y_dim, y: (a, b), ..
                    } if d == *y_dim => Idx::Range(*a, *b),
                    SeriesKind::Cells { dims, cells } if dims.contains(&d) => {
                        let j = dims.iter().position(|&h| h == d).unwrap_or(0);
                        let lo = cells.iter().map(|c| c.0[j]).min().unwrap_or(0);
                        let hi = cells.iter().map(|c| c.0[j]).max().unwrap_or(0) + 1;
                        Idx::Range(lo, hi)
                    }
                    _ => {
                        notes.push(step_note(&s.coords[d], fixed));
                        Idx::At(fixed)
                    }
                });
            }
            if !notes.is_empty() {
                let _ = writeln!(out, "# at {}", notes.join(", "));
            }
            let read = format!(
                "{}{}",
                reads.var(s.dataset, &ds, &s.var.path)?,
                index_text(&idx)
            );
            match &s.kind {
                SeriesKind::Area {
                    x_dim,
                    y_dim,
                    y: (y0, y1),
                    weights,
                    ..
                } => {
                    // The axes left after the steps are taken, in order.
                    let kept: Vec<usize> = (0..s.var.ndim())
                        .filter(|&d| d == s.along || d == *x_dim || d == *y_dim)
                        .collect();
                    let pos = |d: usize| kept.iter().position(|&k| k == d).unwrap_or(0);
                    let _ = writeln!(out, "box{n} = {read}");
                    let ny = y1 - y0;
                    let (py, px) = (pos(*y_dim), pos(*x_dim));
                    let mut shape = vec!["1".to_string(); kept.len()];
                    match weights {
                        // One weight per row: cos(latitude).
                        Some(w) if w.len() == ny => {
                            let yc = &s.coords[*y_dim];
                            let lat = match reads.coord(s.dataset, &ds, yc)? {
                                Some(v) => format!("{v}[{y0}:{y1}]"),
                                None => format!("np.arange({y0}, {y1})"),
                            };
                            shape[py] = "-1".into();
                            let _ = writeln!(
                                out,
                                "w{n} = np.clip(np.cos(np.deg2rad({lat})), 0, None).reshape({})  # area weights by latitude",
                                shape_text(&shape)
                            );
                        }
                        // One per cell: a polygon (0 outside) times cos(latitude).
                        Some(w) => {
                            if w.len() > 40_000 {
                                return Err("the polygon covers too many cells to write out its mask; use a box".into());
                            }
                            let nx = w.len() / ny.max(1);
                            let vals: Vec<String> = w
                                .iter()
                                .map(|v| {
                                    if *v == 0.0 {
                                        "0".into()
                                    } else {
                                        format!("{:.6}", v)
                                    }
                                })
                                .collect();
                            let mut rows = String::new();
                            for r in vals.chunks(nx.max(1)) {
                                let _ = writeln!(rows, "    [{}],", r.join(", "));
                            }
                            // Weights other than 0 and 1: cos(latitude).
                            let inside = if w.iter().all(|v| *v == 0.0 || *v == 1.0) {
                                "1"
                            } else {
                                "cos(latitude)"
                            };
                            let _ = writeln!(
                                out,
                                "# The polygon: weight of each cell (rows {}, columns {}), 0 outside, {inside} inside.\nw{n} = np.array([\n{rows}])",
                                s.var.dims[*y_dim].name, s.var.dims[*x_dim].name
                            );
                            if px < py {
                                let _ = writeln!(out, "w{n} = w{n}.T");
                            }
                            shape[py] = ny.to_string();
                            shape[px] = nx.to_string();
                            let _ = writeln!(out, "w{n} = w{n}.reshape({})", shape_text(&shape));
                        }
                        None => {}
                    }
                    if weights.is_some() {
                        let _ = writeln!(
                            out,
                            "s{n} = np.ma.average(box{n}, axis=({py}, {px}), weights=np.broadcast_to(w{n}, box{n}.shape))"
                        );
                    } else {
                        let _ = writeln!(
                            out,
                            "s{n} = box{n}.mean(axis=({}, {}))  # mean over the box (missing values left out)",
                            pos(*y_dim),
                            pos(*x_dim)
                        );
                    }
                }
                SeriesKind::Cells { dims, cells } => {
                    if cells.len() > 40_000 {
                        return Err("the area covers too many cells to write them out".into());
                    }
                    let kept: Vec<usize> = (0..s.var.ndim())
                        .filter(|&d| d == s.along || dims.contains(&d))
                        .collect();
                    let pa = kept.iter().position(|&k| k == s.along).unwrap_or(0);
                    let _ = writeln!(out, "box{n} = {read}");
                    let mut picks = Vec::new();
                    for d in &kept {
                        if *d == s.along {
                            continue;
                        }
                        let j = dims.iter().position(|h| h == d).unwrap_or(0);
                        let lo = cells.iter().map(|c| c.0[j]).min().unwrap_or(0);
                        let v: Vec<String> =
                            cells.iter().map(|c| (c.0[j] - lo).to_string()).collect();
                        let _ = writeln!(
                            out,
                            "i{n}_{j} = np.array([{}])  # the cells along {}",
                            v.join(", "),
                            s.var.dims[*d].name
                        );
                        picks.push(format!("i{n}_{j}"));
                    }
                    let w: Vec<String> = cells.iter().map(|c| format!("{:.6e}", c.1)).collect();
                    let _ = writeln!(
                        out,
                        "w{n} = np.array([{}])  # each cell's area",
                        w.join(", ")
                    );
                    let _ = writeln!(
                        out,
                        "v{n} = np.ma.masked_invalid(np.moveaxis(box{n}, {pa}, 0)[(slice(None), {})])",
                        picks.join(", ")
                    );
                    let _ = writeln!(
                        out,
                        "s{n} = np.ma.average(v{n}, axis=1, weights=np.broadcast_to(w{n}, v{n}.shape))  # area-weighted mean"
                    );
                }
                _ => {
                    let _ = writeln!(out, "s{n} = {read}");
                }
            }
            let xv = reads.coord(s.dataset, &ds, x)?;
            out.push_str(&coord_text(xv.as_deref(), &format!("x{n}"), x, &Idx::All));
            let label = py_str(&s.label);
            if l.swap {
                let _ = writeln!(out, "ax.plot(s{n}, x{n}, label={label})");
            } else {
                let _ = writeln!(out, "ax.plot(x{n}, s{n}, label={label})");
            }
        }
        let s0 = series[0];
        let xl = py_str(&axis_label(&s0.coords[s0.along]));
        let yl = py_str(&format!("{}{}", s0.var.name, units_of(&s0.var)));
        let (xl, yl) = if l.swap { (yl, xl) } else { (xl, yl) };
        let _ = writeln!(out, "\nax.set_xlabel({xl})\nax.set_ylabel({yl})");
        if l.swap
            && matches!(
                s0.cf.dims.get(s0.along).map(|c| c.kind),
                Some(AxisKind::Vertical { down: true })
            )
        {
            out.push_str("ax.invert_yaxis()  # depth or pressure grows downward\n");
        }
        if l.legend && series.len() > 1 {
            out.push_str("ax.legend()\n");
        }
        out.push_str("plt.show()\n");
        reads.place(&mut out, split);
        Ok(out)
    }

    fn python_scene(&self, s: &ScenePane) -> Result<String, String> {
        if s.points.is_some() {
            return Err("point clouds are read from several variables: not supported yet".into());
        }
        let mut reads = Reads::new(self);
        let loc = self.location(s.dataset)?;
        let name = py_name(&s.var.name);
        let drawn = [Some(s.x_dim), Some(s.y_dim), s.z_dim];
        let mut idx = Vec::new();
        let mut notes = Vec::new();
        for d in 0..s.var.ndim() {
            if drawn.contains(&Some(d)) {
                idx.push(Idx::All);
            } else {
                let i = s.indices.get(d).copied().unwrap_or(0);
                notes.push(step_note(&s.coords[d], i));
                idx.push(Idx::At(i));
            }
        }
        let mut out = header(false);
        out.push_str(&open_text("ds", &loc));
        let split = out.len();
        let _ = writeln!(
            out,
            "var = {}  # {}{}",
            reads.var(s.dataset, "ds", &s.var.path)?,
            s.var.display_name(),
            units_of(&s.var)
        );
        if !notes.is_empty() {
            let _ = writeln!(out, "# {}", notes.join(", "));
        }
        let kept: Vec<String> = (0..s.var.ndim())
            .filter(|d| drawn.contains(&Some(*d)))
            .map(|d| s.var.dims[d].name.clone())
            .collect();
        let _ = writeln!(
            out,
            "{name} = var{}  # ({}), masked where missing",
            index_text(&idx),
            kept.join(", ")
        );
        for d in (0..s.var.ndim()).filter(|d| drawn.contains(&Some(*d))) {
            let c = &s.coords[d];
            let v = reads.coord(s.dataset, "ds", c)?;
            out.push_str(&coord_text(
                v.as_deref(),
                &py_name(&c.dim.dim),
                c,
                &Idx::All,
            ));
        }
        let _ = writeln!(
            out,
            "\n# A quick look: the {} mean through the volume.",
            s.z_dim
                .map(|z| s.var.dims[z].name.clone())
                .unwrap_or_default()
        );
        if let Some(z) = s.z_dim {
            let zpos = (0..s.var.ndim())
                .filter(|d| drawn.contains(&Some(*d)))
                .position(|d| d == z)
                .unwrap_or(0);
            let (xc, yc) = (&s.coords[s.x_dim], &s.coords[s.y_dim]);
            let data = if s.x_dim < s.y_dim {
                format!("{name}.mean(axis={zpos}).T")
            } else {
                format!("{name}.mean(axis={zpos})")
            };
            let _ = writeln!(
                out,
                "fig, ax = plt.subplots()\nim = ax.pcolormesh({}, {}, {data}, shading=\"nearest\")\nfig.colorbar(im, ax=ax, label={})\nplt.show()",
                py_name(&xc.dim.dim),
                py_name(&yc.dim.dim),
                py_str(&format!("mean {}{}", s.var.name, units_of(&s.var)))
            );
        }
        reads.place(&mut out, split);
        Ok(out)
    }

    fn python_mesh(&self, m: &MeshPane) -> Result<String, String> {
        let mut reads = Reads::new(self);
        if m.spec.synth.is_some() {
            return Err("this grid's longitudes and latitudes are computed by FirstLook".into());
        }
        let loc = self.location(m.dataset)?;
        let name = py_name(&m.var.name);
        let mut idx = Vec::new();
        let mut notes = Vec::new();
        for d in 0..m.var.ndim() {
            if m.spec.dims.contains(&d) {
                idx.push(Idx::All);
            } else {
                let i = m.indices.get(d).copied().unwrap_or(0);
                notes.push(step_note(&m.coords[d], i));
                idx.push(Idx::At(i));
            }
        }
        let cmap = mpl_cmap(&m.color.cmap, m.color.reversed);
        let mut out = header(cmap.as_ref().is_some_and(|c| c.1));
        out.push_str(&open_text("ds", &loc));
        let split = out.len();
        let _ = writeln!(
            out,
            "var = {}  # {}{}",
            reads.var(m.dataset, "ds", &m.var.path)?,
            m.var.display_name(),
            units_of(&m.var)
        );
        if !notes.is_empty() {
            let _ = writeln!(out, "# {}", notes.join(", "));
        }
        let _ = writeln!(
            out,
            "{name} = var{}  # masked where missing",
            index_text(&idx)
        );
        let conv = if m.spec.radians { "np.rad2deg" } else { "" };
        let _ = writeln!(
            out,
            "lon = {conv}({}[:])\nlat = {conv}({}[:])",
            access("ds", &m.spec.lon),
            access("ds", &m.spec.lat)
        );
        let cm = match &cmap {
            Some((c, _)) => format!(", cmap={}", py_str(c)),
            None => String::new(),
        };
        let plot = if m.spec.dims.len() == 2 {
            format!(
                "im = ax.pcolormesh(lon, lat, {name}, shading=\"nearest\"{cm}, vmin={}, vmax={})",
                num(m.range.0),
                num(m.range.1)
            )
        } else {
            format!(
                "im = ax.scatter(lon, lat, c={name}, s=4{cm}, vmin={}, vmax={})  # cell centres",
                num(m.range.0),
                num(m.range.1)
            )
        };
        let _ = writeln!(
            out,
            "\nfig, ax = plt.subplots()\n{plot}\nfig.colorbar(im, ax=ax, label={})\nax.set_xlabel(\"longitude\")\nax.set_ylabel(\"latitude\")\nplt.show()",
            py_str(&format!("{}{}", m.var.name, units_of(&m.var)))
        );
        reads.place(&mut out, split);
        Ok(out)
    }
}

fn shape_text<S: AsRef<str>>(shape: &[S]) -> String {
    let parts: Vec<&str> = shape.iter().map(|s| s.as_ref()).collect();
    if parts.len() == 1 {
        format!("({},)", parts[0])
    } else {
        format!("({})", parts.join(", "))
    }
}

fn axis_label(c: &Coord) -> String {
    match &c.dim.units {
        Some(u) if c.dim.time.is_none() => format!("{} [{u}]", c.dim.dim),
        _ => c.dim.dim.clone(),
    }
}

/// `("a", "b")`, with the trailing comma of a 1-tuple.
fn py_tuple(items: &[&str]) -> String {
    let q: Vec<String> = items.iter().map(|s| py_str(s)).collect();
    if q.len() == 1 {
        format!("({},)", q[0])
    } else {
        format!("({})", q.join(", "))
    }
}

/// Whether `s` can be written as a Python keyword argument.
fn is_ident(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with(|c: char| c.is_ascii_digit())
        && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_text_is_quoted_and_named() {
        assert_eq!(py_str(r#"a"b\c"#), r#""a\"b\\c""#);
        assert_eq!(py_name("2m-temp"), "v2m_temp");
        assert_eq!(py_name("lambda"), "lambda_");
        assert_eq!(
            access("ds", "/ocean/temp"),
            r#"ds.groups["ocean"].variables["temp"]"#
        );
        assert_eq!(access("ds", "/sst"), r#"ds.variables["sst"]"#);
        assert_eq!(
            index_text(&[Idx::At(3), Idx::All, Idx::Range(2, 9)]),
            "[3, :, 2:9]"
        );
        assert_eq!(shape_text(&["1", "-1"]), "(1, -1)");
        assert_eq!(
            mpl_cmap("thermal", true),
            Some(("cmo.thermal_r".into(), true))
        );
        assert_eq!(mpl_cmap("batlow", false), None);
    }
}
