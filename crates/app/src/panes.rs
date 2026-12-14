//! Panes: what each tile of the layout shows. A map pane draws a 2-D plane
//! of one variable; a line pane draws any number of 1-D series.

use crate::state::{ColorSettings, DatasetId, Mapping, View};
use egui::Color32;
use firstlook_core::cf::{AxisKind, CfTime, VarCf};
use firstlook_core::coords::Coord;
use firstlook_core::tiles::{PlaneKey, TileStats};
use firstlook_core::{CancelToken, DatasetMeta, Variable};
use firstlook_render::{CoordLut, ProjParams};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

pub type PaneId = u64;

pub struct PaneEntry {
    pub pane: Pane,
    /// Steps (time, level) follow other linked panes.
    pub linked: bool,
    /// The time step shown when this pane's variable was opened: it moves
    /// there once its coordinates have loaded.
    pub adopt_time: Option<TimeCursor>,
}

/// The time step on screen: its date when the time axis has one, and its
/// dimension and index either way (for time axes without dates).
#[derive(Clone, Debug)]
pub struct TimeCursor {
    pub date: Option<firstlook_core::cf::CalDateTime>,
    pub dim: String,
    pub index: usize,
    pub len: usize,
}

pub enum Pane {
    Map(Box<MapPane>),
    Line(Box<LinePane>),
    /// Surface, volume or point cloud.
    Scene(Box<crate::scene::ScenePane>),
    /// Curvilinear or unstructured grid on a map.
    Mesh(Box<crate::mesh_pane::MeshPane>),
    Empty,
}

impl Pane {
    pub fn title(&self) -> String {
        match self {
            Pane::Map(m) => m.var.name.clone(),
            Pane::Line(l) => l.title(),
            Pane::Scene(s) => s.title(),
            Pane::Mesh(m) => m.title(),
            Pane::Empty => "Empty".into(),
        }
    }
}

/// A picked point drawn on a map, tied to the series it created.
#[derive(Debug, Clone, Copy)]
pub struct Marker {
    pub series: u64,
    pub ix: usize,
    pub iy: usize,
    pub color: Color32,
}

/// An averaged box drawn on a map: `[x0, x1) × [y0, y1)` source cells.
#[derive(Debug, Clone)]
pub struct AreaMarker {
    pub series: u64,
    pub x: (usize, usize),
    pub y: (usize, usize),
    /// Corners (source index space) when the area is a polygon.
    pub poly: Option<Vec<[f64; 2]>>,
    pub color: Color32,
}

/// A section line on a map and the variable that holds the section (once
/// it is defined): closing the section's pane removes the line.
#[derive(Debug, Clone)]
pub struct Transect {
    pub ends: [[f64; 2]; 2],
    pub var: Option<String>,
}

pub struct MapPane {
    pub dataset: DatasetId,
    pub source_uid: u64,
    pub var: Variable,
    pub cf: VarCf,
    pub coords: Vec<Coord>,
    pub coords_loaded: bool,
    pub x_dim: usize,
    pub y_dim: usize,
    pub indices: Vec<usize>,
    pub color: ColorSettings,
    pub lock_aspect: bool,
    pub view: Option<View>,
    pub target_view: Option<View>,
    pub needs_fit: bool,
    pub auto_fit: bool,
    /// Keep the view when the coordinates arrive (a pane rebuilt by undo).
    pub keep_view: bool,
    /// The view was just set by typed limits (a figure keeps it instead of
    /// restoring the panel's saved view).
    pub view_typed: bool,
    /// The grid is rotated-pole: its "longitude/latitude" are not true ones.
    pub rotated_grid: bool,
    pub last_rect: Option<egui::Rect>,
    /// Color range in use.
    pub range: (f64, f64),
    /// Full-resolution statistics of the current plane (once its overview
    /// level has loaded) and a robust 2–98 % range from the overview.
    pub stats: Option<TileStats>,
    pub robust: Option<(f64, f64)>,
    /// The plane last shown completely: drawn underneath while a new step
    /// loads, so stepping never flashes empty.
    pub shown_plane: Option<PlaneKey>,
    pub markers: Vec<Marker>,
    pub areas: Vec<AreaMarker>,
    /// Shift-drag start (source index) while drawing an area box.
    pub area_drag: Option<[f64; 2]>,
    /// Selected tool and the polygon or line being drawn.
    pub tool: crate::ui::tools::Tool,
    pub draft: crate::ui::tools::Draft,
    /// Lines drawn for sections (source index space).
    pub transects: Vec<Transect>,
    /// Draw the markers, areas and section lines above (where series and
    /// slices were taken).
    pub show_marks: bool,
    /// Cell under the last right-click (for its menu).
    pub menu_at: Option<(usize, usize)>,
    /// Detail level drawn last frame and the overview level.
    pub level: u32,
    pub overview_level: u32,
    /// What the colour statistics were last computed from: plane, overview
    /// level (`u32::MAX` while only part of the first plane was in), tiles
    /// used and tile generation (they are computed again only when it
    /// changes).
    pub stats_from: Option<(PlaneKey, u32, usize, u64)>,
    /// The statistics are those of the current plane's whole overview.
    pub stats_current: bool,
    pub tiles_missing: usize,
    /// Tiles the view needs at its detail level, and the overview's tiles
    /// in and wanted (for the loading bar).
    pub tiles_total: usize,
    pub overview_ready: (usize, usize),
    pub error: Option<String>,
    /// Map projection (geographic longitude/latitude planes only); `None`
    /// shows the grid in index space.
    pub projection: Option<ProjParams>,
    pub geo_view: Option<GeoView>,
    pub geo_target: Option<GeoView>,
    /// Longitude/latitude → source cell lookup for the plotted dims.
    pub lut: Option<Arc<CoordLut>>,
    pub lut_dims: (usize, usize),
    pub coastlines: bool,
    pub graticule: bool,
    /// Consecutive next steps of the animation dimension whose tiles are all
    /// loaded (playback advances only into ready steps).
    pub ready_ahead: usize,
    /// Extra layers drawn on top (same grid), each with its own style.
    pub overlays: Vec<Overlay>,
    /// Arrows from an eastward/northward pair (wind, currents), on top.
    pub vectors: Option<Vectors>,
    /// Follow (and lead) the pan and zoom of other panes with this on.
    pub link_view: bool,
}

