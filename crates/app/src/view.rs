//! Views: everything needed to rebuild what is on screen (files, derived
//! variables, panes and their settings, the layout and annotations), saved
//! as a `.firstlook` file or shared as a `firstlook://view/…` link.
//!
//! A view names its files by location (a local path or `ssh://host/path`),
//! never by contents: opening a link reopens the files where they are, so
//! a link to cluster data only works for someone who can log in there.

use crate::annotations::Annotation;
use crate::panes::{MapPane, Pane, PaneId, SeriesKind};
use crate::scene::{OpacityCurve, PointsSpec, SceneKind, ScenePane};
use crate::state::{ColorSettings, DatasetId};
use crate::{FirstLookApp, NoticeKind};
use base64::Engine;
use firstlook_core::analysis::DerivedSpec;
use firstlook_render::{OrbitCamera, ProjParams, VolumeMode};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const VIEW_VERSION: u32 = 1;
pub const LINK_PREFIX: &str = "firstlook://view/";
pub const FILE_EXTENSION: &str = "firstlook";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ViewState {
    pub version: u32,
    #[serde(default)]
    pub app_version: String,
    pub datasets: Vec<DatasetRef>,
    pub panes: Vec<PaneState>,
    pub layout: Option<LayoutNode>,
    #[serde(default)]
    pub focused: Option<usize>,
    #[serde(default)]
    pub annotations: Vec<Annotation>,
}

impl PaneState {
    /// Every variable the pane shows, with its dataset index.
    pub(crate) fn vars_mut(&mut self, f: &mut dyn FnMut(usize, &mut String)) {
        match self {
            PaneState::Map {
                dataset,
                var,
                overlays,
                ..
            } => {
                f(*dataset, var);
                for o in overlays {
                    f(*dataset, &mut o.var);
                }
            }
            PaneState::Line { series, .. } => {
                for s in series {
                    f(s.dataset, &mut s.var);
                }
            }
            PaneState::Scene { dataset, var, .. } | PaneState::Mesh { dataset, var, .. } => {
                f(*dataset, var)
            }
            PaneState::Empty => {}
        }
    }
}

