//! 3-D panes: surfaces, volumes and point clouds. Data is read once per
//! view (downsampled to fit the GPU), on a background job, then drawn by
//! `firstlook_render::SceneRenderer`.

use crate::panes::PaneId;
use crate::state::{ColorSettings, DatasetId};
use firstlook_core::cf::{AxisKind, VarCf, classify};
use firstlook_core::coords::{Coord, read_decoded_f32, read_display_f32};
use firstlook_core::model::DatasetMeta;
use firstlook_core::{CancelToken, DataSource, DimSlice, Hyperslab, Variable};
use firstlook_render::{GlobeGeom, Grid2D, OrbitCamera, Volume3D, VolumeMode};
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

/// How far a read has got, in pieces.
#[derive(Debug)]
pub struct Progress {
    pub done: std::sync::atomic::AtomicUsize,
    pub total: std::sync::atomic::AtomicUsize,
    pub start: web_time::Instant,
}

impl Progress {
    pub fn new() -> Arc<Progress> {
        Arc::new(Progress {
            done: 0.into(),
            total: 0.into(),
            start: web_time::Instant::now(),
        })
    }

    /// The part read, when known.
    pub fn fraction(&self) -> Option<f32> {
        use std::sync::atomic::Ordering::Relaxed;
        let total = self.total.load(Relaxed);
        (total > 0).then(|| self.done.load(Relaxed) as f32 / total as f32)
    }
}

pub struct ScenePane {
    pub dataset: DatasetId,
    pub source_uid: u64,
    pub var: Variable,
    pub cf: VarCf,
    pub coords: Vec<Coord>,
    /// Whether `coords` holds the values read from the file; until then
    /// the data is not read (which way an axis runs decides its order).
    pub coords_loaded: bool,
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
    /// [`VolumeMode::Iso`]: the surface's value (`None`: the middle of the
    /// color range).
    pub iso: Option<f64>,
    pub density: f32,
    pub steps: u32,
    pub curve: OpacityCurve,
    pub point_size: f32,
    pub points: Option<PointsSpec>,
    pub data: Option<SceneData>,
    /// What `data` shows, and what is being read.
    pub data_key: Option<String>,
    pub loading: Option<String>,
    /// The read of the step shown next, as it goes.
    pub progress: Option<Arc<Progress>>,
    pub error: Option<String>,
    pub show_box: bool,
    /// Share the camera with the other 3-D panes that have this on.
    pub link_view: bool,
    /// Volumes: size the box by the true extents of its three axes
    /// (distances where the units allow, else cell counts).
    pub keep_aspect: bool,
    /// Part of the box shown, as fractions (0–1) along east, north and up.
    pub crop: [[f32; 2]; 3],
    /// Draw the crop's cut faces of a volume as solid slices.
    pub solid_cuts: bool,
    /// The crop removes what is inside it (cuts a wedge or corner out)
    /// instead of keeping it.
    pub crop_out: bool,
    /// A volume on longitude, latitude and a level drawn as a spherical
    /// shell around the Earth (levels as layers) instead of a box.
    pub globe: bool,
    /// The shell's thickness as a fraction of the globe's radius.
    pub shell: f32,
    /// How the shell's levels are spaced between its inner and outer
    /// surface.
    pub z_spacing: ZSpacing,
}

/// How a shell's levels are spaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum ZSpacing {
    /// Every level equally thick.
    #[default]
    Even,
    /// In proportion to the vertical coordinate (height, depth, pressure).
    Value,
    /// In proportion to its logarithm (log-pressure, close to height).
    Log,
}

impl ZSpacing {
    pub fn label(self) -> &'static str {
        match self {
            ZSpacing::Even => "Even",
            ZSpacing::Value => "By value",
            ZSpacing::Log => "By log of value",
        }
    }
}

/// The level fraction at each of [`firstlook_render::ZMAP_N`] radius
/// fractions, for levels at transformed heights `h` (one per texel, in
/// texel order, strictly monotonic); `None` when they are not.
pub fn zmap_of(h: &[f64]) -> Option<[f32; firstlook_render::ZMAP_N]> {
    use firstlook_render::ZMAP_N;
    let n = h.len();
    if n < 2 || h.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let sign = if h[n - 1] > h[0] { 1.0 } else { -1.0 };
    let h: Vec<f64> = h.iter().map(|v| v * sign).collect();
    if h.windows(2).any(|w| w[1] <= w[0]) {
        return None;
    }
    // Layer edges half-way between levels, and half a spacing past the
    // first and last.
    let e0 = h[0] - 0.5 * (h[1] - h[0]);
    let e1 = h[n - 1] + 0.5 * (h[n - 1] - h[n - 2]);
    let mut knots = vec![(0.0, 0.0)];
    for (k, v) in h.iter().enumerate() {
        knots.push(((v - e0) / (e1 - e0), (k as f64 + 0.5) / n as f64));
    }
    knots.push((1.0, 1.0));
    let mut z = [0.0f32; ZMAP_N];
    let mut j = 0;
    for (k, out) in z.iter_mut().enumerate() {
        let g = k as f64 / (ZMAP_N - 1) as f64;
        while j + 2 < knots.len() && knots[j + 1].0 < g {
            j += 1;
        }
        let ((g0, f0), (g1, f1)) = (knots[j], knots[j + 1]);
        let t = if g1 > g0 {
            ((g - g0) / (g1 - g0)).clamp(0.0, 1.0)
        } else {
            0.0
        };
        *out = (f0 + (f1 - f0) * t) as f32;
    }
    Some(z)
}

/// Outer radius of a globe volume in world units (about the size of the
/// default box in view).
pub const GLOBE_RADIUS: f32 = 0.62;

/// The default shell thickness (a fraction of the radius).
/// Turn `camera` to look at the globe's (`lon`, `lat`) from straight above
/// (degrees), around the globe's centre.
pub fn face_globe(camera: &mut OrbitCamera, lon: f64, lat: f64) {
    let (l, p) = (lon.to_radians() as f32, lat.to_radians() as f32);
    // The eye is along (sin yaw cos p, sin p, cos yaw cos p); a point on the
    // globe at (cos φ cos λ, sin φ, −cos φ sin λ).
    camera.yaw = l.cos().atan2(-l.sin());
    camera.pitch = p.clamp(-1.5, 1.5);
    camera.target = [0.0; 3];
}

/// The longitude and latitude (degrees) the camera looks down on.
pub fn globe_facing(camera: &OrbitCamera) -> (f64, f64) {
    let lon = (-camera.yaw.cos()).atan2(camera.yaw.sin()).to_degrees() as f64;
    let lat = (camera.pitch.to_degrees() as f64).clamp(-89.0, 89.0);
    ((lon + 540.0).rem_euclid(360.0) - 180.0, lat)
}