/// Most overlays a map can carry.
pub const MAX_OVERLAYS: usize = 4;

/// A variable drawn over a map's base layer.
#[derive(Debug, Clone)]
pub struct Overlay {
    pub var: Variable,
    pub color: ColorSettings,
    pub range: (f64, f64),
    pub stats: Option<TileStats>,
    pub robust: Option<(f64, f64)>,
    pub visible: bool,
    /// Plane, overview level, tiles and generation the statistics came from.
    pub stats_from: Option<(PlaneKey, u32, usize, u64)>,
}

/// Arrows drawn from two variables on the map's grid: the eastward (`u`)
/// and northward (`v`) components of a vector field.
#[derive(Debug, Clone)]
pub struct Vectors {
    pub u: Variable,
    pub v: Variable,
    pub visible: bool,
    /// Screen points between arrows.
    pub spacing: f32,
    /// Arrow length relative to the automatic one.
    pub scale: f32,
    /// The speed drawn as an arrow `spacing` long (from the data).
    pub ref_speed: Option<f32>,
    /// What `ref_speed` was computed from: the u and v planes, the
    /// overview level and how many of its tile pairs were loaded.
    pub ref_from: Option<(PlaneKey, PlaneKey, u32, usize)>,
    /// Streamlines `spacing` apart instead of arrows.
    pub streamlines: bool,
}

impl Vectors {
    pub fn new(u: Variable, v: Variable) -> Vectors {
        Vectors {
            u,
            v,
            visible: true,
            spacing: 32.0,
            scale: 1.0,
            ref_speed: None,
            ref_from: None,
            streamlines: false,
        }
    }
}

/// An eastward/northward pair among `vars`: by CF standard name
/// (`eastward_wind` and `northward_wind`), else by name (`u`/`v`, `ua`/`va`,
/// `uas`/`vas`, `u10`/`v10`, `uo`/`vo`, `U`/`V`, `wind_u`/`wind_v`).
/// `prefer` (a variable's path) picks the pair it belongs to when several.
pub fn vector_pair<'a>(
    vars: &[&'a Variable],
    prefer: Option<&str>,
) -> Option<(&'a Variable, &'a Variable)> {
    let mut pairs: Vec<(&Variable, &Variable)> = vec![];
    for u in vars {
        let std = u.attr_str("standard_name").unwrap_or("");
        let partner = if let Some(rest) = std.strip_prefix("eastward_") {
            let want = format!("northward_{rest}");
            vars.iter()
                .find(|v| v.attr_str("standard_name") == Some(want.as_str()))
        } else {
            None
        };
        let partner = partner.or_else(|| {
            let n = &u.name;
            let names: Vec<String> = [
                n.strip_prefix('u').map(|r| format!("v{r}")),
                n.strip_prefix('U').map(|r| format!("V{r}")),
                n.strip_suffix("_u").map(|r| format!("{r}_v")),
                n.strip_suffix("_U").map(|r| format!("{r}_V")),
            ]
            .into_iter()
            .flatten()
            .collect();
            vars.iter().find(|v| names.contains(&v.name))
        });
        if let Some(v) = partner
            && v.path != u.path
            && v.shape() == u.shape()
        {
            pairs.push((u, v));
        }
    }
    pairs
        .iter()
        .find(|(u, v)| prefer.is_some_and(|p| u.path == p || v.path == p))
        .or(pairs.first())
        .copied()
}

