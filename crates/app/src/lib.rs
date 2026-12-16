//! FirstLook's user interface. The UI reaches data only through
//! [`firstlook_core::DataSource`], so local files, remote agents and the
//! browser all look the same from here.

pub mod annotations;
mod derive;
#[cfg(not(target_arch = "wasm32"))]
pub mod export;
pub mod figure;
pub mod icons;
pub mod jobs;
pub mod mesh_pane;
pub mod panes;
mod python_code;
#[cfg(not(target_arch = "wasm32"))]
pub mod remote;
#[cfg(not(target_arch = "wasm32"))]
mod remote_app;
mod save_derived;
pub mod scene;
pub mod state;
pub mod theme;
pub mod tilestore;
mod ui;
mod undo;
pub mod view;
mod view_link;
#[cfg(target_arch = "wasm32")]
pub mod web_server;

use egui_tiles::LinearDir;
use firstlook_core::cf::{AxisKind, CfTime, VarCf};
use firstlook_core::coords::{Coord, read_coord};
use firstlook_core::tiles::{Tile, TileKey};
use firstlook_core::{CancelToken, DataSource, DatasetMeta, SharedSource, Variable};
use firstlook_render::{ColormapRegistry, HeatmapRenderer};
use jobs::Jobs;
use panes::{
    AreaMarker, MapPane, Marker, Pane, PaneEntry, PaneId, Series, SeriesKey, SeriesKind,
    SeriesState,
};
use serde::{Deserialize, Serialize};
use state::{DatasetId, OpenDataset};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use tilestore::{TileRequest, TileStore};
use web_time::Instant;

pub use firstlook_core::VERSION;

/// Persisted user preferences.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub recent: Vec<String>,
    /// Figure styles saved by the user (name, style).
    pub figure_styles: Vec<(String, figure::FigStyle)>,
    pub dark: bool,
    pub show_hover_card: bool,
    pub show_grid: bool,
    /// Block cache budget in MiB.
    pub cache_mb: usize,
    /// Animation speed (steps per second) and whether it loops.
    pub play_fps: f32,
    pub play_loop: bool,
    /// Side panels shown (Data on the left, plot controls on the right).
    pub show_data: bool,
    pub show_controls: bool,
    /// Remote connections used before (connect dialog, ssh:// URLs).
    #[cfg(not(target_arch = "wasm32"))]
    pub remote_profiles: Vec<remote::RemoteProfile>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            recent: Vec::new(),
            figure_styles: Vec::new(),
            dark: true,
            show_hover_card: true,
            show_grid: true,
            cache_mb: 1024,
            play_fps: 6.0,
            play_loop: true,
            show_data: true,
            show_controls: true,
            #[cfg(not(target_arch = "wasm32"))]
            remote_profiles: Vec::new(),
        }
    }
}

const SETTINGS_KEY: &str = "firstlook-settings";
/// The view open when FirstLook last closed (JSON), offered on the start page.
const SESSION_KEY: &str = "firstlook-session";
const MAX_RECENT: usize = 12;
/// Why FirstLook's own file browser is shown.
#[cfg(not(target_arch = "wasm32"))]
const NO_SYSTEM_DIALOG: &str = "The system file dialog is not available here (it needs a desktop session with a file-chooser portal, or zenity), so FirstLook's own is shown.";
#[cfg(not(target_arch = "wasm32"))]
const SYSTEM_DIALOG_FAILED: &str = "The system file dialog did not open (no file-chooser portal or zenity was found), so FirstLook's own is shown.";

/// What a save dialog's path is for.
#[derive(Debug, Clone)]
pub(crate) enum SaveKind {
    View,
    #[cfg(not(target_arch = "wasm32"))]
    Image {
        target: export::Target,
        format: export::ImageFormat,
    },
    #[cfg(not(target_arch = "wasm32"))]
    Animation {
        target: export::Target,
        pane: PaneId,
        dim: usize,
        steps: Vec<usize>,
        /// Turn a 3-D pane's camera once around instead of stepping `dim`.
        orbit: bool,
        format: export::anim::AnimFormat,
        fps: f32,
        colors: export::AnimColors,
    },
    #[cfg(not(target_arch = "wasm32"))]
    Data {
        pane: PaneId,
        format: export::DataFormat,
    },
    #[cfg(not(target_arch = "wasm32"))]
    Figure {
        format: figure::render::FigFormat,
    },
    /// The figure itself (layout, styles, data references).
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    FigureFile,
}

/// Viewing data, or composing a figure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    #[default]
    View,
    Figure,
}

/// An animation along a pane's stepping dimension.
#[derive(Debug, Clone, Copy)]
pub struct Playback {
    pub pane: PaneId,
    pub dim: usize,
    pub last_step: Instant,
    /// Waiting for the next step to finish loading.
    pub buffering: bool,
}

/// Steps prefetched ahead while playing: more for remote data, where each
/// step costs round trips.
pub const PREFETCH_LOCAL: usize = 8;
pub const PREFETCH_REMOTE: usize = 24;

/// The most memory for 3-D steps kept and read ahead (each volume step is
/// at most 12 M voxels, 48 MB).
pub const SCENE_CACHE_BYTES: usize = 1 << 30;
/// 3-D steps read ahead while a pane is shown (more while playing).
pub const SCENE_AHEAD: usize = 2;
/// The most a single read may take to keep a whole chunk's steps.
pub const SCENE_AROUND_BYTES: usize = 512 << 20;

/// Messages from background jobs.
pub enum Msg {
    /// The paths `firstlook serve` shares (in the browser).
    #[cfg(target_arch = "wasm32")]
    WebRoots(Result<Vec<firstlook_protocol::DirEntry>, String>),
    /// A served directory's entries (in the browser).
    #[cfg(target_arch = "wasm32")]
    WebDir(Result<(String, Vec<firstlook_protocol::DirEntry>), String>),
    /// Python for derived variables a pane's script reads, fetched for
    /// "Copy as Python".
    PythonCode {
        pane: PaneId,
        codes: Vec<(
            python_code::CodeKey,
            Result<firstlook_core::analysis::PythonCode, String>,
        )>,
    },
    Opened {
        path: PathBuf,
        result: Result<(SharedSource, f64), String>,
    },
    Coords {
        pane: PaneId,
        var: String,
        coords: Vec<Coord>,
    },
    #[cfg(not(target_arch = "wasm32"))]
    Dir {
        conn: u64,
        result: Result<(String, Vec<firstlook_protocol::DirEntry>), String>,
    },
    Tile {
        key: TileKey,
        /// The request (see [`tilestore::TileStore::start`]).
        id: u64,
        result: Result<(Tile, f64), String>,
    },
    /// A grid's geometry (shared by panes of the same grid).
    MeshGeom {
        key: String,
        result: Result<std::sync::Arc<mesh_pane::MeshGeom>, String>,
    },
    /// One plane of values for a mesh pane.
    MeshValues {
        pane: PaneId,
        key: String,
        result: Result<mesh_pane::MeshStep, String>,
    },
    /// Data for a 3-D pane.
    Scene {
        pane: PaneId,
        /// The keys of the steps read, in step order.
        keys: Vec<String>,
        result: Result<Vec<scene::SceneStep>, String>,
    },
    /// A derived variable was defined (or failed to be).
    Defined {
        dataset: DatasetId,
        result: Result<firstlook_core::Variable, String>,
    },
    /// An export finished (the path written, or an error).
    Exported { result: Result<String, String> },
    /// A view's files are open and its derived variables defined.
    ViewReady {
        datasets: Vec<DatasetId>,
        errors: Vec<String>,
    },
    /// A section along a drawn line was defined, from map pane `from` at
    /// the given (dimension, index) steps.
    SectionDefined {
        dataset: DatasetId,
        from: PaneId,
        steps: Vec<(String, usize)>,
        result: Result<firstlook_core::Variable, String>,
    },
    Removed {
        dataset: DatasetId,
        path: String,
        result: Result<(), String>,
    },
    /// The planet radius of a file's derived variables was set.
    RadiusSet {
        dataset: DatasetId,
        result: Result<(), String>,
    },
    /// A derived variable was given a new definition: the variable and the
    /// paths whose values may have changed.
    Redefined {
        dataset: DatasetId,
        path: String,
        result: Result<(firstlook_core::Variable, Vec<String>), String>,
    },
    Series {
        pane: PaneId,
        series: u64,
        key: SeriesKey,
        result: Result<(Vec<f32>, Vec<Coord>, f64), String>,
    },
}

/// A plot type to switch a pane to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PlotAs {
    Heatmap,
    Line,
    Globe,
    /// The globe with every z level, as a shell of layers (a volume).
    GlobeShell,
    Scene(scene::SceneKind),
}

/// Things panes and panels ask the app to do (applied after drawing).
pub enum Action {
    Focus(PaneId),
    /// Set the planet radius (m) a file's derived variables use.
    SetRadius {
        dataset: DatasetId,
        radius: f64,
    },
    /// Copy Python (netCDF4) that reads what the pane shows.
    CopyPython(PaneId),
    Pick {
        pane: PaneId,
        ix: usize,
        iy: usize,
    },
    /// A line plot of a map's variable along dimension `along`, through
    /// cell (ix, iy) at the map's other steps.
    ProfileAt {
        pane: PaneId,
        along: usize,
        ix: usize,
        iy: usize,
    },
    /// Open the plane at the crop of a 3-D view as a heatmap: `axis` is the
    /// fixed one (0 east, 1 north, 2 up).
    OpenSlice {
        pane: PaneId,
        axis: usize,
    },
    Area {
        pane: PaneId,
        x: (usize, usize),
        y: (usize, usize),
    },
    /// A polygon drawn on a map (source index space): its mean over time.
    AreaPolygon {
        pane: PaneId,
        poly: Vec<[f64; 2]>,
    },
    /// A line drawn on a map (source index space): values along it.
    Transect {
        pane: PaneId,
        a: [f64; 2],
        b: [f64; 2],
    },
    /// A click on a line pane's x axis: move linked panes there.
    JumpTo {
        pane: PaneId,
        x: f64,
        time: Option<CfTime>,
        /// The dimension along the line plot's x axis (e.g. a level), which
        /// a non-time jump moves in the linked panes that have it.
        along: Option<String>,
    },
    SetIndex {
        pane: PaneId,
        dim: usize,
        index: usize,
    },
    Split {
        pane: PaneId,
        dir: LinearDir,
    },
    Close(PaneId),
    /// Show a map pane's variable as a surface, volume or point cloud.
    ToScene(PaneId, scene::SceneKind),
    /// Back from a 3-D view to a map.
    ToMap(PaneId),
    /// A flat map that is not on longitude/latitude, onto a globe (by its
    /// grid mapping, or stretched over the sphere).
    ToGlobe(PaneId),
    /// Show the pane's variable as another plot type (from any type).
    PlotAs(PaneId, PlotAs),
    /// A click on a cell of a curvilinear/unstructured map.
    PickCell {
        pane: PaneId,
        cell: usize,
    },
    /// A box or polygon (projection-plane corners) on a mesh: the mean
    /// over the cells whose centres are inside.
    MeshArea {
        pane: PaneId,
        poly: Vec<[f64; 2]>,
        boxed: bool,
    },
    /// A line (longitude/latitude ends) on a mesh: values along it.
    MeshLine {
        pane: PaneId,
        a: [f64; 2],
        b: [f64; 2],
    },
    ToggleLink(PaneId),
    /// Show only this pane (or restore the layout if it already is).
    Maximize(PaneId),
    /// Copy a pane into the figure.
    /// A 3-D pane with "Link view" on moved its camera: the others follow.
    SyncCamera(PaneId),
    /// A pane with "Link view" on was panned or zoomed (`true`: back to
    /// its automatic fit); other linked flat panes follow.
    SyncView(PaneId, bool),
    /// "Link view" was just turned on: take the view of a pane already
    /// linked, if there is one.
    AdoptView(PaneId),
    /// Copy a pane into a figure tab (`None`: a new tab).
    SendToFigure(PaneId, Option<usize>),
    /// Add an annotation (drawn with the pen tool).
    AddAnnotation(annotations::Shape),
    RemoveSeries {
        pane: PaneId,
        series: u64,
    },
}

/// Where a variable chosen in the data tree goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Focused,
    NewPane(LinearDir),
    AddSeries,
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

pub struct FirstLookApp {
    pub(crate) datasets: Vec<OpenDataset>,
    next_id: u64,
    pub(crate) tree: egui_tiles::Tree<PaneId>,
    /// The pane shown alone (others hidden), if any.
    pub(crate) maximized: Option<PaneId>,
    /// Shapes drawn over every map and 3-D view.
    pub(crate) annotations: Vec<annotations::Annotation>,
    /// A view being restored (waiting for its files).
    pub(crate) pending_view: Option<view::PendingView>,
    /// The view open when FirstLook last closed, until restored or replaced.
    pub(crate) last_session: Option<view::ViewState>,
    /// Whether a file has been open in this run (from then on the session
    /// saved is this run's, even when everything is closed again).
    pub(crate) session_started: bool,
    /// Undo histories of View and Figure mode, and when they were checked.
    pub(crate) view_history: undo::History<view::ViewState>,
    pub(crate) figure_history: undo::History<figure::file::FigureFile>,
    /// Figure tabs; the active one is `figure` (index `figure_tab`).
    pub(crate) figure_tabs: Vec<figure::tabs::FigureTab>,
    pub(crate) figure_tab: usize,
    pub(crate) history_checked: f64,
    /// Where panes and the canvas were drawn last frame (for export).
    pub(crate) pane_rects: ui::layout::PaneRects,
    pub(crate) canvas_rect: Option<(egui::Rect, egui::LayerId)>,
    /// Drawing a clean frame for an export.
    pub(crate) exporting: bool,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) export_dialog: Option<export::ExportDialog>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) capture: Option<export::Capture>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) last_export: export::ExportDialog,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) anim_capture: Option<export::AnimCapture>,
    /// The mode of the last frame (to notice switches).
    last_mode: Mode,
    /// For a figure map panel, the line panel its time series go to.
    figure_lines: HashMap<PaneId, PaneId>,
    /// Recently read 3-D steps (and steps read ahead), for every 3-D pane.
    pub(crate) scene_cache: scene::SceneCache,
    /// 3-D reads in flight.
    scene_jobs: Vec<scene::SceneJob>,
    /// Recently read mesh planes (and planes read ahead).
    pub(crate) mesh_steps: scene::StepCache<mesh_pane::MeshStep>,
    /// Mesh value reads in flight.
    mesh_jobs: Vec<scene::SceneJob>,
    /// In the browser: the server the page came from.
    #[cfg(target_arch = "wasm32")]
    pub(crate) web: Option<web_server::WebServer>,
    pub(crate) mode: Mode,
    pub(crate) figure: figure::ui::FigureEditor,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fig_dialog: Option<figure::render::FigFormat>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fig_export: Option<figure::render::FigExport>,
    /// Paths chosen in save dialogs, and what to save there.
    save_rx: std::sync::mpsc::Receiver<(SaveKind, PathBuf)>,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    save_tx: std::sync::mpsc::Sender<(SaveKind, PathBuf)>,
    pub(crate) panes: HashMap<PaneId, PaneEntry>,
    next_pane: PaneId,
    next_series: u64,
    pub(crate) focused: Option<PaneId>,
    pub(crate) store: TileStore,
    /// Tree selection for the details pane: (dataset, variable path or "").
    pub(crate) selected: Option<(DatasetId, String)>,
    jobs: Jobs<Msg>,
    tile_jobs: Jobs<Msg>,
    /// Tile requests in flight for local files (one per worker thread).
    tile_slots: usize,
    dialog_rx: std::sync::mpsc::Receiver<Vec<PathBuf>>,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    dialog_tx: std::sync::mpsc::Sender<Vec<PathBuf>>,
    /// FirstLook's own file browser, where the system dialog cannot open.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) file_browser: Option<ui::file_browser::FileBrowser>,
    /// The folder last chosen in it.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) last_dir: Option<PathBuf>,
    /// Dialog threads whose system dialog did not open ask for it here.
    #[cfg(not(target_arch = "wasm32"))]
    browse_rx: std::sync::mpsc::Receiver<ui::file_browser::Request>,
    #[cfg(not(target_arch = "wasm32"))]
    browse_tx: std::sync::mpsc::Sender<ui::file_browser::Request>,
    pub(crate) settings: Settings,
    pub(crate) colormaps: ColormapRegistry,
    pub(crate) notices: Vec<Notice>,
    pub(crate) search: String,
    pub(crate) path_input: String,
    pub(crate) show_about: bool,
    /// The Derive dialog, when open.
    pub(crate) derive: Option<derive::DeriveForm>,
    /// The "Save to new file" dialog, when open.
    pub(crate) save_dialog: Option<save_derived::SaveDialog>,
    /// A derived variable being saved to a new file.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) save_job: Option<save_derived::SaveJob>,
    pub(crate) picker: Option<PaneId>,
    /// Animation in progress.
    pub(crate) playback: Option<Playback>,
    /// Geometries of curvilinear/unstructured grids, by grid.
    pub(crate) mesh_cache: HashMap<String, std::sync::Arc<mesh_pane::MeshGeom>>,
    mesh_loading: std::collections::HashSet<String>,
    pub(crate) hover: Option<HoverReadout>,
    /// The pointer over a linked pane, marked on the others.
    pub(crate) pointer: Option<ui::pointer::Pointer>,
    /// Python for derived variables, fetched for "Copy as Python".
    pub(crate) python_cache: HashMap<python_code::CodeKey, firstlook_core::analysis::PythonCode>,
    /// Scripts ask the sources directly (tests) rather than fetching first.
    pub(crate) python_blocking: bool,
    /// Code a script needed and the cache did not have.
    pub(crate) python_missing: std::cell::RefCell<Vec<(python_code::CodeKey, SharedSource)>>,
    pub(crate) opening: Vec<PathBuf>,
    pub(crate) frame_ms: f32,
    pub(crate) has_gpu: bool,
    pub(crate) actions: Vec<Action>,
    pub(crate) requests: Vec<TileRequest>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) remotes: Vec<Arc<remote::RemoteConn>>,
    #[cfg(not(target_arch = "wasm32"))]
    next_conn: u64,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) connect_form: remote::RemoteProfile,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) show_connect: bool,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) browser: Option<ui::remote_ui::Browser>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) ssh_aliases: Vec<String>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) pending_remote_open: Option<(String, String)>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) browsed: Vec<u64>,
    /// Connections that were up last frame (to see them come back).
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) connected: std::collections::HashSet<u64>,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(crate) egui_ctx: egui::Context,
    window_title: String,
}

impl FirstLookApp {
    /// Create the app; `paths` are opened at startup (command line).
    pub fn new(cc: &eframe::CreationContext<'_>, paths: Vec<PathBuf>) -> Self {
        Self::with_cache(cc, paths, None)
    }

    /// Like [`Self::new`], with an optional block-cache size override (MiB).
    /// In the browser: the app, connected to the `firstlook serve` at
    /// `ws_url` (`ws://host:port/TOKEN/ws`); `host` names it in the UI.
    #[cfg(target_arch = "wasm32")]
    pub fn for_server(cc: &eframe::CreationContext<'_>, ws_url: String, host: String) -> Self {
        let mut app = Self::with_cache(cc, vec![], None);
        app.web = Some(web_server::WebServer::new(ws_url, host));
        app.web_connect();
        app
    }

