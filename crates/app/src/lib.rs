//! Gridscope's user interface. The UI reaches data only through
//! [`gridscope_core::DataSource`], so local files, remote agents and the
//! browser all look the same from here.

pub mod icons;
pub mod jobs;
pub mod state;
pub mod theme;
mod ui;

use gridscope_core::coords::{Coord, read_coord};
use gridscope_core::{CancelToken, DatasetMeta, SharedSource, Variable};
use gridscope_render::{ColormapRegistry, HeatmapRenderer};
use jobs::Jobs;
use serde::{Deserialize, Serialize};
use state::{DatasetId, LimitsMode, Loaded, OpenDataset, Pending, Plot, SliceData, SliceKey};
use std::path::PathBuf;
use std::sync::Arc;
use web_time::Instant;

pub use gridscope_core::VERSION;

/// Persisted user preferences.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub recent: Vec<String>,
    pub dark: bool,
    pub show_hover_card: bool,
    pub show_grid: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            recent: Vec::new(),
            dark: true,
            show_hover_card: true,
            show_grid: true,
        }
    }
}

const SETTINGS_KEY: &str = "gridscope-settings";
const MAX_RECENT: usize = 12;

/// Messages from background jobs.
pub enum Msg {
    Opened {
        path: PathBuf,
        result: Result<(SharedSource, f64), String>,
    },
    Coords {
        dataset: DatasetId,
        var: String,
        coords: Vec<Coord>,
    },
    Slice {
        key: SliceKey,
        result: Result<(SliceData, f64), String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    Info,
    Error,
}

pub struct Notice {
    pub text: String,
    pub kind: NoticeKind,
    pub at: Instant,
}

/// Hovered data point, shared between the canvas and the status bar.
#[derive(Debug, Clone, Default)]
pub struct HoverReadout {
    pub value: Option<f64>,
    pub value_text: String,
    pub coords: Vec<(String, String)>,
}

pub struct GridscopeApp {
    pub(crate) datasets: Vec<OpenDataset>,
    next_id: u64,
    pub(crate) plot: Option<Plot>,
    /// Tree selection for the details pane: (dataset, variable path or "").
    pub(crate) selected: Option<(DatasetId, String)>,
    jobs: Jobs<Msg>,
    dialog_rx: std::sync::mpsc::Receiver<Vec<PathBuf>>,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    dialog_tx: std::sync::mpsc::Sender<Vec<PathBuf>>,
    pub(crate) settings: Settings,
    pub(crate) colormaps: ColormapRegistry,
    pub(crate) max_texture: u32,
    pub(crate) notices: Vec<Notice>,
    pub(crate) search: String,
    pub(crate) path_input: String,
    pub(crate) show_about: bool,
    pub(crate) show_cmap_picker: bool,
    pub(crate) hover: Option<HoverReadout>,
    pub(crate) opening: Vec<PathBuf>,
    pub(crate) frame_ms: f32,
    last_frame: Instant,
    grid_version: u64,
    pub(crate) has_gpu: bool,
    window_title: String,
}

impl GridscopeApp {
    /// Create the app; `paths` are opened at startup (command line).
    pub fn new(cc: &eframe::CreationContext<'_>, paths: Vec<PathBuf>) -> Self {
        theme::install(&cc.egui_ctx);
        let settings: Settings = cc
            .storage
            .and_then(|s| eframe::get_value(s, SETTINGS_KEY))
            .unwrap_or_default();
        cc.egui_ctx.set_theme(if settings.dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });

        let colormaps = ColormapRegistry::builtin();
        let (mut max_texture, mut has_gpu) = (4096, false);
        if let Some(rs) = cc.wgpu_render_state.as_ref() {
            HeatmapRenderer::install(rs, &colormaps);
            max_texture = rs.device.limits().max_texture_dimension_2d;
            has_gpu = true;
            let info = rs.adapter.get_info();
            log::info!(
                "GPU: {} ({:?}, {:?})",
                info.name,
                info.backend,
                info.device_type
            );
        }
        let (dialog_tx, dialog_rx) = std::sync::mpsc::channel();
        let mut app = GridscopeApp {
            datasets: Vec::new(),
            next_id: 1,
            plot: None,
            selected: None,
            jobs: Jobs::new(cc.egui_ctx.clone(), 3),
            dialog_rx,
            dialog_tx,
            settings,
            colormaps,
            max_texture,
            notices: Vec::new(),
            search: String::new(),
            path_input: String::new(),
            show_about: false,
            show_cmap_picker: false,
            hover: None,
            opening: Vec::new(),
            frame_ms: 0.0,
            last_frame: Instant::now(),
            grid_version: 0,
            has_gpu,
            window_title: String::new(),
        };
        for p in paths {
            app.open_path(p);
        }
        app
    }

    pub(crate) fn notify(&mut self, kind: NoticeKind, text: impl Into<String>) {
        let text = text.into();
        match kind {
            NoticeKind::Error => log::error!("{text}"),
            NoticeKind::Info => log::info!("{text}"),
        }
        self.notices.push(Notice {
            text,
            kind,
            at: Instant::now(),
        });
    }

    /// Open a local file in the background.
    pub fn open_path(&mut self, path: PathBuf) {
        if self.opening.contains(&path) {
            return;
        }
        if let Some(ds) = self.datasets.iter().find(|d| match d.source.location() {
            gridscope_core::Location::Local(p) => p == &path,
            _ => false,
        }) {
            // Already open: just select it.
            self.selected = Some((ds.id, String::new()));
            return;
        }
        if path.to_string_lossy().starts_with("ssh://") {
            self.notify(
                NoticeKind::Error,
                "Remote files (ssh://) arrive with remote mode in milestone 3.",
            );
            return;
        }
        self.opening.push(path.clone());
        self.jobs.spawn(move || {
            let t0 = Instant::now();
            let result = gridscope_core::open::open_path(&path)
                .map(|s| (s, t0.elapsed().as_secs_f64() * 1000.0))
                .map_err(|e| e.to_string());
            Some(Msg::Opened { path, result })
        });
    }