/// What a projected map shows: the plane point at the centre of the pane
/// and plane units per screen point.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GeoView {
    pub center: [f64; 2],
    pub scale: f64,
}

impl GeoView {
    pub fn to_screen(&self, rect: egui::Rect, p: [f64; 2]) -> egui::Pos2 {
        egui::pos2(
            rect.center().x + ((p[0] - self.center[0]) / self.scale) as f32,
            rect.center().y - ((p[1] - self.center[1]) / self.scale) as f32,
        )
    }

    pub fn to_plane(&self, rect: egui::Rect, s: egui::Pos2) -> [f64; 2] {
        [
            self.center[0] + (s.x - rect.center().x) as f64 * self.scale,
            self.center[1] - (s.y - rect.center().y) as f64 * self.scale,
        ]
    }

    /// The plane window shown in `rect`: (min, max) with y up.
    pub fn window(&self, rect: egui::Rect) -> ([f64; 2], [f64; 2]) {
        let (hw, hh) = (
            rect.width() as f64 / 2.0 * self.scale,
            rect.height() as f64 / 2.0 * self.scale,
        );
        (
            [self.center[0] - hw, self.center[1] - hh],
            [self.center[0] + hw, self.center[1] + hh],
        )
    }

    pub fn close_to(&self, o: &GeoView) -> bool {
        (self.scale / o.scale - 1.0).abs() < 1e-3
            && (self.center[0] - o.center[0]).abs() < self.scale * 0.5
            && (self.center[1] - o.center[1]).abs() < self.scale * 0.5
    }

    pub fn lerp(&self, o: &GeoView, t: f64) -> GeoView {
        GeoView {
            center: [
                self.center[0] + (o.center[0] - self.center[0]) * t,
                self.center[1] + (o.center[1] - self.center[1]) * t,
            ],
            scale: (self.scale.ln() + (o.scale.ln() - self.scale.ln()) * t).exp(),
        }
    }
}

impl MapPane {
    pub fn new(dataset: DatasetId, source_uid: u64, meta: &DatasetMeta, var: &Variable) -> MapPane {
        let cf = VarCf::analyze(meta, var);
        let coords = cf.dims.iter().cloned().map(Coord::index_only).collect();
        let n = var.ndim();
        let (x, y) = cf.suggest_xy().unwrap_or((n.saturating_sub(1), 0));
        // Rotated-pole grids look like longitude/latitude but are not.
        let rotated_grid = firstlook_core::mesh::mapping_of(meta, var).is_some_and(|m| {
            matches!(
                m.kind,
                firstlook_core::cf::gridmap::MappingKind::RotatedPole { .. }
            )
        });
        let geographic = n >= 2
            && cf.dims[x].kind == AxisKind::Longitude
            && cf.dims[y].kind == AxisKind::Latitude;
        let mut color = ColorSettings::default();
        if is_signed(var) {
            color.cmap = "balance".into();
            color.symmetric = true;
        }
        MapPane {
            dataset,
            source_uid,
            var: var.clone(),
            cf,
            coords,
            coords_loaded: false,
            x_dim: x,
            y_dim: y,
            indices: vec![0; n],
            color,
            lock_aspect: geographic,
            view: None,
            target_view: None,
            needs_fit: true,
            auto_fit: true,
            keep_view: false,
            view_typed: false,
            rotated_grid,
            last_rect: None,
            range: (0.0, 1.0),
            stats: None,
            robust: None,
            shown_plane: None,
            markers: vec![],
            areas: vec![],
            area_drag: None,
            tool: Default::default(),
            draft: Default::default(),
            transects: vec![],
            menu_at: None,
            level: 0,
            overview_level: 0,
            stats_from: None,
            stats_current: false,
            tiles_missing: 0,
            tiles_total: 0,
            overview_ready: (0, 0),
            error: None,
            projection: None,
            geo_view: None,
            geo_target: None,
            lut: None,
            lut_dims: (usize::MAX, usize::MAX),
            show_marks: true,
            coastlines: geographic,
            graticule: true,
            ready_ahead: 0,
            overlays: Vec::new(),
            vectors: None,
            link_view: false,
        }
    }

