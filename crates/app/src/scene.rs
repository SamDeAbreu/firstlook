//! 3-D panes: surfaces, volumes and point clouds. Data is read once per
//! view (downsampled to fit the GPU), on a background job, then drawn by
//! `firstlook_render::SceneRenderer`.

use crate::state::{ColorSettings, DatasetId};
use firstlook_core::cf::{AxisKind, VarCf, classify};
use firstlook_core::coords::{Coord, read_decoded_f32};
use firstlook_core::model::DatasetMeta;
use firstlook_core::{CancelToken, DataSource, DimSlice, Hyperslab, Variable};
use firstlook_render::{Grid2D, OrbitCamera, Volume3D, VolumeMode};
use std::sync::Arc;

/// Largest surface grid side and volume side after downsampling, and the
/// most voxels and points read.
pub const SURFACE_MAX: usize = 512;
pub const VOLUME_MAX: usize = 256;
pub const VOLUME_VOXELS: usize = 12_000_000;
pub const POINTS_MAX: usize = 2_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SceneKind {
    Surface,
    Volume,
    Points,
}

impl SceneKind {
    pub fn label(self) -> &'static str {
        match self {
            SceneKind::Surface => "Surface",
            SceneKind::Volume => "Volume",
            SceneKind::Points => "Points",
        }
    }
}

/// Which variables give a point cloud's positions and color.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PointsSpec {
    pub x: String,
    pub y: String,
    pub z: Option<String>,
    pub value: String,
}

/// Opacity transfer function for volume rendering: control points
/// (value 0–1, opacity 0–1), sorted by value.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct OpacityCurve(pub Vec<[f32; 2]>);

impl OpacityCurve {
    pub fn presets() -> Vec<(&'static str, OpacityCurve)> {
        vec![
            ("Ramp", OpacityCurve(vec![[0.0, 0.0], [1.0, 0.8]])),
            (
                "High values",
                OpacityCurve(vec![[0.0, 0.0], [0.6, 0.0], [1.0, 0.9]]),
            ),
            (
                "Low values",
                OpacityCurve(vec![[0.0, 0.9], [0.4, 0.0], [1.0, 0.0]]),
            ),
            (
                "Both ends",
                OpacityCurve(vec![[0.0, 0.8], [0.3, 0.0], [0.7, 0.0], [1.0, 0.8]]),
            ),
            (
                "Middle",
                OpacityCurve(vec![[0.0, 0.0], [0.5, 0.7], [1.0, 0.0]]),
            ),
            ("Flat", OpacityCurve(vec![[0.0, 0.25], [1.0, 0.25]])),
        ]
    }

    /// 256 samples, linear between control points.
    pub fn lut(&self) -> Arc<[f32]> {
        let p = &self.0;
        (0..256)
            .map(|i| {
                let t = i as f32 / 255.0;
                match p.iter().position(|q| q[0] >= t) {
                    None => p.last().map(|q| q[1]).unwrap_or(0.0),
                    Some(0) => p[0][1],
                    Some(k) => {
                        let (a, b) = (p[k - 1], p[k]);
                        let f = if b[0] > a[0] {
                            (t - a[0]) / (b[0] - a[0])
                        } else {
                            1.0
                        };
                        a[1] + (b[1] - a[1]) * f
                    }
                }
            })
            .collect()
    }
}

/// Loaded scene data.
#[derive(Debug, Clone)]
pub enum SceneData {
    Surface(Grid2D),
    Volume(Volume3D),
    Points {
        points: Arc<[[f32; 4]]>,
        version: u64,
        /// Range of the east, north and up position variables (up reversed
        /// when it grows downward).
        extent: [[f32; 2]; 3],
    },
}