pub fn default_shell() -> f32 {
    0.3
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
            coords_loaded: false,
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
            iso: None,
            density: 1.0,
            steps: 256,
            curve: OpacityCurve::presets()[0].1.clone(),
            point_size: 4.0,
            points,
            data: None,
            data_key: None,
            loading: None,
            progress: None,
            error: None,
            show_box: true,
            link_view: false,
            keep_aspect: false,
            crop: FULL_CROP,
            solid_cuts: true,
            crop_out: false,
            globe: false,
            shell: default_shell(),
            z_spacing: ZSpacing::Even,
        }
    }

    /// Whether this can be drawn on the globe: a volume over longitude and
    /// latitude (with coordinates) and a third dimension.
    pub fn can_globe(&self) -> bool {
        let has = |d: usize, k: AxisKind| {
            self.cf.dims.get(d).is_some_and(|c| c.kind == k)
                && self
                    .coords
                    .get(d)
                    .is_none_or(|c| c.values.is_none() || !c.is_empty())
        };
        self.kind == SceneKind::Volume
            && self.z_dim.is_some()
            && ((has(self.x_dim, AxisKind::Longitude) && has(self.y_dim, AxisKind::Latitude))
                || self.wrapped())
    }

    /// A grid with no geographic coordinates (and no grid mapping): on the
    /// globe it is stretched over the sphere, x all the way round and y
    /// from pole to pole, as the flat globe draws it.
    pub fn wrapped(&self) -> bool {
        let kind = |d: usize| self.cf.dims.get(d).map(|c| c.kind);
        !(kind(self.x_dim) == Some(AxisKind::Longitude)
            && kind(self.y_dim) == Some(AxisKind::Latitude))
            && self.cf.grid_mapping.is_none()
            && self.x_dim != self.y_dim
    }

    /// Where the loaded volume sits on the globe, when drawn there.
    pub fn globe_geom(&self) -> Option<GlobeGeom> {
        if !self.globe || !self.can_globe() {
            return None;
        }
        let Some(SceneData::Volume(vol)) = &self.data else {
            return None;
        };
        let z = self.z_dim?;
        let r_out = GLOBE_RADIUS;
        let r_in = r_out * (1.0 - self.shell.clamp(0.01, 0.95));
        let zmap = self.z_map(vol.nz).unwrap_or(firstlook_render::EVEN_Z);
        if self.wrapped() {
            // Texels spread evenly over the sphere, centred in their cells.
            let (nx, ny) = (vol.nx.max(1) as f32, vol.ny.max(1) as f32);
            return Some(GlobeGeom {
                lon0: -180.0 + 180.0 / nx,
                dlon: 360.0 / nx,
                lat0: -90.0 + 90.0 / ny,
                dlat: 180.0 / ny,
                global: true,
                r_in,
                r_out,
                zmap,
            });
        }
        let shape = self.var.shape();
        let strides = volume_strides(&shape, &[self.x_dim, self.y_dim, z]);
        // Coordinates of the first and last texel (after the flips that
        // make them ascend), and the step between texels.
        let ends = |k: usize, d: usize, n: u32| -> Option<(f64, f64)> {
            let c = self.coords.get(d)?;
            let v = c.values.as_ref()?;
            let count = shape[d].div_ceil(strides[k]);
            if n as usize != count || count == 0 {
                return None;
            }
            let (a, b) = (v.first()?, v.get((count - 1) * strides[k])?);
            let (lo, hi) = if a <= b { (*a, *b) } else { (*b, *a) };
            let step = if count > 1 {
                (hi - lo) / (count - 1) as f64
            } else {
                1.0
            };
            Some((lo, step))
        };
        let (lon0, dlon) = ends(0, self.x_dim, vol.nx)?;
        let (lat0, dlat) = ends(1, self.y_dim, vol.ny)?;
        if dlon <= 0.0 || dlat <= 0.0 {
            return None;
        }
        // All the way round when the texels cover 360° (within a step).
        let global = (dlon * vol.nx as f64 - 360.0).abs() < dlon;
        Some(GlobeGeom {
            lon0: lon0 as f32,
            dlon: dlon as f32,
            lat0: lat0 as f32,
            dlat: dlat as f32,
            global,
            r_in,
            r_out,
            zmap,
        })
    }

    /// The shell's level spacing for `nz` texels, when not even (and the
    /// vertical coordinate allows it).
    fn z_map(&self, nz: u32) -> Option<[f32; firstlook_render::ZMAP_N]> {
        if self.z_spacing == ZSpacing::Even || nz < 2 {
            return None;
        }
        let h: Vec<f64> = (0..nz)
            .map(|k| {
                let v = self.value_of(2, self.texel_frac(k as f32 + 0.5, nz))?;
                match self.z_spacing {
                    ZSpacing::Log => (v > 0.0).then(|| v.ln()),
                    _ => Some(v),
                }
            })
            .collect::<Option<_>>()?;
        zmap_of(&h)
    }

    /// Whether the shell's levels can be spaced by `z` (the vertical
    /// coordinate has values, all positive for the logarithm).
    pub fn z_spacing_ok(&self, z: ZSpacing) -> bool {
        let Some(c) = self.z_dim.and_then(|d| self.coords.get(d)) else {
            return false;
        };
        let Some(v) = c.values.as_ref() else {
            return false;
        };
        match z {
            ZSpacing::Even => true,
            ZSpacing::Value => v.len() > 1,
            ZSpacing::Log => v.len() > 1 && v.iter().all(|x| *x > 0.0),
        }
    }

    /// Cut out the part facing the camera: on the globe a 90° wedge of
    /// longitude from pole to pole, in a box the nearest corner (an eighth).
    pub fn cut_wedge(&mut self) {
        self.crop = FULL_CROP;
        if let (Some(g), Some(SceneData::Volume(v))) = (self.globe_geom(), &self.data) {
            let (lon, _) = globe_facing(&self.camera);
            let turn = g.dlon as f64 * v.nx.max(1) as f64;
            let c = (lon - g.lon0 as f64 + 0.5 * g.dlon as f64).rem_euclid(360.0) / turn;
            let w = (45.0 / turn).min(0.5);
            self.crop[0] = if g.global {
                // Round the whole globe the wedge may cross the seam.
                [
                    (c - w).rem_euclid(1.0) as f32,
                    (c + w).rem_euclid(1.0) as f32,
                ]
            } else {
                let lo = (c - w).clamp(0.0, 1.0 - 2.0 * w);
                [lo as f32, (lo + 2.0 * w) as f32]
            };
        } else {
            let e = self.camera.eye();
            let half = |pos: bool| if pos { [0.5, 1.0] } else { [0.0, 0.5] };
            self.crop = [half(e.x > 0.0), half(e.z < 0.0), half(e.y > 0.0)];
        }
        self.crop_out = true;
        self.solid_cuts = true;
    }

    /// The isosurface's value: as set, else the middle of the color range.
    pub fn iso_value(&self) -> f64 {
        self.iso
            .filter(|v| v.is_finite())
            .unwrap_or(0.5 * (self.range.0 + self.range.1))
    }

    /// Texels along the loaded volume's vertical (1 when none).
    fn volume_nz(&self) -> u32 {
        match &self.data {
            Some(SceneData::Volume(v)) => v.nz.max(1),
            _ => 1,
        }
    }

    /// Fraction along the vertical axis (as [`Self::value_of`] takes it)
    /// of texture depth `d` texels into `nz`.
    fn texel_frac(&self, d: f32, nz: u32) -> f32 {
        if nz < 2 {
            return 0.5;
        }
        ((d - 0.5) / (nz - 1) as f32).clamp(0.0, 1.0)
    }

    pub fn title(&self) -> String {
        let link = if self.link_view {
            " · view linked"
        } else {
            ""
        };
        format!(
            "{} · {}{link}",
            self.var.display_name(),
            if self.globe && self.can_globe() {
                "Globe (all z levels)"
            } else {
                self.kind.label()
            }
        )
    }

    /// Identifies the data this view needs; a change means a new read.
    pub fn wanted_key(&self) -> String {
        self.key_at(&self.indices)
    }

    /// The time dimension among the sliders, if any (what read-ahead
    /// follows).
    pub fn animation_dim(&self) -> Option<usize> {
        crate::panes::animation_dim(&self.cf, &self.free_dims())
    }

    /// The key of the same view at other indices (another time step).
    pub fn key_at(&self, indices: &[usize]) -> String {
        format!(
            "{}|{}|{:?}|{}|{}|{:?}|{:?}|{:?}",
            self.dataset,
            self.var.path,
            self.kind,
            self.x_dim,
            self.y_dim,
            self.z_dim,
            indices,
            self.points
        )
    }

    /// Bytes held by the loaded data (to size the read-ahead).
    pub fn data_bytes(&self) -> usize {
        match &self.data {
            Some(SceneData::Volume(v)) => v.data.len() * 4,
            Some(SceneData::Surface(g)) => g.data.len() * 4,
            Some(SceneData::Points { points, .. }) => points.len() * 16,
            None => 0,
        }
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
    pub(crate) fn frac_of(&self, k: usize, v: f64) -> Option<f32> {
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
        self.coords_at(self.camera.target)
    }

    /// On a wrapped globe: the fraction between the first and last cell
    /// centres (as [`Self::value_of`] takes it) of a point a fraction `t` of
    /// the way round (or from pole to pole), where cells fill the sphere.
    fn cell_frac(&self, k: usize, t: f64) -> f32 {
        let n = self.axis_len(k) as f64;
        ((t * n - 0.5) / (n - 1.0).max(1.0)) as f32
    }

    /// The inverse of [`Self::cell_frac`].
    fn sphere_frac(&self, k: usize, f: f32) -> f64 {
        let n = self.axis_len(k) as f64;
        (f as f64 * (n - 1.0).max(1.0) + 0.5) / n.max(1.0)
    }

    fn axis_len(&self, k: usize) -> usize {
        let d = if k == 0 { self.x_dim } else { self.y_dim };
        self.var.dims.get(d).map_or(1, |d| d.len.max(1))
    }

    /// Data coordinates (x, y and the vertical) of world point `t`.
    pub fn coords_at(&self, t: [f32; 3]) -> [Option<f64>; 3] {
        if let Some(g) = self.globe_geom() {
            let (lon, lat, r) = GlobeGeom::coords(t);
            let gf = (r - g.r_in) / (g.r_out - g.r_in);
            let nz = self.volume_nz();
            let z = (0.0..=1.0).contains(&gf).then(|| {
                let f = g.level_frac(gf);
                self.value_of(2, self.texel_frac(f * nz as f32, nz))
            });
            if self.wrapped() {
                // Back from the sphere to the grid's own coordinates.
                let lon = (lon + 180.0).rem_euclid(360.0) / 360.0;
                let lat = ((lat + 90.0) / 180.0).clamp(0.0, 1.0);
                return [
                    self.value_of(0, self.cell_frac(0, lon)),
                    self.value_of(1, self.cell_frac(1, lat)),
                    z.flatten(),
                ];
            }
            return [Some(lon), Some(lat), z.flatten()];
        }
        let h = self.half();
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
        if self.globe_geom().is_some() {
            let [lon, lat, z] = self.target_coords();
            let mut c = [lon.unwrap_or(0.0), lat.unwrap_or(0.0), 0.0];
            c[k] = v;
            let z = if k == 2 { Some(v) } else { z };
            if let Some(w) = self.world_of(c[0], c[1], z) {
                self.camera.target = w;
            }
            return;
        }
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
        if let Some(g) = self.globe_geom() {
            // On the globe: at the level given, else on the outer surface.
            let nz = self.volume_nz();
            let f = z
                .and_then(|z| self.frac_of(2, z))
                .map(|f| (f * (nz.max(2) - 1) as f32 + 0.5) / nz.max(1) as f32)
                .map_or(1.0, |f| g.radius_frac(f));
            let r = g.r_in + (g.r_out - g.r_in) * f;
            let (x, y) = if self.wrapped() {
                // The grid's coordinates to their place on the sphere.
                let fx = self.sphere_frac(0, self.frac_of(0, x)?);
                let fy = self.sphere_frac(1, self.frac_of(1, y)?);
                (-180.0 + 360.0 * fx, -90.0 + 180.0 * fy)
            } else {
                (x, y)
            };
            return Some(GlobeGeom::world(x, y, r).into());
        }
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
        // On the globe the vertical is called what it is there.
        if k == 2 && self.globe && self.can_globe() && self.z_dim.is_some() {
            return "z level".into();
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
    /// A volume's extents along x, y and the vertical in metres, when every
    /// axis has coordinates in units of length or degrees.
    fn extents_m(&self) -> Option<[f64; 3]> {
        let z = self.z_dim?;
        let span = |d: usize| -> Option<(f64, f64)> {
            let v = self
                .coords
                .get(d)?
                .values
                .as_ref()
                .filter(|v| v.len() > 1)?;
            Some((v[0], v[v.len() - 1]))
        };
        let mid_lat = match self.cf.dims.get(self.y_dim).map(|d| d.kind) {
            Some(AxisKind::Latitude) => span(self.y_dim).map(|(a, b)| (a + b) / 2.0),
            _ => None,
        }
        .unwrap_or(0.0);
        let metres = |d: usize| -> Option<f64> {
            let (a, b) = span(d)?;
            let len = (b - a).abs();
            let kind = self.cf.dims.get(d)?.kind;
            let units = self.coords[d]
                .dim
                .units
                .as_deref()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if kind == AxisKind::Longitude
                || units.starts_with("degrees_e")
                || units == "degree_east"
            {
                return Some(len * 111_320.0 * mid_lat.to_radians().cos().abs().max(0.01));
            }
            if kind == AxisKind::Latitude
                || units.starts_with("degrees_n")
                || units == "degree_north"
            {
                return Some(len * 110_574.0);
            }
            let k = match units.as_str() {
                "m" | "meter" | "meters" | "metre" | "metres" => 1.0,
                "km" | "kilometer" | "kilometers" | "kilometre" | "kilometres" => 1000.0,
                "cm" => 0.01,
                _ => return None,
            };
            Some(len * k)
        };
        let e = [metres(self.x_dim)?, metres(self.y_dim)?, metres(z)?];
        e.iter().all(|v| v.is_finite() && *v > 0.0).then_some(e)
    }

    /// Whether "Keep aspect ratio" uses distances (else cell counts).
    pub fn aspect_by_distance(&self) -> bool {
        self.extents_m().is_some()
    }

    pub fn half(&self) -> [f32; 3] {
        if self.globe && self.can_globe() {
            return [GLOBE_RADIUS; 3];
        }
        let s = self.var.shape();
        // A volume in its true proportions: distances, or cells.
        if self.kind == SceneKind::Volume
            && self.keep_aspect
            && let Some(z) = self.z_dim
        {
            let [w, d, h] = self.extents_m().unwrap_or([
                s[self.x_dim] as f64,
                s[self.y_dim] as f64,
                s[z] as f64,
            ]);
            let m = w.max(d).max(h * self.exaggeration as f64).max(1e-9);
            return [
                (0.5 * w / m) as f32,
                (0.5 * h * self.exaggeration as f64 / m).max(1e-4) as f32,
                (0.5 * d / m) as f32,
            ];
        }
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
    /// Read the steps `start..start + count` along dimension `dim` in one
    /// go (instead of only `indices[dim]`): when a chunk spans several time
    /// steps, decoding it once gives all of them.
    pub around: Option<(usize, usize, usize)>,
}

/// Recently read steps (of 3-D or mesh panes), least recently used out
/// first. Steps read ahead (and the other steps of a chunk) wait here.
pub struct StepCache<V> {
    entries: std::collections::VecDeque<(String, V, usize)>,
    bytes: usize,
    cap: usize,
}

/// The 3-D steps.
pub type SceneCache = StepCache<CachedStep>;

#[derive(Clone)]
pub struct CachedStep {
    pub data: SceneData,
    pub stats: Option<(f32, f32)>,
    pub robust: Option<(f64, f64)>,
}

impl SceneStep {
    /// What the cache keeps, and its size.
    pub fn cached(self) -> (CachedStep, usize) {
        let bytes = self.bytes();
        (
            CachedStep {
                data: self.data,
                stats: self.stats,
                robust: self.robust,
            },
            bytes,
        )
    }
}

impl<V: Clone> StepCache<V> {
    pub fn new(cap: usize) -> StepCache<V> {
        StepCache {
            entries: Default::default(),
            bytes: 0,
            cap,
        }
    }

    pub fn contains(&self, key: &str) -> bool {
        self.entries.iter().any(|(k, _, _)| k == key)
    }

    /// The step under `key`, now the most recently used.
    pub fn get(&mut self, key: &str) -> Option<V> {
        let i = self.entries.iter().position(|(k, _, _)| k == key)?;
        let e = self.entries.remove(i)?;
        let v = e.1.clone();
        self.entries.push_back(e);
        Some(v)
    }

    pub fn insert(&mut self, key: String, value: V, bytes: usize) {
        if let Some(i) = self.entries.iter().position(|(k, _, _)| *k == key)
            && let Some((_, _, old)) = self.entries.remove(i)
        {
            self.bytes -= old;
        }
        self.bytes += bytes;
        self.entries.push_back((key, value, bytes));
        self.shrink();
    }

    fn shrink(&mut self) {
        while self.bytes > self.cap && self.entries.len() > 1 {
            if let Some((_, _, old)) = self.entries.pop_front() {
                self.bytes -= old;
            }
        }
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn cap(&self) -> usize {
        self.cap
    }

    pub fn set_cap(&mut self, cap: usize) {
        self.cap = cap;
        self.shrink();
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }

    /// Drop the steps whose key matches.
    pub fn remove_where(&mut self, drop: impl Fn(&str) -> bool) {
        let mut freed = 0;
        self.entries.retain(|(k, _, b)| {
            let d = drop(k);
            if d {
                freed += *b;
            }
            !d
        });
        self.bytes -= freed;
    }
}

/// A scene read in flight.
pub struct SceneJob {
    pub pane: PaneId,
    /// The keys it will fill.
    pub keys: Vec<String>,
    pub cancel: CancelToken,
    pub progress: Arc<Progress>,
}

/// One step of a scene, read and summarized on a background job.
pub struct SceneStep {
    /// Index along `around`'s dimension (or the requested one).
    pub step: usize,
    pub data: SceneData,
    pub stats: Option<(f32, f32)>,
    pub robust: Option<(f64, f64)>,
}

impl SceneStep {
    fn new(step: usize, data: SceneData, sample: &[f32]) -> SceneStep {
        SceneStep::with_range(step, data, sample, firstlook_render::scene::minmax(sample))
    }

    /// With the finite (min, max) of `sample` already known.
    fn with_range(
        step: usize,
        data: SceneData,
        sample: &[f32],
        range: Option<(f32, f32)>,
    ) -> SceneStep {
        SceneStep {
            step,
            data,
            stats: range,
            robust: firstlook_core::stats::quantile_range(sample, 0.02, 0.98, 1 << 18),
        }
    }

    pub fn bytes(&self) -> usize {
        match &self.data {
            SceneData::Volume(v) => v.bytes(),
            SceneData::Surface(g) => g.data.len() * 4,
            SceneData::Points { points, .. } => points.len() * 16,
        }
    }
}

/// The steps a read along `dim` should cover so `step` comes with the rest
/// of its chunk: the chunk-aligned block holding it, if the variable is
/// chunked along `dim` and the block fits in `max_bytes`.
pub fn read_around(
    var: &Variable,
    dim: usize,
    step: usize,
    step_bytes: usize,
    max_bytes: usize,
) -> Option<(usize, usize, usize)> {
    let c = *var.storage.chunks.as_ref()?.get(dim)?;
    let n = var.dims.get(dim)?.len;
    if c <= 1 || step >= n {
        return None;
    }
    let start = step - step % c;
    let count = c.min(n - start);
    (count > 1 && count * step_bytes <= max_bytes).then_some((dim, start, count))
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
            around: None,
            flip: [
                desc(self.x_dim),
                desc(self.y_dim),
                self.z_dim.is_some_and(desc),
            ],
            meta,
        }
    }
}

/// Read and arrange the data for a scene: the requested step, or every
/// step of `req.around`.
/// Read `slab` in pieces of whole chunks along its outermost dimension
/// that has more than one element (so pieces join end to end), counting
/// them in `progress`; small reads in one piece.
fn read_in_pieces(
    src: &dyn DataSource,
    var: &Variable,
    slab: &Hyperslab,
    cancel: &CancelToken,
    progress: &Progress,
    split_above: usize,
) -> Result<Arc<[f32]>, String> {
    use std::sync::atomic::Ordering::Relaxed;
    const MAX_PIECES: usize = 16;
    let total: usize = slab.0.iter().map(|s| s.count).product();
    let split = slab.0.iter().position(|s| s.count > 1);
    let pieces = match split {
        Some(d) if total * 4 > split_above => {
            let s = &slab.0[d];
            // Elements along `d` per piece: whole chunks where known.
            let chunk = var
                .storage
                .chunks
                .as_ref()
                .and_then(|c| c.get(d).copied())
                .unwrap_or(1)
                .max(1);
            let per_chunk = chunk.div_ceil(s.stride.max(1)).max(1);
            let want = s.count.div_ceil(MAX_PIECES).max(1);
            let per = want.div_ceil(per_chunk) * per_chunk;
            (0..s.count)
                .step_by(per)
                .map(|k| {
                    let mut p = slab.clone();
                    p.0[d] = DimSlice {
                        start: s.start + k * s.stride,
                        count: per.min(s.count - k),
                        stride: s.stride,
                    };
                    p
                })
                .collect()
        }
        _ => vec![slab.clone()],
    };
    progress.total.store(pieces.len(), Relaxed);
    if pieces.len() == 1 {
        let arr = read_display_f32(src, var, slab, cancel).map_err(|e| e.to_string())?;
        progress.done.store(1, Relaxed);
        return Ok(arr.data);
    }
    // A remote file: a few pieces in flight, so the agent reads the next
    // while one travels.
    #[cfg(not(target_arch = "wasm32"))]
    if src.is_remote() {
        return read_pieces_overlapped(src, var, &pieces, total, cancel, progress);
    }
    let mut out = Vec::with_capacity(total);
    // In the browser a remote piece is `Pending` until its answer comes:
    // ask for every piece in the same attempt, so they travel together.
    let (mut done, mut waiting) = (0, false);
    for p in &pieces {
        cancel.check().map_err(|e| e.to_string())?;
        match read_display_f32(src, var, p, cancel) {
            Ok(arr) => {
                out.extend_from_slice(&arr.data);
                done += 1;
                progress.done.store(done, Relaxed);
            }
            Err(firstlook_core::Error::Pending) => waiting = true,
            Err(e) => return Err(e.to_string()),
        }
    }
    if waiting {
        return Err(firstlook_core::Error::Pending.to_string());
    }
    Ok(out.into())
}

/// Pieces of a remote read kept in flight at once.
#[cfg(not(target_arch = "wasm32"))]
const PIECES_IN_FLIGHT: usize = 3;

/// [`read_in_pieces`] for a remote source: up to [`PIECES_IN_FLIGHT`]
/// requests at a time, joined in order.
#[cfg(not(target_arch = "wasm32"))]
fn read_pieces_overlapped(
    src: &dyn DataSource,
    var: &Variable,
    pieces: &[Hyperslab],
    total: usize,
    cancel: &CancelToken,
    progress: &Progress,
) -> Result<Arc<[f32]>, String> {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
    type Slot = Mutex<Option<firstlook_core::Result<Arc<[f32]>>>>;
    let slots: Vec<Slot> = pieces.iter().map(|_| Mutex::new(None)).collect();
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    std::thread::scope(|s| {
        for _ in 0..PIECES_IN_FLIGHT.min(pieces.len()) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Relaxed);
                    if i >= pieces.len() || failed.load(Relaxed) || cancel.is_cancelled() {
                        break;
                    }
                    let r = read_display_f32(src, var, &pieces[i], cancel).map(|a| a.data);
                    if r.is_ok() {
                        progress.done.fetch_add(1, Relaxed);
                    } else {
                        failed.store(true, Relaxed);
                    }
                    *slots[i].lock().unwrap_or_else(|p| p.into_inner()) = Some(r);
                }
            });
        }
    });
    cancel.check().map_err(|e| e.to_string())?;
    let mut out = Vec::with_capacity(total);
    for slot in slots {
        match slot.into_inner().unwrap_or_else(|p| p.into_inner()) {
            Some(Ok(d)) => out.extend_from_slice(&d),
            Some(Err(e)) => return Err(e.to_string()),
            // Not read because another piece failed.
            None => continue,
        }
    }
    if out.len() != total {
        return Err("a piece of the read is missing".into());
    }
    Ok(out.into())
}