    /// Whether `v` can be drawn over this map: numeric, on the same x and y
    /// dimensions (by name and length), and not the base variable.
    pub fn overlay_compatible(&self, v: &Variable) -> bool {
        let (xd, yd) = (&self.var.dims[self.x_dim], &self.var.dims[self.y_dim]);
        v.dtype.is_numeric()
            && v.path != self.var.path
            && v.dims.iter().any(|d| d.name == xd.name && d.len == xd.len)
            && v.dims.iter().any(|d| d.name == yd.name && d.len == yd.len)
    }

    /// Add an overlay with a style that suits it.
    pub fn add_overlay(&mut self, v: &Variable) -> bool {
        if self.overlays.len() >= MAX_OVERLAYS || !self.overlay_compatible(v) {
            return false;
        }
        let mut color = ColorSettings::default();
        let signed = is_signed(v);
        color.cmap = if signed { "balance" } else { "magma" }.into();
        color.symmetric = signed;
        color.opacity = 0.7;
        self.overlays.push(Overlay {
            var: v.clone(),
            color,
            range: (0.0, 1.0),
            stats: None,
            robust: None,
            visible: true,
            stats_from: None,
        });
        true
    }

    /// The overlay's plane matching this map's: same x/y dims, other dims
    /// at the base variable's index for the same dimension name, else 0.
    pub fn overlay_plane(&self, o: &Overlay) -> Option<PlaneKey> {
        self.plane_of(&o.var)
    }

    /// `var`'s plane matching this map's (see [`Self::overlay_plane`]).
    pub fn plane_of(&self, var: &Variable) -> Option<PlaneKey> {
        let (xn, yn) = (
            &self.var.dims[self.x_dim].name,
            &self.var.dims[self.y_dim].name,
        );
        let x = var.dims.iter().position(|d| &d.name == xn)?;
        let y = var.dims.iter().position(|d| &d.name == yn)?;
        let fixed = var
            .dims
            .iter()
            .enumerate()
            .map(|(d, dim)| {
                if d == x || d == y {
                    return 0;
                }
                self.var
                    .dims
                    .iter()
                    .position(|b| b.name == dim.name)
                    .map(|b| self.indices[b].min(dim.len.saturating_sub(1)))
                    .unwrap_or(0)
            })
            .collect();
        Some(PlaneKey {
            source: self.source_uid,
            var: var.path.clone(),
            x_dim: x,
            y_dim: y,
            fixed,
        })
    }

    /// Plotted as longitude (x) against latitude (y), with coordinate values.
    pub fn is_geographic(&self) -> bool {
        !self.rotated_grid
            && self.coords_loaded
            && self.cf.dims[self.x_dim].kind == AxisKind::Longitude
            && self.cf.dims[self.y_dim].kind == AxisKind::Latitude
            && self.coords[self.x_dim].values.is_some()
            && self.coords[self.y_dim].values.is_some()
    }

    /// The longitude/latitude lookup for the plotted dims (built on demand).
    pub fn geo_lut(&mut self) -> Option<Arc<CoordLut>> {
        if !self.is_geographic() {
            return None;
        }
        if self.lut.is_none() || self.lut_dims != (self.x_dim, self.y_dim) {
            let lon = self.coords[self.x_dim].values.clone()?;
            let lat = self.coords[self.y_dim].values.clone()?;
            let id = {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                (self.source_uid, &self.var.path, self.x_dim, self.y_dim).hash(&mut h);
                h.finish()
            };
            self.lut = CoordLut::build(id, &lon, &lat).map(Arc::new);
            self.lut_dims = (self.x_dim, self.y_dim);
        }
        self.lut.clone()
    }

    /// Projected and drawable: a projection is chosen and the grid is
    /// geographic.
    pub fn projected(&mut self) -> Option<(ProjParams, Arc<CoordLut>)> {
        let p = self.projection?;
        Some((p, self.geo_lut()?))
    }

    /// Fit the data's longitude/latitude extent (or the whole map) into
    /// `rect` with a small margin.
    pub fn geo_fit(&self, rect: egui::Rect, p: &ProjParams) -> GeoView {
        let [x0, y0, x1, y1] = self.geo_bounds(p);
        let (w, h) = (rect.width().max(1.0) as f64, rect.height().max(1.0) as f64);
        let scale = ((x1 - x0) / w).max((y1 - y0) / h) * 1.04;
        GeoView {
            center: [(x0 + x1) / 2.0, (y0 + y1) / 2.0],
            scale,
        }
    }