pub struct ScenePane {
    pub dataset: DatasetId,
    pub source_uid: u64,
    pub var: Variable,
    pub cf: VarCf,
    pub coords: Vec<Coord>,
    pub kind: SceneKind,
    /// Dimensions drawn along world x (east), depth (north) and up.
    pub x_dim: usize,
    pub y_dim: usize,
    pub z_dim: Option<usize>,
    pub indices: Vec<usize>,
    pub color: ColorSettings,
    pub range: (f64, f64),
    pub stats: Option<(f32, f32)>,
    pub robust: Option<(f64, f64)>,
    pub camera: OrbitCamera,
    /// Vertical exaggeration of the box (surfaces and volumes).
    pub exaggeration: f32,
    pub mode: VolumeMode,
    pub density: f32,
    pub steps: u32,
    pub curve: OpacityCurve,
    pub point_size: f32,
    pub points: Option<PointsSpec>,
    pub data: Option<SceneData>,
    /// What `data` shows, and what is being read.
    pub data_key: Option<String>,
    pub loading: Option<String>,
    pub error: Option<String>,
    pub show_box: bool,
    /// Part of the box shown, as fractions (0–1) along east, north and up.
    pub crop: [[f32; 2]; 3],
    /// Draw the crop's cut faces of a volume as solid slices.
    pub solid_cuts: bool,
}

/// The whole box.
pub const FULL_CROP: [[f32; 2]; 3] = [[0.0, 1.0]; 3];