pub fn load(
    src: &dyn DataSource,
    req: &SceneRequest,
    cancel: &CancelToken,
    progress: &Progress,
) -> Result<Vec<SceneStep>, String> {
    match req.kind {
        SceneKind::Points => {
            let (data, sample) = load_points(src, req, cancel)?;
            Ok(vec![SceneStep::new(0, data, &sample)])
        }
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
            let stride: Vec<usize> = if req.kind == SceneKind::Volume {
                volume_strides(&shape, &drawn)
            } else {
                drawn
                    .iter()
                    .map(|&d| shape[d].div_ceil(max_side).max(1))
                    .collect()
            };
            let slab = Hyperslab(
                (0..shape.len())
                    .map(|d| match drawn.iter().position(|&x| x == d) {
                        Some(k) => DimSlice {
                            start: 0,
                            count: shape[d].div_ceil(stride[k]),
                            stride: stride[k],
                        },
                        None => match req.around {
                            Some((dim, start, count)) if dim == d => DimSlice {
                                start,
                                count,
                                stride: 1,
                            },
                            _ => DimSlice::index(req.indices[d].min(shape[d].saturating_sub(1))),
                        },
                    })
                    .collect(),
            );
            let data = read_in_pieces(src, &req.var, &slab, cancel, progress, 8 << 20)?;
            let counts: Vec<usize> = slab.0.iter().map(|s| s.count).collect();
            // Output order: outermost first — (y, x) for surfaces, (z, y, x)
            // for volumes — after the steps of `around`, if any.
            let mut order: Vec<usize> = drawn.iter().rev().copied().collect();
            let mut flips: Vec<bool> = match req.kind {
                SceneKind::Surface => vec![req.flip[1], req.flip[0]],
                _ => vec![req.flip[2], req.flip[1], req.flip[0]],
            };
            let (steps, first) = match req.around {
                Some((dim, start, count)) => {
                    order.insert(0, dim);
                    flips.insert(0, false);
                    (count, start)
                }
                None => (1, 0),
            };
            let all = arrange(data, &counts, &order, &flips);
            let per = all.len() / steps.max(1);
            let n = |d: usize| counts[d] as u32;
            let mut out = Vec::with_capacity(steps);
            for j in 0..steps {
                cancel.check().map_err(|e| e.to_string())?;
                let step = match req.around {
                    Some(_) => first + j,
                    None => 0,
                };
                let data: Arc<[f32]> = if steps == 1 {
                    all.clone()
                } else {
                    all[j * per..(j + 1) * per].into()
                };
                let range = firstlook_render::scene::minmax(&data);
                let scene = match req.kind {
                    SceneKind::Surface => SceneData::Surface(Grid2D {
                        width: n(req.x_dim),
                        height: n(req.y_dim),
                        data: data.clone(),
                        version: next_version(),
                    }),
                    _ => SceneData::Volume(Volume3D::with_range(
                        n(req.x_dim),
                        n(req.y_dim),
                        n(req.z_dim.unwrap()),
                        data.clone(),
                        next_version(),
                        range,
                    )),
                };
                out.push(SceneStep::with_range(step, scene, &data, range));
            }
            Ok(out)
        }
    }
}