    /// The data's extent on the projected plane: [x0, y0, x1, y1].
    pub fn geo_bounds(&self, p: &ProjParams) -> [f64; 4] {
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        if let (Some(lon), Some(lat)) = (
            &self.coords[self.x_dim].values,
            &self.coords[self.y_dim].values,
        ) && !lon.is_empty()
            && !lat.is_empty()
        {
            let (lo0, lo1) = (
                lon[0].min(lon[lon.len() - 1]),
                lon[0].max(lon[lon.len() - 1]),
            );
            let (la0, la1) = (
                lat[0].min(lat[lat.len() - 1]),
                lat[0].max(lat[lat.len() - 1]),
            );
            let global = lo1 - lo0 > 300.0;
            for i in 0..=40 {
                for j in 0..=40 {
                    // A global map spans the projection's centre ±180°;
                    // the ends sit just inside, since the projection wraps
                    // +180° to −180° (the right edge was missed, so the map
                    // came out off-centre and cut on the right).
                    let lon = if global {
                        p.lon0 + (-180.0 + 360.0 * i as f64 / 40.0).clamp(-179.999, 179.999)
                    } else {
                        lo0 + (lo1 - lo0) * i as f64 / 40.0
                    };
                    let lat = la0 + (la1 - la0) * j as f64 / 40.0;
                    if let Some(q) = p.forward(lon, lat) {
                        x0 = x0.min(q[0]);
                        x1 = x1.max(q[0]);
                        y0 = y0.min(q[1]);
                        y1 = y1.max(q[1]);
                    }
                }
            }
        }
        if !(x1 > x0 && y1 > y0) {
            let e = p.extent();
            (x0, y0, x1, y1) = (e[0], e[1], e[2], e[3]);
        }
        [x0, y0, x1, y1]
    }

    pub fn plane(&self) -> PlaneKey {
        let mut fixed = self.indices.clone();
        fixed[self.x_dim] = 0;
        fixed[self.y_dim] = 0;
        PlaneKey {
            source: self.source_uid,
            var: self.var.path.clone(),
            x_dim: self.x_dim,
            y_dim: self.y_dim,
            fixed,
        }
    }

    /// Dimensions with sliders: everything not plotted.
    pub fn free_dims(&self) -> Vec<usize> {
        (0..self.var.ndim())
            .filter(|&d| d != self.x_dim && d != self.y_dim)
            .collect()
    }

    /// The dimension the bottom bar steps through (time first).
    pub fn animation_dim(&self) -> Option<usize> {
        animation_dim(&self.cf, &self.free_dims())
    }

    pub fn shape(&self) -> Vec<usize> {
        self.var.shape()
    }

    pub fn extent(&self) -> (usize, usize) {
        let s = self.shape();
        (s[self.x_dim], s[self.y_dim])
    }

    pub fn signs(&self) -> (f64, f64) {
        let xs = if self.coords[self.x_dim].ascending() {
            1.0
        } else {
            -1.0
        };
        // Values grow upward, except for axes that point down (depth,
        // pressure), which grow downward so the surface is at the top.
        let c = &self.coords[self.y_dim];
        let down = matches!(c.dim.kind, AxisKind::Vertical { down: true });
        let ys = if c.ascending() != down { -1.0 } else { 1.0 };
        (xs, ys)
    }

    pub fn fit_view(&self, rect: egui::Rect) -> View {
        let (nx, ny) = self.extent();
        let (nx, ny) = (nx.max(1) as f64, ny.max(1) as f64);
        let (w, h) = (rect.width().max(1.0) as f64, rect.height().max(1.0) as f64);
        let scale = if self.lock_aspect {
            let ux = self.coords[self.x_dim].step().abs().max(1e-12);
            let uy = self.coords[self.y_dim].step().abs().max(1e-12);
            let k = (nx * ux / w).max(ny * uy / h);
            [k / ux, k / uy]
        } else {
            [nx / w, ny / h]
        };
        View {
            center: [nx / 2.0, ny / 2.0],
            scale,
        }
    }

    pub fn mapping(&self, rect: egui::Rect) -> Option<Mapping> {
        let view = self.view?;
        let (xsign, ysign) = self.signs();
        Some(Mapping {
            rect,
            view,
            xsign,
            ysign,
        })
    }

    pub fn title(&self) -> String {
        match self.var.units() {
            Some(u) => format!("{} [{}]", self.var.display_name(), u),
            None => self.var.display_name().to_string(),
        }
    }