impl ScenePane {
    /// A scene of `kind` from a map's variable, plotted dims and indices.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        dataset: DatasetId,
        source_uid: u64,
        meta: &DatasetMeta,
        var: &Variable,
        kind: SceneKind,
        x_dim: usize,
        y_dim: usize,
        indices: Vec<usize>,
        color: ColorSettings,
    ) -> ScenePane {
        let cf = VarCf::analyze(meta, var);
        let coords = cf.dims.iter().cloned().map(Coord::index_only).collect();
        // Vertical: a vertical axis if there is one, else the first other
        // dimension longer than one.
        let z_dim = (kind == SceneKind::Volume)
            .then(|| {
                let free: Vec<usize> = (0..var.ndim())
                    .filter(|&d| d != x_dim && d != y_dim && var.dims[d].len > 1)
                    .collect();
                free.iter()
                    .copied()
                    .find(|&d| matches!(cf.dims[d].kind, AxisKind::Vertical { .. }))
                    .or_else(|| {
                        free.iter()
                            .copied()
                            .find(|&d| cf.dims[d].kind != AxisKind::Time)
                    })
                    .or_else(|| free.first().copied())
            })
            .flatten();
        let points = (kind == SceneKind::Points)
            .then(|| points_spec(meta, var))
            .flatten();
        ScenePane {
            dataset,
            source_uid,
            var: var.clone(),
            cf,
            coords,
            kind,
            x_dim,
            y_dim,
            z_dim,
            indices,
            color,
            range: (0.0, 1.0),
            stats: None,
            robust: None,
            camera: OrbitCamera::default(),
            exaggeration: 1.0,
            mode: VolumeMode::Dvr,
            density: 1.0,
            steps: 256,
            curve: OpacityCurve::presets()[0].1.clone(),
            point_size: 4.0,
            points,
            data: None,
            data_key: None,
            loading: None,
            error: None,
            show_box: true,
            crop: FULL_CROP,
            solid_cuts: true,
        }
    }

    pub fn title(&self) -> String {
        format!("{} · {}", self.var.display_name(), self.kind.label())
    }

    /// Identifies the data this view needs; a change means a new read.
    pub fn wanted_key(&self) -> String {
        format!(
            "{}|{:?}|{}|{}|{:?}|{:?}|{:?}",
            self.var.path, self.kind, self.x_dim, self.y_dim, self.z_dim, self.indices, self.points
        )
    }

    /// Dimensions with sliders (not drawn).
    pub fn free_dims(&self) -> Vec<usize> {
        if self.kind == SceneKind::Points {
            return vec![];
        }
        (0..self.var.ndim())
            .filter(|&d| d != self.x_dim && d != self.y_dim && Some(d) != self.z_dim)
            .collect()
    }

    /// The coordinate value at fraction `f` (0–1) along world axis `k`
    /// (0 east, 1 north, 2 up), formatted; `None` when unknown.
    pub fn axis_value(&self, k: usize, f: f32) -> Option<String> {
        if let Some(SceneData::Points { extent, .. }) = &self.data {
            let [a, b] = extent[k];
            let v = a + (b - a) * f;
            return Some(firstlook_core::coords::format_data_value(v as f64));
        }
        let d = match k {
            0 => self.x_dim,
            1 => self.y_dim,
            _ => self.z_dim?,
        };
        let c = self.coords.get(d)?;
        let n = c.len().max(1) - 1;
        let i = (f.clamp(0.0, 1.0) as f64 * n as f64).round() as usize;
        // Index order runs east, north and up, unless the axis was flipped.
        let desc = match c.dim.kind {
            AxisKind::Vertical { down: true } => c.ascending(),
            _ => c.values.is_some() && !c.ascending(),
        };
        let i = if desc { n - i } else { i };
        if c.dim.time.is_some() || c.labels.is_some() || c.values.is_none() {
            return Some(c.format_index(i, true));
        }
        // Round to a few significant digits (uneven spacing such as depth
        // levels would otherwise print every decimal).
        let v = firstlook_core::coords::format_data_value(c.value(i));
        Some(match &c.dim.units {
            Some(u) => format!("{v} {}", firstlook_core::coords::short_units(u)),
            None => v,
        })
    }

    /// Index (along its dimension) of the crop's lower end on world axis
    /// `k`, the plane a one-plane crop shows.
    pub fn crop_index(&self, k: usize) -> usize {
        let d = match k {
            0 => self.x_dim,
            1 => self.y_dim,
            _ => self.z_dim.unwrap_or(self.x_dim),
        };
        let c = &self.coords[d];
        let n = self.var.dims[d].len.max(1) - 1;
        let i = (self.crop[k][0].clamp(0.0, 1.0) as f64 * n as f64).round() as usize;
        let desc = match c.dim.kind {
            AxisKind::Vertical { down: true } => c.ascending(),
            _ => c.values.is_some() && !c.ascending(),
        };
        if desc { n - i } else { i }
    }

    /// Fraction (0–1) along world axis `k` of coordinate value `v`.
    fn frac_of(&self, k: usize, v: f64) -> Option<f32> {
        if let Some(SceneData::Points { extent, .. }) = &self.data {
            let [a, b] = extent[k];
            return (b != a).then(|| (v as f32 - a) / (b - a));
        }
        let d = match k {
            0 => self.x_dim,
            1 => self.y_dim,
            _ => self.z_dim?,
        };
        let c = self.coords.get(d)?;
        let lon = c.dim.kind == AxisKind::Longitude;
        let i = c.index_of(v).or_else(|| {
            lon.then(|| c.index_of(v + 360.0).or_else(|| c.index_of(v - 360.0)))
                .flatten()
        })?;
        let n = (c.len().max(2) - 1) as f64;
        let desc = match c.dim.kind {
            AxisKind::Vertical { down: true } => c.ascending(),
            _ => c.values.is_some() && !c.ascending(),
        };
        let f = (i / n).clamp(0.0, 1.0);
        Some(if desc { 1.0 - f } else { f } as f32)
    }

    /// Inverse of `frac_of`: the coordinate value at fraction `f` along
    /// world axis `k` (0 east, 1 north, 2 up).
    pub fn value_of(&self, k: usize, f: f32) -> Option<f64> {
        let f = f.clamp(0.0, 1.0) as f64;
        if let Some(SceneData::Points { extent, .. }) = &self.data {
            let [a, b] = extent[k];
            return Some(a as f64 + f * (b - a) as f64);
        }
        let d = match k {
            0 => self.x_dim,
            1 => self.y_dim,
            _ => self.z_dim?,
        };
        let c = self.coords.get(d)?;
        let n = (c.len().max(2) - 1) as f64;
        let desc = match c.dim.kind {
            AxisKind::Vertical { down: true } => c.ascending(),
            _ => c.values.is_some() && !c.ascending(),
        };
        Some(c.value_at(if desc { 1.0 - f } else { f } * n))
    }

    /// The camera's turning point in data coordinates (east, north, up).
    pub fn target_coords(&self) -> [Option<f64>; 3] {
        let h = self.half();
        let t = self.camera.target;
        let fr = [
            t[0] / (2.0 * h[0]) + 0.5,
            0.5 - t[2] / (2.0 * h[2]),
            t[1] / (2.0 * h[1]) + 0.5,
        ];
        [
            self.value_of(0, fr[0]),
            self.value_of(1, fr[1]),
            self.value_of(2, fr[2]),
        ]
    }

    /// Move the turning point along world axis `k` to coordinate value `v`.
    pub fn set_target_coord(&mut self, k: usize, v: f64) {
        let Some(f) = self.frac_of(k, v) else { return };
        let h = self.half();
        match k {
            0 => self.camera.target[0] = (f - 0.5) * 2.0 * h[0],
            1 => self.camera.target[2] = (0.5 - f) * 2.0 * h[2],
            _ => self.camera.target[1] = (f - 0.5) * 2.0 * h[1],
        }
    }

    /// World position of data coordinates (x, y) and an optional vertical
    /// coordinate (the bottom of the box when absent or not applicable).
    pub fn world_of(&self, x: f64, y: f64, z: Option<f64>) -> Option<[f32; 3]> {
        let h = self.half();
        let (fx, fy) = (self.frac_of(0, x)?, self.frac_of(1, y)?);
        let fz = match (z, self.kind) {
            (Some(z), SceneKind::Volume | SceneKind::Points) => self.frac_of(2, z).unwrap_or(0.0),
            _ => 0.0,
        };
        Some([
            (fx - 0.5) * 2.0 * h[0],
            (fz - 0.5) * 2.0 * h[1],
            (0.5 - fy) * 2.0 * h[2],
        ])
    }

    /// The name of world axis `k` (0 east, 1 north, 2 up).
    pub fn axis_name(&self, k: usize) -> String {
        if let Some(p) = &self.points {
            let name = match k {
                0 => Some(&p.x),
                1 => Some(&p.y),
                _ => p.z.as_ref(),
            };
            return name
                .map(|n| n.trim_start_matches('/').to_string())
                .unwrap_or_else(|| "—".into());
        }
        let d = match k {
            0 => Some(self.x_dim),
            1 => Some(self.y_dim),
            _ => self.z_dim,
        };
        d.map(|d| self.var.dims[d].name.clone())
            .unwrap_or_else(|| "value".into())
    }

    /// Half extents of the data box in world units.
    pub fn half(&self) -> [f32; 3] {
        let s = self.var.shape();
        let geographic = self
            .cf
            .dims
            .get(self.x_dim)
            .is_some_and(|d| d.kind == AxisKind::Longitude)
            && self
                .cf
                .dims
                .get(self.y_dim)
                .is_some_and(|d| d.kind == AxisKind::Latitude);
        let (w, d) = match self.kind {
            SceneKind::Points => (1.0, 1.0),
            _ if geographic => {
                let span = |c: &Coord| -> f64 {
                    c.values
                        .as_ref()
                        .filter(|v| v.len() > 1)
                        .map(|v| (v[v.len() - 1] - v[0]).abs())
                        .unwrap_or(1.0)
                };
                (
                    span(&self.coords[self.x_dim]),
                    span(&self.coords[self.y_dim]),
                )
            }
            _ => (s[self.x_dim] as f64, s[self.y_dim] as f64),
        };
        let m = w.max(d).max(1e-9);
        let up = match self.kind {
            SceneKind::Surface => 0.18,
            SceneKind::Volume => 0.25,
            SceneKind::Points => 0.35,
        };
        [
            (0.5 * w / m) as f32,
            up * self.exaggeration,
            (0.5 * d / m) as f32,
        ]
    }
}