impl ViewState {
    /// Point every pane showing `old` (a variable of the file at
    /// `location`) at `new`.
    pub(crate) fn rename_var(&mut self, location: &str, old: &str, new: &str) {
        let at: Vec<usize> = (0..self.datasets.len())
            .filter(|&i| self.datasets[i].location == location)
            .collect();
        for p in &mut self.panes {
            p.vars_mut(&mut |d, v| {
                if at.contains(&d) && v == old {
                    *v = new.to_string();
                }
            });
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DatasetRef {
    /// A local path or `ssh://host/path`.
    pub location: String,
    /// Derived variables to define again, in order.
    #[serde(default)]
    pub derived: Vec<DerivedSpec>,
    /// Planet radius (m) for derived variables, when not the Earth's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub radius: Option<f64>,
}

impl DatasetRef {
    pub fn of(source: &dyn firstlook_core::DataSource) -> DatasetRef {
        DatasetRef {
            location: location_key(source.location()),
            derived: source.derived_specs(),
            radius: source
                .radius()
                .filter(|r| *r != firstlook_core::analysis::EARTH_RADIUS_M),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OverlayRef {
    pub var: String,
    pub color: ColorSettings,
    pub visible: bool,
}

/// A map's vector arrows (see [`crate::panes::Vectors`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VectorsRef {
    pub u: String,
    pub v: String,
    pub visible: bool,
    pub spacing: f32,
    pub scale: f32,
    #[serde(default)]
    pub streamlines: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeriesRef {
    pub dataset: usize,
    pub var: String,
    pub along: usize,
    pub fixed: Vec<usize>,
    pub kind: SeriesKind,
    pub label: String,
    pub visible: bool,
    /// How it is drawn (absent in views saved before figures existed).
    #[serde(default)]
    pub style: Option<crate::panes::SeriesStyle>,
    #[serde(default)]
    pub color: Option<[u8; 4]>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PaneState {
    Map {
        dataset: usize,
        var: String,
        x_dim: usize,
        y_dim: usize,
        indices: Vec<usize>,
        color: ColorSettings,
        projection: Option<ProjParams>,
        coastlines: bool,
        graticule: bool,
        lock_aspect: bool,
        overlays: Vec<OverlayRef>,
        #[serde(default)]
        vectors: Option<VectorsRef>,
        linked: bool,
        #[serde(default)]
        link_view: bool,
    },
    Line {
        series: Vec<SeriesRef>,
        linked: bool,
        #[serde(default)]
        x_range: Option<(f64, f64)>,
        #[serde(default)]
        y_range: Option<(f64, f64)>,
        #[serde(default)]
        swap: bool,
        #[serde(default)]
        hide_legend: bool,
        #[serde(default)]
        link_view: bool,
    },
    Scene {
        dataset: usize,
        var: String,
        kind: SceneKind,
        x_dim: usize,
        y_dim: usize,
        z_dim: Option<usize>,
        indices: Vec<usize>,
        color: ColorSettings,
        camera: OrbitCamera,
        exaggeration: f32,
        mode: VolumeMode,
        #[serde(default)]
        iso: Option<f64>,
        density: f32,
        steps: u32,
        curve: OpacityCurve,
        point_size: f32,
        points: Option<PointsSpec>,
        crop: [[f32; 2]; 3],
        solid_cuts: bool,
        #[serde(default)]
        crop_out: bool,
        show_box: bool,
        linked: bool,
        #[serde(default)]
        link_view: bool,
        #[serde(default)]
        keep_aspect: bool,
        /// A volume drawn as a shell around the globe.
        #[serde(default)]
        globe: bool,
        #[serde(default = "crate::scene::default_shell")]
        shell: f32,
        #[serde(default)]
        z_spacing: crate::scene::ZSpacing,
    },
    Mesh {
        dataset: usize,
        var: String,
        indices: Vec<usize>,
        color: ColorSettings,
        projection: ProjParams,
        coastlines: bool,
        graticule: bool,
        linked: bool,
        /// A flat grid's (x, y) dimensions put on the globe (projected or
        /// wrapped), rather than a curvilinear or unstructured mesh.
        #[serde(default)]
        grid: Option<(usize, usize)>,
        #[serde(default)]
        link_view: bool,
    },
    Empty,
}

/// The pane layout: panes (by index into `panes`), splits with their
/// shares, and tab groups.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum LayoutNode {
    Pane(usize),
    Linear {
        horizontal: bool,
        children: Vec<(LayoutNode, f32)>,
    },
    Tabs {
        active: usize,
        children: Vec<LayoutNode>,
    },
}

// ---- encoding ----

impl ViewState {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    pub fn from_json(s: &str) -> Result<ViewState, String> {
        let v: ViewState =
            serde_json::from_str(s).map_err(|e| format!("not a FirstLook view: {e}"))?;
        if v.version > VIEW_VERSION {
            return Err(format!(
                "this view was saved by a newer FirstLook (view format {}); update FirstLook to open it",
                v.version
            ));
        }
        Ok(v)
    }

    /// A `firstlook://view/…` link: compressed JSON in URL-safe base64.
    pub fn to_link(&self) -> String {
        let json = serde_json::to_vec(self).unwrap_or_default();
        let packed = miniz_oxide::deflate::compress_to_vec(&json, 9);
        format!(
            "{LINK_PREFIX}{}",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(packed)
        )
    }

    pub fn from_link(link: &str) -> Result<ViewState, String> {
        let body = link
            .trim()
            .strip_prefix(LINK_PREFIX)
            .or_else(|| link.trim().strip_prefix("firstlook:view/"))
            .ok_or("not a firstlook://view/ link")?
            .trim_end_matches('/');
        let packed = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(body)
            .map_err(|e| format!("the link is damaged ({e}); copy it again in full"))?;
        let json = miniz_oxide::inflate::decompress_to_vec_with_limit(&packed, 64 << 20)
            .map_err(|_| "the link is damaged; copy it again in full".to_string())?;
        ViewState::from_json(&String::from_utf8_lossy(&json))
    }
}

/// Whether text names a view: a link or a `.firstlook` file.
pub fn is_view(text: &str) -> bool {
    let t = text.trim();
    t.starts_with(LINK_PREFIX)
        || t.starts_with("firstlook:view/")
        || t.ends_with(&format!(".{FILE_EXTENSION}"))
}

// ---- capture ----

/// A view being restored: waiting for its files, then for its derived
/// variables.
pub struct PendingView {
    pub state: ViewState,
    pub started: web_time::Instant,
    pub defining: bool,
    /// Set when the panes are a figure's (from a figure file).
    pub figure: Option<Box<crate::figure::Figure>>,
}

impl FirstLookApp {
    /// Describe what is on screen.
    pub(crate) fn capture_view(&self) -> ViewState {
        self.capture_view_with_ids().0
    }

    /// The view and the pane ids its `panes` stand for, in order.
    pub(crate) fn capture_view_with_ids(&self) -> (ViewState, Vec<PaneId>) {
        let mut ds_index: HashMap<DatasetId, usize> = HashMap::new();
        let mut datasets = Vec::new();
        for d in &self.datasets {
            ds_index.insert(d.id, datasets.len());
            datasets.push(DatasetRef::of(d.source.as_ref()));
        }
        let mut order: Vec<PaneId> = Vec::new();
        let layout = self
            .tree
            .root
            .and_then(|r| layout_node(&self.tree, r, &mut order));
        // Panes not in the layout (none, normally) are left out.
        let mut panes = Vec::new();
        for id in &order {
            let Some(e) = self.panes.get(id) else {
                panes.push(PaneState::Empty);
                continue;
            };
            let ds = |d: DatasetId| ds_index.get(&d).copied();
            let state = Self::pane_state(e, &ds);
            panes.push(state.unwrap_or(PaneState::Empty));
        }
        let focused = self
            .focused
            .and_then(|f| order.iter().position(|p| *p == f));
        (
            ViewState {
                version: VIEW_VERSION,
                app_version: firstlook_core::VERSION.to_string(),
                datasets,
                panes,
                layout,
                focused,
                annotations: self.annotations.clone(),
            },
            order,
        )
    }

    /// A pane as saved in views (datasets by their index in `ds`).
    pub(crate) fn pane_state(
        e: &crate::panes::PaneEntry,
        ds: &dyn Fn(DatasetId) -> Option<usize>,
    ) -> Option<PaneState> {
        match &e.pane {
            Pane::Map(m) => ds(m.dataset).map(|dataset| PaneState::Map {
                dataset,
                var: m.var.path.clone(),
                x_dim: m.x_dim,
                y_dim: m.y_dim,
                indices: m.indices.clone(),
                color: m.color.clone(),
                projection: m.projection,
                coastlines: m.coastlines,
                graticule: m.graticule,
                lock_aspect: m.lock_aspect,
                overlays: m
                    .overlays
                    .iter()
                    .map(|o| OverlayRef {
                        var: o.var.path.clone(),
                        color: o.color.clone(),
                        visible: o.visible,
                    })
                    .collect(),
                vectors: m.vectors.as_ref().map(|v| VectorsRef {
                    u: v.u.path.clone(),
                    v: v.v.path.clone(),
                    visible: v.visible,
                    spacing: v.spacing,
                    scale: v.scale,
                    streamlines: v.streamlines,
                }),
                linked: e.linked,
                link_view: m.link_view,
            }),
            Pane::Line(l) => Some(PaneState::Line {
                series: l
                    .series
                    .iter()
                    .filter_map(|s| {
                        Some(SeriesRef {
                            dataset: ds(s.dataset)?,
                            var: s.var.path.clone(),
                            along: s.along,
                            fixed: s.fixed.clone(),
                            kind: s.kind.clone(),
                            label: s.label.clone(),
                            visible: s.visible,
                            style: Some(s.style),
                            color: Some(s.color.to_array()),
                        })
                    })
                    .collect(),
                linked: e.linked,
                x_range: l.x_range,
                y_range: l.y_range,
                swap: l.swap,
                hide_legend: !l.legend,
                link_view: l.link_view,
            }),
            Pane::Scene(s) => ds(s.dataset).map(|dataset| PaneState::Scene {
                dataset,
                var: s.var.path.clone(),
                kind: s.kind,
                x_dim: s.x_dim,
                y_dim: s.y_dim,
                z_dim: s.z_dim,
                indices: s.indices.clone(),
                color: s.color.clone(),
                camera: s.camera,
                exaggeration: s.exaggeration,
                mode: s.mode,
                iso: s.iso,
                density: s.density,
                steps: s.steps,
                curve: s.curve.clone(),
                point_size: s.point_size,
                points: s.points.clone(),
                crop: s.crop,
                solid_cuts: s.solid_cuts,
                crop_out: s.crop_out,
                show_box: s.show_box,
                linked: e.linked,
                link_view: s.link_view,
                keep_aspect: s.keep_aspect,
                globe: s.globe,
                shell: s.shell,
                z_spacing: s.z_spacing,
            }),
            Pane::Mesh(m) => ds(m.dataset).map(|dataset| PaneState::Mesh {
                dataset,
                var: m.var.path.clone(),
                indices: m.indices.clone(),
                color: m.color.clone(),
                projection: m.projection,
                coastlines: m.coastlines,
                graticule: m.graticule,
                linked: e.linked,
                grid: m.spec.synth.as_ref().map(|s| s.dims()),
                link_view: m.link_view,
            }),
            Pane::Empty => Some(PaneState::Empty),
        }
    }

    // ---- restore ----

    /// Open a view: a link, the text of a `.firstlook` file, or its path.
    pub(crate) fn open_view_text(&mut self, text: &str) {
        let t = text.trim();
        let result = if t.starts_with(LINK_PREFIX) || t.starts_with("firstlook:view/") {
            ViewState::from_link(t)
        } else if t.starts_with('{') {
            ViewState::from_json(t)
        } else {
            #[cfg(not(target_arch = "wasm32"))]
            {
                std::fs::read_to_string(t)
                    .map_err(|e| format!("{t}: {e}"))
                    .and_then(|s| ViewState::from_json(&s))
            }
            #[cfg(target_arch = "wasm32")]
            Err("views from files are not available in the browser yet".to_string())
        };
        match result {
            Ok(v) => self.apply_view(v),
            Err(e) => self.notify(NoticeKind::Error, format!("Could not open the view: {e}")),
        }
    }

    /// Start restoring a view: open its files (those not open yet); the
    /// panes are built once everything is there (`poll_view`).
    pub(crate) fn apply_view(&mut self, state: ViewState) {
        for d in &state.datasets {
            if self.dataset_at(&d.location).is_none() {
                self.open_path(std::path::PathBuf::from(&d.location));
            }
        }
        self.pending_view = Some(PendingView {
            state,
            started: web_time::Instant::now(),
            defining: false,
            figure: None,
        });
    }

    fn dataset_at(&self, location: &str) -> Option<DatasetId> {
        self.datasets
            .iter()
            .find(|d| {
                location_key(d.source.location()) == location
                    || d.source.location().display() == location
            })
            .map(|d| d.id)
    }

    /// Called every frame while a view is pending.
    pub(crate) fn poll_view(&mut self) {
        let Some(p) = &self.pending_view else { return };
        if p.defining {
            return;
        }
        let ids: Vec<Option<DatasetId>> = p
            .state
            .datasets
            .iter()
            .map(|d| self.dataset_at(&d.location))
            .collect();
        if ids.iter().any(Option::is_none) {
            // Still opening (remote files may wait for a login); give up
            // after a while if nothing is in progress.
            let busy = !self.opening.is_empty() || self.remote_busy();
            if !busy && p.started.elapsed().as_secs() > 5 || p.started.elapsed().as_secs() > 600 {
                let missing: Vec<String> = p
                    .state
                    .datasets
                    .iter()
                    .zip(&ids)
                    .filter(|(_, id)| id.is_none())
                    .map(|(d, _)| d.location.clone())
                    .collect();
                self.pending_view = None;
                self.notify(
                    NoticeKind::Error,
                    format!(
                        "The view needs files that could not be opened: {}",
                        missing.join(", ")
                    ),
                );
            }
            return;
        }
        // Define the derived variables (in a job: remote ones go over the
        // network), skipping those that exist already.
        let ids: Vec<DatasetId> = ids.into_iter().flatten().collect();
        type Work = (
            DatasetId,
            firstlook_core::SharedSource,
            Vec<DerivedSpec>,
            Option<f64>,
        );
        let work: Vec<Work> = p
            .state
            .datasets
            .iter()
            .zip(&ids)
            .filter(|(d, _)| !d.derived.is_empty() || d.radius.is_some())
            .filter_map(|(d, id)| {
                self.dataset(*id)
                    .map(|ds| (*id, ds.source.clone(), d.derived.clone(), d.radius))
            })
            .collect();
        if let Some(p) = &mut self.pending_view {
            p.defining = true;
        }
        self.jobs.spawn(move || {
            let mut errors = Vec::new();
            for (_, src, specs, radius) in &work {
                if let Some(r) = radius
                    && let Err(e) = src.set_radius(*r)
                {
                    errors.push(format!("planet radius: {e}"));
                }
                let have = src.derived_specs();
                for spec in specs {
                    if have.iter().any(|h| h.op == spec.op) {
                        continue;
                    }
                    if let Err(e) = src.define(spec) {
                        errors.push(format!("{}: {e}", spec.name));
                    }
                }
            }
            Some(crate::Msg::ViewReady {
                datasets: ids.clone(),
                errors,
            })
        });
    }

    /// Make a pane from its saved form (series are read again).
    pub(crate) fn instantiate_pane(&mut self, ps: &PaneState, ids: &[DatasetId]) -> PaneId {
        let (pane, linked) = self.build_pane(ps, ids);
        let id = self.add_pane(pane);
        if let Some(e) = self.panes.get_mut(&id) {
            e.linked = linked;
        }
        self.add_saved_series(id, ps, ids);
        id
    }

    /// Build the panes showing any of `paths` (variables of `dataset`)
    /// again from their saved form, so they keep their settings and read
    /// the values anew; `rename` gives each path's new path.
    pub(crate) fn rebuild_panes_of(
        &mut self,
        dataset: DatasetId,
        paths: &[String],
        rename: &dyn Fn(&str) -> String,
    ) {
        let ids: Vec<DatasetId> = self.datasets.iter().map(|d| d.id).collect();
        let index = |d: DatasetId| ids.iter().position(|x| *x == d);
        let Some(di) = index(dataset) else {
            return;
        };
        let mut redo = vec![];
        for (id, e) in &self.panes {
            let Some(mut ps) = Self::pane_state(e, &index) else {
                continue;
            };
            let mut hit = false;
            ps.vars_mut(&mut |d, v| {
                if d == di && paths.contains(v) {
                    *v = rename(v);
                    hit = true;
                }
            });
            if hit {
                redo.push((*id, ps));
            }
        }
        for (id, ps) in redo {
            let (pane, linked) = self.build_pane(&ps, &ids);
            if let Some(e) = self.panes.get_mut(&id) {
                crate::cancel_pane(&e.pane);
                e.pane = pane;
                e.linked = linked;
            }
            self.add_saved_series(id, &ps, &ids);
            self.load_map_coords(id);
        }
    }

    /// Read the series of a saved line pane into pane `id`.
    fn add_saved_series(&mut self, id: PaneId, ps: &PaneState, ids: &[DatasetId]) {
        if let PaneState::Line { series, .. } = ps {
            for s in series {
                let Some(ds) = ids.get(s.dataset).and_then(|d| self.dataset(*d)) else {
                    continue;
                };
                let meta = ds.meta.clone();
                let Some(var) = meta.variable(&s.var).cloned() else {
                    continue;
                };
                let cf = firstlook_core::cf::VarCf::analyze(&meta, &var);
                let sid = self.add_series(
                    id,
                    ids[s.dataset],
                    &var,
                    cf,
                    s.along,
                    s.fixed.clone(),
                    s.kind.clone(),
                    s.label.clone(),
                );
                if let (Some(sid), Some(Pane::Line(l))) =
                    (sid, self.panes.get_mut(&id).map(|e| &mut e.pane))
                    && let Some(se) = l.series.iter_mut().find(|x| x.id == sid)
                {
                    se.visible = s.visible;
                    if let Some(st) = s.style {
                        se.style = st;
                    }
                    if let Some([r, g, b, a]) = s.color {
                        se.color = egui::Color32::from_rgba_premultiplied(r, g, b, a);
                    }
                }
            }
        }
    }

    pub(crate) fn finish_view(&mut self, ids: Vec<DatasetId>, errors: Vec<String>) {
        let Some(p) = self.pending_view.take() else {
            return;
        };
        for id in &ids {
            self.refresh_meta(*id);
        }
        if !errors.is_empty() {
            self.notify(
                NoticeKind::Error,
                format!(
                    "Some derived variables could not be made again: {}",
                    errors.join("; ")
                ),
            );
        }
        if let Some(figure) = p.figure {
            self.finish_figure(*figure, p.state.panes, &ids);
            return;
        }
        let state = p.state;
        // Replace the View's panes; the figures (in every tab) keep theirs.
        let keep = self.figure_pane_ids();
        self.panes.retain(|id, e| {
            let k = keep.contains(id);
            if !k {
                crate::cancel_pane(&e.pane);
            }
            k
        });
        self.maximized = None;
        let mut pane_ids = Vec::with_capacity(state.panes.len());
        for ps in &state.panes {
            let id = self.instantiate_pane(ps, &ids);
            pane_ids.push(id);
        }
        // Layout.
        let mut tiles = egui_tiles::Tiles::default();
        let root = match &state.layout {
            Some(n) => build_layout(&mut tiles, n, &pane_ids),
            None => {
                let kids: Vec<_> = pane_ids.iter().map(|p| tiles.insert_pane(*p)).collect();
                tiles.insert_horizontal_tile(kids)
            }
        };
        self.tree = egui_tiles::Tree::new(egui::Id::unique("firstlook_panes_view"), root, tiles);
        self.focused = state
            .focused
            .and_then(|i| pane_ids.get(i).copied())
            .or(pane_ids.first().copied());
        self.annotations = state.annotations;
        for id in &pane_ids {
            self.load_map_coords(*id);
        }
        self.notify(NoticeKind::Info, "View opened.".to_string());
    }

    fn build_pane(&self, ps: &PaneState, ids: &[DatasetId]) -> (Pane, bool) {
        let lookup = |d: usize, var: &str| {
            let ds = self.dataset(*ids.get(d)?)?;
            let v = ds.meta.variable(var)?.clone();
            Some((ds.id, ds.source.uid(), ds.meta.clone(), v))
        };
        match ps {
            PaneState::Map {
                dataset,
                var,
                x_dim,
                y_dim,
                indices,
                color,
                projection,
                coastlines,
                graticule,
                lock_aspect,
                overlays,
                vectors,
                linked,
                link_view,
            } => {
                let Some((id, uid, meta, v)) = lookup(*dataset, var) else {
                    return (Pane::Empty, *linked);
                };
                let mut m = MapPane::new(id, uid, &meta, &v);
                if *x_dim < v.ndim() && *y_dim < v.ndim() && indices.len() == v.ndim() {
                    m.x_dim = *x_dim;
                    m.y_dim = *y_dim;
                    m.indices = indices.clone();
                }
                m.color = color.clone();
                m.projection = *projection;
                m.coastlines = *coastlines;
                m.graticule = *graticule;
                m.lock_aspect = *lock_aspect;
                m.link_view = *link_view;
                for o in overlays {
                    if let Some(ov) = meta.variable(&o.var).cloned()
                        && m.add_overlay(&ov)
                        && let Some(last) = m.overlays.last_mut()
                    {
                        last.color = o.color.clone();
                        last.visible = o.visible;
                    }
                }
                if let Some(r) = vectors
                    && let (Some(u), Some(v)) = (meta.variable(&r.u), meta.variable(&r.v))
                {
                    let mut vec = crate::panes::Vectors::new(u.clone(), v.clone());
                    vec.visible = r.visible;
                    vec.spacing = r.spacing;
                    vec.scale = r.scale;
                    vec.streamlines = r.streamlines;
                    m.vectors = Some(vec);
                }
                (Pane::Map(Box::new(m)), *linked)
            }
            PaneState::Line {
                linked,
                x_range,
                y_range,
                swap,
                hide_legend,
                link_view,
                ..
            } => {
                let mut l = crate::panes::LinePane::new();
                l.link_view = *link_view;
                l.x_range = *x_range;
                l.y_range = *y_range;
                l.swap = *swap;
                l.legend = !*hide_legend;
                (Pane::Line(Box::new(l)), *linked)
            }
            PaneState::Scene {
                dataset,
                var,
                kind,
                x_dim,
                y_dim,
                z_dim,
                indices,
                color,
                camera,
                exaggeration,
                mode,
                iso,
                density,
                steps,
                curve,
                point_size,
                points,
                crop,
                solid_cuts,
                crop_out,
                show_box,
                linked,
                link_view,
                keep_aspect,
                globe,
                shell,
                z_spacing,
            } => {
                let Some((id, uid, meta, v)) = lookup(*dataset, var) else {
                    return (Pane::Empty, *linked);
                };
                let mut s = ScenePane::new(
                    id,
                    uid,
                    &meta,
                    &v,
                    *kind,
                    *x_dim,
                    *y_dim,
                    indices.clone(),
                    color.clone(),
                );
                s.z_dim = *z_dim;
                s.camera = *camera;
                s.exaggeration = *exaggeration;
                s.mode = *mode;
                s.iso = *iso;
                s.density = *density;
                s.steps = *steps;
                s.curve = curve.clone();
                s.point_size = *point_size;
                if points.is_some() {
                    s.points = points.clone();
                }
                s.crop = *crop;
                s.solid_cuts = *solid_cuts;
                s.crop_out = *crop_out;
                s.show_box = *show_box;
                s.link_view = *link_view;
                s.keep_aspect = *keep_aspect;
                s.globe = *globe && s.can_globe();
                s.shell = *shell;
                s.z_spacing = *z_spacing;
                (Pane::Scene(Box::new(s)), *linked)
            }
            PaneState::Mesh {
                dataset,
                var,
                indices,
                color,
                projection,
                coastlines,
                graticule,
                linked,
                grid,
                link_view,
            } => {
                let Some((id, uid, meta, v)) = lookup(*dataset, var) else {
                    return (Pane::Empty, *linked);
                };
                let spec = match grid {
                    Some((x, y)) => firstlook_core::mesh::detect_flat(&meta, &v, *x, *y),
                    None => firstlook_core::mesh::detect(&meta, &v),
                };
                let Some(spec) = spec else {
                    return (Pane::Empty, *linked);
                };
                let mut m = crate::mesh_pane::MeshPane::new(id, uid, &meta, &v, spec);
                if indices.len() == v.ndim() {
                    m.indices = indices.clone();
                }
                m.color = color.clone();
                m.projection = *projection;
                m.coastlines = *coastlines;
                m.graticule = *graticule;
                m.link_view = *link_view;
                (Pane::Mesh(Box::new(m)), *linked)
            }
            PaneState::Empty => (Pane::Empty, true),
        }
    }
}

/// A file's location as stored in views: absolute local paths (so a view
/// opens from anywhere), `ssh://host/path` for remote files.
pub fn location_key(loc: &firstlook_core::Location) -> String {
    #[cfg(not(target_arch = "wasm32"))]
    if let firstlook_core::Location::Local(p) = loc
        && let Ok(abs) = std::path::absolute(p)
    {
        return abs.display().to_string();
    }
    loc.display()
}

fn layout_node(
    tree: &egui_tiles::Tree<PaneId>,
    t: egui_tiles::TileId,
    order: &mut Vec<PaneId>,
) -> Option<LayoutNode> {
    use egui_tiles::{Container, Tile};
    match tree.tiles.get(t)? {
        Tile::Pane(p) => {
            order.push(*p);
            Some(LayoutNode::Pane(order.len() - 1))
        }
        Tile::Container(Container::Tabs(tabs)) => {
            let mut children = Vec::new();
            let mut active = 0;
            for c in &tabs.children {
                if Some(*c) == tabs.active {
                    active = children.len();
                }
                if let Some(n) = layout_node(tree, *c, order) {
                    children.push(n);
                }
            }
            // A single tab is just its pane.
            if children.len() == 1 {
                return children.pop();
            }
            (!children.is_empty()).then_some(LayoutNode::Tabs { active, children })
        }
        Tile::Container(Container::Linear(lin)) => {
            let children: Vec<(LayoutNode, f32)> = lin
                .children
                .iter()
                .filter_map(|c| layout_node(tree, *c, order).map(|n| (n, lin.shares[*c])))
                .collect();
            Some(LayoutNode::Linear {
                horizontal: lin.dir == egui_tiles::LinearDir::Horizontal,
                children,
            })
        }
        Tile::Container(Container::Grid(g)) => {
            let children: Vec<(LayoutNode, f32)> = g
                .children()
                .filter_map(|c| layout_node(tree, *c, order).map(|n| (n, 1.0)))
                .collect();
            Some(LayoutNode::Linear {
                horizontal: true,
                children,
            })
        }
    }
}

pub(crate) fn build_layout(
    tiles: &mut egui_tiles::Tiles<PaneId>,
    n: &LayoutNode,
    ids: &[PaneId],
) -> egui_tiles::TileId {
    match n {
        LayoutNode::Pane(i) => tiles.insert_pane(ids.get(*i).copied().unwrap_or(0)),
        LayoutNode::Linear {
            horizontal,
            children,
        } => {
            let kids: Vec<(egui_tiles::TileId, f32)> = children
                .iter()
                .map(|(c, s)| (build_layout(tiles, c, ids), *s))
                .collect();
            let dir = if *horizontal {
                egui_tiles::LinearDir::Horizontal
            } else {
                egui_tiles::LinearDir::Vertical
            };
            let mut lin = egui_tiles::Linear::new(dir, kids.iter().map(|k| k.0).collect());
            for (t, s) in &kids {
                lin.shares.set_share(*t, s.max(0.01));
            }
            tiles.insert_container(lin)
        }
        LayoutNode::Tabs { active, children } => {
            let kids: Vec<egui_tiles::TileId> = children
                .iter()
                .map(|c| build_layout(tiles, c, ids))
                .collect();
            let mut tabs = egui_tiles::Tabs::new(kids.clone());
            tabs.active = kids.get(*active).copied().or(kids.first().copied());
            tiles.insert_container(tabs)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> ViewState {
        ViewState {
            version: VIEW_VERSION,
            app_version: "0.1.0".into(),
            datasets: vec![DatasetRef {
                location: "ssh://bouchet/home/x/run1/ocean.nc".into(),
                derived: vec![],
                radius: None,
            }],
            panes: vec![
                PaneState::Map {
                    dataset: 0,
                    var: "/temp".into(),
                    x_dim: 2,
                    y_dim: 1,
                    indices: vec![3, 0, 0],
                    color: ColorSettings::default(),
                    projection: None,
                    coastlines: true,
                    graticule: false,
                    lock_aspect: true,
                    overlays: vec![],
                    vectors: None,
                    linked: true,
                    link_view: true,
                },
                PaneState::Empty,
            ],
            layout: Some(LayoutNode::Linear {
                horizontal: true,
                children: vec![(LayoutNode::Pane(0), 2.0), (LayoutNode::Pane(1), 1.0)],
            }),
            focused: Some(0),
            annotations: vec![],
        }
    }

    #[test]
    fn links_round_trip() {
        let v = sample();
        let link = v.to_link();
        assert!(link.starts_with(LINK_PREFIX));
        assert!(is_view(&link));
        assert_eq!(ViewState::from_link(&link).unwrap(), v);
        assert_eq!(ViewState::from_json(&v.to_json()).unwrap(), v);
        // Damaged or foreign links are refused with a message.
        assert!(ViewState::from_link(&link[..link.len() - 5]).is_err());
        assert!(ViewState::from_link("https://example.org").is_err());
        let mut newer = v.clone();
        newer.version = VIEW_VERSION + 1;
        assert!(
            ViewState::from_json(&newer.to_json())
                .unwrap_err()
                .contains("newer")
        );
    }

    #[test]
    fn layouts_rebuild() {
        let v = sample();
        let mut tiles = egui_tiles::Tiles::default();
        let root = build_layout(&mut tiles, v.layout.as_ref().unwrap(), &[10, 11]);
        let tree = egui_tiles::Tree::new(egui::Id::unique("t"), root, tiles);
        let mut order = Vec::new();
        let back = layout_node(&tree, tree.root.unwrap(), &mut order).unwrap();
        assert_eq!(order, vec![10, 11]);
        assert_eq!(back, v.layout.unwrap());
    }
}