    /// Area weights for rows `[y0, y1)`: cos(latitude) on latitude axes.
    pub fn row_weights(&self, y0: usize, y1: usize) -> Option<Vec<f64>> {
        let c = &self.coords[self.y_dim];
        (c.dim.kind == AxisKind::Latitude && c.values.is_some()).then(|| {
            (y0..y1)
                .map(|j| c.value(j).to_radians().cos().max(0.0))
                .collect()
        })
    }
}

/// Time first, then any other dimension longer than one.
pub fn animation_dim(cf: &VarCf, free: &[usize]) -> Option<usize> {
    free.iter()
        .copied()
        .find(|&d| cf.dims[d].kind == AxisKind::Time && cf.dims[d].len > 1)
        .or_else(|| free.iter().copied().find(|&d| cf.dims[d].len > 1))
}

/// Okabe–Ito colors (color-blind safe) for series and their markers.
pub const SERIES_COLORS: [Color32; 8] = [
    Color32::from_rgb(0x56, 0xB4, 0xE9),
    Color32::from_rgb(0xE6, 0x9F, 0x00),
    Color32::from_rgb(0x00, 0x9E, 0x73),
    Color32::from_rgb(0xF0, 0xE4, 0x42),
    Color32::from_rgb(0xCC, 0x79, 0xA7),
    Color32::from_rgb(0xD5, 0x5E, 0x00),
    Color32::from_rgb(0x00, 0x72, 0xB2),
    Color32::from_rgb(0xBB, 0xBB, 0xBB),
];

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum SeriesKind {
    /// Along `along` at the series' fixed indices (follows the pane's sliders).
    Profile,
    /// Along `along` at a point picked on a map.
    Point,
    /// Area mean over a box picked on a map.
    Area {
        x_dim: usize,
        x: (usize, usize),
        y_dim: usize,
        y: (usize, usize),
        weights: Option<Vec<f64>>,
    },
    /// Area mean over cells of a mesh (a box or polygon on a mesh pane):
    /// each cell's indices along the horizontal dims `dims`, and its area.
    Cells {
        dims: Vec<usize>,
        cells: Vec<(Vec<usize>, f64)>,
    },
}

/// What a series asks the reader for; a change means a new read.
#[derive(Debug, Clone, PartialEq)]
pub struct SeriesKey {
    pub dataset: DatasetId,
    pub var: String,
    pub along: usize,
    pub fixed: Vec<usize>,
    pub kind: SeriesKind,
}

pub enum SeriesState {
    Loading {
        key: SeriesKey,
        cancel: CancelToken,
        progress: Arc<AtomicU32>,
    },
    Ready {
        key: SeriesKey,
        values: Arc<[f32]>,
        ms: f64,
    },
    Failed {
        key: SeriesKey,
        error: String,
    },
}

impl SeriesState {
    pub fn key(&self) -> &SeriesKey {
        match self {
            SeriesState::Loading { key, .. }
            | SeriesState::Ready { key, .. }
            | SeriesState::Failed { key, .. } => key,
        }
    }

    pub fn progress(&self) -> Option<f32> {
        match self {
            SeriesState::Loading { progress, .. } => {
                Some(f32::from_bits(progress.load(Ordering::Relaxed)))
            }
            _ => None,
        }
    }
}

pub struct Series {
    pub id: u64,
    pub label: String,
    pub dataset: DatasetId,
    pub var: Variable,
    pub cf: VarCf,
    pub along: usize,
    pub fixed: Vec<usize>,
    pub kind: SeriesKind,
    pub color: Color32,
    pub visible: bool,
    /// Coordinates of every dimension (index-only until loaded).
    pub coords: Vec<Coord>,
    pub state: Option<SeriesState>,
    /// X position of each value on the pane's axis (see `line_view::series_xs`).
    pub xs: Arc<[f64]>,
    pub style: SeriesStyle,
}

/// How a series is drawn: width (× the default), dashes, markers.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SeriesStyle {
    pub width: f32,
    pub dash: Dash,
    pub marker: MarkerKind,
}