/// A point-cloud layout for `var`: positions from variables with the same
/// dimensions classified as longitude/x, latitude/y and vertical (or time).
pub fn points_spec(meta: &DatasetMeta, var: &Variable) -> Option<PointsSpec> {
    let peers: Vec<&Variable> = meta
        .all_variables()
        .filter(|v| {
            v.dtype.is_numeric()
                && v.dims
                    .iter()
                    .map(|d| &d.name)
                    .eq(var.dims.iter().map(|d| &d.name))
        })
        .collect();
    let find = |want: &dyn Fn(AxisKind) -> bool| {
        peers
            .iter()
            .find(|v| v.path != var.path && want(classify(v)))
            .map(|v| v.path.clone())
    };
    let x = find(&|k| k.is_horizontal_x())?;
    let y = find(&|k| k.is_horizontal_y())?;
    let z = find(&|k| matches!(k, AxisKind::Vertical { .. }))
        .or_else(|| find(&|k| k == AxisKind::Time));
    Some(PointsSpec {
        x,
        y,
        z,
        value: var.path.clone(),
    })
}

/// Whether `var` can be shown as a point cloud.
pub fn has_points(meta: &DatasetMeta, var: &Variable) -> bool {
    points_spec(meta, var).is_some()
}

static NEXT_VERSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1 << 40);

