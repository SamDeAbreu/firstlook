//! Panes: what each tile of the layout shows. A map pane draws a 2-D plane
//! of one variable; a line pane draws any number of 1-D series.

use crate::state::{ColorSettings, DatasetId, Mapping, View};
use egui::Color32;
use firstlook_core::cf::{AxisKind, CfTime, VarCf};
use firstlook_core::coords::Coord;
use firstlook_core::tiles::{PlaneKey, TileStats};
use firstlook_core::{CancelToken, DatasetMeta, Variable};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

pub type PaneId = u64;

pub struct PaneEntry {
    pub pane: Pane,
    /// Steps (time, level) follow other linked panes.
    pub linked: bool,
}

pub enum Pane {
    Map(Box<MapPane>),
    Line(Box<LinePane>),
    Empty,
}

impl Pane {
    pub fn title(&self) -> String {
        match self {
            Pane::Map(m) => m.var.name.clone(),
            Pane::Line(l) => l.title(),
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
#[derive(Debug, Clone, Copy)]
pub struct AreaMarker {
    pub series: u64,
    pub x: (usize, usize),
    pub y: (usize, usize),
    pub color: Color32,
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
    /// Detail level drawn last frame and the overview level.
    pub level: u32,
    pub overview_level: u32,
    pub tiles_missing: usize,
    pub error: Option<String>,
}

impl MapPane {
    pub fn new(dataset: DatasetId, source_uid: u64, meta: &DatasetMeta, var: &Variable) -> MapPane {
        let cf = VarCf::analyze(meta, var);
        let coords = cf.dims.iter().cloned().map(Coord::index_only).collect();
        let n = var.ndim();
        let (x, y) = cf.suggest_xy().unwrap_or((n.saturating_sub(1), 0));
        let geographic = n >= 2
            && cf.dims[x].kind == AxisKind::Longitude
            && cf.dims[y].kind == AxisKind::Latitude;
        let mut color = ColorSettings::default();
        let signed = var
            .attr_str(firstlook_core::analysis::SIGNED_ATTR)
            .is_some()
            || var.attr_str("standard_name").is_some_and(|sn| {
                sn.contains("anomaly") || sn.contains("velocity") || sn.contains("wind")
            });
        if signed {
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
            last_rect: None,
            range: (0.0, 1.0),
            stats: None,
            robust: None,
            shown_plane: None,
            markers: vec![],
            areas: vec![],
            area_drag: None,
            level: 0,
            overview_level: 0,
            tiles_missing: 0,
            error: None,
        }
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
        let ys = if self.coords[self.y_dim].ascending() {
            -1.0
        } else {
            1.0
        };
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

#[derive(Debug, Clone, PartialEq)]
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
    pub next_color: usize,
}

impl LinePane {
    pub fn new() -> LinePane {
        LinePane {
            series: vec![],
            x_range: None,
            next_color: 0,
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
}