/// Strides along the drawn dimensions (x, y, z) of a volume that bring
/// every side and the voxel count under the limits.
pub fn volume_strides(shape: &[usize], drawn: &[usize]) -> Vec<usize> {
    let mut stride: Vec<usize> = drawn
        .iter()
        .map(|&d| shape[d].div_ceil(VOLUME_MAX).max(1))
        .collect();
    while drawn
        .iter()
        .zip(&stride)
        .map(|(&d, &s)| shape[d].div_ceil(s))
        .product::<usize>()
        > VOLUME_VOXELS
    {
        let k = (0..drawn.len())
            .max_by_key(|&k| shape[drawn[k]] / stride[k])
            .unwrap();
        stride[k] += 1;
    }
    stride
}

/// [`reorder`], without copying when the order is already right, and with
/// whole rows copied in parallel when only flips are needed (the common
/// cases: data stored as (z, y, x), maybe with depth or latitude reversed).
pub fn arrange(data: Arc<[f32]>, counts: &[usize], order: &[usize], flips: &[bool]) -> Arc<[f32]> {
    let in_order = order.windows(2).all(|w| w[0] < w[1])
        && (0..counts.len()).all(|d| counts[d] == 1 || order.contains(&d));
    if !in_order {
        return reorder(&data, counts, order, flips).into();
    }
    if !flips.iter().any(|&f| f) {
        return data;
    }
    // Rows along the last (innermost) dimension, each copied whole.
    let dims: Vec<usize> = order.iter().map(|&d| counts[d]).collect();
    let row = *dims.last().unwrap_or(&1);
    let rows = data.len() / row.max(1);
    let reverse_row = *flips.last().unwrap_or(&false);
    let mut out = vec![0f32; data.len()];
    // Output row r: its index along each outer dim, flipped where asked.
    let source_row = |mut r: usize| -> usize {
        let mut src = 0;
        let mut scale = 1;
        for k in (0..dims.len() - 1).rev() {
            let i = r % dims[k];
            r /= dims[k];
            let i = if flips[k] { dims[k] - 1 - i } else { i };
            src += i * scale;
            scale *= dims[k];
        }
        src
    };
    let index: Vec<usize> = (0..rows).collect();
    let parts: Vec<(usize, usize)> = firstlook_render::scene::par_map(&index, |c| (c[0], c.len()));
    let mut chunks: Vec<&mut [f32]> = Vec::new();
    let mut rest = out.as_mut_slice();
    for &(_, len) in &parts {
        let (a, b) = rest.split_at_mut(len * row);
        chunks.push(a);
        rest = b;
    }
    let data = &data;
    std::thread::scope(|s| {
        for ((first, _), dst) in parts.iter().copied().zip(chunks) {
            let source_row = &source_row;
            let mut work = move || {
                for (k, out_row) in dst.chunks_mut(row).enumerate() {
                    let src = source_row(first + k) * row;
                    let from = &data[src..src + row];
                    if reverse_row {
                        for (o, v) in out_row.iter_mut().zip(from.iter().rev()) {
                            *o = *v;
                        }
                    } else {
                        out_row.copy_from_slice(from);
                    }
                }
            };
            if parts.len() == 1 {
                work();
            } else {
                s.spawn(work);
            }
        }
    });
    out.into()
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
    fn shell_levels_spaced_by_value_sit_where_their_values_say() {
        // Heights 0, 1, 3, 7 km: layer edges at -0.5, 0.5, 2, 5, 9.
        let z = zmap_of(&[0.0, 1.0, 3.0, 7.0]).unwrap();
        let g = GlobeGeom {
            lon0: 0.0,
            dlon: 1.0,
            lat0: 0.0,
            dlat: 1.0,
            global: false,
            r_in: 0.0,
            r_out: 1.0,
            zmap: z,
        };
        // Level k's centre (k + 0.5) / 4 sits at its height's radius.
        for (k, h) in [0.0f32, 1.0, 3.0, 7.0].iter().enumerate() {
            let want = (h + 0.5) / 9.5;
            let f = (k as f32 + 0.5) / 4.0;
            assert!((g.radius_frac(f) - want).abs() < 0.01, "level {k}");
            assert!((g.level_frac(g.radius_frac(f)) - f).abs() < 1e-3);
        }
        // Descending values (pressure) are turned to run outwards.
        let p = zmap_of(&[1000f64.ln(), 500f64.ln(), 100f64.ln()]).unwrap();
        assert!(p.windows(2).all(|w| w[1] >= w[0]) && p[0] == 0.0 && p[127] == 1.0);
        // Repeated values cannot be spaced.
        assert!(zmap_of(&[1.0, 1.0, 2.0]).is_none());
    }

    #[test]
    fn the_shell_camera_faces_the_flat_globes_centre_and_back() {
        for (lon, lat) in [(0.0, 20.0), (-120.0, -45.0), (170.0, 60.0), (90.0, 0.0)] {
            let mut c = OrbitCamera::default();
            face_globe(&mut c, lon, lat);
            // The eye is straight above that point of the globe.
            let eye = c.eye().normalize();
            let p = GlobeGeom::world(lon, lat, 1.0);
            assert!(eye.dot(p) > 0.9999, "{lon} {lat}: {eye:?} vs {p:?}");
            let (l, b) = globe_facing(&c);
            assert!((l - lon).abs() < 1e-3 && (b - lat).abs() < 1e-3, "{l} {b}");
        }
    }

    #[test]
    fn a_grid_without_geography_is_stretched_over_the_shell() {
        // x, y and z with no longitude or latitude: the shell wraps x all
        // the way round and y from pole to pole, like the flat globe.
        let src = volume_source();
        let meta = src.metadata();
        let var = meta.variable("/v").unwrap().clone();
        let mut s = ScenePane::new(
            1,
            src.uid(),
            &meta,
            &var,
            SceneKind::Volume,
            3,
            2,
            vec![0; 4],
            ColorSettings::default(),
        );
        assert!(s.wrapped() && s.can_globe());
        s.globe = true;
        s.data = Some(SceneData::Volume(Volume3D::new(
            4,
            3,
            2,
            vec![0.0f32; 24].into(),
            1,
        )));
        let g = s.globe_geom().expect("on the globe");
        assert!(g.global);
        assert!((g.lon0 + 135.0).abs() < 1e-4 && (g.dlon - 90.0).abs() < 1e-4);
        assert!((g.lat0 + 60.0).abs() < 1e-4 && (g.dlat - 60.0).abs() < 1e-4);
        // Each cell's centre goes to its place on the sphere and back.
        for (x, y) in [(0.0, 0.0), (3.0, 2.0), (1.0, 1.0)] {
            let w = s.world_of(x, y, None).unwrap();
            let [cx, cy, _] = s.coords_at(w);
            assert!((cx.unwrap() - x).abs() < 1e-3, "x {x}: {cx:?}");
            assert!((cy.unwrap() - y).abs() < 1e-3, "y {y}: {cy:?}");
        }
        let (lon, lat, _) = GlobeGeom::coords(s.world_of(0.0, 0.0, None).unwrap());
        assert!((lon + 135.0).abs() < 1e-3 && (lat + 60.0).abs() < 1e-3);
    }

    fn volume_source() -> firstlook_core::source::MemSource {
        // v[t][z][y][x] = 1000 t + 100 z + 10 y + x
        let mut values = Vec::new();
        for t in 0..3 {
            for z in 0..2 {
                for y in 0..3 {
                    for x in 0..4 {
                        values.push((1000 * t + 100 * z + 10 * y + x) as f64);
                    }
                }
            }
        }
        firstlook_core::source::MemSource::new(
            "test",
            vec![(
                "v",
                vec![("t", 3), ("z", 2), ("y", 3), ("x", 4)],
                vec![],
                values,
            )],
        )
    }

    fn volume_request(src: &dyn DataSource, around: Option<(usize, usize, usize)>) -> SceneRequest {
        let meta = src.metadata();
        SceneRequest {
            kind: SceneKind::Volume,
            var: meta.variable("/v").unwrap().clone(),
            x_dim: 3,
            y_dim: 2,
            z_dim: Some(1),
            indices: vec![1, 0, 0, 0],
            points: None,
            flip: [false; 3],
            meta,
            around,
        }
    }

    fn voxels(step: &SceneStep) -> Vec<f32> {
        match &step.data {
            SceneData::Volume(v) => v.data.to_vec(),
            _ => panic!("not a volume"),
        }
    }

    #[test]
    fn reads_one_step_or_a_chunk_of_steps() {
        let src = volume_source();
        let one = load(
            &src,
            &volume_request(&src, None),
            &CancelToken::new(),
            &Progress::new(),
        )
        .unwrap();
        assert_eq!(one.len(), 1);
        let v = voxels(&one[0]);
        assert_eq!((v[0], v[v.len() - 1]), (1000.0, 1123.0));
        assert_eq!(one[0].stats, Some((1000.0, 1123.0)));

        // Steps 1 and 2 in one read: each is the same as reading it alone.
        let two = load(
            &src,
            &volume_request(&src, Some((0, 1, 2))),
            &CancelToken::new(),
            &Progress::new(),
        )
        .unwrap();
        assert_eq!(two.iter().map(|s| s.step).collect::<Vec<_>>(), vec![1, 2]);
        assert_eq!(voxels(&two[0]), v);
        let w = voxels(&two[1]);
        assert_eq!(
            (w[0], w[1], w[4], w[12], w[w.len() - 1]),
            (2000.0, 2001.0, 2010.0, 2100.0, 2123.0)
        );
    }

    #[test]
    fn reads_in_pieces_of_whole_chunks() {
        use std::sync::atomic::Ordering::Relaxed;
        let src = volume_source();
        let mut var = src.metadata().variable("/v").unwrap().clone();
        let slab = Hyperslab(vec![
            DimSlice::index(1),
            DimSlice {
                start: 0,
                count: 2,
                stride: 1,
            },
            DimSlice {
                start: 0,
                count: 3,
                stride: 1,
            },
            DimSlice {
                start: 0,
                count: 4,
                stride: 1,
            },
        ]);
        let cancel = CancelToken::new();
        let whole = read_display_f32(&src, &var, &slab, &cancel).unwrap().data;
        // Small: one piece.
        let p = Progress::new();
        let one = read_in_pieces(&src, &var, &slab, &cancel, &p, 1 << 20).unwrap();
        assert_eq!((&one[..], p.fraction()), (&whole[..], Some(1.0)));
        // Split along z, one level a piece.
        let p = Progress::new();
        let two = read_in_pieces(&src, &var, &slab, &cancel, &p, 0).unwrap();
        assert_eq!(&two[..], &whole[..]);
        assert_eq!(p.total.load(Relaxed), 2);
        // z in chunks of 2: whole chunks, so one piece.
        var.storage.chunks = Some(vec![1, 2, 3, 4]);
        let p = Progress::new();
        let all = read_in_pieces(&src, &var, &slab, &cancel, &p, 0).unwrap();
        assert_eq!((&all[..], p.total.load(Relaxed)), (&whole[..], 1));
    }

    /// A source that says it is remote and takes `delay` per read,
    /// counting reads running at once.
    struct SlowRemote {
        inner: firstlook_core::SharedSource,
        delay: std::time::Duration,
        running: std::sync::atomic::AtomicUsize,
        most: std::sync::atomic::AtomicUsize,
    }

    impl DataSource for SlowRemote {
        fn location(&self) -> &firstlook_core::Location {
            self.inner.location()
        }
        fn uid(&self) -> u64 {
            self.inner.uid()
        }
        fn metadata(&self) -> Arc<DatasetMeta> {
            self.inner.metadata()
        }
        fn read_f32(
            &self,
            var: &str,
            slab: &Hyperslab,
            cancel: &CancelToken,
        ) -> firstlook_core::Result<firstlook_core::NdArray<f32>> {
            use std::sync::atomic::Ordering::SeqCst;
            let now = self.running.fetch_add(1, SeqCst) + 1;
            self.most.fetch_max(now, SeqCst);
            std::thread::sleep(self.delay);
            self.running.fetch_sub(1, SeqCst);
            self.inner.read_f32(var, slab, cancel)
        }
        fn read_f64(
            &self,
            var: &str,
            slab: &Hyperslab,
            cancel: &CancelToken,
        ) -> firstlook_core::Result<firstlook_core::NdArray<f64>> {
            self.inner.read_f64(var, slab, cancel)
        }
        fn is_remote(&self) -> bool {
            true
        }
    }

    #[test]
    fn remote_pieces_overlap_and_join_in_order() {
        use std::sync::atomic::Ordering::Relaxed;
        let src = SlowRemote {
            inner: Arc::new(volume_source()),
            delay: std::time::Duration::from_millis(150),
            running: Default::default(),
            most: Default::default(),
        };
        let var = src.metadata().variable("/v").unwrap().clone();
        let slab = Hyperslab(vec![
            DimSlice::index(1),
            DimSlice::range(0, 2),
            DimSlice::range(0, 3),
            DimSlice::range(0, 4),
        ]);
        let cancel = CancelToken::new();
        let whole = read_display_f32(src.inner.as_ref(), &var, &slab, &cancel)
            .unwrap()
            .data;
        let p = Progress::new();
        let got = read_in_pieces(&src, &var, &slab, &cancel, &p, 0).unwrap();
        assert_eq!(&got[..], &whole[..]);
        assert_eq!((p.total.load(Relaxed), p.fraction()), (2, Some(1.0)));
        assert_eq!(src.most.load(Relaxed), 2, "both pieces in flight");
        // Cancelled: no result.
        cancel.cancel();
        assert!(read_in_pieces(&src, &var, &slab, &cancel, &Progress::new(), 0).is_err());
    }

    #[test]
    fn arrange_matches_reorder() {
        // (t, z, y, x) = (1, 3, 40, 2000): big enough for several threads.
        let counts = [1usize, 3, 40, 2000];
        let data: Vec<f32> = (0..3 * 40 * 2000).map(|i| i as f32).collect();
        let shared: Arc<[f32]> = data.clone().into();
        for mask in 0..8 {
            let flips = [mask & 4 != 0, mask & 2 != 0, mask & 1 != 0];
            let fast = arrange(shared.clone(), &counts, &[1, 2, 3], &flips);
            assert_eq!(
                &fast[..],
                &reorder(&data, &counts, &[1, 2, 3], &flips)[..],
                "flips {flips:?}"
            );
        }
        // No flips: the same buffer, not a copy.
        assert!(Arc::ptr_eq(
            &arrange(shared.clone(), &counts, &[1, 2, 3], &[false; 3]),
            &shared
        ));
        // A transpose falls back to reorder.
        let t = arrange(shared.clone(), &counts, &[1, 3, 2], &[false; 3]);
        assert_eq!(
            &t[..],
            &reorder(&data, &counts, &[1, 3, 2], &[false; 3])[..]
        );
    }

    #[test]
    fn reads_around_whole_chunks_that_fit() {
        let src = volume_source();
        let mut var = src.metadata().variable("/v").unwrap().clone();
        var.dims[0].len = 10;
        assert_eq!(read_around(&var, 0, 5, 100, 1000), None, "not chunked");
        var.storage.chunks = Some(vec![4, 2, 3, 4]);
        assert_eq!(read_around(&var, 0, 5, 100, 1000), Some((0, 4, 4)));
        assert_eq!(
            read_around(&var, 0, 9, 100, 1000),
            Some((0, 8, 2)),
            "last chunk is short"
        );
        assert_eq!(read_around(&var, 0, 5, 300, 1000), None, "too big");
        var.storage.chunks = Some(vec![1, 2, 3, 4]);
        assert_eq!(
            read_around(&var, 0, 5, 100, 1000),
            None,
            "one step per chunk"
        );
    }

    #[test]
    fn scene_cache_drops_least_recently_used() {
        let src = volume_source();
        let steps = load(
            &src,
            &volume_request(&src, Some((0, 0, 3))),
            &CancelToken::new(),
            &Progress::new(),
        )
        .unwrap();
        let bytes = steps[0].bytes();
        let mut cache = SceneCache::new(2 * bytes);
        let mut it = steps.into_iter().map(SceneStep::cached);
        let (v, b) = it.next().unwrap();
        cache.insert("a".into(), v, b);
        let (v, b) = it.next().unwrap();
        cache.insert("b".into(), v, b);
        assert!(cache.get("a").is_some()); // a is now the most recent
        let (v, b) = it.next().unwrap();
        cache.insert("c".into(), v, b);
        assert!(cache.contains("a") && cache.contains("c") && !cache.contains("b"));
        assert_eq!(cache.bytes(), 2 * bytes);
        // A redefined variable's steps go, the rest stay.
        cache.remove_where(|k| k == "a");
        assert!(!cache.contains("a") && cache.contains("c"));
        assert_eq!(cache.bytes(), bytes);
    }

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

#[cfg(test)]
mod timing {
    use super::*;

    /// `cargo test --release -p firstlook-app scene::timing -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn post_read_costs() {
        let (nz, ny, nx) = (192usize, 250, 250);
        let data: Vec<f32> = (0..nz * ny * nx)
            .map(|i| ((i % 9973) as f32).sin() * 20.0)
            .collect();
        let data: Arc<[f32]> = data.into();
        let counts = [1, nz, ny, nx];
        let t = std::time::Instant::now();
        let a = arrange(data.clone(), &counts, &[1, 2, 3], &[false; 3]);
        println!(
            "arrange (in order) {:6.1} ms",
            t.elapsed().as_secs_f64() * 1e3
        );
        let t = std::time::Instant::now();
        let _ = arrange(data.clone(), &counts, &[1, 2, 3], &[true, true, false]);
        println!(
            "arrange (2 flips)  {:6.1} ms",
            t.elapsed().as_secs_f64() * 1e3
        );
        let t = std::time::Instant::now();
        let range = firstlook_render::scene::minmax(&a);
        println!(
            "min/max            {:6.1} ms",
            t.elapsed().as_secs_f64() * 1e3
        );
        let t = std::time::Instant::now();
        let v = Volume3D::with_range(nx as u32, ny as u32, nz as u32, a.clone(), 1, range);
        println!(
            "texels             {:6.1} ms",
            t.elapsed().as_secs_f64() * 1e3
        );
        let t = std::time::Instant::now();
        let step = SceneStep::with_range(0, SceneData::Volume(v), &a, range);
        println!(
            "quantiles          {:6.1} ms",
            t.elapsed().as_secs_f64() * 1e3
        );
        assert!(step.stats.is_some());
    }
}