    /// Show the native file dialog (on its own thread; never blocks the UI).
    pub(crate) fn open_dialog(&mut self, ctx: &egui::Context) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let tx = self.dialog_tx.clone();
            let ctx = ctx.clone();
            let spawned = std::thread::Builder::new()
                .name("file-dialog".into())
                .spawn(move || {
                    let picked = rfd::FileDialog::new()
                        .set_title("Open NetCDF or HDF5 files")
                        .add_filter("NetCDF / HDF5", gridscope_core::open::EXTENSIONS)
                        .add_filter("All files", &["*"])
                        .pick_files();
                    if let Some(paths) = picked {
                        let _ = tx.send(paths);
                        ctx.request_repaint();
                    }
                });
            if let Err(e) = spawned {
                self.notify(
                    NoticeKind::Error,
                    format!("Cannot show the file dialog: {e}"),
                );
            }
        }
        #[cfg(target_arch = "wasm32")]
        let _ = ctx;
    }

    fn remember_recent(&mut self, path: &str) {
        self.settings.recent.retain(|p| p != path);
        self.settings.recent.insert(0, path.to_string());
        self.settings.recent.truncate(MAX_RECENT);
    }

    pub(crate) fn dataset(&self, id: DatasetId) -> Option<&OpenDataset> {
        self.datasets.iter().find(|d| d.id == id)
    }

    pub(crate) fn close_dataset(&mut self, id: DatasetId) {
        self.datasets.retain(|d| d.id != id);
        if self.plot.as_ref().is_some_and(|p| p.dataset == id) {
            if let Some(p) = &self.plot
                && let Some(pending) = &p.pending
            {
                pending.cancel.cancel();
            }
            self.plot = None;
        }
        if self.selected.as_ref().is_some_and(|(d, _)| *d == id) {
            self.selected = None;
        }
    }

    /// Pick the variable to show first: the largest-dimensional numeric
    /// data variable that is not a coordinate.
    fn default_variable(meta: &DatasetMeta) -> Option<&Variable> {
        let coords: Vec<String> = meta
            .all_variables()
            .filter(|v| v.ndim() == 1 && v.dims[0].name == v.name)
            .map(|v| v.path.clone())
            .collect();
        meta.all_variables()
            .filter(|v| v.dtype.is_numeric() && v.ndim() >= 1 && !coords.contains(&v.path))
            .filter(|v| !is_bounds_var(meta, v))
            .max_by_key(|v| {
                (
                    v.dims.iter().filter(|d| d.len > 1).count().min(3),
                    v.num_elements().unwrap_or(0),
                )
            })
    }

    /// Select a variable and plot it with sensible defaults.
    pub(crate) fn plot_variable(&mut self, dataset: DatasetId, var_path: &str) {
        self.selected = Some((dataset, var_path.to_string()));
        let Some(ds) = self.dataset(dataset) else {
            return;
        };
        let meta = ds.meta.clone();
        let source = ds.source.clone();
        let Some(var) = meta.variable(var_path) else {
            return;
        };
        if !var.dtype.is_numeric() {
            self.notify(
                NoticeKind::Info,
                format!(
                    "{} holds {} values and cannot be plotted.",
                    var.name,
                    var.dtype.name()
                ),
            );
            return;
        }
        if var.ndim() == 0 {
            self.notify(
                NoticeKind::Info,
                format!(
                    "{} is a scalar; its value is in the details pane.",
                    var.name
                ),
            );
            return;
        }
        if let Some(p) = &self.plot
            && let Some(pending) = &p.pending
        {
            pending.cancel.cancel();
        }
        self.grid_version += 1;
        let mut plot = Plot::new(dataset, &meta, var, self.grid_version);
        // Keep the user's color choices when switching between variables
        // with the same units (e.g. stepping through ensemble members).
        if let Some(old) = &self.plot
            && old.var.units() == var.units()
            && old.var.attr_str("standard_name") == var.attr_str("standard_name")
        {
            plot.color = old.color.clone();
        }
        self.plot = Some(plot);

        // Coordinates load in the background; the plot uses indices until then.
        let cf_dims = self
            .plot
            .as_ref()
            .map(|p| p.cf.dims.clone())
            .unwrap_or_default();
        let var_path = var_path.to_string();
        self.jobs.spawn(move || {
            let coords = cf_dims
                .iter()
                .map(|d| {
                    read_coord(source.as_ref(), &meta, d).unwrap_or_else(|e| {
                        log::warn!("coordinate {}: {e}", d.dim);
                        Coord::index_only(d.clone())
                    })
                })
                .collect();
            Some(Msg::Coords {
                dataset,
                var: var_path,
                coords,
            })
        });
    }

    fn handle_messages(&mut self) {
        for msg in self.jobs.poll() {
            match msg {
                Msg::Opened { path, result } => {
                    self.opening.retain(|p| p != &path);
                    match result {
                        Ok((source, open_ms)) => {
                            let id = self.next_id;
                            self.next_id += 1;
                            let meta = source.metadata();
                            log::info!(
                                "opened {} ({}, {} variables) in {open_ms:.1} ms",
                                path.display(),
                                meta.format,
                                meta.total_variables()
                            );
                            let first = Self::default_variable(&meta).map(|v| v.path.clone());
                            self.datasets.push(OpenDataset {
                                id,
                                source,
                                meta,
                                open_ms,
                            });
                            self.remember_recent(&path.to_string_lossy());
                            match first {
                                Some(v) if self.plot.is_none() || self.datasets.len() == 1 => {
                                    self.plot_variable(id, &v);
                                }
                                _ => self.selected = Some((id, String::new())),
                            }
                        }
                        Err(e) => self.notify(NoticeKind::Error, e),
                    }
                }
                Msg::Coords {
                    dataset,
                    var,
                    coords,
                } => {
                    if let Some(p) = &mut self.plot
                        && p.dataset == dataset
                        && p.var.path == var
                    {
                        p.coords = coords;
                        p.coords_loaded = true;
                        // Aspect and orientation depend on coordinates.
                        p.needs_fit = true;
                    }
                }
                Msg::Slice { key, result } => {
                    let max_side = self.max_texture.min(8192) as usize;
                    let mut failure = None;
                    let Some(p) = &mut self.plot else { continue };
                    if p.pending.as_ref().is_some_and(|pd| pd.key == key) {
                        p.pending = None;
                    }
                    if p.slice_key(max_side) != key {
                        continue; // stale
                    }
                    match result {
                        Ok((mut data, read_ms)) => {
                            self.grid_version += 1;
                            if let SliceData::D2(s) = &mut data {
                                s.grid.version = self.grid_version;
                            }
                            p.error = None;
                            p.loaded = Some(Loaded { key, data, read_ms });
                        }
                        Err(e) => {
                            p.error = Some(e.clone());
                            failure = Some(format!("Reading {}: {e}", p.var.name));
                        }
                    }
                    if let Some(f) = failure {
                        self.notify(NoticeKind::Error, f);
                    }
                }
            }
        }
        while let Ok(paths) = self.dialog_rx.try_recv() {
            for p in paths {
                self.open_path(p);
            }
        }
    }

    /// Start a read if the plot shows something not yet loaded or loading.
    fn request_slice(&mut self) {
        let max_side = self.max_texture.min(8192) as usize;
        let Some(p) = &mut self.plot else { return };
        let key = p.slice_key(max_side);
        if p.loaded.as_ref().is_some_and(|l| l.key == key)
            || p.pending.as_ref().is_some_and(|pd| pd.key == key)
        {
            return;
        }
        if let Some(old) = p.pending.take() {
            old.cancel.cancel();
        }
        let Some(ds) = self.datasets.iter().find(|d| d.id == p.dataset) else {
            return;
        };
        let source = ds.source.clone();
        let var = p.var.clone();
        let cancel = CancelToken::new();
        p.pending = Some(Pending {
            key: key.clone(),
            cancel: cancel.clone(),
            started: Instant::now(),
        });
        self.jobs.spawn(move || {
            let t0 = Instant::now();
            match state::read_slice(source.as_ref(), &var, &key, &cancel) {
                Err(e) if e.is_cancelled() => None,
                result => Some(Msg::Slice {
                    key,
                    result: result
                        .map(|d| (d, t0.elapsed().as_secs_f64() * 1000.0))
                        .map_err(|e| e.to_string()),
                }),
            }
        });
    }

    /// Resolve the color range from the limits mode and the loaded slice.
    pub(crate) fn update_range(&mut self) {
        let Some(p) = &mut self.plot else { return };
        let Some(l) = &p.loaded else { return };
        let st = l.data.stats();
        let (mut lo, mut hi) = match p.color.limits {
            LimitsMode::Manual => p.color.manual,
            LimitsMode::Robust => match &l.data {
                SliceData::D2(s) => s.robust.unwrap_or((st.min, st.max)),
                SliceData::D1(_) => (st.min, st.max),
            },
            LimitsMode::Auto => (st.min, st.max),
        };
        if p.color.symmetric && p.color.limits != LimitsMode::Manual {
            let m = lo.abs().max(hi.abs());
            (lo, hi) = (-m, m);
        }
        if !lo.is_finite() || !hi.is_finite() {
            (lo, hi) = (0.0, 1.0);
        }
        if lo == hi {
            let d = if lo == 0.0 { 1.0 } else { lo.abs() * 0.01 };
            (lo, hi) = (lo - d, hi + d);
        }
        p.range = (lo, hi);
        if p.color.limits != LimitsMode::Manual {
            p.color.manual = (lo, hi);
        }
    }

    /// Step a free dimension by `delta`, clamped.
    pub(crate) fn step_dim(&mut self, dim: usize, delta: i64) {
        if let Some(p) = &mut self.plot {
            let n = p.var.dims[dim].len as i64;
            let i = (p.indices[dim] as i64 + delta).clamp(0, (n - 1).max(0));
            p.indices[dim] = i as usize;
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        });
        for p in dropped {
            self.open_path(p);
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        use egui::{Key, KeyboardShortcut, Modifiers};
        let open = KeyboardShortcut::new(Modifiers::COMMAND, Key::O);
        if ctx.input_mut(|i| i.consume_shortcut(&open)) {
            self.open_dialog(ctx);
        }
        // Plain keys only when no text field has focus.
        if ctx.text_edit_focused() {
            return;
        }
        let (left, right, up, down, home, end, reset) = ctx.input(|i| {
            (
                i.key_pressed(Key::ArrowLeft),
                i.key_pressed(Key::ArrowRight),
                i.key_pressed(Key::ArrowUp),
                i.key_pressed(Key::ArrowDown),
                i.key_pressed(Key::Home),
                i.key_pressed(Key::End),
                i.key_pressed(Key::R),
            )
        });
        let Some(p) = &self.plot else { return };
        if left || right || up || down || home || end {
            // The plot takes the arrows; egui would otherwise move focus.
            ctx.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
            });
        }
        let anim = p.animation_dim();
        let second = p
            .free_dims()
            .into_iter()
            .find(|d| Some(*d) != anim && p.var.dims[*d].len > 1);
        if let Some(d) = anim {
            let n = p.var.dims[d].len as i64;
            if left {
                self.step_dim(d, -1);
            }
            if right {
                self.step_dim(d, 1);
            }
            if home {
                self.step_dim(d, -n);
            }
            if end {
                self.step_dim(d, n);
            }
        }
        if let Some(d) = second {
            if up {
                self.step_dim(d, 1);
            }
            if down {
                self.step_dim(d, -1);
            }
        }
        if reset && let Some(p) = &mut self.plot {
            p.needs_fit = true;
        }
    }
}