    pub fn with_cache(
        cc: &eframe::CreationContext<'_>,
        paths: Vec<PathBuf>,
        cache_mb: Option<usize>,
    ) -> Self {
        theme::install(&cc.egui_ctx);
        let mut settings: Settings = cc
            .storage
            .and_then(|s| eframe::get_value(s, SETTINGS_KEY))
            .unwrap_or_default();
        if let Some(mb) = cache_mb {
            settings.cache_mb = mb;
        }
        settings.cache_mb = settings.cache_mb.clamp(64, 1 << 20);
        cc.egui_ctx.set_theme(if settings.dark {
            egui::Theme::Dark
        } else {
            egui::Theme::Light
        });
        let colormaps = ColormapRegistry::builtin();
        let mut has_gpu = false;
        if let Some(rs) = cc.wgpu_render_state.as_ref() {
            HeatmapRenderer::install(rs, &colormaps);
            firstlook_render::SceneRenderer::install(rs, &colormaps);
            firstlook_render::MeshRenderer::install(rs, &colormaps);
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
        #[cfg(not(target_arch = "wasm32"))]
        let (browse_tx, browse_rx) = std::sync::mpsc::channel();
        let (save_tx, save_rx) = std::sync::mpsc::channel();
        let mut store = TileStore::new(settings.cache_mb << 20);
        store.set_tile_budget(tile_cache_bytes(settings.cache_mb));
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(2, 6);
        let mut app = FirstLookApp {
            datasets: Vec::new(),
            next_id: 1,
            tree: egui_tiles::Tree::empty(egui::Id::unique("firstlook_panes")),
            maximized: None,
            annotations: Vec::new(),
            pending_view: None,
            last_session: cc
                .storage
                .and_then(|s| s.get_string(SESSION_KEY))
                .filter(|t| !t.is_empty())
                .and_then(|t| view::ViewState::from_json(&t).ok())
                .filter(|v| !v.datasets.is_empty()),
            session_started: false,
            view_history: Default::default(),
            figure_history: Default::default(),
            figure_tabs: vec![figure::tabs::FigureTab::new("Figure 1".into())],
            figure_tab: 0,
            history_checked: f64::NEG_INFINITY,
            pane_rects: Default::default(),
            canvas_rect: None,
            exporting: false,
            #[cfg(not(target_arch = "wasm32"))]
            export_dialog: None,
            #[cfg(not(target_arch = "wasm32"))]
            capture: None,
            #[cfg(not(target_arch = "wasm32"))]
            last_export: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            anim_capture: None,
            last_mode: Mode::View,
            figure_lines: HashMap::new(),
            scene_cache: scene::SceneCache::new(scene_cache_bytes(settings.cache_mb)),
            scene_jobs: Vec::new(),
            mesh_steps: scene::StepCache::new(scene_cache_bytes(settings.cache_mb) / 4),
            mesh_jobs: Vec::new(),
            #[cfg(target_arch = "wasm32")]
            web: None,
            mode: Mode::View,
            figure: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            fig_dialog: None,
            #[cfg(not(target_arch = "wasm32"))]
            fig_export: None,
            save_rx,
            save_tx,
            panes: HashMap::new(),
            next_pane: 1,
            next_series: 1,
            focused: None,
            store,
            selected: None,
            jobs: Jobs::new(cc.egui_ctx.clone(), 3),
            // Remote tiles mostly wait on the network, so extra threads let
            // more requests be in flight when a remote file is open.
            tile_jobs: Jobs::new(cc.egui_ctx.clone(), workers + REMOTE_EXTRA_TILES),
            tile_slots: workers,
            dialog_rx,
            dialog_tx,
            #[cfg(not(target_arch = "wasm32"))]
            file_browser: None,
            #[cfg(not(target_arch = "wasm32"))]
            last_dir: None,
            #[cfg(not(target_arch = "wasm32"))]
            browse_rx,
            #[cfg(not(target_arch = "wasm32"))]
            browse_tx,
            settings,
            colormaps,
            notices: Vec::new(),
            search: String::new(),
            path_input: String::new(),
            show_about: false,
            derive: None,
            save_dialog: None,
            #[cfg(not(target_arch = "wasm32"))]
            save_job: None,
            picker: None,
            playback: None,
            mesh_cache: HashMap::new(),
            mesh_loading: Default::default(),
            hover: None,
            pointer: None,
            python_cache: HashMap::new(),
            python_blocking: true,
            python_missing: Default::default(),
            opening: Vec::new(),
            frame_ms: 0.0,
            has_gpu,
            actions: Vec::new(),
            requests: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            remotes: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            next_conn: 1,
            #[cfg(not(target_arch = "wasm32"))]
            connect_form: Default::default(),
            #[cfg(not(target_arch = "wasm32"))]
            show_connect: false,
            #[cfg(not(target_arch = "wasm32"))]
            browser: None,
            #[cfg(not(target_arch = "wasm32"))]
            ssh_aliases: firstlook_remote::ssh::config::aliases(
                &firstlook_remote::ssh::config::load_user_config(),
            ),
            #[cfg(not(target_arch = "wasm32"))]
            pending_remote_open: None,
            #[cfg(not(target_arch = "wasm32"))]
            browsed: Vec::new(),
            #[cfg(not(target_arch = "wasm32"))]
            connected: Default::default(),
            egui_ctx: cc.egui_ctx.clone(),
            window_title: String::new(),
        };
        app.store.max_in_flight = workers;
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(p) = app.settings.remote_profiles.first() {
            app.connect_form = p.clone();
        }
        let first = app.add_pane(Pane::Empty);
        app.tree.root = Some(app.tree.tiles.insert_pane(first));
        app.focused = Some(first);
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

    fn add_pane(&mut self, pane: Pane) -> PaneId {
        // Panes made for the figure leave the View's layout alone.
        if self.mode == Mode::View {
            self.unmaximize();
        }
        let id = self.next_pane;
        self.next_pane += 1;
        self.panes.insert(
            id,
            PaneEntry {
                pane,
                linked: true,
                adopt_time: None,
            },
        );
        id
    }

    /// A pane for a figure panel: never linked to the View's panes.
    pub(crate) fn add_figure_pane(&mut self, pane: Pane) -> PaneId {
        let id = self.add_pane(pane);
        if let Some(e) = self.panes.get_mut(&id) {
            e.linked = false;
        }
        id
    }

    pub(crate) fn focused_pane(&self) -> Option<&PaneEntry> {
        self.focused.and_then(|f| self.panes.get(&f))
    }

    // ------------------------------------------------------------------
    // Files

    /// Open a local file in the background (or a view: a
    /// `firstlook://view/…` link or a `.firstlook` file).
    pub fn open_path(&mut self, path: PathBuf) {
        let text = path.to_string_lossy().into_owned();
        if view::is_view(&text) {
            self.open_view_text(&text);
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if figure::file::is_figure(&text) {
            match std::fs::read_to_string(&path) {
                Ok(t) => self.open_figure_text(&t),
                Err(e) => self.notify(NoticeKind::Error, format!("{text}: {e}")),
            }
            return;
        }
        if self.opening.contains(&path) {
            return;
        }
        if let Some(ds) = self.datasets.iter().find(|d| match d.source.location() {
            firstlook_core::Location::Local(p) => p == &path,
            _ => false,
        }) {
            self.selected = Some((ds.id, String::new()));
            return;
        }
        // In the browser every file is on the server the page came from
        // (an ssh://host/path from a view or Recent names a path there).
        #[cfg(target_arch = "wasm32")]
        if self.web.is_some() {
            let p = match text.strip_prefix("ssh://") {
                Some(rest) => rest
                    .find('/')
                    .map(|i| rest[i..].to_string())
                    .unwrap_or_default(),
                None => text.clone(),
            };
            self.web_open(p);
            return;
        }
        if path.to_string_lossy().starts_with("ssh://") {
            #[cfg(not(target_arch = "wasm32"))]
            self.open_ssh_url(&path.to_string_lossy());
            return;
        }
        self.opening.push(path.clone());
        let blocks = self.store.blocks.clone();
        self.jobs.spawn(move || {
            let t0 = Instant::now();
            // Derived variables are added on top of the file; differences
            // against other files open them by path.
            // A relative path is relative to this file's folder.
            let dir = path.parent().map(|d| d.to_path_buf()).unwrap_or_default();
            let resolver: firstlook_core::analysis::Resolver =
                Arc::new(move |p: &str| firstlook_core::open::open_path(&dir.join(p)));
            let result = firstlook_core::open::open_path(&path)
                .map(|s| -> SharedSource {
                    Arc::new(firstlook_core::analysis::DerivedSource::new(
                        s,
                        blocks.clone(),
                        Some(resolver),
                    ))
                })
                .map(|s| (s, t0.elapsed().as_secs_f64() * 1000.0))
                .map_err(|e| e.to_string());
            Some(Msg::Opened {
                path: path.clone(),
                result,
            })
        });
    }

    /// Show the native file dialog (on its own thread; never blocks the UI).
    pub(crate) fn open_dialog(&mut self, ctx: &egui::Context) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            use ui::file_browser::{BrowseFor, Request};
            let title = "Open NetCDF or HDF5 files";
            if !ui::file_browser::system_dialog_available() {
                self.browse(Request {
                    what: BrowseFor::Open,
                    title: title.into(),
                    name: String::new(),
                    why: NO_SYSTEM_DIALOG.into(),
                });
                return;
            }
            let tx = self.dialog_tx.clone();
            let browse = self.browse_tx.clone();
            let ctx = ctx.clone();
            let spawned = std::thread::Builder::new()
                .name("file-dialog".into())
                .spawn(move || {
                    let start = std::time::Instant::now();
                    let picked = rfd::FileDialog::new()
                        .set_title("Open NetCDF or HDF5 files")
                        .add_filter("NetCDF / HDF5", firstlook_core::open::EXTENSIONS)
                        .add_filter("FirstLook view", &[view::FILE_EXTENSION])
                        .add_filter("FirstLook figure", &[figure::file::FIGURE_EXTENSION])
                        .add_filter("All files", &["*"])
                        .pick_files();
                    if let Some(paths) = picked {
                        let _ = tx.send(paths);
                    } else if start.elapsed() < ui::file_browser::TOO_QUICK {
                        let _ = browse.send(Request {
                            what: BrowseFor::Open,
                            title: title.into(),
                            name: String::new(),
                            why: SYSTEM_DIALOG_FAILED.into(),
                        });
                    }
                    ctx.request_repaint();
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

    /// Pick a folder whose files open joined as one dataset.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn open_folder_dialog(&mut self, ctx: &egui::Context) {
        {
            use ui::file_browser::{BrowseFor, Request};
            let title = "Open a folder of files as one dataset";
            if !ui::file_browser::system_dialog_available() {
                self.browse(Request {
                    what: BrowseFor::Folder,
                    title: title.into(),
                    name: String::new(),
                    why: NO_SYSTEM_DIALOG.into(),
                });
                return;
            }
            let tx = self.dialog_tx.clone();
            let browse = self.browse_tx.clone();
            let ctx = ctx.clone();
            let spawned = std::thread::Builder::new()
                .name("folder-dialog".into())
                .spawn(move || {
                    let start = std::time::Instant::now();
                    if let Some(dir) = rfd::FileDialog::new().set_title(title).pick_folder() {
                        let _ = tx.send(vec![dir]);
                    } else if start.elapsed() < ui::file_browser::TOO_QUICK {
                        let _ = browse.send(Request {
                            what: BrowseFor::Folder,
                            title: title.into(),
                            name: String::new(),
                            why: SYSTEM_DIALOG_FAILED.into(),
                        });
                    }
                    ctx.request_repaint();
                });
            if let Err(e) = spawned {
                self.notify(
                    NoticeKind::Error,
                    format!("Cannot show the folder dialog: {e}"),
                );
            }
        }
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
        if let Some(ds) = self.dataset(id) {
            let uid = ds.source.uid();
            self.store.drop_source(uid);
        }
        self.datasets.retain(|d| d.id != id);
        for e in self.panes.values_mut() {
            match &mut e.pane {
                Pane::Map(m) if m.dataset == id => e.pane = Pane::Empty,
                Pane::Line(l) => {
                    for s in &l.series {
                        if s.dataset == id
                            && let Some(SeriesState::Loading { cancel, .. }) = &s.state
                        {
                            cancel.cancel();
                        }
                    }
                    l.series.retain(|s| s.dataset != id);
                }
                _ => {}
            }
        }
        if self.selected.as_ref().is_some_and(|(d, _)| *d == id) {
            self.selected = None;
        }
    }

    /// The variable to show first: the largest-dimensional numeric data
    /// variable that is not a coordinate.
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

    // ------------------------------------------------------------------
    // Plotting

    /// Show a variable: in the focused pane, a new pane, or as a series.
    pub(crate) fn plot_variable(&mut self, dataset: DatasetId, var_path: &str, target: Target) {
        self.selected = Some((dataset, var_path.to_string()));
        let Some(ds) = self.dataset(dataset) else {
            return;
        };
        let meta = ds.meta.clone();
        let uid = ds.source.uid();
        let Some(var) = meta.variable(var_path).cloned() else {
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
        let two_d = var.dims.iter().filter(|d| d.len > 1).count() >= 2;
        let mesh = (target != Target::AddSeries)
            .then(|| firstlook_core::mesh::detect(&meta, &var))
            .flatten();
        let pane = if let Some(spec) = mesh {
            Some(Pane::Mesh(Box::new(mesh_pane::MeshPane::new(
                dataset, uid, &meta, &var, spec,
            ))))
        } else if target == Target::AddSeries || !two_d {
            None
        } else {
            let mut m = MapPane::new(dataset, uid, &meta, &var);
            // Keep color choices when switching between related variables.
            if let Some(Pane::Map(old)) = self.focused_pane().map(|e| &e.pane)
                && old.var.units() == var.units()
                && old.var.attr_str("standard_name") == var.attr_str("standard_name")
                && panes::is_signed(&old.var) == panes::is_signed(&var)
            {
                m.color = old.color.clone();
            }
            Some(Pane::Map(Box::new(m)))
        };
        // The date on screen now: the new pane opens there.
        let now = self.time_cursor();
        match (pane, target) {
            (Some(p), Target::Focused) => {
                let id = self.replace_focused(p);
                if let Some(e) = self.panes.get_mut(&id) {
                    e.adopt_time = now;
                }
                self.load_map_coords(id);
            }
            (Some(p), Target::NewPane(dir)) => {
                let id = self.add_pane(p);
                self.split_beside_focused(id, dir);
                self.focused = Some(id);
                if let Some(e) = self.panes.get_mut(&id) {
                    e.adopt_time = now;
                }
                self.load_map_coords(id);
            }
            (_, t) => {
                // 1-D (or forced) → a profile series in a line pane.
                let line = match t {
                    Target::AddSeries => self.line_pane_for(self.focused),
                    Target::NewPane(dir) => {
                        let id = self.add_pane(Pane::Line(Box::default()));
                        self.split_beside_focused(id, dir);
                        id
                    }
                    Target::Focused => match self.focused_pane().map(|e| &e.pane) {
                        Some(Pane::Line(_)) => self.focused.unwrap_or(0),
                        _ => self.replace_focused(Pane::Line(Box::default())),
                    },
                };
                let cf = VarCf::analyze(&meta, &var);
                let along = cf.suggest_line_dim().unwrap_or(0);
                let fixed = vec![0; var.ndim()];
                self.add_series(
                    line,
                    dataset,
                    &var,
                    cf,
                    along,
                    fixed,
                    SeriesKind::Profile,
                    var.name.clone(),
                );
                self.focused = Some(line);
            }
        }
    }

    /// Turn a map pane into a line pane showing the same variable as a profile.
    /// Replace a map pane with a 3-D view of the same variable and step.
    pub(crate) fn open_scene(&mut self, pane: PaneId, kind: scene::SceneKind) {
        let Some(Pane::Map(m)) = self.panes.get(&pane).map(|e| &e.pane) else {
            return;
        };
        let Some(ds) = self.dataset(m.dataset) else {
            return;
        };
        let mut s = scene::ScenePane::new(
            m.dataset,
            m.source_uid,
            &ds.meta,
            &m.var,
            kind,
            m.x_dim,
            m.y_dim,
            m.indices.clone(),
            m.color.clone(),
        );
        s.coords = m.coords.clone();
        s.coords_loaded = m.coords_loaded;
        if let Some(e) = self.panes.get_mut(&pane) {
            e.pane = Pane::Scene(Box::new(s));
        }
    }

    /// Open `var` as a point cloud in a new pane.
    pub(crate) fn open_points(&mut self, dataset: DatasetId, var_path: &str) {
        let Some(ds) = self.dataset(dataset) else {
            return;
        };
        let Some(var) = ds.meta.variable(var_path).cloned() else {
            return;
        };
        let meta = ds.meta.clone();
        let uid = ds.source.uid();
        let n = var.ndim();
        let s = scene::ScenePane::new(
            dataset,
            uid,
            &meta,
            &var,
            scene::SceneKind::Points,
            n.saturating_sub(1),
            n.saturating_sub(2),
            vec![0; n],
            Default::default(),
        );
        let id = self.add_pane(Pane::Scene(Box::new(s)));
        self.split_beside_focused(id, LinearDir::Horizontal);
        self.focused = Some(id);
    }

    /// Back from a 3-D view to a map of the same variable.
    pub(crate) fn scene_to_map(&mut self, pane: PaneId) {
        match self.panes.get(&pane).map(|e| &e.pane) {
            Some(Pane::Scene(s)) => {
                let (d, p) = (s.dataset, s.var.path.clone());
                // Keep what the 3-D view had: the steps (z level included),
                // the axes and the colors.
                let (indices, color, xd, yd) =
                    (s.indices.clone(), s.color.clone(), s.x_dim, s.y_dim);
                self.focused = Some(pane);
                self.plot_variable(d, &p, Target::Focused);
                if let Some(Pane::Map(m)) = self.panes.get_mut(&pane).map(|e| &mut e.pane)
                    && m.var.path == p
                {
                    if indices.len() == m.indices.len()
                        && indices.iter().zip(&m.var.dims).all(|(i, d)| *i < d.len)
                    {
                        m.indices = indices;
                    }
                    let n = m.var.ndim();
                    if xd < n && yd < n && xd != yd {
                        m.x_dim = xd;
                        m.y_dim = yd;
                    }
                    m.color = color;
                }
            }
            // A projected or wrapped grid's globe, back to its heatmap.
            Some(Pane::Mesh(m)) if m.spec.synth.is_some() => {
                let Some((xd, yd)) = m.spec.synth.as_ref().map(|s| s.dims()) else {
                    return;
                };
                let (d, uid, var) = (m.dataset, m.source_uid, m.var.clone());
                let (indices, color) = (m.indices.clone(), m.color.clone());
                let Some(meta) = self.dataset(d).map(|ds| ds.meta.clone()) else {
                    return;
                };
                let mut map = MapPane::new(d, uid, &meta, &var);
                map.x_dim = xd;
                map.y_dim = yd;
                if indices.len() == map.indices.len() {
                    map.indices = indices;
                }
                map.color = color;
                if let Some(e) = self.panes.get_mut(&pane) {
                    crate::cancel_pane(&e.pane);
                    e.pane = Pane::Map(Box::new(map));
                }
                self.focused = Some(pane);
                self.load_map_coords(pane);
            }
            _ => {}
        }
    }

    /// Bring back the view open when FirstLook last closed.
    pub(crate) fn restore_last_session(&mut self) {
        if let Some(v) = self.last_session.take() {
            self.apply_view(v);
        }
    }

    /// Show pane `pane`'s variable as `what`, whatever it shows now: a
    /// 3-D view or globe goes back through the heatmap when needed.
    pub(crate) fn plot_as(&mut self, pane: PaneId, what: PlotAs) {
        // A line plot: its first series' variable, as a heatmap first.
        if let Some(Pane::Line(l)) = self.panes.get(&pane).map(|e| &e.pane) {
            if what == PlotAs::Line {
                return;
            }
            let Some((d, path)) = l.primary().map(|s| (s.dataset, s.var.path.clone())) else {
                return;
            };
            self.focused = Some(pane);
            self.plot_variable(d, &path, Target::Focused);
            if what != PlotAs::Heatmap
                && !matches!(self.panes.get(&pane).map(|e| &e.pane), Some(Pane::Line(_)))
            {
                self.plot_as(pane, what);
            }
            return;
        }
        let Some((dataset, path)) = self.panes.get(&pane).and_then(|e| match &e.pane {
            Pane::Map(m) => Some((m.dataset, m.var.path.clone())),
            Pane::Scene(s) => Some((s.dataset, s.var.path.clone())),
            Pane::Mesh(m) => Some((m.dataset, m.var.path.clone())),
            _ => None,
        }) else {
            return;
        };
        let native_mesh = |p: &Pane| matches!(p, Pane::Mesh(m) if m.spec.synth.is_none());
        let back_to_map = |app: &mut Self| {
            let p = app.panes.get(&pane).map(|e| &e.pane);
            if matches!(p, Some(Pane::Scene(_)))
                || matches!(p, Some(Pane::Mesh(m)) if m.spec.synth.is_some())
            {
                app.scene_to_map(pane);
            }
        };
        match what {
            PlotAs::Line => self.close_map_into_line(pane, dataset, &path),
            PlotAs::Heatmap => {
                let p = self.panes.get_mut(&pane).map(|e| &mut e.pane);
                match p {
                    Some(Pane::Map(m)) => {
                        m.projection = None;
                        m.geo_view = None;
                        m.geo_target = None;
                        m.needs_fit = true;
                    }
                    // An unstructured grid has no flat heatmap: a flat map.
                    Some(Pane::Mesh(m)) if m.spec.synth.is_none() => {
                        m.projection = firstlook_render::ProjParams::new(
                            firstlook_render::Projection::PlateCarree,
                        );
                        m.geo_view = None;
                        m.geo_target = None;
                        m.needs_fit = true;
                    }
                    _ => back_to_map(self),
                }
            }
            PlotAs::Globe => {
                // From the shell: the flat globe centred where the camera looks.
                let centre = match self.panes.get(&pane).map(|e| &e.pane) {
                    Some(Pane::Scene(s)) if s.globe_geom().is_some() => {
                        Some(scene::globe_facing(&s.camera))
                    }
                    _ => None,
                };
                back_to_map(self);
                let ortho =
                    firstlook_render::ProjParams::new(firstlook_render::Projection::Orthographic);
                match self.panes.get_mut(&pane).map(|e| &mut e.pane) {
                    Some(Pane::Map(m)) => {
                        let lonlat = !m.rotated_grid
                            && m.cf.dims[m.x_dim].kind == AxisKind::Longitude
                            && m.cf.dims[m.y_dim].kind == AxisKind::Latitude;
                        if lonlat {
                            let mut ortho = ortho;
                            if let Some((lon, lat)) = centre {
                                (ortho.lon0, ortho.lat0) = (lon, lat);
                            }
                            m.projection = Some(ortho);
                            m.geo_view = None;
                            m.geo_target = None;
                            m.needs_fit = true;
                        } else {
                            self.map_to_globe(pane);
                        }
                    }
                    Some(Pane::Mesh(m)) => {
                        m.projection = ortho;
                        m.geo_view = None;
                        m.geo_target = None;
                        m.needs_fit = true;
                    }
                    _ => {}
                }
            }
            PlotAs::GlobeShell => {
                // Look at the shell from where the flat globe was centred.
                let centre = match self.panes.get(&pane).map(|e| &e.pane) {
                    Some(Pane::Map(m)) => m
                        .projection
                        .filter(|p| p.proj == firstlook_render::Projection::Orthographic)
                        .map(|p| (p.lon0, p.lat0)),
                    _ => None,
                };
                if let Some(Pane::Scene(s)) = self.panes.get_mut(&pane).map(|e| &mut e.pane)
                    && s.kind == scene::SceneKind::Volume
                {
                    if !s.globe && s.can_globe() {
                        s.globe = true;
                        s.crop = scene::FULL_CROP;
                        s.crop_out = false;
                        s.camera = firstlook_render::OrbitCamera::default();
                    }
                    return;
                }
                if self.panes.get(&pane).is_some_and(|e| native_mesh(&e.pane)) {
                    return;
                }
                back_to_map(self);
                if let Some(Pane::Map(_)) = self.panes.get(&pane).map(|e| &e.pane) {
                    self.open_scene(pane, scene::SceneKind::Volume);
                    self.load_map_coords(pane);
                }
                if let Some(Pane::Scene(s)) = self.panes.get_mut(&pane).map(|e| &mut e.pane) {
                    s.globe = s.can_globe();
                    if let Some((lon, lat)) = centre {
                        scene::face_globe(&mut s.camera, lon, lat);
                    }
                }
            }
            // The shell back to a box.
            PlotAs::Scene(kind)
                if matches!(self.panes.get(&pane).map(|e| &e.pane),
                    Some(Pane::Scene(s)) if s.kind == kind && s.globe) =>
            {
                if let Some(Pane::Scene(s)) = self.panes.get_mut(&pane).map(|e| &mut e.pane) {
                    s.globe = false;
                    s.crop = scene::FULL_CROP;
                    s.crop_out = false;
                    s.camera = firstlook_render::OrbitCamera::default();
                }
            }
            PlotAs::Scene(kind) => {
                if self.panes.get(&pane).is_some_and(|e| native_mesh(&e.pane)) {
                    return;
                }
                back_to_map(self);
                match self.panes.get(&pane).map(|e| &e.pane) {
                    Some(Pane::Map(_)) => {
                        self.open_scene(pane, kind);
                        self.load_map_coords(pane);
                    }
                    Some(Pane::Scene(s)) if s.kind != kind => {
                        let Some(meta) = self.dataset(s.dataset).map(|d| d.meta.clone()) else {
                            return;
                        };
                        let mut n = scene::ScenePane::new(
                            s.dataset,
                            s.source_uid,
                            &meta,
                            &s.var,
                            kind,
                            s.x_dim,
                            s.y_dim,
                            s.indices.clone(),
                            s.color.clone(),
                        );
                        n.coords = s.coords.clone();
                        n.coords_loaded = s.coords_loaded;
                        n.camera = s.camera;
                        n.link_view = s.link_view;
                        n.keep_aspect = s.keep_aspect;
                        n.shell = s.shell;
                        n.z_spacing = s.z_spacing;
                        // The Volume, Surface and Points buttons draw boxes.
                        n.globe = false;
                        if let Some(e) = self.panes.get_mut(&pane) {
                            e.pane = Pane::Scene(Box::new(n));
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// A flat map not on longitude/latitude, onto a globe.
    fn map_to_globe(&mut self, pane: PaneId) {
        let Some(Pane::Map(m)) = self.panes.get(&pane).map(|e| &e.pane) else {
            return;
        };
        let (d, uid, var) = (m.dataset, m.source_uid, m.var.clone());
        let (xd, yd, indices, color) = (m.x_dim, m.y_dim, m.indices.clone(), m.color.clone());
        let m_link = m.link_view;
        let Some(meta) = self.dataset(d).map(|ds| ds.meta.clone()) else {
            return;
        };
        let Some(spec) = firstlook_core::mesh::detect_flat(&meta, &var, xd, yd) else {
            return;
        };
        let wrapped = spec.kind == firstlook_core::mesh::MeshKind::Wrapped;
        let mut mesh = mesh_pane::MeshPane::new(d, uid, &meta, &var, spec);
        mesh.projection =
            firstlook_render::ProjParams::new(firstlook_render::Projection::Orthographic);
        if indices.len() == mesh.indices.len() {
            mesh.indices = indices;
        }
        mesh.color = color;
        mesh.link_view = m_link;
        // Coastlines mean nothing on a grid stretched over the sphere.
        mesh.coastlines = !wrapped;
        mesh.graticule = !wrapped;
        if wrapped {
            self.notify(
                NoticeKind::Info,
                format!(
                    "{} has no geographic coordinates: its grid is stretched over the sphere (x around, y pole to pole). Positions on this globe have no geographic meaning.",
                    var.name
                ),
            );
        }
        if let Some(e) = self.panes.get_mut(&pane) {
            crate::cancel_pane(&e.pane);
            e.pane = Pane::Mesh(Box::new(mesh));
        }
        self.focused = Some(pane);
        self.load_map_coords(pane);
    }

    /// Start geometry and value reads for mesh panes.
    fn pump_meshes(&mut self) {
        let mut geoms = Vec::new();
        let mut values = Vec::new();
        for (id, e) in &mut self.panes {
            let Pane::Mesh(m) = &mut e.pane else { continue };
            if m.geom.is_none() {
                let key = m.geom_key();
                if let Some(g) = self.mesh_cache.get(&key) {
                    m.geom = Some(g.clone());
                    m.needs_fit = true;
                } else if !self.mesh_loading.contains(&key) && m.error.is_none() {
                    self.mesh_loading.insert(key.clone());
                    geoms.push((m.dataset, m.spec.clone(), key));
                }
                continue;
            }
            let key = m.values_key();
            if m.values_key.as_ref() == Some(&key) {
                continue;
            }
            if let Some(step) = self.mesh_steps.get(&key) {
                m.values = Some(step.values);
                m.lod_values = Some(step.lod);
                m.stats = step.stats;
                m.robust = step.robust;
                m.values_key = Some(key);
                m.loading = None;
                m.error = None;
            } else if self
                .mesh_jobs
                .iter()
                .any(|j| j.pane == *id && j.keys.contains(&key))
            {
                m.loading = Some(key);
            } else {
                // Nothing in flight helps: stop this pane's reads.
                for j in self.mesh_jobs.iter().filter(|j| j.pane == *id) {
                    j.cancel.cancel();
                }
                self.mesh_jobs.retain(|j| j.pane != *id);
                m.loading = Some(key);
                values.push((*id, m.indices.clone()));
            }
        }
        for (dataset, spec, key) in geoms {
            let Some(ds) = self.dataset(dataset) else {
                continue;
            };
            let (src, meta) = (ds.source.clone(), ds.meta.clone());
            self.jobs.spawn(move || {
                let result =
                    mesh_pane::load_geom(src.as_ref(), &meta, &spec).map(std::sync::Arc::new);
                Some(Msg::MeshGeom {
                    key: key.clone(),
                    result,
                })
            });
        }
        for (id, indices) in values {
            self.start_mesh_read(id, indices);
        }
        self.mesh_read_ahead();
    }

    /// Read the plane of mesh pane `id` at `indices`.
    fn start_mesh_read(&mut self, id: PaneId, indices: Vec<usize>) {
        let Some(Pane::Mesh(m)) = self.panes.get(&id).map(|e| &e.pane) else {
            return;
        };
        let Some(ds) = self.dataset(m.dataset) else {
            return;
        };
        let src = ds.source.clone();
        let (var, spec) = (m.var.clone(), m.spec.clone());
        let Some(g) = m.geom.clone() else { return };
        let key = m.key_at(&indices);
        let cancel = CancelToken::new();
        self.mesh_jobs.push(scene::SceneJob {
            pane: id,
            keys: vec![key.clone()],
            cancel: cancel.clone(),
            progress: scene::Progress::new(),
        });
        self.jobs.spawn(move || {
            let t0 = Instant::now();
            let result = mesh_pane::load_values(src.as_ref(), &var, &spec, &g, &indices, &cancel);
            if result.is_ok() {
                log::info!(
                    "mesh read of {} at {:?} in {:.2} s",
                    var.path,
                    indices,
                    t0.elapsed().as_secs_f64()
                );
            }
            Some(Msg::MeshValues {
                pane: id,
                key: key.clone(),
                result,
            })
        });
    }

    /// Once a mesh pane shows its plane, read the next ones along time, one
    /// read at a time per pane (as for 3-D panes).
    fn mesh_read_ahead(&mut self) {
        let playing = self.playback.as_ref().map(|p| (p.pane, p.dim));
        let mut reads = Vec::new();
        for (id, e) in &self.panes {
            let Pane::Mesh(m) = &e.pane else { continue };
            if m.geom.is_none()
                || m.loading.is_some()
                || m.error.is_some()
                || m.values_key.as_deref() != Some(m.values_key().as_str())
                || self.mesh_jobs.iter().any(|j| j.pane == *id)
            {
                continue;
            }
            let dim = match playing {
                Some((p, d)) if p == *id || e.linked => {
                    Some(d).filter(|&d| m.free_dims().contains(&d))
                }
                _ => None,
            }
            .or_else(|| m.animation_dim());
            let Some(dim) = dim else { continue };
            let n = m.var.dims[dim].len;
            let step_bytes = m
                .values
                .as_ref()
                .map(|v| v.data.len() * 4)
                .unwrap_or(1)
                .max(1);
            let ahead = if playing.is_some() {
                if self
                    .dataset(m.dataset)
                    .is_some_and(|d| d.source.is_remote())
                {
                    PREFETCH_REMOTE
                } else {
                    PREFETCH_LOCAL
                }
            } else {
                SCENE_AHEAD
            }
            .min(self.mesh_steps.cap() / 2 / step_bytes)
            .max(1);
            let here = m.indices[dim];
            let wrap = playing.is_some() && self.settings.play_loop;
            let mut candidates: Vec<usize> = (1..=ahead)
                .filter_map(|k| {
                    let i = here + k;
                    if i < n {
                        Some(i)
                    } else if wrap {
                        Some(i % n)
                    } else {
                        None
                    }
                })
                .collect();
            if here > 0 && playing.is_none() {
                candidates.push(here - 1);
            }
            if let Some(i) = candidates.into_iter().find(|&i| {
                let mut idx = m.indices.clone();
                idx[dim] = i;
                !self.mesh_steps.contains(&m.key_at(&idx))
            }) {
                let mut idx = m.indices.clone();
                idx[dim] = i;
                reads.push((*id, idx));
            }
        }
        for (id, idx) in reads {
            self.start_mesh_read(id, idx);
        }
    }

    fn on_mesh_geom(
        &mut self,
        key: String,
        result: Result<std::sync::Arc<mesh_pane::MeshGeom>, String>,
    ) {
        self.mesh_loading.remove(&key);
        match result {
            Ok(g) => {
                self.mesh_cache.insert(key, g);
            }
            Err(e) => {
                for p in self.panes.values_mut() {
                    if let Pane::Mesh(m) = &mut p.pane
                        && m.geom_key() == key
                    {
                        m.error = Some(format!("Could not read the grid: {e}"));
                    }
                }
            }
        }
    }

    fn on_mesh_values(
        &mut self,
        pane: PaneId,
        key: String,
        result: Result<mesh_pane::MeshStep, String>,
    ) {
        let Some(pos) = self
            .mesh_jobs
            .iter()
            .position(|j| j.pane == pane && j.keys.first() == Some(&key))
        else {
            return; // cancelled and forgotten
        };
        let job = self.mesh_jobs.remove(pos);
        if job.cancel.is_cancelled() {
            return;
        }
        match result {
            Ok(step) => {
                let bytes = step.bytes();
                self.mesh_steps.insert(key, step, bytes);
                // The wanted plane is installed by the next pump.
            }
            Err(e) => {
                if let Some(Pane::Mesh(m)) = self.panes.get_mut(&pane).map(|e| &mut e.pane)
                    && m.values_key() == key
                {
                    m.loading = None;
                    m.error = Some(e);
                    m.values_key = Some(key);
                }
            }
        }
        self.egui_ctx.request_repaint();
    }

    /// Time series at a clicked cell of a mesh pane.
    fn pick_cell(&mut self, pane: PaneId, cell: usize) {
        let Some(Pane::Mesh(m)) = self.panes.get(&pane).map(|e| &e.pane) else {
            return;
        };
        let Some(g) = m.geom.clone() else { return };
        let Some(along) = m.animation_dim() else {
            self.notify(
                NoticeKind::Info,
                format!(
                    "{} has no other dimension to plot a series along.",
                    m.var.name
                ),
            );
            return;
        };
        let mut fixed = m.indices.clone();
        for (&d, i) in m.spec.dims.iter().zip(g.geometry.cell_indices(cell)) {
            fixed[d] = i;
        }
        let [lon, lat] = g.geometry.centers[cell];
        let label = format!(
            "{} at {:.2}°{}, {:.2}°{}",
            m.var.name,
            lat.abs(),
            if lat >= 0.0 { "N" } else { "S" },
            lon.abs(),
            if lon >= 0.0 { "E" } else { "W" }
        );
        let (dataset, var, cf) = (m.dataset, m.var.clone(), m.cf.clone());
        let line = self.line_pane_for(Some(pane));
        if let Some(id) = self.add_series(
            line,
            dataset,
            &var,
            cf,
            along,
            fixed,
            SeriesKind::Point,
            label,
        ) {
            let color = self.series_color(line, id);
            if let Some(Pane::Mesh(m)) = self.panes.get_mut(&pane).map(|e| &mut e.pane) {
                m.markers.push(mesh_pane::CellMarker {
                    series: id,
                    cell,
                    color,
                });
            }
        }
    }

    /// A box or polygon on a mesh (corners in the pane's projection plane):
    /// the area-weighted mean over the cells whose centres are inside.
    fn mesh_area(&mut self, pane: PaneId, poly: Vec<[f64; 2]>, boxed: bool) {
        let Some(Pane::Mesh(m)) = self.panes.get(&pane).map(|e| &e.pane) else {
            return;
        };
        let Some(g) = m.geom.clone() else { return };
        let Some(along) = m.animation_dim() else {
            self.notify(
                NoticeKind::Info,
                format!("{} has no other dimension to average along.", m.var.name),
            );
            return;
        };
        let params = m.projection;
        let geo = &g.geometry;
        let cells: Vec<(Vec<usize>, f64)> = (0..geo.centers.len())
            .filter(|&c| {
                let [lon, lat] = geo.centers[c];
                params
                    .forward(lon, lat)
                    .is_some_and(|q| ui::tools::inside(&poly, q[0], q[1]))
            })
            .map(|c| (geo.cell_indices(c), geo.cell_area(c)))
            .collect();
        if cells.is_empty() {
            self.notify(
                NoticeKind::Info,
                format!(
                    "That {} holds no cell centres; draw a larger one.",
                    if boxed { "box" } else { "polygon" }
                ),
            );
            return;
        }
        // The outline in longitude/latitude, to draw whatever the view.
        let outline: Vec<[f64; 2]> = ui::tools::densify(&poly, true, 24)
            .into_iter()
            .filter_map(|q| params.inverse(q[0], q[1]))
            .collect();
        let label = format!(
            "{} mean in a {} ({} cells)",
            m.var.name,
            if boxed { "box" } else { "polygon" },
            cells.len()
        );
        let kind = SeriesKind::Cells {
            dims: m.spec.dims.clone(),
            cells,
        };
        let (dataset, var, cf, fixed) = (m.dataset, m.var.clone(), m.cf.clone(), m.indices.clone());
        let line = self.line_pane_for(Some(pane));
        if let Some(id) = self.add_series(line, dataset, &var, cf, along, fixed, kind, label) {
            let color = self.series_color(line, id);
            if let Some(Pane::Mesh(m)) = self.panes.get_mut(&pane).map(|e| &mut e.pane) {
                m.areas.push(mesh_pane::MeshArea {
                    series: id,
                    outline,
                    color,
                });
            }
        }
    }

    /// A line on a mesh (longitude/latitude ends): define the values in the
    /// cells along its great circle (a section) and plot them beside it.
    fn mesh_line(&mut self, pane: PaneId, a: [f64; 2], b: [f64; 2]) {
        let Some(Pane::Mesh(m)) = self.panes.get_mut(&pane).map(|e| &mut e.pane) else {
            return;
        };
        let Some(g) = m.geom.clone() else { return };
        let geo = &g.geometry;
        use firstlook_core::mesh::{angle_between, great_circle_at};
        // About two samples per cell crossed, by the size of the cells at
        // the ends and the middle.
        let size = [a, great_circle_at(a, b, 0.5), b]
            .iter()
            .filter_map(|p| geo.cell_at(p[0], p[1]))
            .map(|c| geo.cell_area(c).sqrt())
            .fold(f64::MAX, f64::min);
        let total = angle_between(a, b);
        let n = if size < f64::MAX && size > 0.0 {
            ((total / size * 2.0).ceil() as usize + 1).clamp(2, 200_000)
        } else {
            2000
        };
        let mut path: Vec<usize> = Vec::new();
        for k in 0..=n {
            let p = great_circle_at(a, b, k as f64 / n as f64);
            if let Some(c) = geo.cell_at(p[0], p[1])
                && path.last() != Some(&c)
            {
                path.push(c);
            }
        }
        if path.len() < 2 {
            self.notify(
                NoticeKind::Info,
                "That line crosses fewer than two cells; draw a longer one.".to_string(),
            );
            return;
        }
        // Distance along the line (radians; km once the radius is known).
        let mut along = vec![0.0];
        for w in path.windows(2) {
            let d = angle_between(geo.centers[w[0]], geo.centers[w[1]]);
            along.push(along.last().unwrap() + d);
        }
        let cells: Vec<Vec<usize>> = path.iter().map(|&c| geo.cell_indices(c)).collect();
        let var = m.var.path.clone();
        let dims: Vec<String> = m
            .spec
            .dims
            .iter()
            .map(|&d| m.var.dims[d].name.clone())
            .collect();
        m.transects.push(panes::Transect {
            ends: [a, b],
            var: None,
        });
        let steps: Vec<(String, usize)> = m
            .var
            .dims
            .iter()
            .map(|d| d.name.clone())
            .zip(m.indices.iter().copied())
            .collect();
        let dataset = m.dataset;
        let Some(ds) = self.dataset(dataset) else {
            return;
        };
        let src = ds.source.clone();
        self.jobs.spawn(move || {
            let r = src.radius().unwrap_or(6_371_000.0) / 1000.0;
            let spec = firstlook_core::analysis::DerivedSpec {
                name: String::new(),
                op: firstlook_core::analysis::Op::CellPath {
                    var: var.clone(),
                    dims: dims.clone(),
                    cells: cells.clone(),
                    km: along.iter().map(|t| t * r).collect(),
                    ends: [a, b],
                },
            };
            Some(Msg::SectionDefined {
                dataset,
                from: pane,
                steps: steps.clone(),
                result: src.define(&spec).map_err(|e| e.to_string()),
            })
        });
    }

    /// Start reads for 3-D panes whose view changed: the wanted step from
    /// the cache if it is there, else a read (cancelling reads for steps no
    /// longer wanted); then one read ahead at a time along time.
    fn pump_scenes(&mut self) {
        let playing = self.playback.as_ref().map(|p| (p.pane, p.dim));
        let ids: Vec<PaneId> = self
            .panes
            .iter()
            .filter(|(_, e)| matches!(e.pane, Pane::Scene(_)))
            .map(|(id, _)| *id)
            .collect();
        // Reads for panes that are gone.
        self.scene_jobs.retain(|j| {
            let keep = ids.contains(&j.pane);
            if !keep {
                j.cancel.cancel();
            }
            keep
        });
        for id in ids {
            let Some(e) = self.panes.get_mut(&id) else {
                continue;
            };
            let linked = e.linked;
            let Pane::Scene(s) = &mut e.pane else {
                continue;
            };
            let key = s.wanted_key();
            // Not before the coordinates are known: they decide the order.
            if !s.coords_loaded && s.kind != scene::SceneKind::Points {
                s.loading = Some(key);
                continue;
            }
            // 1. The wanted step.
            if s.data_key.as_ref() != Some(&key) {
                if let Some(step) = self.scene_cache.get(&key) {
                    s.data = Some(step.data);
                    s.stats = step.stats;
                    s.robust = step.robust;
                    s.data_key = Some(key.clone());
                    s.loading = None;
                    s.progress = None;
                    s.error = None;
                } else if let Some(j) = self
                    .scene_jobs
                    .iter()
                    .find(|j| j.pane == id && j.keys.contains(&key))
                {
                    s.loading = Some(key.clone());
                    s.progress = Some(j.progress.clone());
                } else {
                    // Nothing in flight helps: stop this pane's reads.
                    for j in self.scene_jobs.iter().filter(|j| j.pane == id) {
                        j.cancel.cancel();
                    }
                    self.scene_jobs.retain(|j| j.pane != id);
                    s.loading = Some(key.clone());
                    s.error = None;
                    let step = s.indices.clone();
                    self.start_scene_read(id, step);
                    continue;
                }
            }
            // 2. Read ahead, one read at a time per pane, once the wanted
            //    step is shown.
            let Some(Pane::Scene(s)) = self.panes.get(&id).map(|e| &e.pane) else {
                continue;
            };
            if s.loading.is_some()
                || s.error.is_some()
                || s.kind == scene::SceneKind::Points
                || self.scene_jobs.iter().any(|j| j.pane == id)
            {
                continue;
            }
            let dim = match playing {
                Some((p, d)) if p == id || linked => {
                    Some(d).filter(|&d| s.free_dims().contains(&d))
                }
                _ => None,
            }
            .or_else(|| s.animation_dim());
            let Some(dim) = dim else { continue };
            let n = s.var.dims[dim].len;
            let step_bytes = s.data_bytes().max(1);
            let ahead = if playing.is_some() {
                if self
                    .dataset(s.dataset)
                    .is_some_and(|d| d.source.is_remote())
                {
                    PREFETCH_REMOTE
                } else {
                    PREFETCH_LOCAL
                }
            } else {
                SCENE_AHEAD
            }
            .min(self.scene_cache.cap() / 2 / step_bytes)
            .max(1);
            let here = s.indices[dim];
            let wrap = playing.is_some() && self.settings.play_loop;
            let mut candidates: Vec<usize> = (1..=ahead)
                .filter_map(|k| {
                    let i = here + k;
                    if i < n {
                        Some(i)
                    } else if wrap {
                        Some(i % n)
                    } else {
                        None
                    }
                })
                .collect();
            if here > 0 && playing.is_none() {
                candidates.push(here - 1);
            }
            let next = candidates.into_iter().find(|&i| {
                let mut idx = s.indices.clone();
                idx[dim] = i;
                !self.scene_cache.contains(&s.key_at(&idx))
            });
            if let Some(i) = next {
                let mut idx = s.indices.clone();
                idx[dim] = i;
                self.start_scene_read(id, idx);
            }
        }
    }

    /// Read the step of 3-D pane `id` at `indices`, with the rest of its
    /// chunk along time when chunks span several steps.
    fn start_scene_read(&mut self, id: PaneId, indices: Vec<usize>) {
        let Some(Pane::Scene(s)) = self.panes.get(&id).map(|e| &e.pane) else {
            return;
        };
        let Some(ds) = self.dataset(s.dataset) else {
            return;
        };
        let (src, meta) = (ds.source.clone(), ds.meta.clone());
        let mut req = s.request(meta);
        req.indices = indices.clone();
        // One step's size: what is loaded now, or the most a read can be.
        let step_bytes = match s.data_bytes() {
            0 => scene::VOLUME_VOXELS * 4,
            b => b,
        };
        req.around = s.animation_dim().and_then(|dim| {
            scene::read_around(&s.var, dim, indices[dim], step_bytes, SCENE_AROUND_BYTES)
        });
        let keys: Vec<String> = match req.around {
            Some((dim, start, count)) => (start..start + count)
                .map(|i| {
                    let mut idx = indices.clone();
                    idx[dim] = i;
                    s.key_at(&idx)
                })
                .collect(),
            None => vec![s.key_at(&indices)],
        };
        let cancel = CancelToken::new();
        let progress = scene::Progress::new();
        self.scene_jobs.push(scene::SceneJob {
            pane: id,
            keys: keys.clone(),
            cancel: cancel.clone(),
            progress: progress.clone(),
        });
        self.jobs.spawn(move || {
            let t0 = Instant::now();
            let result = scene::load(src.as_ref(), &req, &cancel, &progress);
            if let Ok(steps) = &result {
                log::info!(
                    "3-D read of {} at {:?}: {} step(s) in {:.2} s",
                    req.var.path,
                    indices,
                    steps.len(),
                    t0.elapsed().as_secs_f64()
                );
            }
            if cancel.is_cancelled() {
                return Some(Msg::Scene {
                    pane: id,
                    keys: keys.clone(),
                    result: Err("cancelled".into()),
                });
            }
            Some(Msg::Scene {
                pane: id,
                keys: keys.clone(),
                result,
            })
        });
    }

    fn on_scene(
        &mut self,
        pane: PaneId,
        keys: Vec<String>,
        result: Result<Vec<scene::SceneStep>, String>,
    ) {
        let Some(pos) = self
            .scene_jobs
            .iter()
            .position(|j| j.pane == pane && j.keys == keys)
        else {
            return; // cancelled and forgotten
        };
        let job = self.scene_jobs.remove(pos);
        if job.cancel.is_cancelled() {
            return;
        }
        let wanted = match self.panes.get(&pane).map(|e| &e.pane) {
            Some(Pane::Scene(s)) => s.wanted_key(),
            _ => return,
        };
        match result {
            Ok(steps) => {
                for (key, step) in keys.into_iter().zip(steps) {
                    let (v, bytes) = step.cached();
                    self.scene_cache.insert(key, v, bytes);
                }
                // The wanted step is installed by the next pump.
            }
            Err(e) => {
                if keys.contains(&wanted)
                    && let Some(Pane::Scene(s)) = self.panes.get_mut(&pane).map(|e| &mut e.pane)
                {
                    s.loading = None;
                    s.error = Some(e);
                    s.data_key = Some(wanted);
                }
            }
        }
        self.egui_ctx.request_repaint();
    }

    pub(crate) fn close_map_into_line(&mut self, pane: PaneId, dataset: DatasetId, var_path: &str) {
        let Some(ds) = self.dataset(dataset) else {
            return;
        };
        let meta = ds.meta.clone();
        let Some(var) = meta.variable(var_path).cloned() else {
            return;
        };
        self.focused = Some(pane);
        let id = self.replace_focused(Pane::Line(Box::default()));
        let cf = VarCf::analyze(&meta, &var);
        let along = cf.suggest_line_dim().unwrap_or(0);
        self.add_series(
            id,
            dataset,
            &var,
            cf,
            along,
            vec![0; var.ndim()],
            SeriesKind::Profile,
            var.name.clone(),
        );
    }

    /// Place a new pane next to the focused one (or as the root if none).
    fn split_beside_focused(&mut self, id: PaneId, dir: LinearDir) {
        // A plot made from a figure panel (a section, a time series), or any
        // new pane while the figure is shown, becomes a new figure panel.
        if self.mode == Mode::Figure
            || self
                .focused
                .is_some_and(|f| self.figure.panel_of(f).is_some())
        {
            self.add_figure_panel(id);
            return;
        }
        let anchor = self
            .focused
            .filter(|a| *a != id && self.tree.tiles.find_pane(a).is_some());
        ui::layout::split(&mut self.tree, anchor.unwrap_or(id), id, dir, 0.5);
    }

    /// Replace the focused pane's content, keeping its place and link state.
    fn replace_focused(&mut self, pane: Pane) -> PaneId {
        // In Figure mode with no panel selected, the pane becomes a new
        // panel of the figure (not a hidden pane of the View).
        if self.mode == Mode::Figure
            && !self
                .focused
                .is_some_and(|f| self.figure.panel_of(f).is_some())
        {
            let id = self.add_pane(pane);
            self.add_figure_panel(id);
            self.focused = Some(id);
            return id;
        }
        let id = match self.focused.filter(|f| self.panes.contains_key(f)) {
            Some(f) => f,
            None => {
                let id = self.add_pane(Pane::Empty);
                if self.tree.root.is_none() {
                    self.tree.root = Some(self.tree.tiles.insert_pane(id));
                } else if let Some(any) = self.panes.keys().find(|k| **k != id).copied() {
                    ui::layout::split(&mut self.tree, any, id, LinearDir::Horizontal, 0.5);
                }
                id
            }
        };
        if let Some(e) = self.panes.get_mut(&id) {
            cancel_pane(&e.pane);
            e.pane = pane;
        }
        self.focused = Some(id);
        id
    }

    /// The line pane picks and series go to: the given pane if it is one,
    /// else the most recent line pane, else a new one to the right.
    fn line_pane_for(&mut self, near: Option<PaneId>) -> PaneId {
        if let Some(n) = near
            && matches!(self.panes.get(&n).map(|e| &e.pane), Some(Pane::Line(_)))
        {
            return n;
        }
        // From a figure panel: the line panel made for it before, else a new
        // panel in the figure.
        if let Some(n) = near.filter(|n| self.figure.panel_of(*n).is_some()) {
            if let Some(&l) = self.figure_lines.get(&n)
                && self.figure.panel_of(l).is_some()
                && matches!(self.panes.get(&l).map(|e| &e.pane), Some(Pane::Line(_)))
            {
                return l;
            }
            let id = self.add_pane(Pane::Line(Box::default()));
            self.add_figure_panel(id);
            self.figure_lines.insert(n, id);
            return id;
        }
        // In View: a line pane of the View layout (never one in a figure).
        if let Some(id) = self
            .panes
            .iter()
            .filter(|(id, e)| matches!(e.pane, Pane::Line(_)) && self.in_view_layout(**id))
            .map(|(id, _)| *id)
            .max()
        {
            return id;
        }
        let id = self.add_pane(Pane::Line(Box::default()));
        let anchor = near
            .or(self.focused)
            .filter(|a| *a != id && self.tree.tiles.find_pane(a).is_some());
        match anchor {
            Some(a) => ui::layout::split(&mut self.tree, a, id, LinearDir::Horizontal, 0.62),
            None => ui::layout::split(&mut self.tree, id, id, LinearDir::Horizontal, 0.62),
        }
        id
    }

    #[allow(clippy::too_many_arguments)]
    fn add_series(
        &mut self,
        pane: PaneId,
        dataset: DatasetId,
        var: &Variable,
        cf: VarCf,
        along: usize,
        fixed: Vec<usize>,
        kind: SeriesKind,
        label: String,
    ) -> Option<u64> {
        let id = self.next_series;
        self.next_series += 1;
        let Some(Pane::Line(l)) = self.panes.get_mut(&pane).map(|e| &mut e.pane) else {
            return None;
        };
        let color = l.next_color();
        let coords = cf.dims.iter().cloned().map(Coord::index_only).collect();
        l.series.push(Series {
            id,
            label,
            dataset,
            var: var.clone(),
            cf,
            along,
            fixed,
            kind,
            color,
            visible: true,
            coords,
            state: None,
            xs: Arc::from(Vec::<f64>::new()),
            style: Default::default(),
        });
        Some(id)
    }

    fn load_map_coords(&mut self, pane: PaneId) {
        let (dataset, dims, var) = match self.panes.get(&pane).map(|e| &e.pane) {
            Some(Pane::Map(m)) => (m.dataset, m.cf.dims.clone(), m.var.path.clone()),
            Some(Pane::Mesh(m)) => (m.dataset, m.cf.dims.clone(), m.var.path.clone()),
            Some(Pane::Scene(s)) => (s.dataset, s.cf.dims.clone(), s.var.path.clone()),
            _ => return,
        };
        let Some(ds) = self.dataset(dataset) else {
            return;
        };
        let (source, meta) = (ds.source.clone(), ds.meta.clone());
        self.jobs.spawn(move || {
            let coords = dims
                .iter()
                .map(|d| {
                    read_coord(source.as_ref(), &meta, d)
                        .unwrap_or_else(|_| Coord::index_only(d.clone()))
                })
                .collect();
            Some(Msg::Coords {
                pane,
                var: var.clone(),
                coords,
            })
        });
    }

    /// Start reads for series whose key changed.
    fn request_series(&mut self) {
        let mut starts = Vec::new();
        for (pid, e) in &mut self.panes {
            let Pane::Line(l) = &mut e.pane else { continue };
            for s in &mut l.series {
                let key = s.key();
                if s.state.as_ref().is_some_and(|st| *st.key() == key) {
                    continue;
                }
                if let Some(SeriesState::Loading { cancel, .. }) = &s.state {
                    cancel.cancel();
                }
                let cancel = CancelToken::new();
                let progress = Arc::new(AtomicU32::new(0f32.to_bits()));
                s.state = Some(SeriesState::Loading {
                    key: key.clone(),
                    cancel: cancel.clone(),
                    progress: progress.clone(),
                });
                starts.push((
                    *pid,
                    s.id,
                    key,
                    s.var.clone(),
                    s.cf.clone(),
                    cancel,
                    progress,
                ));
            }
        }
        for (pane, series, key, var, cf, cancel, progress) in starts {
            let Some(ds) = self.dataset(key.dataset) else {
                continue;
            };
            let (source, meta) = (ds.source.clone(), ds.meta.clone());
            self.jobs.spawn(move || {
                let t0 = Instant::now();
                let report = |f: f32| progress.store(f.to_bits(), Ordering::Relaxed);
                let values = match &key.kind {
                    SeriesKind::Profile | SeriesKind::Point => series_point(
                        source.as_ref(),
                        &var,
                        key.along,
                        &key.fixed,
                        &cancel,
                        &report,
                    ),
                    SeriesKind::Area {
                        x_dim,
                        x,
                        y_dim,
                        y,
                        weights,
                    } => series_area(
                        source.as_ref(),
                        &var,
                        key.along,
                        (*x_dim, x.0, x.1),
                        (*y_dim, y.0, y.1),
                        &key.fixed,
                        weights.as_deref(),
                        &cancel,
                        &report,
                    ),
                    SeriesKind::Cells { dims, cells } => firstlook_core::series::cells_mean_series(
                        source.as_ref(),
                        &var,
                        key.along,
                        dims,
                        cells,
                        &key.fixed,
                        &cancel,
                        &report,
                    ),
                };
                match values {
                    Err(e) if e.is_cancelled() => None,
                    Err(e) => Some(Msg::Series {
                        pane,
                        series,
                        key: key.clone(),
                        result: Err(e.to_string()),
                    }),
                    Ok(v) => {
                        let coords = cf
                            .dims
                            .iter()
                            .map(|d| {
                                read_coord(source.as_ref(), &meta, d)
                                    .unwrap_or_else(|_| Coord::index_only(d.clone()))
                            })
                            .collect();
                        Some(Msg::Series {
                            pane,
                            series,
                            key: key.clone(),
                            result: Ok((v, coords, t0.elapsed().as_secs_f64() * 1000.0)),
                        })
                    }
                }
            });
        }
    }

    /// Start the most urgent tile reads the panes asked for this frame.
    fn pump_tiles(&mut self) {
        self.store.max_in_flight = tiles_in_flight(self.tile_slots, &self.datasets);
        let mut reqs = std::mem::take(&mut self.requests);
        reqs.sort_by_key(|r| r.priority);
        let mut slots = self.store.free_slots();
        // With a remote file open, more tiles are in flight to keep the
        // link busy, but local files still use only the local tile slots.
        let mut local_busy = self.store.local_in_flight();
        // Keep a slot or two for what the views show now (priority 0–1):
        // reads ahead for later steps never take them all.
        let reserve = (self.store.max_in_flight / 4).clamp(1, 2);
        let reserve = if self.store.max_in_flight > reserve {
            reserve
        } else {
            0
        };
        for r in reqs {
            if slots == 0 || (r.priority > 1 && slots <= reserve) {
                break;
            }
            if self.store.pending.contains_key(&r.key) {
                continue;
            }
            let Some(ds) = self.dataset(r.dataset) else {
                continue;
            };
            let local = !ds.source.is_remote();
            if local && local_busy >= self.tile_slots {
                continue;
            }
            let source = ds.source.clone();
            let meta = ds.meta.clone();
            let Some(var) = meta.variable(&r.key.plane.var).cloned() else {
                continue;
            };
            local_busy += usize::from(local);
            // Merged from finer tiles already here (local or remote).
            let finer = firstlook_core::tiles::plane_size(&var, &r.key)
                .ok()
                .and_then(|(nx, ny)| Some((nx, ny, self.store.finer_cover(&r.key, nx, ny)?)));
            let (cancel, id) = self.store.start(r.key.clone(), local);
            let blocks = self.store.blocks.clone();
            let disk = self.store.disk.clone();
            let key = r.key;
            slots -= 1;
            self.tile_jobs.spawn(move || {
                let t0 = Instant::now();
                let result = match &finer {
                    Some((nx, ny, parts)) => {
                        Ok(firstlook_core::tiles::merge_finer(&key, *nx, *ny, parts))
                    }
                    None => fetch_tile(
                        source.as_ref(),
                        &blocks,
                        &var,
                        &key,
                        &cancel,
                        disk.as_deref(),
                    ),
                };
                match result {
                    Err(e) if e.is_cancelled() => None,
                    result => Some(Msg::Tile {
                        key: key.clone(),
                        id,
                        result: result
                            .map(|t| (t, t0.elapsed().as_secs_f64() * 1000.0))
                            .map_err(|e| e.to_string()),
                    }),
                }
            });
        }
    }

    fn handle_messages(&mut self) {
        #[cfg(target_arch = "wasm32")]
        self.web_tick();
        let mut msgs = self.jobs.poll();
        msgs.extend(self.tile_jobs.poll());
        for msg in msgs {
            match msg {
                #[cfg(target_arch = "wasm32")]
                Msg::WebRoots(r) => self.on_web_roots(r),
                #[cfg(target_arch = "wasm32")]
                Msg::WebDir(r) => self.on_web_dir(r),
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
                            self.session_started = true;
                            let focused_empty = matches!(
                                self.focused_pane().map(|e| &e.pane),
                                Some(Pane::Empty) | None
                            );
                            match first {
                                Some(v) if focused_empty => {
                                    self.plot_variable(id, &v, Target::Focused)
                                }
                                _ => self.selected = Some((id, String::new())),
                            }
                        }
                        Err(e) => self.notify(NoticeKind::Error, e),
                    }
                }
                Msg::Defined { dataset, result } => self.on_defined(dataset, result),
                Msg::ViewReady { datasets, errors } => self.finish_view(datasets, errors),
                Msg::Exported { result } => match result {
                    Ok(p) => self.notify(NoticeKind::Info, format!("Exported {p}")),
                    Err(e) => self.notify(NoticeKind::Error, format!("Export failed: {e}")),
                },
                Msg::SectionDefined {
                    dataset,
                    from,
                    steps,
                    result,
                } => self.on_section(dataset, from, steps, result),
                Msg::Scene { pane, keys, result } => self.on_scene(pane, keys, result),
                Msg::MeshGeom { key, result } => self.on_mesh_geom(key, result),
                Msg::MeshValues { pane, key, result } => self.on_mesh_values(pane, key, result),
                Msg::Removed {
                    dataset,
                    path,
                    result,
                } => self.on_removed(dataset, &path, result),
                Msg::Redefined {
                    dataset,
                    path,
                    result,
                } => self.on_redefined(dataset, &path, result),
                Msg::RadiusSet { dataset, result } => self.on_radius_set(dataset, result),
                Msg::PythonCode { pane, codes } => self.on_python_code(pane, codes),
                Msg::Coords { pane, var, coords } => {
                    match self.panes.get_mut(&pane).map(|e| &mut e.pane) {
                        Some(Pane::Map(m)) if m.var.path == var => {
                            m.coords = coords;
                            m.coords_loaded = true;
                            m.needs_fit = !std::mem::take(&mut m.keep_view);
                        }
                        Some(Pane::Mesh(m)) if m.var.path == var => m.coords = coords,
                        Some(Pane::Scene(s)) if s.var.path == var => {
                            s.coords = coords;
                            s.coords_loaded = true;
                        }
                        _ => {}
                    }
                    self.adopt_time(pane);
                }
                #[cfg(not(target_arch = "wasm32"))]
                Msg::Dir { conn, result } => self.on_dir(conn, result),
                Msg::Tile { key, id, result } => match result {
                    // A request dropped meanwhile (its variable redefined):
                    // its values may be out of date.
                    _ if self.store.take_stale(id) => {}
                    Ok((tile, ms)) => {
                        // The slice reads again (e.g. after a reconnect):
                        // drop the old failure message.
                        for en in self.panes.values_mut() {
                            if let Pane::Map(m) = &mut en.pane
                                && m.plane() == tile.key.plane
                            {
                                m.error = None;
                            }
                        }
                        self.store.insert(tile, ms, id);
                    }
                    Err(e) => {
                        self.store.failed(&key, id);
                        for en in self.panes.values_mut() {
                            if let Pane::Map(m) = &mut en.pane
                                && m.plane() == key.plane
                            {
                                m.error = Some(e.clone());
                            }
                        }
                    }
                },
                Msg::Series {
                    pane,
                    series,
                    key,
                    result,
                } => {
                    let mut failure = None;
                    if let Some(Pane::Line(l)) = self.panes.get_mut(&pane).map(|e| &mut e.pane)
                        && let Some(s) = l.series.iter_mut().find(|s| s.id == series)
                        && s.key() == key
                    {
                        match result {
                            Ok((values, coords, ms)) => {
                                s.coords = coords;
                                s.state = Some(SeriesState::Ready {
                                    key,
                                    values: values.into(),
                                    ms,
                                });
                                s.xs = ui::line_view::series_xs(s).into();
                            }
                            Err(e) => {
                                failure = Some(format!("{}: {e}", s.label));
                                s.state = Some(SeriesState::Failed { key, error: e });
                            }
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
        while let Ok((kind, path)) = self.save_rx.try_recv() {
            self.save_to(kind, path);
        }
        #[cfg(not(target_arch = "wasm32"))]
        while let Ok(req) = self.browse_rx.try_recv() {
            self.browse_instead(req);
        }
    }

    // ------------------------------------------------------------------
    // Actions, linking

    fn apply_actions(&mut self) {
        let actions = std::mem::take(&mut self.actions);
        for a in actions {
            match a {
                Action::Focus(p) => {
                    if self.panes.contains_key(&p) {
                        self.focused = Some(p);
                        ui::layout::activate(&mut self.tree, p);
                    }
                }
                Action::Pick { pane, ix, iy } => self.pick(pane, ix, iy),
                Action::SetRadius { dataset, radius } => self.set_radius(dataset, radius),
                Action::CopyPython(p) => {
                    // Fetched afresh: a derived variable may have changed.
                    self.python_cache.clear();
                    self.copy_python(p);
                }
                Action::ProfileAt {
                    pane,
                    along,
                    ix,
                    iy,
                } => self.profile_at(pane, along, ix, iy),
                Action::OpenSlice { pane, axis } => self.open_slice(pane, axis),
                Action::Area { pane, x, y } => self.area(pane, x, y, None),
                Action::AreaPolygon { pane, poly } => self.area_polygon(pane, poly),
                Action::Transect { pane, a, b } => self.transect(pane, a, b),
                Action::JumpTo {
                    pane,
                    x,
                    time,
                    along,
                } => self.jump_to(pane, x, time, along),
                Action::SetIndex { pane, dim, index } => self.set_index(pane, dim, index),
                Action::Split { pane, dir } => {
                    let id = self.add_pane(Pane::Empty);
                    ui::layout::split_even(&mut self.tree, pane, id, dir);
                    self.focused = Some(id);
                }
                Action::Close(p) => {
                    self.unmaximize();
                    self.close_pane(p)
                }
                Action::ToScene(p, kind) => self.open_scene(p, kind),
                Action::ToMap(p) => self.scene_to_map(p),
                Action::ToGlobe(p) => self.map_to_globe(p),
                Action::PlotAs(p, what) => self.plot_as(p, what),
                Action::PickCell { pane, cell } => self.pick_cell(pane, cell),
                Action::MeshArea { pane, poly, boxed } => self.mesh_area(pane, poly, boxed),
                Action::MeshLine { pane, a, b } => self.mesh_line(pane, a, b),
                Action::ToggleLink(p) => {
                    if let Some(e) = self.panes.get_mut(&p) {
                        e.linked = !e.linked;
                    }
                }
                Action::Maximize(p) => self.toggle_maximize(p),
                Action::SyncCamera(p) => self.sync_camera(p),
                Action::SyncView(p, fit) => self.sync_view(p, fit),
                Action::AdoptView(p) => self.adopt_view(p),
                Action::SendToFigure(p, tab) => {
                    match tab {
                        Some(t) => self.figure_tab_switch(t),
                        None => {
                            self.figure_tab_new();
                        }
                    }
                    self.send_to_figure(p)
                }
                Action::AddAnnotation(shape) => {
                    let n = self.annotations.len();
                    self.annotations
                        .push(annotations::new_annotation(shape, None, n));
                }
                Action::RemoveSeries { pane, series } => self.remove_series(pane, series),
            }
        }
    }

    fn close_pane(&mut self, p: PaneId) {
        // `panes` also holds figure panels' panes; only the View layout's
        // count here.
        let in_view = self.in_view_layout(p);
        if in_view && self.view_pane_ids().len() <= 1 {
            // Keep one View pane: just empty it.
            if let Some(e) = self.panes.get_mut(&p) {
                cancel_pane(&e.pane);
                e.pane = Pane::Empty;
            }
            return;
        }
        if let Some(e) = self.panes.remove(&p) {
            cancel_pane(&e.pane);
            if let Pane::Line(l) = &e.pane {
                let ids: Vec<u64> = l.series.iter().map(|s| s.id).collect();
                self.forget_markers(&ids);
            }
            // A section's pane closed: take its line off the maps.
            let shown: Vec<String> = match &e.pane {
                Pane::Map(m) => vec![m.var.path.clone()],
                Pane::Line(l) => l.series.iter().map(|s| s.var.path.clone()).collect(),
                _ => vec![],
            };
            let still: std::collections::HashSet<String> = self
                .panes
                .values()
                .flat_map(|e| match &e.pane {
                    Pane::Map(m) => vec![m.var.path.clone()],
                    Pane::Line(l) => l.series.iter().map(|s| s.var.path.clone()).collect(),
                    _ => vec![],
                })
                .collect();
            for e in self.panes.values_mut() {
                if let Pane::Map(m) = &mut e.pane {
                    m.transects.retain(|t| {
                        t.var
                            .as_ref()
                            .is_none_or(|v| !shown.contains(v) || still.contains(v))
                    });
                }
            }
        }
        ui::layout::remove(&mut self.tree, p);
        if self.focused == Some(p) {
            self.focused = self.view_pane_ids().into_iter().min();
        }
        if self.maximized == Some(p) {
            self.maximized = None;
        }
    }

    pub(crate) fn remove_series(&mut self, pane: PaneId, series: u64) {
        if let Some(Pane::Line(l)) = self.panes.get_mut(&pane).map(|e| &mut e.pane) {
            for s in l.series.iter().filter(|s| s.id == series) {
                if let Some(SeriesState::Loading { cancel, .. }) = &s.state {
                    cancel.cancel();
                }
            }
            l.series.retain(|s| s.id != series);
        }
        self.forget_markers(&[series]);
    }

    /// Drop map and mesh markers (points, area boxes) whose series no longer
    /// exists in any line plot, and section lines whose section no pane
    /// shows, whichever way they went (closed, undone).
    fn prune_markers(&mut self) {
        let has_any = self.panes.values().any(|e| match &e.pane {
            Pane::Map(m) => !m.markers.is_empty() || !m.areas.is_empty() || !m.transects.is_empty(),
            Pane::Mesh(m) => {
                !m.markers.is_empty() || !m.areas.is_empty() || !m.transects.is_empty()
            }
            _ => false,
        });
        if !has_any {
            return;
        }
        let live: std::collections::HashSet<u64> = self
            .panes
            .values()
            .filter_map(|e| match &e.pane {
                Pane::Line(l) => Some(l.series.iter().map(|s| s.id)),
                _ => None,
            })
            .flatten()
            .collect();
        let shown: std::collections::HashSet<String> = self
            .panes
            .values()
            .flat_map(|e| match &e.pane {
                Pane::Map(m) => vec![m.var.path.clone()],
                Pane::Line(l) => l.series.iter().map(|s| s.var.path.clone()).collect(),
                _ => vec![],
            })
            .collect();
        for e in self.panes.values_mut() {
            match &mut e.pane {
                Pane::Map(m) => {
                    m.markers.retain(|mk| live.contains(&mk.series));
                    m.areas.retain(|a| live.contains(&a.series));
                    m.transects
                        .retain(|t| t.var.as_ref().is_none_or(|v| shown.contains(v)));
                }
                Pane::Mesh(m) => {
                    m.markers.retain(|mk| live.contains(&mk.series));
                    m.areas.retain(|a| live.contains(&a.series));
                    m.transects
                        .retain(|t| t.var.as_ref().is_none_or(|v| shown.contains(v)));
                }
                _ => {}
            }
        }
    }

    fn forget_markers(&mut self, series: &[u64]) {
        for e in self.panes.values_mut() {
            match &mut e.pane {
                Pane::Map(m) => {
                    m.markers.retain(|mk| !series.contains(&mk.series));
                    m.areas.retain(|a| !series.contains(&a.series));
                }
                Pane::Mesh(m) => {
                    m.markers.retain(|mk| !series.contains(&mk.series));
                    m.areas.retain(|a| !series.contains(&a.series));
                }
                _ => {}
            }
        }
    }

    /// Click on a map: time series (along the animation dimension) there.
    fn pick(&mut self, pane: PaneId, ix: usize, iy: usize) {
        let Some(Pane::Map(m)) = self.panes.get(&pane).map(|e| &e.pane) else {
            return;
        };
        let Some(along) = m.animation_dim() else {
            self.notify(
                NoticeKind::Info,
                format!(
                    "{} has no other dimension to plot a series along.",
                    m.var.name
                ),
            );
            return;
        };
        let mut fixed = m.indices.clone();
        fixed[m.x_dim] = ix;
        fixed[m.y_dim] = iy;
        let fmt = |d: usize, i: usize| {
            let c = &m.coords[d];
            ui::axes::format_coord(c, c.value(i), true)
        };
        let label = format!(
            "{} at {}, {}",
            m.var.name,
            fmt(m.y_dim, iy),
            fmt(m.x_dim, ix)
        );
        let (dataset, var, cf) = (m.dataset, m.var.clone(), m.cf.clone());
        let line = self.line_pane_for(Some(pane));
        if let Some(id) = self.add_series(
            line,
            dataset,
            &var,
            cf,
            along,
            fixed,
            SeriesKind::Point,
            label,
        ) {
            let color = self.series_color(line, id);
            if let Some(Pane::Map(m)) = self.panes.get_mut(&pane).map(|e| &mut e.pane) {
                m.markers.push(Marker {
                    series: id,
                    ix,
                    iy,
                    color,
                });
            }
        }
    }

    /// A polygon on a map: the mean over the cells whose centres are inside.
    fn area_polygon(&mut self, pane: PaneId, poly: Vec<[f64; 2]>) {
        let Some(Pane::Map(m)) = self.panes.get(&pane).map(|e| &e.pane) else {
            return;
        };
        let (nx, ny) = (m.var.dims[m.x_dim].len, m.var.dims[m.y_dim].len);
        let fold =
            |k: usize, f: fn(f64, f64) -> f64, init: f64| poly.iter().map(|p| p[k]).fold(init, f);
        let x0 = fold(0, f64::min, f64::MAX).floor().max(0.0) as usize;
        let x1 = (fold(0, f64::max, f64::MIN).ceil().max(0.0) as usize).min(nx);
        let y0 = fold(1, f64::min, f64::MAX).floor().max(0.0) as usize;
        let y1 = (fold(1, f64::max, f64::MIN).ceil().max(0.0) as usize).min(ny);
        let inside = (y0..y1)
            .any(|j| (x0..x1).any(|i| ui::tools::inside(&poly, i as f64 + 0.5, j as f64 + 0.5)));
        if x0 >= x1 || y0 >= y1 || !inside {
            self.notify(
                NoticeKind::Info,
                "That polygon holds no cell centres; draw a larger one.".to_string(),
            );
            return;
        }
        self.area(pane, (x0, x1), (y0, y1), Some(poly));
    }

    /// A box (Shift-drag or the box tool) or polygon on a map: area-mean
    /// series (cos-latitude weighted).
    fn area(
        &mut self,
        pane: PaneId,
        x: (usize, usize),
        y: (usize, usize),
        poly: Option<Vec<[f64; 2]>>,
    ) {
        let Some(Pane::Map(m)) = self.panes.get(&pane).map(|e| &e.pane) else {
            return;
        };
        let Some(along) = m.animation_dim() else {
            self.notify(
                NoticeKind::Info,
                format!("{} has no other dimension to average along.", m.var.name),
            );
            return;
        };
        let rows = m.row_weights(y.0, y.1);
        let weights = match &poly {
            // One weight per cell: the row weight inside the polygon, 0 out.
            Some(p) => {
                let mut w = Vec::with_capacity((y.1 - y.0) * (x.1 - x.0));
                for j in y.0..y.1 {
                    let wy = rows.as_ref().map(|r| r[j - y.0]).unwrap_or(1.0);
                    for i in x.0..x.1 {
                        w.push(if ui::tools::inside(p, i as f64 + 0.5, j as f64 + 0.5) {
                            wy
                        } else {
                            0.0
                        });
                    }
                }
                Some(w)
            }
            None => rows,
        };
        let fmt = |d: usize, i: usize| {
            let c = &m.coords[d];
            ui::axes::format_coord(c, c.value(i), true)
        };
        let label = match &poly {
            Some(_) => {
                let cells = weights
                    .as_ref()
                    .map(|w| w.iter().filter(|v| **v > 0.0).count())
                    .unwrap_or(0);
                format!(
                    "{} mean in a polygon ({cells} cells, {}–{}, {}–{})",
                    m.var.name,
                    fmt(m.y_dim, y.0),
                    fmt(m.y_dim, y.1 - 1),
                    fmt(m.x_dim, x.0),
                    fmt(m.x_dim, x.1 - 1)
                )
            }
            None => format!(
                "{} mean {}–{}, {}–{}",
                m.var.name,
                fmt(m.y_dim, y.0),
                fmt(m.y_dim, y.1 - 1),
                fmt(m.x_dim, x.0),
                fmt(m.x_dim, x.1 - 1)
            ),
        };
        let kind = SeriesKind::Area {
            x_dim: m.x_dim,
            x,
            y_dim: m.y_dim,
            y,
            weights,
        };
        let (dataset, var, cf, fixed) = (m.dataset, m.var.clone(), m.cf.clone(), m.indices.clone());
        let line = self.line_pane_for(Some(pane));
        if let Some(id) = self.add_series(line, dataset, &var, cf, along, fixed, kind, label) {
            let color = self.series_color(line, id);
            if let Some(Pane::Map(m)) = self.panes.get_mut(&pane).map(|e| &mut e.pane) {
                m.areas.push(AreaMarker {
                    series: id,
                    x,
                    y,
                    poly,
                    color,
                });
            }
        }
    }

    /// A profile along one dimension through a map cell, in a new line pane.
    fn profile_at(&mut self, pane: PaneId, along: usize, ix: usize, iy: usize) {
        let Some(Pane::Map(m)) = self.panes.get(&pane).map(|e| &e.pane) else {
            return;
        };
        let mut fixed = m.indices.clone();
        fixed[m.x_dim] = ix;
        fixed[m.y_dim] = iy;
        let label = {
            let parts: Vec<String> = (0..m.var.ndim())
                .filter(|&d| d != along && m.var.dims[d].len > 1)
                .map(|d| {
                    let c = &m.coords[d];
                    format!(
                        "{} {}",
                        m.var.dims[d].name,
                        ui::axes::format_coord(c, c.value(fixed[d]), true)
                    )
                })
                .collect();
            format!(
                "{} along {} at {}",
                m.var.name,
                m.var.dims[along].name,
                parts.join(", ")
            )
        };
        let (dataset, var, cf) = (m.dataset, m.var.clone(), m.cf.clone());
        let line = self.add_pane(Pane::Line(Box::default()));
        self.focused = Some(pane);
        self.split_beside_focused(line, LinearDir::Horizontal);
        self.add_series(
            line,
            dataset,
            &var,
            cf,
            along,
            fixed,
            SeriesKind::Profile,
            label,
        );
        self.focused = Some(line);
    }

    /// Open a 3-D view's cropped plane as a heatmap beside it.
    fn open_slice(&mut self, pane: PaneId, axis: usize) {
        let Some(Pane::Scene(s)) = self.panes.get(&pane).map(|e| &e.pane) else {
            return;
        };
        let Some(z) = s.z_dim else { return };
        let Some(ds) = self.dataset(s.dataset) else {
            return;
        };
        let meta = ds.meta.clone();
        let fixed_dim = [s.x_dim, s.y_dim, z][axis];
        let mut m = MapPane::new(s.dataset, s.source_uid, &meta, &s.var);
        let (x, y) = match axis {
            2 => (s.x_dim, s.y_dim),
            1 => (s.x_dim, z),
            _ => (s.y_dim, z),
        };
        m.x_dim = x;
        m.y_dim = y;
        m.lock_aspect = axis == 2 && m.lock_aspect;
        m.indices = s.indices.clone();
        m.indices[fixed_dim] = s.crop_index(axis);
        m.color = s.color.clone();
        let id = self.add_pane(Pane::Map(Box::new(m)));
        self.focused = Some(pane);
        self.split_beside_focused(id, LinearDir::Horizontal);
        self.focused = Some(id);
        self.load_map_coords(id);
    }

    /// A line on a map: define the values along it (a section) and plot
    /// them beside the map.
    fn transect(&mut self, pane: PaneId, a: [f64; 2], b: [f64; 2]) {
        let Some(Pane::Map(m)) = self.panes.get_mut(&pane).map(|e| &mut e.pane) else {
            return;
        };
        // About two samples per cell crossed.
        let cells = (b[0] - a[0]).abs().max((b[1] - a[1]).abs());
        let n = ((cells * 2.0).ceil() as usize + 1).clamp(2, 2000);
        let spec = firstlook_core::analysis::DerivedSpec {
            name: String::new(),
            op: firstlook_core::analysis::Op::Section {
                var: m.var.path.clone(),
                x_dim: m.var.dims[m.x_dim].name.clone(),
                y_dim: m.var.dims[m.y_dim].name.clone(),
                a,
                b,
                n,
            },
        };
        m.transects.push(panes::Transect {
            ends: [a, b],
            var: None,
        });
        let steps: Vec<(String, usize)> = m
            .var
            .dims
            .iter()
            .map(|d| d.name.clone())
            .zip(m.indices.iter().copied())
            .collect();
        let dataset = m.dataset;
        let Some(ds) = self.dataset(dataset) else {
            return;
        };
        let src = ds.source.clone();
        self.jobs.spawn(move || {
            Some(Msg::SectionDefined {
                dataset,
                from: pane,
                steps: steps.clone(),
                result: src.define(&spec).map_err(|e| e.to_string()),
            })
        });
    }

    /// The section lines drawn on a map or mesh pane.
    fn transects_mut(&mut self, pane: PaneId) -> Option<&mut Vec<panes::Transect>> {
        match self.panes.get_mut(&pane).map(|e| &mut e.pane)? {
            Pane::Map(m) => Some(&mut m.transects),
            Pane::Mesh(m) => Some(&mut m.transects),
            _ => None,
        }
    }

    /// Plot a new section: a vertical section (distance × level) as a map
    /// when the field has levels, else a line of values against distance.
    fn on_section(
        &mut self,
        dataset: DatasetId,
        from: PaneId,
        steps: Vec<(String, usize)>,
        result: Result<firstlook_core::Variable, String>,
    ) {
        let var = match result {
            Ok(v) => v,
            Err(e) => {
                if let Some(ts) = self.transects_mut(from)
                    && let Some(i) = ts.iter().rposition(|t| t.var.is_none())
                {
                    ts.remove(i);
                }
                self.notify(
                    NoticeKind::Error,
                    format!("Could not take the section: {e}"),
                );
                return;
            }
        };
        self.refresh_meta(dataset);
        // The newest line on the source map belongs to this section.
        if let Some(ts) = self.transects_mut(from)
            && let Some(t) = ts.iter_mut().rev().find(|t| t.var.is_none())
        {
            t.var = Some(var.path.clone());
        }
        let Some(ds) = self.dataset(dataset) else {
            return;
        };
        let (meta, uid) = (ds.meta.clone(), ds.source.uid());
        let Some(var) = meta.variable(&var.path).cloned() else {
            return;
        };
        let indices: Vec<usize> = var
            .dims
            .iter()
            .map(|d| {
                steps
                    .iter()
                    .find(|(n, _)| *n == d.name)
                    .map(|s| s.1.min(d.len.saturating_sub(1)))
                    .unwrap_or(0)
            })
            .collect();
        let along = var.ndim() - 1;
        let cf = VarCf::analyze(&meta, &var);
        let vertical = (0..along).find(|&d| {
            var.dims[d].len > 1
                && matches!(
                    cf.dims[d].kind,
                    firstlook_core::cf::AxisKind::Vertical { .. }
                )
        });
        self.focused = Some(from);
        match vertical {
            Some(z) => {
                let mut m = MapPane::new(dataset, uid, &meta, &var);
                m.x_dim = along;
                m.y_dim = z;
                m.indices = indices;
                let id = self.add_pane(Pane::Map(Box::new(m)));
                self.split_beside_focused(id, LinearDir::Horizontal);
                self.focused = Some(id);
                self.load_map_coords(id);
            }
            None => {
                let line = self.add_pane(Pane::Line(Box::default()));
                self.split_beside_focused(line, LinearDir::Horizontal);
                let label = var.attr_str("long_name").unwrap_or(&var.name).to_string();
                self.add_series(
                    line,
                    dataset,
                    &var,
                    cf,
                    along,
                    indices,
                    SeriesKind::Profile,
                    label,
                );
                self.focused = Some(line);
            }
        }
    }

    fn series_color(&self, pane: PaneId, series: u64) -> egui::Color32 {
        match self.panes.get(&pane).map(|e| &e.pane) {
            Some(Pane::Line(l)) => l
                .series
                .iter()
                .find(|s| s.id == series)
                .map(|s| s.color)
                .unwrap_or(egui::Color32::WHITE),
            _ => egui::Color32::WHITE,
        }
    }

    /// The coordinate of a pane's dimension, and its free dimensions.
    fn pane_dims(&self, pane: PaneId) -> Option<(Vec<Coord>, Vec<usize>)> {
        match self.panes.get(&pane).map(|e| &e.pane)? {
            Pane::Map(m) => Some((m.coords.clone(), m.free_dims())),
            Pane::Line(l) => l.primary().map(|s| (s.coords.clone(), s.free_dims())),
            Pane::Scene(s) => Some((s.coords.clone(), s.free_dims())),
            Pane::Mesh(m) => Some((m.coords.clone(), m.free_dims())),
            Pane::Empty => None,
        }
    }

    fn set_pane_index(&mut self, pane: PaneId, dim: usize, index: usize) {
        match self.panes.get_mut(&pane).map(|e| &mut e.pane) {
            Some(Pane::Map(m)) => {
                if dim < m.indices.len() {
                    m.indices[dim] = index.min(m.var.dims[dim].len.saturating_sub(1));
                }
            }
            Some(Pane::Line(l)) => {
                for s in l.series.iter_mut().filter(|s| s.follows_steps()) {
                    if dim < s.fixed.len() && dim != s.along {
                        s.fixed[dim] = index.min(s.var.dims[dim].len.saturating_sub(1));
                    }
                }
            }
            Some(Pane::Scene(s)) if dim < s.indices.len() => {
                s.indices[dim] = index.min(s.var.dims[dim].len.saturating_sub(1));
            }
            Some(Pane::Mesh(m)) if dim < m.indices.len() => {
                m.indices[dim] = index.min(m.var.dims[dim].len.saturating_sub(1));
            }
            _ => {}
        }
    }

    /// Set a dimension's index; linked panes follow by coordinate value.
    pub(crate) fn set_index(&mut self, pane: PaneId, dim: usize, index: usize) {
        self.set_pane_index(pane, dim, index);
        let linked = self.panes.get(&pane).is_some_and(|e| e.linked);
        let Some((coords, _)) = self.pane_dims(pane) else {
            return;
        };
        if !linked || dim >= coords.len() {
            return;
        }
        let src = coords[dim].clone();
        let others: Vec<PaneId> = self
            .panes
            .iter()
            .filter(|(id, e)| **id != pane && e.linked)
            .map(|(id, _)| *id)
            .collect();
        for o in others {
            let Some((oc, free)) = self.pane_dims(o) else {
                continue;
            };
            if let Some(d) = panes::matching_dim(&src, &oc, &free) {
                let i = panes::translate_index(&src, index, &oc[d]);
                self.set_pane_index(o, d, i);
            }
        }
    }

    /// Step a dimension of a pane by `delta` (clamped), through linking.
    pub(crate) fn step(&mut self, pane: PaneId, dim: usize, delta: i64) {
        let cur = match self.panes.get(&pane).map(|e| &e.pane) {
            Some(Pane::Map(m)) => m.indices.get(dim).map(|&i| (i, m.var.dims[dim].len)),
            Some(Pane::Line(l)) => l
                .primary()
                .and_then(|s| s.fixed.get(dim).map(|&i| (i, s.var.dims[dim].len))),
            Some(Pane::Scene(s)) => s.indices.get(dim).map(|&i| (i, s.var.dims[dim].len)),
            Some(Pane::Mesh(m)) => m.indices.get(dim).map(|&i| (i, m.var.dims[dim].len)),
            _ => None,
        };
        if let Some((i, n)) = cur {
            let j = (i as i64 + delta).clamp(0, n as i64 - 1) as usize;
            self.set_index(pane, dim, j);
        }
    }

    /// The time shown by the focused pane, or else by the first linked
    /// pane with a time dimension: where time series draw their marker.
    pub(crate) fn time_cursor(&self) -> Option<panes::TimeCursor> {
        let of = |id: &PaneId| -> Option<panes::TimeCursor> {
            let (coords, cf, indices) = match &self.panes.get(id)?.pane {
                Pane::Map(m) => (&m.coords, &m.cf, &m.indices),
                Pane::Scene(s) => (&s.coords, &s.cf, &s.indices),
                Pane::Mesh(m) => (&m.coords, &m.cf, &m.indices),
                _ => return None,
            };
            let d = (0..coords.len()).find(|&d| {
                cf.dims.get(d).is_some_and(|c| c.kind == AxisKind::Time) && coords[d].len() > 1
            })?;
            let c = &coords[d];
            let index = *indices.get(d)?;
            Some(panes::TimeCursor {
                date: c.dim.time.as_ref().and_then(|t| t.decode(c.value(index))),
                dim: c.dim.dim.clone(),
                index,
                len: c.len(),
            })
        };
        // The focused pane; in a figure, the selected panel and then the
        // figure's other panels; then the linked panes of the View.
        let figure: Vec<PaneId> = if self.mode == Mode::Figure {
            self.figure.figure.panels.iter().map(|p| p.pane).collect()
        } else {
            Vec::new()
        };
        self.focused
            .as_ref()
            .and_then(of)
            .or_else(|| figure.iter().find_map(of))
            .or_else(|| {
                let mut ids: Vec<&PaneId> = self
                    .panes
                    .iter()
                    .filter(|(_, e)| e.linked)
                    .map(|(id, _)| id)
                    .collect();
                ids.sort();
                ids.into_iter().find_map(of)
            })
    }

    /// Give every other 3-D pane with "Link view" on the camera of pane
    /// `from`: the same angle, distance and field of view, turning around
    /// the same point in data coordinates (longitude, latitude, level),
    /// so different variables on the same grid line up exactly.
    pub(crate) fn sync_camera(&mut self, from: PaneId) {
        let Some(Pane::Scene(lead)) = self.panes.get(&from).map(|e| &e.pane) else {
            return;
        };
        if !lead.link_view {
            return;
        }
        let cam = lead.camera;
        let at = lead.target_coords();
        // Where the target sits in the box (fractions), for panes whose
        // coordinates cannot place it.
        let h = lead.half();
        let frac = [
            cam.target[0] / h[0].max(1e-6),
            cam.target[1] / h[1].max(1e-6),
            cam.target[2] / h[2].max(1e-6),
        ];
        for (id, e) in self.panes.iter_mut() {
            if *id == from {
                continue;
            }
            let Pane::Scene(s) = &mut e.pane else {
                continue;
            };
            if !s.link_view {
                continue;
            }
            let target = match at {
                [Some(x), Some(y), z] => s.world_of(x, y, z),
                _ => None,
            }
            .unwrap_or_else(|| {
                let h = s.half();
                [frac[0] * h[0], frac[1] * h[1], frac[2] * h[2]]
            });
            s.camera = firstlook_render::OrbitCamera { target, ..cam };
        }
    }

    /// "Link view" was turned on for pane `p`: take the view of another
    /// linked pane of the same sort, or (with none) lead with its own.
    fn adopt_view(&mut self, p: PaneId) {
        let Some(me) = self.panes.get(&p).map(|e| &e.pane) else {
            return;
        };
        if let Pane::Scene(_) = me {
            let other = self.panes.iter().find_map(|(id, e)| match &e.pane {
                Pane::Scene(s) if *id != p && s.link_view => Some(*id),
                _ => None,
            });
            self.sync_camera(other.unwrap_or(p));
            return;
        }
        let lead = self.view_pane_ids().into_iter().find_map(|id| {
            let e = self.panes.get(&id)?;
            let shown = e.pane.shown()?;
            (id != p && e.pane.link_view() && me.can_follow(&shown)).then_some(shown)
        });
        match lead {
            Some(shown) => {
                if let Some(e) = self.panes.get_mut(&p) {
                    e.pane.follow(&shown);
                }
            }
            None => self.sync_view(p, false),
        }
    }

    /// Give every other flat pane with "Link view" on the view of pane
    /// `from` (`fit`: the automatic fit, after a double-click).
    pub(crate) fn sync_view(&mut self, from: PaneId, fit: bool) {
        let Some(e) = self.panes.get(&from) else {
            return;
        };
        if !e.pane.link_view() {
            return;
        }
        let Some(shown) = (if fit {
            Some(view_link::Shown::Fit)
        } else {
            e.pane.shown()
        }) else {
            return;
        };
        let line = matches!(e.pane, Pane::Line(_));
        for id in self.view_pane_ids() {
            if id == from {
                continue;
            }
            let Some(e) = self.panes.get_mut(&id) else {
                continue;
            };
            // A fit carries to the same sort of pane only.
            if !e.pane.link_view() || matches!(e.pane, Pane::Line(_)) != line {
                continue;
            }
            e.pane.follow(&shown);
        }
    }

    /// Move a newly opened pane to the date that was on screen when it was
    /// opened (the nearest step of its own time axis).
    fn adopt_time(&mut self, pane: PaneId) {
        let Some(at) = self.panes.get_mut(&pane).and_then(|e| e.adopt_time.take()) else {
            return;
        };
        let Some((coords, free)) = self.pane_dims(pane) else {
            return;
        };
        let kind = |d: usize| match self.panes.get(&pane).map(|e| &e.pane) {
            Some(Pane::Map(m)) => m.cf.dims.get(d).map(|c| c.kind),
            Some(Pane::Scene(s)) => s.cf.dims.get(d).map(|c| c.kind),
            Some(Pane::Mesh(m)) => m.cf.dims.get(d).map(|c| c.kind),
            _ => None,
        };
        let Some(d) = free
            .into_iter()
            .find(|&d| kind(d) == Some(AxisKind::Time) || coords[d].dim.dim == at.dim)
        else {
            return;
        };
        let c = &coords[d];
        // By date when both axes have dates; otherwise the same step of the
        // same time dimension.
        let by_date = match (&at.date, &c.dim.time) {
            (Some(date), Some(t)) => c.index_of(t.encode(date)),
            _ => None,
        };
        let i = match by_date {
            Some(i) => i.round().max(0.0) as usize,
            None if c.dim.dim == at.dim && c.len() == at.len => at.index,
            None => return,
        };
        self.set_pane_index(pane, d, i.min(c.len().saturating_sub(1)));
    }

    /// A click or drag on a line pane at `x`: move linked panes to that
    /// time (or coordinate value).
    fn jump_to(&mut self, pane: PaneId, x: f64, time: Option<CfTime>, along: Option<String>) {
        if !self.panes.get(&pane).is_some_and(|e| e.linked) {
            return;
        }
        let targets: Vec<PaneId> = self
            .panes
            .iter()
            .filter(|(id, e)| {
                **id != pane
                    && e.linked
                    && matches!(e.pane, Pane::Map(_) | Pane::Scene(_) | Pane::Mesh(_))
            })
            .map(|(id, _)| *id)
            .collect();
        for t in targets {
            let Some((coords, free)) = self.pane_dims(t) else {
                continue;
            };
            let cf_kind = |d: usize| match self.panes.get(&t).map(|e| &e.pane) {
                Some(Pane::Map(m)) => m.cf.dims.get(d).map(|c| c.kind),
                Some(Pane::Scene(s)) => s.cf.dims.get(d).map(|c| c.kind),
                Some(Pane::Mesh(m)) => m.cf.dims.get(d).map(|c| c.kind),
                _ => None,
            };
            // A time axis moves time; any other axis only the dimension of
            // the same name (a profile's level), never an unrelated one
            // (a section's distance is in no other pane).
            let dim = free.into_iter().find(|&d| match &time {
                Some(_) => cf_kind(d) == Some(AxisKind::Time),
                None => coords[d].len() > 1 && along.as_deref() == Some(coords[d].dim.dim.as_str()),
            });
            let Some(d) = dim else { continue };
            let c = &coords[d];
            let v = match (&time, &c.dim.time) {
                (Some(axis), Some(own)) => axis.decode(x).map(|date| own.encode(&date)),
                (None, None) => Some(x),
                _ => None,
            };
            if let Some(i) = v.and_then(|v| c.index_of(v)) {
                let i = (i.round().max(0.0) as usize).min(c.len().saturating_sub(1));
                self.set_index(t, d, i);
            }
        }
    }

    // ------------------------------------------------------------------
    // Input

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

    /// Start or stop animating the focused pane's stepping dimension.
    pub(crate) fn toggle_play(&mut self) {
        if self.playback.take().is_some() {
            return;
        }
        // With nothing focused, play a View pane, and only in View: in
        // Figure mode it would animate a pane that is not on screen.
        let fallback = || {
            (self.mode == Mode::View)
                .then(|| self.view_pane_ids().into_iter().min())
                .flatten()
        };
        let Some(pane) = self.focused.or_else(fallback) else {
            return;
        };
        let dim = match self.panes.get(&pane).map(|e| &e.pane) {
            Some(Pane::Map(m)) => m.animation_dim(),
            Some(Pane::Scene(s)) => panes::animation_dim(&s.cf, &s.free_dims()),
            Some(Pane::Mesh(m)) => m.animation_dim(),
            Some(Pane::Line(l)) => l.primary().and_then(|s| {
                let free = s.free_dims();
                panes::animation_dim(&s.cf, &free)
            }),
            _ => None,
        };
        if let Some(dim) = dim {
            self.playback = Some(Playback {
                pane,
                dim,
                last_step: Instant::now() - std::time::Duration::from_secs(10),
                buffering: false,
            });
        }
    }

    /// Advance the animation when its interval has passed and the next step
    /// is loaded in every map pane that follows it (no half-drawn frames).
    fn playback_tick(&mut self, ctx: &egui::Context) {
        let Some(mut pb) = self.playback else { return };
        let Some(entry) = self.panes.get(&pb.pane) else {
            self.playback = None;
            return;
        };
        let interval = 1.0 / self.settings.play_fps.clamp(0.1, 60.0) as f64;
        let elapsed = pb.last_step.elapsed().as_secs_f64();
        if elapsed < interval {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(interval - elapsed));
            return;
        }
        let (idx, n) = match &entry.pane {
            Pane::Map(m) => (m.indices[pb.dim], m.var.dims[pb.dim].len),
            Pane::Line(l) => match l.primary() {
                Some(s) => (s.fixed[pb.dim], s.var.dims[pb.dim].len),
                None => {
                    self.playback = None;
                    return;
                }
            },
            Pane::Scene(s) => (s.indices[pb.dim], s.var.dims[pb.dim].len),
            Pane::Mesh(m) => (m.indices[pb.dim], m.var.dims[pb.dim].len),
            Pane::Empty => {
                self.playback = None;
                return;
            }
        };
        let next = if idx + 1 < n {
            idx + 1
        } else if self.settings.play_loop {
            0
        } else {
            self.playback = None;
            return;
        };
        let linked = entry.linked;
        // Panes in hidden tabs are not drawn, so their buffers are unknown:
        // only visible panes hold playback back.
        let visible: std::collections::HashSet<PaneId> = self
            .tree
            .active_tiles()
            .into_iter()
            .filter_map(|t| match self.tree.tiles.get(t) {
                Some(egui_tiles::Tile::Pane(p)) => Some(*p),
                _ => None,
            })
            .collect();
        let ready = self
            .panes
            .iter()
            .filter(|(id, _)| visible.contains(id))
            .filter(|(id, e)| **id == pb.pane || (linked && e.linked))
            .all(|(_, e)| match &e.pane {
                Pane::Map(m) => m.ready_ahead >= 1,
                // 3-D panes read each step whole: wait until it is in.
                Pane::Scene(s) => s.loading.is_none(),
                Pane::Mesh(m) => m.loading.is_none(),
                _ => true,
            });
        if ready {
            self.set_index(pb.pane, pb.dim, next);
            pb.last_step = Instant::now();
            pb.buffering = false;
        } else {
            pb.buffering = true;
        }
        self.playback = Some(pb);
        ctx.request_repaint();
    }

    /// Whether a remote connection is still being set up (a view waits
    /// for its remote files meanwhile).
    pub(crate) fn remote_busy(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.remotes.iter().any(|c| {
                !matches!(
                    c.state(),
                    remote::ConnState::Connected
                        | remote::ConnState::Closed
                        | remote::ConnState::Failed(_)
                )
            })
        }
        #[cfg(target_arch = "wasm32")]
        false
    }

    /// Ask where to save `kind` (a native dialog on its own thread).
    pub(crate) fn save_dialog(
        &mut self,
        kind: SaveKind,
        title: &str,
        default_name: &str,
        filters: &[(&str, &[&str])],
    ) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            // For scripted use (and tests): save into this folder without
            // asking.
            if let Some(dir) = std::env::var_os("FIRSTLOOK_SAVE_DIR") {
                self.save_to(kind, PathBuf::from(dir).join(default_name));
                return;
            }
            use ui::file_browser::{BrowseFor, Request};
            let title = title.to_string();
            let name = default_name.to_string();
            let filters: Vec<(String, Vec<String>)> = filters
                .iter()
                .map(|(n, e)| (n.to_string(), e.iter().map(|x| x.to_string()).collect()))
                .collect();
            if !ui::file_browser::system_dialog_available() {
                self.browse(Request {
                    what: BrowseFor::Save { kind, filters },
                    title,
                    name,
                    why: NO_SYSTEM_DIALOG.into(),
                });
                return;
            }
            let tx = self.save_tx.clone();
            let browse = self.browse_tx.clone();
            let ctx = self.egui_ctx.clone();
            let spawned = std::thread::Builder::new()
                .name("save-dialog".into())
                .spawn(move || {
                    let start = std::time::Instant::now();
                    let mut d = rfd::FileDialog::new()
                        .set_title(&title)
                        .set_file_name(&name);
                    for (n, e) in &filters {
                        d = d.add_filter(n, e);
                    }
                    if let Some(p) = d.save_file() {
                        let _ = tx.send((kind, p));
                    } else if start.elapsed() < ui::file_browser::TOO_QUICK {
                        let _ = browse.send(Request {
                            what: BrowseFor::Save { kind, filters },
                            title,
                            name,
                            why: SYSTEM_DIALOG_FAILED.into(),
                        });
                    }
                    ctx.request_repaint();
                });
            if let Err(e) = spawned {
                self.notify(
                    NoticeKind::Error,
                    format!("Cannot show the save dialog: {e}"),
                );
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (kind, title, default_name, filters);
        }
    }

    /// Save to a path chosen in a dialog.
    fn save_to(&mut self, kind: SaveKind, path: PathBuf) {
        match kind {
            SaveKind::FigureFile => {
                let mut path = path;
                if path.extension().is_none() {
                    path.set_extension(figure::file::FIGURE_EXTENSION);
                }
                let json = self.capture_figure().to_json();
                #[cfg(not(target_arch = "wasm32"))]
                match std::fs::write(&path, json) {
                    Ok(()) => self.notify(
                        NoticeKind::Info,
                        format!("Saved the figure to {}", path.display()),
                    ),
                    Err(e) => self.notify(NoticeKind::Error, format!("{}: {e}", path.display())),
                }
                #[cfg(target_arch = "wasm32")]
                let _ = json;
            }
            #[cfg(not(target_arch = "wasm32"))]
            SaveKind::Figure { format } => {
                let mut path = path;
                if path.extension().is_none() {
                    path.set_extension(format.ext());
                }
                self.fig_export = Some(figure::render::FigExport::new(path, format));
            }
            SaveKind::View => {
                let mut path = path;
                if path.extension().is_none() {
                    path.set_extension(view::FILE_EXTENSION);
                }
                let json = self.capture_view().to_json();
                #[cfg(not(target_arch = "wasm32"))]
                match std::fs::write(&path, json) {
                    Ok(()) => self.notify(
                        NoticeKind::Info,
                        format!("Saved the view to {}", path.display()),
                    ),
                    Err(e) => self.notify(
                        NoticeKind::Error,
                        format!("Could not save {}: {e}", path.display()),
                    ),
                }
                #[cfg(target_arch = "wasm32")]
                let _ = json;
            }
            #[cfg(not(target_arch = "wasm32"))]
            SaveKind::Image { target, format } => {
                let mut path = path;
                if path.extension().is_none() {
                    path.set_extension(format.ext());
                }
                self.capture = Some(export::Capture::new(target, format, path));
                self.egui_ctx.request_repaint();
            }
            #[cfg(not(target_arch = "wasm32"))]
            SaveKind::Animation {
                target,
                pane,
                dim,
                steps,
                orbit,
                format,
                fps,
                colors: limits,
            } => {
                let mut path = path;
                if path.extension().is_none() {
                    path.set_extension(format.ext());
                }
                let restore = self
                    .pane_dims(pane)
                    .and(self.pane_index(pane, dim))
                    .unwrap_or(0);
                let yaw = match self.panes.get(&pane).map(|e| &e.pane) {
                    Some(Pane::Scene(s)) if orbit => Some(s.camera.yaw),
                    _ => None,
                };
                self.playback = None;
                // An orbit shows one step: its colors as they are now.
                let limits = if orbit {
                    export::AnimColors::AsShown
                } else {
                    limits
                };
                let mut colors = Vec::new();
                for (id, e) in self.panes.iter_mut() {
                    let (color, range) = match &mut e.pane {
                        Pane::Map(m) => (&mut m.color, m.range),
                        Pane::Mesh(m) => (&mut m.color, m.range),
                        Pane::Scene(s) => (&mut s.color, s.range),
                        _ => continue,
                    };
                    colors.push((*id, color.clone()));
                    // Freeze color limits at what is shown now (over all
                    // frames: once the first pass has found them).
                    if limits == export::AnimColors::AsShown {
                        color.limits = state::LimitsMode::Manual;
                        color.manual = range;
                    }
                }
                self.anim_capture = Some(export::AnimCapture {
                    target,
                    pane,
                    dim,
                    steps,
                    k: 0,
                    settle: 0,
                    waited: 0,
                    requested: false,
                    image: Default::default(),
                    encoder: Some(export::anim::Encoder::start(format, path.clone(), fps)),
                    path,
                    restore,
                    colors,
                    orbit: yaw.map(|y| (y, None)),
                    scan: (limits == export::AnimColors::AllFrames).then(Vec::new),
                    cancel: false,
                });
                self.egui_ctx.request_repaint();
            }
            #[cfg(not(target_arch = "wasm32"))]
            SaveKind::Data { pane, format } => {
                let mut path = path;
                if path.extension().is_none() {
                    path.set_extension(format.ext());
                }
                self.export_data(pane, format, path);
            }
        }
    }

    /// Write what a pane shows as CSV or NetCDF (on a job).
    #[cfg(not(target_arch = "wasm32"))]
    fn export_data(&mut self, pane: PaneId, format: export::DataFormat, path: PathBuf) {
        let Some(e) = self.panes.get(&pane) else {
            return;
        };
        let done = |r: Result<(), String>, path: &std::path::Path| {
            Some(Msg::Exported {
                result: r.map(|_| path.display().to_string()),
            })
        };
        match &e.pane {
            Pane::Map(m) => {
                let Some(ds) = self.dataset(m.dataset) else {
                    return;
                };
                let (src, meta) = (ds.source.clone(), ds.meta.clone());
                let (var, x, y, idx, coords) = (
                    m.var.clone(),
                    m.x_dim,
                    m.y_dim,
                    m.indices.clone(),
                    m.coords.clone(),
                );
                self.notify(
                    NoticeKind::Info,
                    format!("Exporting the {} plane…", var.name),
                );
                self.jobs.spawn(move || {
                    let r = export::data::map_plane(
                        src.as_ref(),
                        &meta,
                        &var,
                        x,
                        y,
                        &idx,
                        &coords,
                        format,
                        &path,
                    );
                    done(r, &path)
                });
            }
            Pane::Line(l) => {
                let mut out = Vec::new();
                let mut source = String::new();
                for s in l.series.iter().filter(|s| s.visible) {
                    let Some(SeriesState::Ready { values, .. }) = &s.state else {
                        continue;
                    };
                    let meta = self.dataset(s.dataset).map(|d| d.meta.clone());
                    if source.is_empty() {
                        source = self
                            .dataset(s.dataset)
                            .map(|d| view::location_key(d.source.location()))
                            .unwrap_or_default();
                    }
                    let coord = s.coords[s.along].clone();
                    let coord_var = coord
                        .dim
                        .var
                        .as_deref()
                        .and_then(|p| meta.as_ref()?.variable(p).cloned());
                    out.push(export::data::SeriesOut {
                        label: s.label.clone(),
                        name: s.var.name.clone(),
                        units: s.var.units().map(str::to_string),
                        coord,
                        coord_var,
                        values: values.to_vec(),
                    });
                }
                self.jobs
                    .spawn(move || done(export::data::series(&out, &source, format, &path), &path));
            }
            Pane::Mesh(m) => {
                let (Some(g), Some(v)) = (&m.geom, &m.values) else {
                    self.notify(NoticeKind::Info, "The mesh has not loaded yet.");
                    return;
                };
                let (g, values, var) = (g.clone(), v.data.clone(), m.var.clone());
                let source = self
                    .dataset(m.dataset)
                    .map(|d| view::location_key(d.source.location()))
                    .unwrap_or_default();
                self.jobs.spawn(move || {
                    let r = export::data::mesh(
                        &g.geometry.centers,
                        &values,
                        &var,
                        &source,
                        format,
                        &path,
                    );
                    done(r, &path)
                });
            }
            _ => self.notify(
                NoticeKind::Info,
                "Focus a map, mesh or line plot to export its data.",
            ),
        }
    }

    /// The current index of `dim` in a pane.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(crate) fn pane_index(&self, pane: PaneId, dim: usize) -> Option<usize> {
        match &self.panes.get(&pane)?.pane {
            Pane::Map(m) => m.indices.get(dim).copied(),
            Pane::Scene(s) => s.indices.get(dim).copied(),
            Pane::Mesh(m) => m.indices.get(dim).copied(),
            Pane::Line(l) => l.primary().and_then(|s| s.fixed.get(dim).copied()),
            Pane::Empty => None,
        }
    }

    /// Whether the panes an export shows have finished drawing the current
    /// step (every tile, series, scene and mesh plane in).
    #[cfg(not(target_arch = "wasm32"))]
    fn export_ready(&self, target: export::Target) -> bool {
        let shown = |id: &PaneId| match target {
            export::Target::Pane(p) => *id == p,
            export::Target::All => self.pane_rects.contains_key(id),
        };
        self.panes
            .keys()
            .filter(|id| shown(id))
            .all(|id| self.pane_ready(*id))
    }

    /// Whether a pane has everything it needs drawn (tiles, 3-D data, series).
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(crate) fn pane_ready(&self, id: PaneId) -> bool {
        self.panes.get(&id).is_none_or(|e| match &e.pane {
            Pane::Map(m) => {
                m.tiles_missing == 0
                    && m.shown_plane.as_ref() == Some(&m.plane())
                    && m.stats.is_some()
                    && (m.stats_current || m.color.limits == state::LimitsMode::Manual)
            }
            Pane::Scene(s) => {
                s.loading.is_none() && s.data_key.as_deref() == Some(s.wanted_key().as_str())
            }
            Pane::Mesh(m) => {
                m.loading.is_none() && m.values_key.as_deref() == Some(m.values_key().as_str())
            }
            Pane::Line(l) => l
                .series
                .iter()
                .all(|s| !matches!(s.state, Some(panes::SeriesState::Loading { .. }))),
            Pane::Empty => true,
        })
    }

    /// Point a 3-D pane's camera at `yaw` (radians).
    #[cfg(not(target_arch = "wasm32"))]
    fn set_yaw(&mut self, pane: PaneId, yaw: f32) {
        if let Some(Pane::Scene(s)) = self.panes.get_mut(&pane).map(|e| &mut e.pane) {
            s.camera.yaw = yaw;
        }
        // Linked views turn with it (they show in a whole-view export).
        self.sync_camera(pane);
    }

    /// Drive an animation capture: step, wait until drawn, screenshot,
    /// feed the encoder; finish on a job.
    #[cfg(not(target_arch = "wasm32"))]
    fn anim_tick(&mut self, ctx: &egui::Context) {
        let Some(a) = &mut self.anim_capture else {
            return;
        };
        let (pane, dim) = (a.pane, a.dim);
        if a.cancel || a.k >= a.steps.len() {
            let a = self.anim_capture.take().unwrap();
            match a.orbit {
                Some((yaw, _)) => self.set_yaw(pane, yaw),
                None => self.set_index(pane, dim, a.restore),
            }
            for (id, c) in &a.colors {
                match self.panes.get_mut(id).map(|e| &mut e.pane) {
                    Some(Pane::Map(m)) => m.color = c.clone(),
                    Some(Pane::Mesh(m)) => m.color = c.clone(),
                    Some(Pane::Scene(s)) => s.color = c.clone(),
                    _ => {}
                }
            }
            let (cancelled, path) = (a.cancel, a.path.clone());
            if let Some(enc) = a.encoder {
                self.jobs.spawn(move || {
                    let r = enc.finish();
                    if cancelled {
                        let _ = std::fs::remove_file(&path);
                        return Some(Msg::Exported {
                            result: Err("cancelled".into()),
                        });
                    }
                    Some(Msg::Exported {
                        result: r.map(|_| path.display().to_string()),
                    })
                });
            }
            return;
        }
        let want = a.steps[a.k];
        let target = a.target;
        if !a.requested {
            if let Some((yaw0, applied)) = a.orbit
                && applied != Some(want)
            {
                // Evenly around once; the last frame stops one short of
                // the first so the loop does not repeat a frame.
                let n = a.steps.len().max(1) as f32;
                a.orbit = Some((yaw0, Some(want)));
                a.settle = 0;
                self.set_yaw(pane, yaw0 + std::f32::consts::TAU * want as f32 / n);
                ctx.request_repaint();
                return;
            }
            let a = self.anim_capture.as_ref().unwrap();
            if a.orbit.is_none() && self.pane_index(pane, dim) != Some(want) {
                self.set_index(pane, dim, want);
                if let Some(a) = &mut self.anim_capture {
                    a.settle = 0;
                }
                ctx.request_repaint();
                return;
            }
            let a = self.anim_capture.as_mut().unwrap();
            a.settle += 1;
            a.waited += 1;
            // A new step may bring tiles in over a few frames; an orbit
            // only moves the camera, drawn in full on the next frame.
            let settle = if a.orbit.is_some() { 1 } else { 3 };
            let ready = a.settle >= settle && self.export_ready(target);
            let a = self.anim_capture.as_mut().unwrap();
            if !ready && a.waited < 3600 {
                ctx.request_repaint();
                return;
            }
            if a.scan.is_some() {
                self.scan_colors();
                ctx.request_repaint();
                return;
            }
            let a = self.anim_capture.as_mut().unwrap();
            a.requested = true;
            let slot = a.image.clone();
            let repaint = ctx.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(
                egui::ScreenshotCallback::new(move |img| {
                    *slot.lock().unwrap() = Some(img);
                    repaint.request_repaint();
                }),
            ));
            ctx.request_repaint();
            return;
        }
        let img = a.image.lock().unwrap().take();
        let Some(img) = img else {
            ctx.request_repaint();
            return;
        };
        let place = match a.target {
            export::Target::Pane(p) => self.pane_rects.get(&p).copied(),
            export::Target::All => self.canvas_rect,
        };
        let a = self.anim_capture.as_mut().unwrap();
        if let (Some((rect, _)), Some(enc)) = (place, &a.encoder) {
            enc.push(export::crop(&img, rect, ctx.pixels_per_point()));
        }
        a.k += 1;
        a.requested = false;
        a.settle = 0;
        a.waited = 0;
        ctx.request_repaint();
    }

    /// First pass of an animation with limits over all frames: widen each
    /// pane's range to cover this step's, then go on to the next step; after
    /// the last, freeze the limits and start capturing from the first.
    #[cfg(not(target_arch = "wasm32"))]
    fn scan_colors(&mut self) {
        let Some(a) = &mut self.anim_capture else {
            return;
        };
        let Some(scan) = &mut a.scan else { return };
        let tile_stats = |s: Option<(f32, f32)>| {
            s.map(|(min, max)| firstlook_core::tiles::TileStats {
                min,
                max,
                ..Default::default()
            })
        };
        for (id, e) in &self.panes {
            let (color, stats, robust) = match &e.pane {
                Pane::Map(m) => (&m.color, m.stats, m.robust),
                Pane::Mesh(m) => (&m.color, tile_stats(m.stats), m.robust),
                Pane::Scene(s) => (&s.color, tile_stats(s.stats), s.robust),
                _ => continue,
            };
            let Some((lo, hi)) = ui::map_view::range_for(&mut color.clone(), stats, robust) else {
                continue;
            };
            match scan.iter_mut().find(|(p, _)| p == id) {
                Some((_, r)) => *r = (r.0.min(lo), r.1.max(hi)),
                None => scan.push((*id, (lo, hi))),
            }
        }
        a.k += 1;
        a.settle = 0;
        a.waited = 0;
        if a.k < a.steps.len() {
            return;
        }
        let scan = a.scan.take().unwrap_or_default();
        a.k = 0;
        for (id, range) in scan {
            let color = match self.panes.get_mut(&id).map(|e| &mut e.pane) {
                Some(Pane::Map(m)) => &mut m.color,
                Some(Pane::Mesh(m)) => &mut m.color,
                Some(Pane::Scene(s)) => &mut s.color,
                _ => continue,
            };
            color.limits = state::LimitsMode::Manual;
            color.manual = range;
        }
    }

    /// Drive an image capture: a clean frame, its shapes, then the
    /// screenshot of the next frame; encoding runs on a job.
    #[cfg(not(target_arch = "wasm32"))]
    fn export_tick(&mut self, ctx: &egui::Context) {
        let Some(c) = &mut self.capture else { return };
        c.frames += 1;
        let place = match c.target {
            export::Target::Pane(p) => self.pane_rects.get(&p).copied(),
            export::Target::All => self.canvas_rect,
        };
        let Some((rect, layer)) = place else {
            self.capture = None;
            self.notify(
                NoticeKind::Error,
                "Nothing to export: the pane is not on screen.",
            );
            return;
        };
        c.rect = Some(rect);
        // The shapes of this frame (identical in the screenshotted one).
        c.shapes = ctx.graphics(|g| {
            g.get(layer)
                .map(|pl| {
                    pl.all_entries()
                        .filter(|s| s.clip_rect.intersects(rect))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default()
        });
        if !c.requested {
            c.requested = true;
            let slot = c.image.clone();
            let repaint = ctx.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(
                egui::ScreenshotCallback::new(move |img| {
                    *slot.lock().unwrap() = Some(img);
                    repaint.request_repaint();
                }),
            ));
            ctx.request_repaint();
            return;
        }
        let img = c.image.lock().unwrap().take();
        match img {
            Some(img) => {
                let c = self.capture.take().unwrap();
                let ppp = ctx.pixels_per_point();
                let (format, path, shapes) = (c.format, c.path, c.shapes);
                self.jobs.spawn(move || {
                    let crop = export::crop(&img, rect, ppp);
                    let result = export::write(format, &path, &crop, &shapes, rect, ppp)
                        .map(|_| path.display().to_string());
                    Some(Msg::Exported { result })
                });
            }
            None if c.frames > 240 => {
                self.capture = None;
                self.notify(
                    NoticeKind::Error,
                    "The screenshot for the export never arrived.",
                );
            }
            None => ctx.request_repaint(),
        }
    }

    /// Put the view's link on the clipboard.
    pub(crate) fn copy_view_link(&mut self) {
        let link = self.capture_view().to_link();
        let n = link.len();
        log::info!("view link: {link}");
        self.egui_ctx.copy_text(link);
        self.notify(
            NoticeKind::Info,
            format!("Copied a link to this view ({n} characters). Paste it into FirstLook's path bar, or open it where FirstLook is installed."),
        );
    }

    fn unmaximize(&mut self) {
        if self.maximized.take().is_some() {
            ui::layout::restore(&mut self.tree);
        }
    }

    /// Show only `pane`, or restore every pane if it is already maximized.
    pub(crate) fn toggle_maximize(&mut self, pane: PaneId) {
        if self.maximized == Some(pane) || !self.in_view_layout(pane) {
            ui::layout::restore(&mut self.tree);
            self.maximized = None;
        } else {
            ui::layout::restore(&mut self.tree);
            ui::layout::maximize(&mut self.tree, pane);
            self.maximized = Some(pane);
            self.focused = Some(pane);
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        use egui::{Key, KeyboardShortcut, Modifiers};
        let open = KeyboardShortcut::new(Modifiers::COMMAND, Key::O);
        if ctx.input_mut(|i| i.consume_shortcut(&open)) {
            self.open_dialog(ctx);
        }
        let data = KeyboardShortcut::new(Modifiers::COMMAND, Key::B);
        let controls = KeyboardShortcut::new(Modifiers::COMMAND | Modifiers::ALT, Key::B);
        let maximize = KeyboardShortcut::new(Modifiers::COMMAND, Key::M);
        let save = KeyboardShortcut::new(Modifiers::COMMAND, Key::S);
        #[cfg(not(target_arch = "wasm32"))]
        if ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::E)))
        {
            self.export_dialog = Some(self.last_export.clone());
        }
        if ctx.input_mut(|i| i.consume_shortcut(&save)) {
            self.save_dialog(
                SaveKind::View,
                "Save this session",
                "session.firstlook",
                &[("FirstLook session", &["firstlook"])],
            );
        }
        // Delete (or Backspace) removes the selected figure panel, text or
        // arrow, unless a text field is being edited.
        if self.mode == Mode::Figure
            && !ctx.text_edit_focused()
            && ctx.input_mut(|i| {
                i.consume_key(Modifiers::NONE, Key::Delete)
                    || i.consume_key(Modifiers::NONE, Key::Backspace)
            })
        {
            self.figure_delete_selected();
        }
        // Undo / redo (text fields keep their own while editing).
        if !ctx.text_edit_focused() {
            let redo = ctx.input_mut(|i| {
                i.consume_shortcut(&KeyboardShortcut::new(
                    Modifiers::COMMAND | Modifiers::SHIFT,
                    Key::Z,
                )) || i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Y))
            });
            let undo = ctx.input_mut(|i| {
                i.consume_shortcut(&KeyboardShortcut::new(Modifiers::COMMAND, Key::Z))
            });
            if redo {
                self.redo();
            } else if undo {
                self.undo();
            }
        }
        if ctx.input_mut(|i| i.consume_shortcut(&controls)) {
            self.settings.show_controls = !self.settings.show_controls;
        }
        if ctx.input_mut(|i| i.consume_shortcut(&data)) {
            self.settings.show_data = !self.settings.show_data;
        }
        if ctx.input_mut(|i| i.consume_shortcut(&maximize))
            && let Some(f) = self.focused
        {
            self.toggle_maximize(f);
        }
        if self.maximized.is_some()
            && !ctx.text_edit_focused()
            && ctx.input(|i| i.key_pressed(Key::Escape))
        {
            ui::layout::restore(&mut self.tree);
            self.maximized = None;
        }
        if ctx.text_edit_focused() {
            return;
        }
        if ctx.input(|i| i.key_pressed(Key::Space)) {
            self.toggle_play();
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
        let Some(f) = self.focused else { return };
        if left || right || up || down || home || end {
            ctx.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
            });
        }
        let Some((coords, free)) = self.pane_dims(f) else {
            return;
        };
        let cf_dims: Vec<_> = coords.iter().map(|c| c.dim.clone()).collect();
        let cf = VarCf {
            dims: cf_dims,
            ..empty_cf()
        };
        let anim = panes::animation_dim(&cf, &free);
        let second = free
            .iter()
            .copied()
            .find(|d| Some(*d) != anim && coords[*d].len() > 1);
        if let Some(d) = anim {
            let n = coords[d].len() as i64;
            for (pressed, delta) in [(left, -1), (right, 1), (home, -n), (end, n)] {
                if pressed {
                    self.step(f, d, delta);
                }
            }
        }
        if let Some(d) = second {
            if up {
                self.step(f, d, 1);
            }
            if down {
                self.step(f, d, -1);
            }
        }
        if reset {
            match self.panes.get_mut(&f).map(|e| &mut e.pane) {
                Some(Pane::Map(m)) => m.needs_fit = true,
                Some(Pane::Line(l)) => l.x_range = None,
                _ => {}
            }
        }
    }

    pub(crate) fn set_cache_budget(&mut self, mb: usize) {
        self.settings.cache_mb = mb.clamp(64, 1 << 20);
        self.store.blocks.set_budget(self.settings.cache_mb << 20);
        self.store
            .set_tile_budget(tile_cache_bytes(self.settings.cache_mb));
        self.scene_cache
            .set_cap(scene_cache_bytes(self.settings.cache_mb));
    }
}

/// Memory for finished map tiles: a third of the cache limit, at least
/// the old fixed 384 MB (playback reads ahead as far as a third of it).
fn tile_cache_bytes(cache_mb: usize) -> usize {
    ((cache_mb << 20) / 3).max(tilestore::TILE_CACHE_BYTES)
}

/// Memory for 3-D steps: half the cache limit, between 256 MB and the most
/// read ahead.
fn scene_cache_bytes(cache_mb: usize) -> usize {
    ((cache_mb << 20) / 2).clamp(256 << 20, SCENE_CACHE_BYTES)
}

fn empty_cf() -> VarCf {
    VarCf {
        decoder: Default::default(),
        dims: vec![],
        aux_coords: vec![],
        aux_lon: None,
        aux_lat: None,
        grid_mapping: None,
        mesh: None,
    }
}

/// Extra tile threads (beyond the local tile slots) for remote files:
/// tiles in flight are limited by threads too, so enough for the most.
const REMOTE_EXTRA_TILES: usize = REMOTE_MAX_TILES;
/// Remote tile requests in flight beyond the CPUs that build them, to
/// keep the link busy while they travel (see docs/BENCHMARKS.md).
const REMOTE_HEADROOM_TILES: usize = 6;
const REMOTE_MAX_TILES: usize = 48;

/// Tile requests in flight: the local tile slots, or with remote files
/// open, enough for the larger of those and the agents' CPUs plus
/// headroom for latency (at most [`REMOTE_MAX_TILES`]).
fn tiles_in_flight(local: usize, datasets: &[OpenDataset]) -> usize {
    let remote = datasets.iter().filter(|d| d.source.is_remote());
    match remote
        .map(|d| {
            d.source
                .server_ops()
                .and_then(|o| o.parallelism())
                .unwrap_or(0)
        })
        .max()
    {
        None => local,
        Some(cpus) => (local.max(cpus) + REMOTE_HEADROOM_TILES).min(REMOTE_MAX_TILES),
    }
}

/// A tile: computed by the server for remote data, from the on-disk
/// overview cache or local blocks otherwise.
fn fetch_tile(
    src: &dyn DataSource,
    blocks: &firstlook_core::tiles::BlockCache,
    var: &Variable,
    key: &TileKey,
    cancel: &CancelToken,
    disk: Option<&firstlook_core::diskcache::DiskCache>,
) -> firstlook_core::Result<Tile> {
    match src.server_ops() {
        Some(ops) => ops.tile(var, key, cancel),
        None => firstlook_core::tiles::build_tile(src, blocks, var, key, cancel, disk),
    }
}

fn series_point(
    src: &dyn DataSource,
    var: &Variable,
    along: usize,
    fixed: &[usize],
    cancel: &CancelToken,
    progress: &dyn Fn(f32),
) -> firstlook_core::Result<Vec<f32>> {
    match src.server_ops() {
        Some(ops) => ops.point_series(var, along, fixed, cancel, progress),
        None => firstlook_core::series::point_series(src, var, along, fixed, cancel, progress),
    }
}

#[allow(clippy::too_many_arguments)]
fn series_area(
    src: &dyn DataSource,
    var: &Variable,
    along: usize,
    x: (usize, usize, usize),
    y: (usize, usize, usize),
    fixed: &[usize],
    weights: Option<&[f64]>,
    cancel: &CancelToken,
    progress: &dyn Fn(f32),
) -> firstlook_core::Result<Vec<f32>> {
    match src.server_ops() {
        Some(ops) => ops.area_series(var, along, x, y, fixed, weights, cancel, progress),
        None => firstlook_core::series::area_mean_series(
            src, var, along, x, y, fixed, weights, cancel, progress,
        ),
    }
}

/// Stop the background work a pane started.
fn cancel_pane(p: &Pane) {
    if let Pane::Line(l) = p {
        for s in &l.series {
            if let Some(SeriesState::Loading { cancel, .. }) = &s.state {
                cancel.cancel();
            }
        }
    }
}

/// `lat_bnds`-style variables named by some coordinate's `bounds` attribute.
fn is_bounds_var(meta: &DatasetMeta, v: &Variable) -> bool {
    meta.all_variables()
        .any(|c| c.attr_str("bounds") == Some(v.name.as_str()))
}

impl eframe::App for FirstLookApp {
    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, SETTINGS_KEY, &self.settings);
        // The session: what is open now, once anything has been opened in
        // this run (until then the last one stays, to be restored).
        if !self.datasets.is_empty() {
            self.session_started = true;
        }
        if self.session_started {
            let text = if self.datasets.is_empty() {
                String::new()
            } else {
                self.capture_view().to_json()
            };
            storage.set_string(SESSION_KEY, text);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let started = Instant::now();
        // Wake now and then while idle, so the session is saved even if
        // FirstLook is killed rather than closed (eframe saves every 30 s,
        // but only on a frame).
        if self.session_started || !self.datasets.is_empty() {
            ctx.request_repaint_after(std::time::Duration::from_secs(31));
        }
        self.check_mode_focus();
        self.handle_messages();
        self.poll_view();
        self.handle_dropped_files(&ctx);
        self.handle_shortcuts(&ctx);
        self.playback_tick(&ctx);
        self.store.begin_frame();
        self.hover = None;
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.exporting = self.capture.is_some() || self.anim_capture.is_some();
        }
        self.pane_rects.clear();
        self.notices.retain(|n| n.at.elapsed().as_secs_f32() < 6.0);
        ui::show(self, ui);
        #[cfg(not(target_arch = "wasm32"))]
        self.export_tick(&ctx);
        #[cfg(not(target_arch = "wasm32"))]
        self.anim_tick(&ctx);
        #[cfg(not(target_arch = "wasm32"))]
        figure::render::tick(self, frame);
        #[cfg(target_arch = "wasm32")]
        let _ = frame;
        self.apply_actions();
        self.prune_markers();
        self.observe_history(&ctx);
        self.request_series();
        self.pump_tiles();
        self.pump_scenes();
        self.pump_meshes();
        self.store.end_frame();
        #[cfg(not(target_arch = "wasm32"))]
        self.remote_tick();
        if !self.notices.is_empty() || self.jobs.busy() > 0 || self.tile_jobs.busy() > 0 {
            ctx.request_repaint_after(std::time::Duration::from_millis(60));
        }
        self.sync_title(&ctx);
        let ms = started.elapsed().as_secs_f32() * 1000.0;
        self.frame_ms = if self.frame_ms == 0.0 {
            ms
        } else {
            self.frame_ms * 0.9 + ms * 0.1
        };
    }
}

impl FirstLookApp {
    /// Whether anything is open: a file, a plot, or a figure. Before that
    /// the start page shows, without the View and Figure tabs.
    pub(crate) fn has_content(&self) -> bool {
        !self.datasets.is_empty()
            || self.panes.len() > 1
            || self.panes.values().any(|e| !matches!(e.pane, Pane::Empty))
            || !self.figure_is_empty()
            || self.figure_tabs.len() > 1
    }

    /// Selection belongs to a mode. Switching mode (by any route) clears the
    /// figure selection; in View, focus is always a pane of the View layout,
    /// so the Data panel never replaces a figure panel's pane.
    fn check_mode_focus(&mut self) {
        if self.mode != self.last_mode {
            self.last_mode = self.mode;
            self.figure.selected = None;
            self.figure.item = None;
            if self.mode == Mode::Figure {
                self.focused = None;
            }
        }
        if self.mode == Mode::View && self.focused.is_some_and(|f| !self.in_view_layout(f)) {
            self.focused = self.tree.tiles.iter().find_map(|(_, t)| match t {
                egui_tiles::Tile::Pane(p) => Some(*p),
                _ => None,
            });
        }
    }

    /// Forget failed reads so they are tried again (a connection is back).
    /// Maps retry their tiles by themselves; the rest wait for this.
    pub(crate) fn retry_failed_reads(&mut self) {
        for e in self.panes.values_mut() {
            match &mut e.pane {
                Pane::Map(m) => m.error = None,
                Pane::Scene(s) if s.error.is_some() => {
                    s.error = None;
                    s.data_key = None;
                    s.loading = None;
                }
                Pane::Mesh(m) if m.error.is_some() => {
                    m.error = None;
                    m.values_key = None;
                    m.loading = None;
                }
                Pane::Line(l) => {
                    for s in &mut l.series {
                        if matches!(s.state, Some(SeriesState::Failed { .. })) {
                            s.state = None;
                        }
                    }
                }
                _ => {}
            }
        }
        self.egui_ctx.request_repaint();
    }

    /// The panes in the View layout (not those only on a figure).
    pub(crate) fn view_pane_ids(&self) -> Vec<PaneId> {
        self.tree
            .tiles
            .iter()
            .filter_map(|(_, t)| match t {
                egui_tiles::Tile::Pane(p) => Some(*p),
                _ => None,
            })
            .collect()
    }

    fn in_view_layout(&self, pane: PaneId) -> bool {
        self.tree
            .tiles
            .iter()
            .any(|(_, t)| matches!(t, egui_tiles::Tile::Pane(p) if *p == pane))
    }

    /// Put pane `id` into the current figure as a new panel (in the first
    /// free cell, adding a row when full), selected, not linked.
    pub(crate) fn add_figure_panel(&mut self, id: PaneId) {
        if let Some(e) = self.panes.get_mut(&id) {
            e.linked = false;
        }
        let (row, col) = self.figure.figure.free_cell();
        self.figure.figure.panels.push(figure::Panel::at(
            id,
            figure::Place::Cell {
                row,
                col,
                rows: 1,
                cols: 1,
            },
        ));
        self.figure.selected = Some(self.figure.figure.panels.len() - 1);
    }

    /// Remove what is selected in the figure (a panel and its pane, a text
    /// or an arrow).
    fn figure_delete_selected(&mut self) {
        if let Some(i) = self
            .figure
            .selected
            .filter(|&i| i < self.figure.figure.panels.len())
        {
            let p = self.figure.figure.remove_panel(i);
            self.figure.selected = None;
            self.focused = None;
            if let Some(e) = self.panes.remove(&p.pane) {
                cancel_pane(&e.pane);
            }
            return;
        }
        match self.figure.item.take() {
            Some(figure::ui::Item::Text(t)) if t < self.figure.figure.texts.len() => {
                self.figure.figure.texts.remove(t);
            }
            Some(figure::ui::Item::Arrow(a)) if a < self.figure.figure.arrows.len() => {
                self.figure.figure.arrows.remove(a);
            }
            _ => {}
        }
    }

    fn sync_title(&mut self, ctx: &egui::Context) {
        let title = match self.focused_pane().map(|e| &e.pane) {
            Some(Pane::Map(m)) => {
                let file = self
                    .dataset(m.dataset)
                    .map(|d| d.display_name())
                    .unwrap_or_default();
                format!("{} — {file} — FirstLook", m.var.name)
            }
            Some(p @ Pane::Line(_)) => format!("{} — FirstLook", p.title()),
            _ => "FirstLook".to_string(),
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
            .with_title("FirstLook")
            .with_inner_size([1400.0, 880.0])
            .with_min_inner_size([720.0, 480.0])
            .with_drag_and_drop(true)
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png"))
                    .unwrap_or_default(),
            ),
        ..Default::default()
    }
}