fn next_version() -> u64 {
    NEXT_VERSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// What a background read needs (cloned out of the pane).
#[derive(Debug, Clone)]
pub struct SceneRequest {
    pub kind: SceneKind,
    pub var: Variable,
    pub x_dim: usize,
    pub y_dim: usize,
    pub z_dim: Option<usize>,
    pub indices: Vec<usize>,
    pub points: Option<PointsSpec>,
    /// Flip so that index order runs east, north and up.
    pub flip: [bool; 3],
    pub meta: Arc<DatasetMeta>,
}

impl ScenePane {
    pub fn request(&self, meta: Arc<DatasetMeta>) -> SceneRequest {
        let desc = |d: usize| -> bool {
            let c = &self.coords[d];
            match c.dim.kind {
                AxisKind::Vertical { down: true } => c.ascending(),
                _ => c.values.is_some() && !c.ascending(),
            }
        };
        SceneRequest {
            kind: self.kind,
            var: self.var.clone(),
            x_dim: self.x_dim,
            y_dim: self.y_dim,
            z_dim: self.z_dim,
            indices: self.indices.clone(),
            points: self.points.clone(),
            flip: [
                desc(self.x_dim),
                desc(self.y_dim),
                self.z_dim.is_some_and(desc),
            ],
            meta,
        }
    }
}

/// Read and arrange the data for a scene; returns it with (min, max) and a
/// sample for robust limits.
pub fn load(
    src: &dyn DataSource,
    req: &SceneRequest,
    cancel: &CancelToken,
) -> Result<(SceneData, Vec<f32>), String> {
    match req.kind {
        SceneKind::Points => load_points(src, req, cancel),
        SceneKind::Surface | SceneKind::Volume => {
            let shape = req.var.shape();
            let mut drawn = vec![req.x_dim, req.y_dim];
            if req.kind == SceneKind::Volume {
                drawn.push(
                    req.z_dim
                        .ok_or("this variable has no third dimension to show as a volume")?,
                );
            }
            // Strides that bring every drawn side (and the voxel count) under
            // the limits.
            let max_side = if req.kind == SceneKind::Surface {
                SURFACE_MAX
            } else {
                VOLUME_MAX
            };
            let mut stride: Vec<usize> = drawn
                .iter()
                .map(|&d| shape[d].div_ceil(max_side).max(1))
                .collect();
            if req.kind == SceneKind::Volume {
                while drawn
                    .iter()
                    .zip(&stride)
                    .map(|(&d, &s)| shape[d].div_ceil(s))
                    .product::<usize>()
                    > VOLUME_VOXELS
                {
                    let k = (0..3).max_by_key(|&k| shape[drawn[k]] / stride[k]).unwrap();
                    stride[k] += 1;
                }
            }
            let slab = Hyperslab(
                (0..shape.len())
                    .map(|d| match drawn.iter().position(|&x| x == d) {
                        Some(k) => DimSlice {
                            start: 0,
                            count: shape[d].div_ceil(stride[k]),
                            stride: stride[k],
                        },
                        None => DimSlice::index(req.indices[d].min(shape[d].saturating_sub(1))),
                    })
                    .collect(),
            );
            let arr = read_decoded_f32(src, &req.var, &slab, cancel).map_err(|e| e.to_string())?;
            let counts: Vec<usize> = slab.0.iter().map(|s| s.count).collect();
            // Output order: outermost first — (y, x) for surfaces, (z, y, x)
            // for volumes.
            let order: Vec<usize> = drawn.iter().rev().copied().collect();
            let flips: Vec<bool> = match req.kind {
                SceneKind::Surface => vec![req.flip[1], req.flip[0]],
                _ => vec![req.flip[2], req.flip[1], req.flip[0]],
            };
            let data = reorder(&arr.data, &counts, &order, &flips);
            let sample = data.clone();
            let n = |d: usize| counts[d] as u32;
            Ok((
                match req.kind {
                    SceneKind::Surface => SceneData::Surface(Grid2D {
                        width: n(req.x_dim),
                        height: n(req.y_dim),
                        data: data.into(),
                        version: next_version(),
                    }),
                    _ => SceneData::Volume(Volume3D {
                        nx: n(req.x_dim),
                        ny: n(req.y_dim),
                        nz: n(req.z_dim.unwrap()),
                        data: data.into(),
                        version: next_version(),
                    }),
                },
                sample,
            ))
        }
    }
}

/// Transpose `data` (row-major over `counts`, unit counts elsewhere) so its
/// row-major order follows `order` (outer to inner), reversing the dims
/// marked in `flips`.
pub fn reorder(data: &[f32], counts: &[usize], order: &[usize], flips: &[bool]) -> Vec<f32> {
    let rank = counts.len();
    let mut strides = vec![1usize; rank];
    for d in (0..rank.saturating_sub(1)).rev() {
        strides[d] = strides[d + 1] * counts[d + 1];
    }
    let out_counts: Vec<usize> = order.iter().map(|&d| counts[d]).collect();
    let total: usize = out_counts.iter().product();
    let mut out = Vec::with_capacity(total);
    let mut k = vec![0usize; order.len()];
    for _ in 0..total {
        let mut off = 0;
        for (j, &d) in order.iter().enumerate() {
            let i = if flips[j] { counts[d] - 1 - k[j] } else { k[j] };
            off += i * strides[d];
        }
        out.push(data[off]);
        for j in (0..order.len()).rev() {
            k[j] += 1;
            if k[j] < out_counts[j] {
                break;
            }
            k[j] = 0;
        }
    }
    out
}

fn load_points(
    src: &dyn DataSource,
    req: &SceneRequest,
    cancel: &CancelToken,
) -> Result<(SceneData, Vec<f32>), String> {
    let spec = req.points.as_ref().ok_or(
        "no longitude/latitude (or x/y) variables with the same dimensions to place the points",
    )?;
    let var = |p: &str| {
        req.meta
            .variable(p)
            .cloned()
            .ok_or_else(|| format!("no variable {p}"))
    };
    let shape = req.var.shape();
    let total: usize = shape.iter().product();
    // Thin uniformly along the first dimension when there are too many.
    let stride = total.div_ceil(POINTS_MAX).max(1);
    let slab = Hyperslab(
        shape
            .iter()
            .enumerate()
            .map(|(d, &n)| DimSlice {
                start: 0,
                count: if d == 0 { n.div_ceil(stride) } else { n },
                stride: if d == 0 { stride } else { 1 },
            })
            .collect(),
    );
    let read = |p: &str| -> Result<Vec<f32>, String> {
        let v = var(p)?;
        Ok(read_decoded_f32(src, &v, &slab, cancel)
            .map_err(|e| e.to_string())?
            .data
            .to_vec())
    };
    let xs = read(&spec.x)?;
    let ys = read(&spec.y)?;
    let zs = match &spec.z {
        Some(z) => Some(read(z)?),
        None => None,
    };
    let vs = read(&spec.value)?;
    let range = |v: &[f32]| {
        v.iter()
            .filter(|x| x.is_finite())
            .fold((f32::MAX, f32::MIN), |(a, b), &x| (a.min(x), b.max(x)))
    };
    let (rx, ry) = (range(&xs), range(&ys));
    let rz = zs.as_deref().map(range).unwrap_or((0.0, 0.0));
    // Vertical coordinates that grow downward (depth, pressure) are flipped.
    let down = spec
        .z
        .as_deref()
        .and_then(|z| req.meta.variable(z))
        .is_some_and(|v| matches!(classify(v), AxisKind::Vertical { down: true }));
    let (wx, wy) = ((rx.1 - rx.0).max(1e-12), (ry.1 - ry.0).max(1e-12));
    let m = wx.max(wy);
    let (hx, hz) = (0.5 * wx / m, 0.5 * wy / m);
    let hy = 0.35f32;
    let norm = |v: f32, r: (f32, f32), h: f32| {
        if r.1 > r.0 {
            ((v - r.0) / (r.1 - r.0) - 0.5) * 2.0 * h
        } else {
            0.0
        }
    };
    let mut pts = Vec::with_capacity(vs.len());
    for i in 0..vs.len() {
        let (x, y) = (xs[i], ys[i]);
        let z = zs.as_ref().map(|z| z[i]).unwrap_or(0.0);
        if !(x.is_finite() && y.is_finite() && z.is_finite()) {
            continue;
        }
        let up = norm(z, rz, hy);
        pts.push([
            norm(x, rx, hx),
            if down { -up } else { up },
            -norm(y, ry, hz),
            vs[i],
        ]);
    }
    Ok((
        SceneData::Points {
            points: pts.into(),
            version: next_version(),
            extent: [
                [rx.0, rx.1],
                [ry.0, ry.1],
                if down { [rz.1, rz.0] } else { [rz.0, rz.1] },
            ],
        },
        vs,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reorder_transposes_and_flips() {
        // counts (2, 3): data[a][b] = 10a + b.
        let data: Vec<f32> = vec![0., 1., 2., 10., 11., 12.];
        // Output (b, a): b outer.
        assert_eq!(
            reorder(&data, &[2, 3], &[1, 0], &[false, false]),
            vec![0., 10., 1., 11., 2., 12.]
        );
        // Same order, a flipped.
        assert_eq!(
            reorder(&data, &[2, 3], &[0, 1], &[true, false]),
            vec![10., 11., 12., 0., 1., 2.]
        );
        // With a unit dimension in between.
        assert_eq!(
            reorder(&data, &[2, 1, 3], &[0, 2], &[false, true]),
            vec![2., 1., 0., 12., 11., 10.]
        );
    }

    #[test]
    fn opacity_lut_interpolates() {
        let c = OpacityCurve(vec![[0.0, 0.0], [0.5, 1.0], [1.0, 0.0]]);
        let l = c.lut();
        assert_eq!(l.len(), 256);
        assert!(l[0].abs() < 1e-6 && (l[127] - 0.996).abs() < 0.01 && l[255].abs() < 1e-6);
    }
}