/// `lat_bnds`-style variables named by some coordinate's `bounds` attribute.
fn is_bounds_var(meta: &DatasetMeta, v: &Variable) -> bool {
    meta.all_variables()
        .any(|c| c.attr_str("bounds") == Some(v.name.as_str()))
}

impl eframe::App for GridscopeApp {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, SETTINGS_KEY, &self.settings);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let started = Instant::now();

        self.handle_messages();
        self.handle_dropped_files(&ctx);
        self.handle_shortcuts(&ctx);
        self.request_slice();
        self.update_range();
        self.notices.retain(|n| n.at.elapsed().as_secs_f32() < 6.0);
        if !self.notices.is_empty() || self.jobs.busy() > 0 {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        ui::show(self, ui);
        self.sync_title(&ctx);
        let ms = started.elapsed().as_secs_f32() * 1000.0;
        self.frame_ms = if self.frame_ms == 0.0 {
            ms
        } else {
            self.frame_ms * 0.9 + ms * 0.1
        };
        self.last_frame = started;
    }
}

impl GridscopeApp {
    fn sync_title(&mut self, ctx: &egui::Context) {
        let title = match &self.plot {
            Some(p) => {
                let file = self
                    .dataset(p.dataset)
                    .map(|d| d.display_name())
                    .unwrap_or_default();
                format!("{} — {file} — Gridscope", p.var.name)
            }
            None => "Gridscope".to_string(),
        };
        if self.window_title != title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.window_title = title;
        }
    }
}

/// Native window options shared by the desktop binary.
#[cfg(not(target_arch = "wasm32"))]
pub fn native_options() -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Gridscope")
            .with_inner_size([1400.0, 880.0])
            .with_min_inner_size([720.0, 480.0])
            .with_drag_and_drop(true),
        ..Default::default()
    }
}

/// Keep `Arc` in the public API surface used by the desktop crate.
pub type Shared<T> = Arc<T>;