impl Default for SeriesStyle {
    fn default() -> Self {
        SeriesStyle {
            width: 1.0,
            dash: Dash::Solid,
            marker: MarkerKind::Auto,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Dash {
    Solid,
    Dashed,
    Dotted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum MarkerKind {
    /// Dots when there are few points.
    Auto,
    None,
    Circle,
    Square,
    Triangle,
}

impl Series {
    pub fn key(&self) -> SeriesKey {
        let mut fixed = self.fixed.clone();
        if self.along < fixed.len() {
            fixed[self.along] = 0;
        }
        SeriesKey {
            dataset: self.dataset,
            var: self.var.path.clone(),
            along: self.along,
            fixed,
            kind: self.kind.clone(),
        }
    }

    pub fn follows_steps(&self) -> bool {
        self.kind == SeriesKind::Profile
    }

    pub fn values(&self) -> Option<&Arc<[f32]>> {
        match &self.state {
            Some(SeriesState::Ready { values, .. }) => Some(values),
            _ => None,
        }
    }

    pub fn x_coord(&self) -> &Coord {
        &self.coords[self.along]
    }

    pub fn free_dims(&self) -> Vec<usize> {
        match &self.kind {
            SeriesKind::Profile => (0..self.var.ndim()).filter(|&d| d != self.along).collect(),
            _ => vec![],
        }
    }
}

/// Seconds since 1970-01-01 in a series' own calendar: the common x scale
/// for time axes, so series from different files line up.
pub fn unix_ref(t: &CfTime) -> CfTime {
    CfTime::parse("seconds since 1970-01-01", Some(t.calendar.name())).unwrap_or(*t)
}

pub struct LinePane {
    pub series: Vec<Series>,
    /// Visible x range (None = fit all).
    pub x_range: Option<(f64, f64)>,
    /// Fixed y range (None = fit the data).
    pub y_range: Option<(f64, f64)>,
    /// Follow (and lead) the x range of other line plots with this on.
    pub link_view: bool,
    pub next_color: usize,
    /// Set when drawn as a figure panel: what the axes around it show.
    pub drawn: Option<LineAxes>,
    /// The coordinate runs up the vertical axis and the values across
    /// (e.g. for vertical profiles).
    pub swap: bool,
    /// Show the legend (the series names) on the plot.
    pub legend: bool,
    /// The coordinate and value ranges drawn last frame (for the controls).
    pub shown: Option<((f64, f64), (f64, f64))>,
}

/// The ranges a line plot was drawn with, for a figure's axes (as shown:
/// x across, y up). With `swap` the coordinate (and `time`) is on y.
#[derive(Debug, Clone)]
pub struct LineAxes {
    pub x: (f64, f64),
    pub y: (f64, f64),
    pub time: Option<firstlook_core::cf::CfTime>,
    pub x_label: String,
    pub y_label: String,
    pub swap: bool,
}

impl LinePane {
    pub fn new() -> LinePane {
        LinePane {
            series: vec![],
            x_range: None,
            y_range: None,
            link_view: false,
            next_color: 0,
            drawn: None,
            swap: false,
            legend: true,
            shown: None,
        }
    }

    pub fn next_color(&mut self) -> Color32 {
        let c = SERIES_COLORS[self.next_color % SERIES_COLORS.len()];
        self.next_color += 1;
        c
    }

    pub fn title(&self) -> String {
        match self.series.first() {
            None => "Line plot".into(),
            Some(s) if self.series.len() == 1 => s.label.clone(),
            Some(s) => format!("{} + {} more", s.var.name, self.series.len() - 1),
        }
    }

    /// The series whose dims the pane's sliders drive.
    pub fn primary(&self) -> Option<&Series> {
        self.series.iter().find(|s| s.follows_steps())
    }
}

impl Default for LinePane {
    fn default() -> Self {
        Self::new()
    }
}

/// Find the dimension of `coords` that matches `dim` of `src` for linking:
/// same name first, then same axis kind (time, vertical).
pub fn matching_dim(src: &Coord, coords: &[Coord], candidates: &[usize]) -> Option<usize> {
    candidates
        .iter()
        .copied()
        .find(|&d| coords[d].dim.dim == src.dim.dim)
        .or_else(|| {
            candidates.iter().copied().find(|&d| {
                matches!(
                    (coords[d].dim.kind, src.dim.kind),
                    (AxisKind::Time, AxisKind::Time)
                        | (AxisKind::Vertical { .. }, AxisKind::Vertical { .. })
                )
            })
        })
}

/// The index of `to` nearest the coordinate of `from` at `i`: by date for
/// time axes, by value otherwise, by index when values are unknown.
pub fn translate_index(from: &Coord, i: usize, to: &Coord) -> usize {
    let n = to.len().max(1);
    let target = match (&from.dim.time, &to.dim.time, &from.values, &to.values) {
        (Some(ft), Some(tt), Some(_), Some(_)) => {
            ft.decode(from.value(i)).map(|date| tt.encode(&date))
        }
        (None, None, Some(_), Some(_)) => Some(from.value(i)),
        _ => None,
    };
    match target.and_then(|v| to.index_of(v)) {
        Some(f) => (f.round().max(0.0) as usize).min(n - 1),
        None => i.min(n - 1),
    }
}

/// Whether a variable takes both signs around a meaningful zero (anomalies,
/// winds, currents, vorticity, divergence), so it gets a diverging colormap
/// centred on zero.
pub fn is_signed(v: &Variable) -> bool {
    const WORDS: [&str; 7] = [
        "anomaly",
        "velocity",
        "wind",
        "current",
        "vorticity",
        "divergence",
        "tendency",
    ];
    v.attr_str(firstlook_core::analysis::SIGNED_ATTR).is_some()
        || v.attr_str("standard_name")
            .is_some_and(|sn| WORDS.iter().any(|w| sn.contains(w)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use firstlook_core::cf::DimCoord;

    fn coord(name: &str, kind: AxisKind, values: Vec<f64>, time: Option<CfTime>) -> Coord {
        Coord {
            dim: DimCoord {
                dim: name.into(),
                len: values.len(),
                var: None,
                kind,
                units: None,
                long_name: None,
                time,
                bounds: None,
            },
            values: Some(values.into()),
            labels: None,
        }
    }

    #[test]
    fn link_by_date_across_units() {
        let days = CfTime::parse("days since 2000-01-01", None).unwrap();
        let hours = CfTime::parse("hours since 2000-01-01", None).unwrap();
        let a = coord("time", AxisKind::Time, vec![0.0, 1.0, 2.0, 3.0], Some(days));
        let b = coord(
            "valid_time",
            AxisKind::Time,
            (0..96).map(|h| h as f64 * 6.0).collect(),
            Some(hours),
        );
        assert_eq!(matching_dim(&a, std::slice::from_ref(&b), &[0]), Some(0));
        assert_eq!(translate_index(&a, 2, &b), 8); // day 2 = hour 48 = index 8
    }

    #[test]
    fn link_levels_by_value() {
        let a = coord(
            "plev",
            AxisKind::Vertical { down: true },
            vec![1000.0, 850.0, 500.0],
            None,
        );
        let b = coord(
            "lev",
            AxisKind::Vertical { down: true },
            vec![1000.0, 925.0, 850.0, 700.0, 500.0],
            None,
        );
        assert_eq!(translate_index(&a, 1, &b), 2);
        assert_eq!(translate_index(&a, 2, &b), 4);
    }

    fn var(name: &str, std: Option<&str>, n: usize) -> Variable {
        use firstlook_core::model::{AttrValue, Attribute, DType, Dimension};
        Variable {
            name: name.into(),
            path: format!("/{name}"),
            dims: vec![Dimension {
                name: "x".into(),
                len: n,
                unlimited: false,
            }],
            dtype: DType::F32,
            attrs: std
                .map(|s| Attribute {
                    name: "standard_name".into(),
                    value: AttrValue::Str(s.into()),
                })
                .into_iter()
                .collect(),
            storage: Default::default(),
        }
    }

    #[test]
    fn vector_pairs_by_standard_name_or_name() {
        let names =
            |p: Option<(&Variable, &Variable)>| p.map(|(u, v)| (u.name.clone(), v.name.clone()));
        // By standard_name, whatever the variables are called.
        let a = var("east", Some("eastward_sea_water_velocity"), 4);
        let b = var("north", Some("northward_sea_water_velocity"), 4);
        let t = var("temp", None, 4);
        assert_eq!(
            names(vector_pair(&[&t, &b, &a], None)),
            Some(("east".into(), "north".into()))
        );
        // By name: uas/vas, U/V, wind_u/wind_v.
        for (u, v) in [("uas", "vas"), ("U", "V"), ("wind_u", "wind_v")] {
            let (x, y) = (var(u, None, 4), var(v, None, 4));
            assert_eq!(
                names(vector_pair(&[&y, &x], None)),
                Some((u.into(), v.into()))
            );
        }
        // Different shapes don't pair; nothing pairs with itself.
        let (u, v) = (var("u", None, 4), var("v", None, 5));
        assert_eq!(names(vector_pair(&[&u, &v], None)), None);
        // The pair holding the plotted variable comes first.
        let (u1, v1, u2, v2) = (
            var("u", None, 4),
            var("v", None, 4),
            var("u10", None, 4),
            var("v10", None, 4),
        );
        assert_eq!(
            names(vector_pair(&[&u1, &v1, &u2, &v2], Some("/v10"))),
            Some(("u10".into(), "v10".into()))
        );
    }
}
