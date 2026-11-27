//! Application state that is independent of how it is drawn.

use firstlook_core::cf::{AxisKind, VarCf};
use firstlook_core::coords::Coord;
use firstlook_core::{
    CancelToken, DataSource, DatasetMeta, DimSlice, SharedSource, Stats, Variable,
};
use firstlook_render::{Grid2D, NormKind};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use web_time::Instant;

pub type DatasetId = u64;

pub struct OpenDataset {
    pub id: DatasetId,
    pub source: SharedSource,
    pub meta: Arc<DatasetMeta>,
    pub open_ms: f64,
}

impl OpenDataset {
    pub fn display_name(&self) -> String {
        self.source.location().file_name()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PlotKind {
    Heatmap,
    Line,
}

impl PlotKind {
    pub fn label(self) -> &'static str {
        match self {
            PlotKind::Heatmap => "Heatmap",
            PlotKind::Line => "Line",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LimitsMode {
    /// Slice minimum and maximum.
    Auto,
    /// 2nd to 98th percentile: ignores outliers.
    Robust,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColorSettings {
    pub cmap: String,
    pub reversed: bool,
    pub norm: NormKind,
    pub linthresh: f64,
    pub limits: LimitsMode,
    pub manual: (f64, f64),
    /// Center the color range on zero (diverging data).
    pub symmetric: bool,
    /// Discrete color levels; 0 = continuous.
    pub levels: u32,
    pub smooth: bool,
    pub opacity: f32,
}

impl Default for ColorSettings {
    fn default() -> Self {
        ColorSettings {
            cmap: "viridis".into(),
            reversed: false,
            norm: NormKind::Linear,
            linthresh: 1.0,
            limits: LimitsMode::Auto,
            manual: (0.0, 1.0),
            symmetric: false,
            levels: 0,
            smooth: false,
            opacity: 1.0,
        }
    }
}

/// Identifies the exact data a plot shows; a new key means a new read.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SliceKey {
    pub dataset: DatasetId,
    pub var: String,
    pub kind: PlotKind,
    /// Per dimension: the fixed index, or `usize::MAX` for plotted dims.
    pub indices: Vec<usize>,
    pub x_dim: usize,
    pub y_dim: usize,
    pub stride: (usize, usize),
}

pub struct Slice2D {
    pub grid: Grid2D,
    pub xs: DimSlice,
    pub ys: DimSlice,
    pub stats: Stats,
    pub robust: Option<(f64, f64)>,
}

impl Slice2D {
    /// Value at a source (full-resolution) cell, if loaded.
    pub fn value_at_source(&self, ix: usize, iy: usize) -> Option<f32> {
        if ix < self.xs.start || iy < self.ys.start {
            return None;
        }
        let c = (ix - self.xs.start) / self.xs.stride;
        let r = (iy - self.ys.start) / self.ys.stride;
        if c >= self.grid.width as usize || r >= self.grid.height as usize {
            return None;
        }
        self.grid
            .data
            .get(r * self.grid.width as usize + c)
            .copied()
    }
}

pub struct Slice1D {
    pub values: Arc<[f32]>,
    pub xs: DimSlice,
    pub stats: Stats,
}

pub enum SliceData {
    D2(Slice2D),
    D1(Slice1D),
}

impl SliceData {
    pub fn stats(&self) -> &Stats {
        match self {
            SliceData::D2(s) => &s.stats,
            SliceData::D1(s) => &s.stats,
        }
    }
}

pub struct Loaded {
    pub key: SliceKey,
    pub data: SliceData,
    pub read_ms: f64,
}

pub struct Pending {
    pub key: SliceKey,
    pub cancel: CancelToken,
    pub started: Instant,
}

/// The visible window: source cells per screen point and the center, in
/// source index space where cell `i` spans `[i, i + 1)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    pub center: [f64; 2],
    pub scale: [f64; 2],
}

impl View {
    pub fn lerp(&self, to: &View, t: f64) -> View {
        let l = |a: f64, b: f64| a + (b - a) * t;
        // Interpolate zoom geometrically so it feels uniform.
        let g = |a: f64, b: f64| (a.ln() + (b.ln() - a.ln()) * t).exp();
        View {
            center: [
                l(self.center[0], to.center[0]),
                l(self.center[1], to.center[1]),
            ],
            scale: [g(self.scale[0], to.scale[0]), g(self.scale[1], to.scale[1])],
        }
    }

    pub fn close_to(&self, other: &View) -> bool {
        let dc = (self.center[0] - other.center[0]).abs() / self.scale[0]
            + (self.center[1] - other.center[1]).abs() / self.scale[1];
        let ds = (self.scale[0] / other.scale[0]).ln().abs()
            + (self.scale[1] / other.scale[1]).ln().abs();
        dc < 0.5 && ds < 1e-3
    }
}

/// Maps between screen points and source index space for one canvas rect.
#[derive(Debug, Clone, Copy)]
pub struct Mapping {
    pub rect: egui::Rect,
    pub view: View,
    /// +1 when the coordinate grows rightwards with the index.
    pub xsign: f64,
    /// -1 when larger indices are drawn higher up (the usual case).
    pub ysign: f64,
}

impl Mapping {
    pub fn to_index(&self, p: egui::Pos2) -> [f64; 2] {
        let c = self.rect.center();
        [
            self.view.center[0] + self.xsign * (p.x - c.x) as f64 * self.view.scale[0],
            self.view.center[1] + self.ysign * (p.y - c.y) as f64 * self.view.scale[1],
        ]
    }

    pub fn to_screen(&self, i: [f64; 2]) -> egui::Pos2 {
        let c = self.rect.center();
        egui::pos2(
            c.x + ((i[0] - self.view.center[0]) / (self.xsign * self.view.scale[0])) as f32,
            c.y + ((i[1] - self.view.center[1]) / (self.ysign * self.view.scale[1])) as f32,
        )
    }

    pub fn x_to_screen(&self, ix: f64) -> f32 {
        self.to_screen([ix, self.view.center[1]]).x
    }

    pub fn y_to_screen(&self, iy: f64) -> f32 {
        self.to_screen([self.view.center[0], iy]).y
    }
}

pub struct Plot {
    pub dataset: DatasetId,
    pub var: Variable,
    pub cf: VarCf,
    pub coords: Vec<Coord>,
    pub coords_loaded: bool,
    pub kind: PlotKind,
    pub x_dim: usize,
    pub y_dim: usize,
    pub line_dim: usize,
    pub indices: Vec<usize>,
    pub color: ColorSettings,
    pub lock_aspect: bool,
    pub view: Option<View>,
    pub target_view: Option<View>,
    /// Refit the view when the next canvas rect is known.
    pub needs_fit: bool,
    /// The view still shows the fitted extent (refit when the canvas resizes).
    pub auto_fit: bool,
    pub last_rect: Option<egui::Rect>,
    pub loaded: Option<Loaded>,
    pub pending: Option<Pending>,
    pub error: Option<String>,
    pub layer_id: u64,
    /// Color range last used (for the colorbar and hover swatch).
    pub range: (f64, f64),
}

impl Plot {
    pub fn new(dataset: DatasetId, meta: &DatasetMeta, var: &Variable, layer_id: u64) -> Plot {
        let cf = VarCf::analyze(meta, var);
        let coords = cf.dims.iter().cloned().map(Coord::index_only).collect();
        let n = var.ndim();
        let (kind, x, y) = match cf.suggest_xy() {
            Some((x, y)) => (PlotKind::Heatmap, x, y),
            None => (PlotKind::Line, n.saturating_sub(1), 0),
        };
        let line_dim = cf.suggest_line_dim().unwrap_or(0);
        let geographic = n >= 2
            && cf.dims[x].kind == AxisKind::Longitude
            && cf.dims[y].kind == AxisKind::Latitude;
        let mut color = ColorSettings::default();
        if let Some(sn) = var.attr_str("standard_name")
            && (sn.contains("anomaly") || sn.contains("velocity") || sn.contains("wind"))
        {
            color.cmap = "balance".into();
            color.symmetric = true;
        }
        Plot {
            dataset,
            var: var.clone(),
            cf,
            coords,
            coords_loaded: false,
            kind,
            x_dim: x,
            y_dim: y,
            line_dim,
            indices: vec![0; n],
            color,
            lock_aspect: geographic,
            view: None,
            target_view: None,
            needs_fit: true,
            auto_fit: true,
            last_rect: None,
            loaded: None,
            pending: None,
            error: None,
            layer_id,
            range: (0.0, 1.0),
        }
    }

    /// Dimensions with sliders: everything not plotted.
    pub fn free_dims(&self) -> Vec<usize> {
        (0..self.var.ndim())
            .filter(|&d| match self.kind {
                PlotKind::Heatmap => d != self.x_dim && d != self.y_dim,
                PlotKind::Line => d != self.line_dim,
            })
            .collect()
    }

    /// The dimension the bottom bar steps through (time first).
    pub fn animation_dim(&self) -> Option<usize> {
        let free = self.free_dims();
        free.iter()
            .copied()
            .find(|&d| self.cf.dims[d].kind == AxisKind::Time && self.cf.dims[d].len > 1)
            .or_else(|| free.iter().copied().find(|&d| self.cf.dims[d].len > 1))
    }

    pub fn shape(&self) -> Vec<usize> {
        self.var.shape()
    }

    pub fn can_heatmap(&self) -> bool {
        self.var.dims.iter().filter(|d| d.len > 1).count() >= 2
    }

    /// Source extent of the plotted axes.
    pub fn extent(&self) -> (usize, usize) {
        let s = self.shape();
        (s[self.x_dim], s[self.y_dim])
    }

    /// Key of the slice the current settings ask for.
    pub fn slice_key(&self, max_side: usize) -> SliceKey {
        let shape = self.shape();
        let mut indices = self.indices.clone();
        let (stride, x, y) = match self.kind {
            PlotKind::Heatmap => {
                indices[self.x_dim] = usize::MAX;
                indices[self.y_dim] = usize::MAX;
                let sx = shape[self.x_dim].div_ceil(max_side).max(1);
                let sy = shape[self.y_dim].div_ceil(max_side).max(1);
                ((sx, sy), self.x_dim, self.y_dim)
            }
            PlotKind::Line => {
                indices[self.line_dim] = usize::MAX;
                let s = shape[self.line_dim].div_ceil(1 << 20).max(1);
                ((s, 1), self.line_dim, self.line_dim)
            }
        };
        SliceKey {
            dataset: self.dataset,
            var: self.var.path.clone(),
            kind: self.kind,
            indices,
            x_dim: x,
            y_dim: y,
            stride,
        }
    }

    /// Screen direction signs from the coordinates' orientation.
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

    /// The view that shows the whole field in `rect`.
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

    /// Title from CF metadata: `long_name [units]`.
    pub fn title(&self) -> String {
        match self.var.units() {
            Some(u) => format!("{} [{}]", self.var.display_name(), u),
            None => self.var.display_name().to_string(),
        }
    }
}

/// Read the 2-D or 1-D slice a key describes (runs on a worker thread).
pub fn read_slice(
    src: &dyn DataSource,
    var: &Variable,
    key: &SliceKey,
    cancel: &CancelToken,
) -> firstlook_core::Result<SliceData> {
    use firstlook_core::coords::read_decoded_f32;
    use firstlook_core::{Hyperslab, stats};
    let shape = var.shape();
    let slab: Vec<DimSlice> = (0..shape.len())
        .map(|d| {
            if d == key.x_dim {
                DimSlice::strided(0, shape[d], key.stride.0)
            } else if d == key.y_dim && key.kind == PlotKind::Heatmap {
                DimSlice::strided(0, shape[d], key.stride.1)
            } else {
                DimSlice::index(key.indices[d].min(shape[d].saturating_sub(1)))
            }
        })
        .collect();
    let arr = read_decoded_f32(src, var, &Hyperslab(slab.clone()), cancel)?;
    cancel.check()?;
    match key.kind {
        PlotKind::Line => {
            let st = Stats::of(&arr.data);
            Ok(SliceData::D1(Slice1D {
                values: arr.data,
                xs: slab[key.x_dim],
                stats: st,
            }))
        }
        PlotKind::Heatmap => {
            let xs = slab[key.x_dim];
            let ys = slab[key.y_dim];
            let (w, h) = (xs.count, ys.count);
            // Values arrive in the variable's dimension order; rows must be y.
            let data: Arc<[f32]> = if key.x_dim > key.y_dim {
                arr.data
            } else {
                let src = &arr.data;
                let mut out = vec![0f32; w * h];
                for r in 0..h {
                    for c in 0..w {
                        out[r * w + c] = src[c * h + r];
                    }
                }
                out.into()
            };
            let st = Stats::of(&data);
            let robust = stats::quantile_range(&data, 0.02, 0.98, 1 << 20);
            Ok(SliceData::D2(Slice2D {
                grid: Grid2D {
                    width: w as u32,
                    height: h as u32,
                    data,
                    version: 0,
                },
                xs,
                ys,
                stats: st,
                robust,
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mapping_roundtrip() {
        let m = Mapping {
            rect: egui::Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(400.0, 200.0)),
            view: View {
                center: [50.0, 25.0],
                scale: [0.25, 0.25],
            },
            xsign: 1.0,
            ysign: -1.0,
        };
        let p = egui::pos2(123.0, 45.0);
        let i = m.to_index(p);
        let q = m.to_screen(i);
        assert!((p - q).length() < 1e-3);
        // Top of the rect shows larger y indices.
        assert!(m.to_index(m.rect.left_top())[1] > m.to_index(m.rect.left_bottom())[1]);
    }

    #[test]
    fn view_lerp_ends() {
        let a = View {
            center: [0.0, 0.0],
            scale: [1.0, 1.0],
        };
        let b = View {
            center: [10.0, 4.0],
            scale: [4.0, 2.0],
        };
        let m = a.lerp(&b, 0.5);
        assert_eq!(m.center, [5.0, 2.0]);
        assert!((m.scale[0] - 2.0).abs() < 1e-12);
        assert!(a.lerp(&b, 1.0).close_to(&b));
    }
}
