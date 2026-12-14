//! 3-D scenes: height surfaces, ray-marched volumes and point clouds.
//!
//! Each scene pane is drawn into its own offscreen color + depth target in
//! `prepare` (so 3-D content gets a depth buffer without one in egui's
//! pass), then blitted into the pane in `paint`.

use crate::colormap::ColormapRegistry;
use crate::heatmap::{Grid2D, HeatmapStyle};
use crate::norm::NormKind;
use bytemuck::{Pod, Zeroable};
use egui_wgpu::wgpu;
use glam::{Mat4, Vec3};
use std::collections::HashMap;
use std::sync::Arc;

/// An orbiting camera looking at (and turning around) `target`, the
/// centre of the data box unless set.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct OrbitCamera {
    /// Radians around the vertical axis.
    pub yaw: f32,
    /// Radians above the horizontal plane.
    pub pitch: f32,
    pub distance: f32,
    pub fov_deg: f32,
    /// The point turned around, in world units (x east, y up, z south).
    #[serde(default)]
    pub target: [f32; 3],
}

impl Default for OrbitCamera {
    fn default() -> Self {
        OrbitCamera {
            yaw: -0.6,
            pitch: 0.55,
            distance: 3.3,
            fov_deg: 30.0,
            target: [0.0; 3],
        }
    }
}

impl OrbitCamera {
    pub fn eye(&self) -> Vec3 {
        let (cp, sp) = (self.pitch.cos(), self.pitch.sin());
        Vec3::from(self.target)
            + Vec3::new(self.yaw.sin() * cp, sp, self.yaw.cos() * cp) * self.distance
    }

    /// (view-projection, its inverse) for a viewport of `aspect` = w / h.
    pub fn matrices(&self, aspect: f32) -> (Mat4, Mat4) {
        let view = Mat4::look_at_rh(self.eye(), Vec3::from(self.target), Vec3::Y);
        let proj = Mat4::perspective_rh(self.fov_deg.to_radians(), aspect.max(1e-3), 0.01, 100.0);
        let vp = proj * view;
        (vp, vp.inverse())
    }

    /// A world direction as seen by the camera: (right, up, toward the
    /// viewer), for an orientation gizmo.
    pub fn view_dir(&self, d: [f32; 3]) -> [f32; 3] {
        let view = Mat4::look_at_rh(self.eye(), Vec3::from(self.target), Vec3::Y);
        let v = view.transform_vector3(Vec3::from(d));
        [v.x, v.y, v.z]
    }

    /// Where world point `p` lands in normalized device coordinates (x
    /// right, y up, both −1…1), or `None` behind the camera.
    pub fn project(&self, aspect: f32, p: [f32; 3]) -> Option<[f32; 2]> {
        let (vp, _) = self.matrices(aspect);
        let c = vp * glam::Vec4::new(p[0], p[1], p[2], 1.0);
        (c.w > 1e-6).then(|| [c.x / c.w, c.y / c.w])
    }

    /// Turn by a drag of (dx, dy) points.
    pub fn orbit(&mut self, dx: f32, dy: f32) {
        self.yaw -= dx * 0.008;
        self.pitch = (self.pitch + dy * 0.008).clamp(-1.55, 1.55);
    }

    /// Look around from where the camera is (a drag of (dx, dy) points):
    /// the eye stays put and the point it looks at moves.
    pub fn look(&mut self, dx: f32, dy: f32) {
        let eye = self.eye();
        self.yaw -= dx * 0.004;
        self.pitch = (self.pitch + dy * 0.004).clamp(-1.55, 1.55);
        let (cp, sp) = (self.pitch.cos(), self.pitch.sin());
        let dir = Vec3::new(self.yaw.sin() * cp, sp, self.yaw.cos() * cp);
        self.target = (eye - dir * self.distance).into();
    }

    /// Fly: move the camera (and the point it looks at) by `forward` along
    /// the view, `right` sideways and `up` vertically, in world units.
    pub fn fly(&mut self, forward: f32, right: f32, up: f32) {
        let f = (Vec3::from(self.target) - self.eye()).normalize_or_zero();
        let r = f.cross(Vec3::Y).normalize_or_zero();
        let m = f * forward + r * right + Vec3::Y * up;
        self.target = (Vec3::from(self.target) + m).into();
    }

    pub fn zoom(&mut self, factor: f32) {
        self.distance = (self.distance * factor).clamp(0.05, 20.0);
    }

    /// The ray through normalized device position `ndc` (x right, y up):
    /// origin on the near plane and unit direction.
    pub fn ray(&self, aspect: f32, ndc: [f32; 2]) -> (Vec3, Vec3) {
        let (_, inv) = self.matrices(aspect);
        let at = |z: f32| {
            let p = inv * glam::Vec4::new(ndc[0], ndc[1], z, 1.0);
            p.truncate() / p.w
        };
        let (a, b) = (at(0.0), at(1.0));
        (a, (b - a).normalize_or_zero())
    }
}

/// The crop box in world space (x east, y up, z south) for a data box of
/// half-sizes `half` and a crop given as fractions per axis (east, north,
/// up).
pub fn crop_box(half: [f32; 3], crop: [[f32; 2]; 3]) -> (Vec3, Vec3) {
    let c = |f: f32| f.clamp(0.0, 1.0);
    let (ex, nx, ux) = (crop[0], crop[1], crop[2]);
    (
        Vec3::new(
            (c(ex[0].min(ex[1])) - 0.5) * 2.0 * half[0],
            (c(ux[0].min(ux[1])) - 0.5) * 2.0 * half[1],
            (0.5 - c(nx[0].max(nx[1]))) * 2.0 * half[2],
        ),
        Vec3::new(
            (c(ex[0].max(ex[1])) - 0.5) * 2.0 * half[0],
            (c(ux[0].max(ux[1])) - 0.5) * 2.0 * half[1],
            (0.5 - c(nx[0].min(nx[1]))) * 2.0 * half[2],
        ),
    )
}

/// Where a ray enters and leaves a box (distances along it), if it hits.
fn slab(o: Vec3, d: Vec3, lo: Vec3, hi: Vec3) -> Option<(f32, f32)> {
    let inv = d.recip();
    let t0 = (lo - o) * inv;
    let t1 = (hi - o) * inv;
    let tn = t0.min(t1);
    let tf = t0.max(t1);
    let a = tn.max_element().max(0.0);
    let b = tf.min_element();
    (b >= a - 1e-6).then_some((a, b.max(a)))
}

/// What a double-click on a 3-D view should turn around: the first point
/// the ray through `ndc` makes visible, found the way the GPU draws it.
pub struct PickInput<'a> {
    pub camera: OrbitCamera,
    pub aspect: f32,
    pub ndc: [f32; 2],
    pub half: [f32; 3],
    pub crop: [[f32; 2]; 3],
    /// The crop removes what is inside it instead of keeping it.
    pub crop_out: bool,
    pub norm: crate::Norm,
    /// The colormap is reversed (the opacity curve follows the color).
    pub reversed: bool,
    pub content: &'a SceneContent,
    /// A volume drawn on the globe.
    pub globe: Option<GlobeGeom>,
}

pub fn pick(p: &PickInput) -> Option<[f32; 3]> {
    probe(p).map(|h| h.pos)
}

/// What is under the pointer: where [`pick`] lands, and the data value
/// there when that is a sample of the data (not the Earth or empty space).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Probe {
    pub pos: [f32; 3],
    pub value: Option<f32>,
}

fn hit(w: Vec3, value: Option<f32>) -> Option<Probe> {
    Some(Probe {
        pos: w.into(),
        value,
    })
}

pub fn probe(p: &PickInput) -> Option<Probe> {
    if let (Some(g), SceneContent::Volume { .. }) = (p.globe, p.content) {
        return probe_globe(p, &g);
    }
    let (o, d) = p.camera.ray(p.aspect, p.ndc);
    let (lo, hi) = crop_box(p.half, p.crop);
    let h = Vec3::from(p.half);
    match p.content {
        SceneContent::Volume {
            vol,
            mode,
            steps,
            density,
            opacity,
            iso,
        } => {
            // Cutting out, the whole box is marched (skipping the crop).
            let (t0, t1) = if p.crop_out {
                slab(o, d, -h, h)?
            } else {
                slab(o, d, lo, hi)?
            };
            let n = (*steps).max(64) as usize;
            let dt = (t1 - t0) / n as f32;
            let unit = dt / (2.0 * h.max_element());
            let (nx, ny, nz) = (vol.nx as usize, vol.ny as usize, vol.nz as usize);
            let e = Vec3::splat(1e-4);
            let sample = |w: Vec3| -> Option<f32> {
                if p.crop_out && w.cmpge(lo - e).all() && w.cmple(hi + e).all() {
                    return None;
                }
                let q = w / h * 0.5 + Vec3::splat(0.5);
                let idx =
                    |f: f32, n: usize| ((f * n as f32) as isize).clamp(0, n as isize - 1) as usize;
                let (i, j, k) = (idx(q.x, nx), idx(1.0 - q.z, ny), idx(q.y, nz));
                let v = *vol.data.get((k * ny + j) * nx + i)?;
                v.is_finite().then_some(v)
            };
            let mut alpha = 0.0f32;
            let mut best: Option<(f32, Vec3, f32)> = None;
            let mut prev: Option<f32> = None;
            for k in 0..n {
                let w = o + d * (t0 + (k as f32 + 0.5) * dt);
                let Some(v) = sample(w) else {
                    prev = None;
                    continue;
                };
                // Isosurface: where the value crosses `iso`.
                if *mode == VolumeMode::Iso {
                    if prev.is_some_and(|pv| pv != v && (pv - iso) * (v - iso) <= 0.0) {
                        return hit(w, Some(v));
                    }
                    prev = Some(v);
                    continue;
                }
                let mut t = p.norm.apply(v as f64) as f32;
                if p.reversed {
                    t = 1.0 - t;
                }
                match mode {
                    VolumeMode::Dvr => {
                        let x = (t * 255.0).clamp(0.0, 255.0) as usize;
                        let a = opacity.get(x).copied().unwrap_or(0.0).clamp(0.0, 0.999);
                        let s = 1.0 - (1.0 - a).powf(density * unit * 100.0);
                        alpha += (1.0 - alpha) * s;
                        // Half-way to opaque: what the eye sees there.
                        if alpha > 0.5 {
                            return hit(w, Some(v));
                        }
                    }
                    VolumeMode::Mip | VolumeMode::Average => {
                        if best.is_none_or(|b| t > b.0) {
                            best = Some((t, w, v));
                        }
                    }
                    VolumeMode::MinIp => {
                        if best.is_none_or(|b| t < b.0) {
                            best = Some((t, w, v));
                        }
                    }
                    VolumeMode::Iso => {}
                }
            }
            best.and_then(|b| hit(b.1, Some(b.2)))
                .or_else(|| hit(o + d * (t0 + t1) / 2.0, None))
        }
        SceneContent::Surface { grid } => {
            let (t0, t1) = slab(o, d, lo, hi)?;
            let (w, gh) = (grid.width as usize, grid.height as usize);
            if w < 2 || gh < 2 {
                return None;
            }
            let value = |p3: Vec3| -> Option<f32> {
                let fi = (p3.x / (2.0 * h.x) + 0.5) * (w - 1) as f32;
                let fj = (0.5 - p3.z / (2.0 * h.z)) * (gh - 1) as f32;
                let (i, j) = (fi.round() as isize, fj.round() as isize);
                if i < 0 || j < 0 || i >= w as isize || j >= gh as isize {
                    return None;
                }
                let v = grid.data[j as usize * w + i as usize];
                v.is_finite().then_some(v)
            };
            let height = |p3: Vec3| -> Option<f32> {
                let fi = (p3.x / (2.0 * h.x) + 0.5) * (w - 1) as f32;
                let fj = (0.5 - p3.z / (2.0 * h.z)) * (gh - 1) as f32;
                let (i, j) = (fi.round() as isize, fj.round() as isize);
                if i < 0 || j < 0 || i >= w as isize || j >= gh as isize {
                    return None;
                }
                let v = grid.data[j as usize * w + i as usize];
                v.is_finite()
                    .then(|| (p.norm.raw(v as f64).clamp(0.0, 1.0) as f32 - 0.5) * 2.0 * h.y)
            };
            let n = 512;
            let dt = (t1 - t0) / n as f32;
            let mut prev: Option<(Vec3, f32)> = None;
            for k in 0..=n {
                let q = o + d * (t0 + k as f32 * dt);
                let Some(y) = height(q) else {
                    prev = None;
                    continue;
                };
                let above = q.y - y;
                if above <= 0.0 {
                    // Between the last point above and this one.
                    let at = match prev {
                        Some((pq, pa)) if pa > 0.0 => pq + (q - pq) * (pa / (pa - above)),
                        _ => q,
                    };
                    return hit(at, value(at).or_else(|| value(q)));
                }
                prev = Some((q, above));
            }
            None
        }
        SceneContent::Points { points, .. } => {
            // The point closest to the ray (in front of the camera).
            let mut best: Option<(f32, Vec3, f32)> = None;
            for pt in points.iter() {
                let w = Vec3::new(pt[0], pt[1], pt[2]);
                let t = (w - o).dot(d);
                if t <= 0.0 || !pt[3].is_finite() {
                    continue;
                }
                let dist = (o + d * t - w).length() / t;
                if best.is_none_or(|b| dist < b.0) {
                    best = Some((dist, w, pt[3]));
                }
            }
            best.filter(|b| b.0 < 0.02)
                .and_then(|b| hit(b.1, Some(b.2)))
        }
    }
}

/// [`pick`] for a volume on the globe: the same march as the shader, ending
/// on the Earth's surface when nothing in front of it shows.
fn probe_globe(p: &PickInput, g: &GlobeGeom) -> Option<Probe> {
    let SceneContent::Volume {
        vol,
        mode,
        steps,
        density,
        opacity,
        iso,
    } = p.content
    else {
        return None;
    };
    let (o, d) = p.camera.ray(p.aspect, p.ndc);
    let (t0, mut t1) = sphere_hits(o, d, g.r_out).filter(|h| h.1 > 0.0)?;
    let core = sphere_hits(o, d, g.r_in).filter(|h| h.0 > 0.0);
    if let Some((c, _)) = core {
        t1 = t1.min(c);
    }
    let start = t0.max(0.0);
    let n = (*steps).max(64) as usize;
    let dt = (t1 - start) / n as f32;
    let unit = dt / (2.0 * g.r_out);
    let (nx, ny, nz) = (vol.nx as usize, vol.ny as usize, vol.nz as usize);
    let per = g.per_turn();
    let sample = |w: Vec3| -> Option<f32> {
        let [fi, fj, fw] = g.texel(w);
        let lon_ok = g.global || fi <= nx as f32 - 0.5;
        if !lon_ok || fj < -0.5 || fj > ny as f32 - 0.5 || !(0.0..=1.0).contains(&fw) {
            return None;
        }
        let f = [
            ((fi + 0.5) / nx as f32).min(1.0),
            (fj + 0.5) / ny as f32,
            fw,
        ];
        let e = [0.5 / nx as f32, 0.5 / ny as f32, 0.5 / nz as f32];
        let inside = (0..3).all(|k| {
            let [lo, hi] = p.crop[k];
            if k == 0 && g.global && lo > hi {
                // Longitude across the seam.
                return f[k] >= lo - e[k] || f[k] <= hi + e[k];
            }
            f[k] >= lo.min(hi) - e[k] && f[k] <= lo.max(hi) + e[k]
        });
        if inside == p.crop_out {
            return None;
        }
        let i = if fi > nx as f32 - 0.5 && g.global {
            // Round the back: the nearer of the last and first texels.
            if fi - (nx as f32 - 1.0) < (per - fi) {
                nx - 1
            } else {
                0
            }
        } else {
            (fi.round().max(0.0) as usize).min(nx - 1)
        };
        let j = (fj.round().max(0.0) as usize).min(ny - 1);
        let k = ((fw * nz as f32) as usize).min(nz - 1);
        let v = *vol.data.get((k * ny + j) * nx + i)?;
        v.is_finite().then_some(v)
    };
    let mut alpha = 0.0f32;
    let mut best: Option<(f32, Vec3, f32)> = None;
    let mut prev: Option<f32> = None;
    for k in 0..n {
        let w = o + d * (start + (k as f32 + 0.5) * dt);
        let Some(v) = sample(w) else {
            prev = None;
            continue;
        };
        // Isosurface: where the value crosses `iso`.
        if *mode == VolumeMode::Iso {
            if prev.is_some_and(|pv| pv != v && (pv - iso) * (v - iso) <= 0.0) {
                return hit(w, Some(v));
            }
            prev = Some(v);
            continue;
        }
        let mut t = p.norm.apply(v as f64) as f32;
        if p.reversed {
            t = 1.0 - t;
        }
        match mode {
            VolumeMode::Dvr => {
                let x = (t * 255.0).clamp(0.0, 255.0) as usize;
                let a = opacity.get(x).copied().unwrap_or(0.0).clamp(0.0, 0.999);
                alpha += (1.0 - alpha) * (1.0 - (1.0 - a).powf(density * unit * 100.0));
                if alpha > 0.5 {
                    return hit(w, Some(v));
                }
            }
            VolumeMode::Mip | VolumeMode::Average => {
                if best.is_none_or(|b| t > b.0) {
                    best = Some((t, w, v));
                }
            }
            VolumeMode::MinIp => {
                if best.is_none_or(|b| t < b.0) {
                    best = Some((t, w, v));
                }
            }
            VolumeMode::Iso => {}
        }
    }
    best.and_then(|b| hit(b.1, Some(b.2)))
        .or_else(|| core.and_then(|(c, _)| hit(o + d * c, None)))
        .or_else(|| hit(o + d * start, None))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum VolumeMode {
    /// Direct volume rendering: colors composited with an opacity curve.
    Dvr,
    /// Maximum intensity projection.
    Mip,
    /// Minimum intensity projection.
    MinIp,
    /// Mean along each ray.
    Average,
    /// A lit surface where the data cross one value (an isosurface).
    Iso,
}

impl VolumeMode {
    pub const ALL: [VolumeMode; 5] = [
        VolumeMode::Dvr,
        VolumeMode::Iso,
        VolumeMode::Mip,
        VolumeMode::MinIp,
        VolumeMode::Average,
    ];

    pub fn label(self) -> &'static str {
        match self {
            VolumeMode::Dvr => "Volume rendering",
            VolumeMode::Mip => "Maximum intensity",
            VolumeMode::MinIp => "Minimum intensity",
            VolumeMode::Average => "Average intensity",
            VolumeMode::Iso => "Isosurface",
        }
    }

    fn id(self) -> u32 {
        match self {
            VolumeMode::Dvr => 0,
            VolumeMode::Mip => 1,
            VolumeMode::MinIp => 2,
            VolumeMode::Average => 3,
            VolumeMode::Iso => 4,
        }
    }
}

/// A 3-D field: `data[(z * ny + y) * nx + x]`, z pointing up and y north.
#[derive(Debug, Clone)]
pub struct Volume3D {
    pub nx: u32,
    pub ny: u32,
    pub nz: u32,
    pub data: Arc<[f32]>,
    pub version: u64,
    /// (offset, half): the texture holds `(v − offset) / half`.
    pub xform: (f32, f32),
    /// The texels (half-float bits), made off the UI thread.
    pub texels: Arc<[u16]>,
}

impl Volume3D {
    pub fn new(nx: u32, ny: u32, nz: u32, data: Arc<[f32]>, version: u64) -> Volume3D {
        let range = minmax(&data);
        Volume3D::with_range(nx, ny, nz, data, version, range)
    }

    /// As [`Volume3D::new`] with the finite (min, max) already known.
    /// Converts to texels in parallel: call it on a background job.
    pub fn with_range(
        nx: u32,
        ny: u32,
        nz: u32,
        data: Arc<[f32]>,
        version: u64,
        range: Option<(f32, f32)>,
    ) -> Volume3D {
        let xform = xform_of(range);
        let (off, h) = xform;
        let mut texels = vec![0u16; data.len()];
        par_zip(&data, &mut texels, |src, dst| {
            for (d, &v) in dst.iter_mut().zip(src) {
                *d = f32_to_f16((v - off) / h);
            }
        });
        Volume3D {
            nx,
            ny,
            nz,
            data,
            version,
            xform,
            texels: texels.into(),
        }
    }

    /// Bytes held: the values and the texels.
    pub fn bytes(&self) -> usize {
        self.data.len() * 4 + self.texels.len() * 2
    }
}

fn xform_of(range: Option<(f32, f32)>) -> (f32, f32) {
    match range {
        Some((lo, hi)) => {
            let half = (hi - lo) / 2.0;
            (lo + half, if half > 0.0 { half } else { 1.0 })
        }
        None => (0.0, 1.0),
    }
}

/// The volume texture holds `(v − offset) / half` as half floats, which
/// keeps 11 bits of precision across the data's own range whatever its
/// magnitude (raw half floats overflow above 65504 and lose small values
/// such as mixing ratios). Returns (offset, half).
pub fn texture_range(data: &[f32]) -> (f32, f32) {
    xform_of(minmax(data))
}

/// Finite (min, max) of `data`, in parallel where threads exist.
pub fn minmax(data: &[f32]) -> Option<(f32, f32)> {
    let parts = par_map(data, |c| {
        let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
        for &v in c {
            if v.is_finite() {
                lo = lo.min(v);
                hi = hi.max(v);
            }
        }
        (lo, hi)
    });
    let (lo, hi) = parts
        .into_iter()
        .fold((f32::INFINITY, f32::NEG_INFINITY), |(a, b), (c, d)| {
            (a.min(c), b.max(d))
        });
    (lo <= hi).then_some((lo, hi))
}

/// Threads for data-parallel loops over `n` items (none in the browser,
/// and none for small inputs).
pub fn threads(n: usize) -> usize {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = n;
        1
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let t = std::thread::available_parallelism()
            .map(|t| t.get())
            .unwrap_or(4);
        t.min(n / (1 << 16)).max(1)
    }
}

/// `f` over contiguous parts of `data`, in parallel; results in order.
pub fn par_map<T: Sync, R: Send>(data: &[T], f: impl Fn(&[T]) -> R + Sync) -> Vec<R> {
    let t = threads(data.len());
    if t == 1 {
        return vec![f(data)];
    }
    let size = data.len().div_ceil(t);
    std::thread::scope(|s| {
        let f = &f;
        let hs: Vec<_> = data.chunks(size).map(|c| s.spawn(move || f(c))).collect();
        hs.into_iter().map(|h| h.join().expect("worker")).collect()
    })
}

/// `f` over matching contiguous parts of `src` and `dst`, in parallel.
pub fn par_zip<A: Sync, B: Send>(src: &[A], dst: &mut [B], f: impl Fn(&[A], &mut [B]) + Sync) {
    let t = threads(src.len());
    if t == 1 {
        f(src, dst);
        return;
    }
    let size = src.len().div_ceil(t);
    std::thread::scope(|s| {
        let f = &f;
        for (a, b) in src.chunks(size).zip(dst.chunks_mut(size)) {
            s.spawn(move || f(a, b));
        }
    });
}

#[derive(Debug, Clone)]
pub enum SceneContent {
    /// Height and color from a 2-D field (`grid.data[y * w + x]`, y north).
    Surface { grid: Grid2D },
    Volume {
        vol: Volume3D,
        mode: VolumeMode,
        steps: u32,
        density: f32,
        /// 256 opacities over the normalized value range.
        opacity: Arc<[f32]>,
        /// [`VolumeMode::Iso`]: the value the surface is drawn at.
        iso: f32,
    },
    /// Points as (x, y, z, value) in world units (inside the box).
    Points {
        points: Arc<[[f32; 4]]>,
        version: u64,
        size_px: f32,
    },
}

/// One scene paint (one pane).
pub struct ScenePaint {
    /// Unique per paint in a frame.
    pub paint_id: u64,
    /// Target size in physical pixels.
    pub size_px: [u32; 2],
    pub camera: OrbitCamera,
    /// Half extents of the data box in world units.
    pub half: [f32; 3],
    pub style: HeatmapStyle,
    pub content: SceneContent,
    /// Bounding-box line color (sRGB, premultiplied by the renderer).
    pub box_color: [f32; 4],
    /// Part of the box drawn, as fractions (0–1) along east, north and up.
    pub crop: [[f32; 2]; 3],
    /// Draw where the crop box cuts the volume as solid slices.
    pub solid_cuts: bool,
    /// The crop removes what is inside it instead of keeping it.
    pub crop_out: bool,
    /// Draw a volume as a spherical shell around the Earth.
    pub globe: Option<GlobeGeom>,
}

/// How a volume on longitude, latitude and level sits on the globe. Texel
/// `i` along x is at longitude `lon0 + i · dlon` (and likewise latitude),
/// both ascending; levels are layers of equal thickness from `r_in` (the
/// first) to `r_out`, in world units around the origin.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlobeGeom {
    pub lon0: f32,
    pub dlon: f32,
    pub lat0: f32,
    pub dlat: f32,
    /// Longitude goes all the way round (the last texel meets the first).
    pub global: bool,
    pub r_in: f32,
    pub r_out: f32,
    /// Where the levels sit between `r_in` and `r_out`: entry `k` is the
    /// level fraction (texture depth, 0–1) at radius fraction
    /// `k / (ZMAP_N − 1)`. [`EVEN_Z`] spaces the levels evenly.
    pub zmap: [f32; ZMAP_N],
}

/// Entries in [`GlobeGeom::zmap`].
pub const ZMAP_N: usize = 128;

/// A [`GlobeGeom::zmap`] that spaces the levels evenly.
pub const EVEN_Z: [f32; ZMAP_N] = {
    let mut z = [0.0f32; ZMAP_N];
    let mut k = 0;
    while k < ZMAP_N {
        z[k] = k as f32 / (ZMAP_N - 1) as f32;
        k += 1;
    }
    z
};

impl GlobeGeom {
    /// Level fraction (texture depth) at radius fraction `g` (0 at `r_in`,
    /// 1 at `r_out`). Outside 0–1 it carries on evenly.
    pub fn level_frac(&self, g: f32) -> f32 {
        if !(0.0..=1.0).contains(&g) {
            return g;
        }
        let x = g * (ZMAP_N - 1) as f32;
        let i = (x.floor() as usize).min(ZMAP_N - 2);
        let t = x - i as f32;
        self.zmap[i] + (self.zmap[i + 1] - self.zmap[i]) * t
    }

    /// Inverse of [`Self::level_frac`]: the radius fraction of level
    /// fraction `f`.
    pub fn radius_frac(&self, f: f32) -> f32 {
        if !(0.0..=1.0).contains(&f) {
            return f;
        }
        let z = &self.zmap;
        let i = z.partition_point(|&v| v < f).clamp(1, ZMAP_N - 1);
        let (a, b) = (z[i - 1], z[i]);
        let t = if b > a { (f - a) / (b - a) } else { 0.0 };
        ((i - 1) as f32 + t.clamp(0.0, 1.0)) / (ZMAP_N - 1) as f32
    }

    /// World position of (longitude, latitude) at radius `r`: the north
    /// pole up (+y), longitude 0 along +x, 90°E along −z.
    pub fn world(lon: f64, lat: f64, r: f32) -> Vec3 {
        let (l, p) = (lon.to_radians(), lat.to_radians());
        Vec3::new(
            (p.cos() * l.cos()) as f32,
            p.sin() as f32,
            (-p.cos() * l.sin()) as f32,
        ) * r
    }

    /// (longitude, latitude, radius) of a world position.
    pub fn coords(w: impl Into<Vec3>) -> (f64, f64, f32) {
        let w: Vec3 = w.into();
        let r = w.length();
        let lat = ((w.y / r.max(1e-9)).clamp(-1.0, 1.0) as f64)
            .asin()
            .to_degrees();
        let lon = ((-w.z) as f64).atan2(w.x as f64).to_degrees();
        (lon, lat, r)
    }

    /// Fractional texel indices along longitude and latitude and the
    /// level fraction of a world position (as the shader works them out).
    fn texel(&self, w: Vec3) -> [f32; 3] {
        let (lon, lat, r) = Self::coords(w);
        let d = self.dlon as f64;
        let x = (lon - self.lon0 as f64 + 0.5 * d).rem_euclid(360.0);
        [
            (x / d - 0.5) as f32,
            ((lat - self.lat0 as f64) / self.dlat as f64) as f32,
            self.level_frac((r - self.r_in) / (self.r_out - self.r_in).max(1e-9)),
        ]
    }

    /// Texels per full turn of longitude.
    fn per_turn(&self) -> f32 {
        360.0 / self.dlon.abs().max(1e-9)
    }
}

/// Where a ray meets a sphere of radius `r` at the origin (near, far).
fn sphere_hits(o: Vec3, d: Vec3, r: f32) -> Option<(f32, f32)> {
    let b = o.dot(d);
    let c = o.dot(o) - r * r;
    let disc = b * b - c;
    (disc >= 0.0).then(|| (-b - disc.sqrt(), -b + disc.sqrt()))
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Pod, Zeroable)]
struct Uniforms {
    view_proj: [[f32; 4]; 4],
    inv_view_proj: [[f32; 4]; 4],
    eye: [f32; 4],
    half: [f32; 4],
    grid: [f32; 4],
    frange: [f32; 2],
    cmap_row: f32,
    cmap_rows: f32,
    linthresh: f32,
    scale: u32,
    levels: u32,
    flags: u32,
    mode: u32,
    steps: u32,
    density: f32,
    opacity: f32,
    point_px: f32,
    viewport_w: f32,
    viewport_h: f32,
    /// Globe: radius of the top of the layers the crop keeps.
    top_r: f32,
    line_color: [f32; 4],
    clip_lo: [f32; 4],
    clip_hi: [f32; 4],
    /// Volume texture to value: v = texel · x[1] + x[0].
    vol_xform: [f32; 4],
    /// Globe: first longitude, longitude step, first latitude, latitude
    /// step (degrees per texel).
    geo: [f32; 4],
    /// Globe: inner radius, outer radius, 1 if longitude goes all round,
    /// texels per turn.
    shell: [f32; 4],
    opacity_lut: [[f32; 4]; 64],
    /// Globe: [`GlobeGeom::zmap`], 4 per vec4.
    zmap: [[f32; 4]; ZMAP_N / 4],
    /// Isosurface value (x).
    iso: [f32; 4],
}

const COLOR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;

struct Target {
    size: [u32; 2],
    color: wgpu::Texture,
    color_view: wgpu::TextureView,
    depth_view: wgpu::TextureView,
    uniforms: wgpu::Buffer,
    shared_bind: wgpu::BindGroup,
    blit_bind: wgpu::BindGroup,
    last_used: u64,
    /// What the color texture holds (see [`frame_key`]): a frame with the
    /// same key reuses it instead of drawing again.
    drawn: Option<u64>,
}

enum DataRes {
    Texture {
        texture: wgpu::Texture,
        bind: wgpu::BindGroup,
        last_used: u64,
    },
    Points {
        buffer: wgpu::Buffer,
        count: u32,
        last_used: u64,
    },
}

impl DataRes {
    fn touch(&mut self, frame: u64) {
        match self {
            DataRes::Texture { last_used, .. } | DataRes::Points { last_used, .. } => {
                *last_used = frame
            }
        }
    }
    fn last_used(&self) -> u64 {
        match self {
            DataRes::Texture { last_used, .. } | DataRes::Points { last_used, .. } => *last_used,
        }
    }
}

/// Pipelines and per-pane resources. Lives in egui-wgpu's callback resources.
pub struct SceneRenderer {
    surface: wgpu::RenderPipeline,
    volume: wgpu::RenderPipeline,
    points: wgpu::RenderPipeline,
    bbox: wgpu::RenderPipeline,
    core: wgpu::RenderPipeline,
    coast: wgpu::RenderPipeline,
    /// Faint coastlines on the top of the shell.
    coast_top: wgpu::RenderPipeline,
    /// Coastline segments as (longitude, latitude) pairs.
    coast_lines: wgpu::Buffer,
    coast_count: u32,
    blit: wgpu::RenderPipeline,
    shared_layout: wgpu::BindGroupLayout,
    tex2d_layout: wgpu::BindGroupLayout,
    tex3d_layout: wgpu::BindGroupLayout,
    blit_layout: wgpu::BindGroupLayout,
    cmap_view: wgpu::TextureView,
    sampler: wgpu::Sampler,
    blit_flag: wgpu::Buffer,
    cmap_rows: u32,
    targets: HashMap<u64, Target>,
    data: HashMap<u64, DataRes>,
    frame: u64,
    new_frame: bool,
}

impl SceneRenderer {
    pub fn install(rs: &egui_wgpu::RenderState, colormaps: &ColormapRegistry) {
        let r = Self::new(&rs.device, &rs.queue, rs.target_format, colormaps);
        rs.renderer.write().callback_resources.insert(r);
    }

    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: wgpu::TextureFormat,
        colormaps: &ColormapRegistry,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("scene.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/scene.wgsl").into()),
        });
        let blit_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("blit.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/blit.wgsl").into()),
        });
        let vf = wgpu::ShaderStages::VERTEX_FRAGMENT;
        let tex = |binding, filterable, dim| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: vf,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable },
                view_dimension: dim,
                multisampled: false,
            },
            count: None,
        };
        let shared_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene shared"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: vf,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(
                            std::mem::size_of::<Uniforms>() as u64
                        ),
                    },
                    count: None,
                },
                tex(1, true, wgpu::TextureViewDimension::D2),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: vf,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let tex2d_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene height"),
            entries: &[tex(0, false, wgpu::TextureViewDimension::D2)],
        });
        let tex3d_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene volume"),
            entries: &[tex(0, true, wgpu::TextureViewDimension::D3)],
        });
        let blit_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("scene blit"),
            entries: &[
                tex(0, true, wgpu::TextureViewDimension::D2),
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: vf,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: vf,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: wgpu::BufferSize::new(16),
                    },
                    count: None,
                },
            ],
        });
        let layout = |label, groups: &[Option<&wgpu::BindGroupLayout>]| {
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some(label),
                bind_group_layouts: groups,
                immediate_size: 0,
            })
        };
        let surface_layout = layout(
            "scene surface",
            &[Some(&shared_layout), Some(&tex2d_layout)],
        );
        let volume_layout = layout("scene volume", &[Some(&shared_layout), Some(&tex3d_layout)]);
        let simple_layout = layout("scene simple", &[Some(&shared_layout)]);
        let blit_pl = layout("scene blit", &[Some(&blit_layout)]);

        let blend = Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING);
        let depth = |write: bool, compare| {
            Some(wgpu::DepthStencilState {
                format: DEPTH_FORMAT,
                depth_write_enabled: Some(write),
                depth_compare: Some(compare),
                stencil: Default::default(),
                bias: Default::default(),
            })
        };
        let pipeline = |label: &str,
                        pl: &wgpu::PipelineLayout,
                        module: &wgpu::ShaderModule,
                        vs: &str,
                        fs: &str,
                        buffers: &[Option<wgpu::VertexBufferLayout>],
                        topology,
                        format,
                        depth_state: Option<wgpu::DepthStencilState>| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(pl),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some(vs),
                    compilation_options: Default::default(),
                    buffers,
                },
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState {
                    topology,
                    ..Default::default()
                },
                depth_stencil: depth_state,
                multisample: wgpu::MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let tl = wgpu::PrimitiveTopology::TriangleList;
        let surface = pipeline(
            "scene surface",
            &surface_layout,
            &shader,
            "vs_surface",
            "fs_surface",
            &[],
            tl,
            COLOR_FORMAT,
            depth(true, wgpu::CompareFunction::Less),
        );
        let volume = pipeline(
            "scene volume",
            &volume_layout,
            &shader,
            "vs_full",
            "fs_volume",
            &[],
            tl,
            COLOR_FORMAT,
            depth(false, wgpu::CompareFunction::Always),
        );
        let point_attrs = [wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x4,
            offset: 0,
            shader_location: 0,
        }];
        let points = pipeline(
            "scene points",
            &simple_layout,
            &shader,
            "vs_points",
            "fs_points",
            &[Some(wgpu::VertexBufferLayout {
                array_stride: 16,
                step_mode: wgpu::VertexStepMode::Instance,
                attributes: &point_attrs,
            })],
            tl,
            COLOR_FORMAT,
            depth(true, wgpu::CompareFunction::Less),
        );
        let bbox = pipeline(
            "scene box",
            &simple_layout,
            &shader,
            "vs_box",
            "fs_box",
            &[],
            wgpu::PrimitiveTopology::LineList,
            COLOR_FORMAT,
            depth(false, wgpu::CompareFunction::LessEqual),
        );
        let core = pipeline(
            "scene globe core",
            &simple_layout,
            &shader,
            "vs_full",
            "fs_core",
            &[],
            tl,
            COLOR_FORMAT,
            depth(false, wgpu::CompareFunction::Always),
        );
        let coast_attrs = [wgpu::VertexAttribute {
            format: wgpu::VertexFormat::Float32x2,
            offset: 0,
            shader_location: 0,
        }];
        let coast = pipeline(
            "scene globe coastlines",
            &simple_layout,
            &shader,
            "vs_coast",
            "fs_coast",
            &[Some(wgpu::VertexBufferLayout {
                array_stride: 8,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &coast_attrs,
            })],
            wgpu::PrimitiveTopology::LineList,
            COLOR_FORMAT,
            depth(false, wgpu::CompareFunction::Always),
        );
        let coast_top = pipeline(
            "scene globe coastlines on top",
            &simple_layout,
            &shader,
            "vs_coast_top",
            "fs_coast_top",
            &[Some(wgpu::VertexBufferLayout {
                array_stride: 8,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &coast_attrs,
            })],
            wgpu::PrimitiveTopology::LineList,
            COLOR_FORMAT,
            depth(false, wgpu::CompareFunction::Always),
        );
        let segments = coast_segments();
        let coast_lines = {
            use wgpu::util::DeviceExt;
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("scene coastlines"),
                contents: bytemuck::cast_slice(if segments.is_empty() {
                    &[[0f32; 2]; 2][..]
                } else {
                    &segments
                }),
                usage: wgpu::BufferUsages::VERTEX,
            })
        };
        let blit = pipeline(
            "scene blit",
            &blit_pl,
            &blit_shader,
            "vs_blit",
            "fs_blit",
            &[],
            tl,
            target,
            None,
        );

        // A copy of the colormap atlas.
        let rows = colormaps.len().max(1) as u32;
        let size = wgpu::Extent3d {
            width: 256,
            height: rows,
            depth_or_array_layers: 1,
        };
        let cmap_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("scene colormaps"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &cmap_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &colormaps.atlas_rgba(),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(256 * 4),
                rows_per_image: Some(rows),
            },
            size,
        );
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("scene linear"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });
        let blit_flag = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("scene blit flag"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(
            &blit_flag,
            0,
            bytemuck::cast_slice(&[target.is_srgb() as u32, 0, 0, 0]),
        );
        SceneRenderer {
            surface,
            volume,
            points,
            bbox,
            core,
            coast,
            coast_top,
            coast_lines,
            coast_count: segments.len() as u32,
            blit,
            shared_layout,
            tex2d_layout,
            tex3d_layout,
            blit_layout,
            cmap_view: cmap_tex.create_view(&Default::default()),
            sampler,
            blit_flag,
            cmap_rows: rows,
            targets: HashMap::new(),
            data: HashMap::new(),
            frame: 0,
            new_frame: true,
        }
    }

    fn target(&mut self, device: &wgpu::Device, id: u64, size: [u32; 2]) {
        if self.targets.get(&id).is_some_and(|t| t.size == size) {
            return;
        }
        let extent = wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        };
        let mk = |label, format| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: extent,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
        };
        let color = mk("scene color", COLOR_FORMAT);
        let depth = mk("scene depth", DEPTH_FORMAT);
        let color_view = color.create_view(&Default::default());
        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("scene uniforms"),
            size: std::mem::size_of::<Uniforms>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let shared_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene shared"),
            layout: &self.shared_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: uniforms.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&self.cmap_view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });
        let blit_bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("scene blit"),
            layout: &self.blit_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&color_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: self.blit_flag.as_entire_binding(),
                },
            ],
        });
        if let Some(old) = self.targets.insert(
            id,
            Target {
                size,
                depth_view: depth.create_view(&Default::default()),
                color,
                color_view,
                uniforms,
                shared_bind,
                blit_bind,
                last_used: self.frame,
                drawn: None,
            },
        ) {
            old.color.destroy();
        }
    }

    fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, content: &SceneContent) {
        let (key, res) = match content {
            SceneContent::Surface { grid } => {
                if self.data.contains_key(&grid.version) {
                    return;
                }
                let size = wgpu::Extent3d {
                    width: grid.width.max(1),
                    height: grid.height.max(1),
                    depth_or_array_layers: 1,
                };
                let texture = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("scene height"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: wgpu::TextureFormat::R32Float,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                queue.write_texture(
                    texture.as_image_copy(),
                    bytemuck::cast_slice(&grid.data),
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(size.width * 4),
                        rows_per_image: Some(size.height),
                    },
                    size,
                );
                let view = texture.create_view(&Default::default());
                let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("scene height"),
                    layout: &self.tex2d_layout,
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    }],
                });
                (
                    grid.version,
                    DataRes::Texture {
                        texture,
                        bind,
                        last_used: self.frame,
                    },
                )
            }
            SceneContent::Volume { vol, .. } => {
                if self.data.contains_key(&vol.version) {
                    return;
                }
                let size = wgpu::Extent3d {
                    width: vol.nx.max(1),
                    height: vol.ny.max(1),
                    depth_or_array_layers: vol.nz.max(1),
                };
                let texture = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("scene volume"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D3,
                    format: wgpu::TextureFormat::R16Float,
                    usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                    view_formats: &[],
                });
                queue.write_texture(
                    texture.as_image_copy(),
                    bytemuck::cast_slice(&vol.texels),
                    wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(size.width * 2),
                        rows_per_image: Some(size.height),
                    },
                    size,
                );
                let view = texture.create_view(&Default::default());
                let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("scene volume"),
                    layout: &self.tex3d_layout,
                    entries: &[wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view),
                    }],
                });
                (
                    vol.version,
                    DataRes::Texture {
                        texture,
                        bind,
                        last_used: self.frame,
                    },
                )
            }
            SceneContent::Points {
                points, version, ..
            } => {
                if self.data.contains_key(version) {
                    return;
                }
                use wgpu::util::DeviceExt;
                let data: &[[f32; 4]] = if points.is_empty() {
                    &[[0.0; 4]]
                } else {
                    points
                };
                let buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("scene points"),
                    contents: bytemuck::cast_slice(data),
                    usage: wgpu::BufferUsages::VERTEX,
                });
                (
                    *version,
                    DataRes::Points {
                        buffer,
                        count: points.len() as u32,
                        last_used: self.frame,
                    },
                )
            }
        };
        self.data.insert(key, res);
    }

    /// Drop targets and data not used for a while.
    fn evict(&mut self) {
        let frame = self.frame;
        self.targets.retain(|_, t| {
            let keep = frame.saturating_sub(t.last_used) < 120;
            if !keep {
                t.color.destroy();
            }
            keep
        });
        self.data.retain(|_, d| {
            let keep = frame.saturating_sub(d.last_used()) < 120;
            if !keep && let DataRes::Texture { texture, .. } = d {
                texture.destroy();
            }
            keep
        });
    }
}

/// Coastlines as line-list vertices (longitude, latitude), with segments
/// that jump across the antimeridian left out.
fn coast_segments() -> Vec<[f32; 2]> {
    let mut out = Vec::new();
    for line in crate::coast::coastlines(crate::coast::Detail::Coarse) {
        for w in line.windows(2) {
            if (w[0][0] - w[1][0]).abs() > 180.0 {
                continue;
            }
            out.push([w[0][0] as f32, w[0][1] as f32]);
            out.push([w[1][0] as f32, w[1][1] as f32]);
        }
    }
    out
}

/// Everything a scene's image depends on: the uniforms (camera, style,
/// crop, opacity table, isosurface value…), the data, what kind of content
/// it is and the target size. Coastline and box draws follow from these.
fn frame_key(u: &Uniforms, c: &SceneContent, size: [u32; 2]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytemuck::bytes_of(u).hash(&mut h);
    content_key(c).hash(&mut h);
    std::mem::discriminant(c).hash(&mut h);
    size.hash(&mut h);
    h.finish()
}

fn content_key(c: &SceneContent) -> u64 {
    match c {
        SceneContent::Surface { grid } => grid.version,
        SceneContent::Volume { vol, .. } => vol.version,
        SceneContent::Points { version, .. } => *version,
    }
}

impl egui_wgpu::CallbackTrait for ScenePaint {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen: &egui_wgpu::ScreenDescriptor,
        encoder: &mut wgpu::CommandEncoder,
        resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let Some(r) = resources.get_mut::<SceneRenderer>() else {
            return vec![];
        };
        if r.new_frame {
            r.new_frame = false;
            r.frame += 1;
            r.evict();
        }
        let size = [
            self.size_px[0].clamp(1, 8192),
            self.size_px[1].clamp(1, 8192),
        ];
        r.target(device, self.paint_id, size);
        r.upload(device, queue, &self.content);
        let frame = r.frame;
        if let Some(d) = r.data.get_mut(&content_key(&self.content)) {
            d.touch(frame);
        }

        let (vp, inv) = self.camera.matrices(size[0] as f32 / size[1] as f32);
        let n = &self.style.norm;
        let fwd = |v: f64| -> f32 {
            (match n.kind {
                NormKind::Linear => v,
                NormKind::Log => v.max(1e-37).ln(),
                NormKind::SymLog => v.signum() * (v.abs() / n.linthresh.max(1e-30)).ln_1p(),
            }) as f32
        };
        let mut lut = [[0f32; 4]; 64];
        let vol_xform = match &self.content {
            SceneContent::Volume { vol, .. } => [vol.xform.0, vol.xform.1, 0.0, 0.0],
            _ => [0.0, 1.0, 0.0, 0.0],
        };
        let iso = match &self.content {
            SceneContent::Volume { iso, .. } => [*iso, 0.0, 0.0, 0.0],
            _ => [0.0; 4],
        };
        let (grid, mode, steps, density, point_px) = match &self.content {
            SceneContent::Surface { grid } => {
                ([grid.width as f32, grid.height as f32, 1.0], 0, 0, 0.0, 0.0)
            }
            SceneContent::Volume {
                vol,
                mode,
                steps,
                density,
                opacity,
                ..
            } => {
                for (i, v) in opacity.iter().take(256).enumerate() {
                    lut[i / 4][i % 4] = *v;
                }
                (
                    [vol.nx as f32, vol.ny as f32, vol.nz as f32],
                    mode.id(),
                    *steps,
                    *density,
                    0.0,
                )
            }
            SceneContent::Points { size_px, .. } => ([0.0; 3], 0, 0, 0.0, *size_px),
        };
        let eye = self.camera.eye();
        // Crop box in world space: x east, y up, z south (north is -z).
        let globe = match &self.content {
            SceneContent::Volume { .. } => self.globe,
            _ => None,
        };
        let (clip_lo, clip_hi) = match globe {
            // On the globe the crop stays in fractions (longitude,
            // latitude, level).
            // Longitude round the whole globe may wrap: a start after the
            // end runs across the seam.
            Some(g) => {
                let c = |k: usize| {
                    let [a, b] = self.crop[k];
                    if k == 0 && g.global {
                        (a.clamp(0.0, 1.0), b.clamp(0.0, 1.0))
                    } else {
                        (a.min(b).clamp(0.0, 1.0), a.max(b).clamp(0.0, 1.0))
                    }
                };
                let (x, y, z) = (c(0), c(1), c(2));
                ([x.0, y.0, z.0, 0.0], [x.1, y.1, z.1, 0.0])
            }
            None => {
                let (lo, hi) = crop_box(self.half, self.crop);
                ([lo.x, lo.y, lo.z, 0.0], [hi.x, hi.y, hi.z, 0.0])
            }
        };
        let (geo, shell) = match globe {
            Some(g) => (
                [g.lon0, g.dlon, g.lat0, g.dlat],
                [g.r_in, g.r_out, g.global as u32 as f32, g.per_turn()],
            ),
            None => ([0.0, 1.0, 0.0, 1.0], [0.0; 4]),
        };
        let zm = globe.map_or(EVEN_Z, |g| g.zmap);
        let mut zmap = [[0.0f32; 4]; ZMAP_N / 4];
        for (k, v) in zm.iter().enumerate() {
            zmap[k / 4][k % 4] = *v;
        }
        let top_r = globe.map_or(0.0, |g| {
            // A crop that cuts out leaves the outer surface on top.
            let top = if self.crop_out {
                1.0
            } else {
                clip_lo[2].max(clip_hi[2]).clamp(0.0, 1.0)
            };
            g.r_in + (g.r_out - g.r_in) * g.radius_frac(top)
        });
        let u = Uniforms {
            view_proj: vp.to_cols_array_2d(),
            inv_view_proj: inv.to_cols_array_2d(),
            eye: [eye.x, eye.y, eye.z, 1.0],
            half: [self.half[0], self.half[1], self.half[2], 0.0],
            grid: [grid[0], grid[1], grid[2], 0.0],
            frange: [fwd(n.effective_vmin()), fwd(n.vmax)],
            cmap_row: self.style.cmap_row.min(r.cmap_rows - 1) as f32,
            cmap_rows: r.cmap_rows as f32,
            linthresh: n.linthresh.max(1e-30) as f32,
            scale: n.kind.as_u32(),
            levels: n.levels,
            flags: self.style.reversed as u32
                | (self.solid_cuts as u32) << 4
                | (globe.is_some() as u32) << 5
                | (self.crop_out as u32) << 6,
            mode,
            steps,
            density,
            opacity: self.style.opacity.clamp(0.0, 1.0),
            point_px,
            viewport_w: size[0] as f32,
            viewport_h: size[1] as f32,
            top_r,
            line_color: self.box_color,
            clip_lo,
            clip_hi,
            vol_xform,
            geo,
            shell,
            opacity_lut: lut,
            zmap,
            iso,
        };
        let data_ready = r.data.contains_key(&content_key(&self.content));
        let Some(t) = r.targets.get_mut(&self.paint_id) else {
            return vec![];
        };
        t.last_used = frame;
        // Nothing changed since the last frame drawn (egui repaints for
        // many reasons): show the same image without marching again.
        let key = frame_key(&u, &self.content, size);
        if data_ready && t.drawn == Some(key) {
            return vec![];
        }
        t.drawn = data_ready.then_some(key);
        queue.write_buffer(&t.uniforms, 0, bytemuck::bytes_of(&u));
        let t = &r.targets[&self.paint_id];
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("scene"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &t.color_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &t.depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Discard,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        pass.set_bind_group(0, &t.shared_bind, &[]);
        let data = r.data.get(&content_key(&self.content));
        match (&self.content, data) {
            (SceneContent::Surface { grid }, Some(DataRes::Texture { bind, .. })) => {
                if grid.width > 1 && grid.height > 1 {
                    pass.set_pipeline(&r.surface);
                    pass.set_bind_group(1, bind, &[]);
                    pass.draw(0..(grid.width - 1) * (grid.height - 1) * 6, 0..1);
                }
            }
            (SceneContent::Volume { .. }, Some(DataRes::Texture { bind, .. })) => {
                if globe.is_some() {
                    // The Earth and its coastlines, then the shell over them.
                    pass.set_pipeline(&r.core);
                    pass.draw(0..3, 0..1);
                    if self.box_color[3] > 0.0 && r.coast_count > 0 {
                        pass.set_pipeline(&r.coast);
                        pass.set_vertex_buffer(0, r.coast_lines.slice(..));
                        pass.draw(0..r.coast_count, 0..1);
                    }
                }
                pass.set_pipeline(&r.volume);
                pass.set_bind_group(1, bind, &[]);
                pass.draw(0..3, 0..1);
                // Faint coastlines on top, to show which way the Earth faces
                // (not over an isosurface, which is a surface of its own).
                let iso = matches!(
                    self.content,
                    SceneContent::Volume {
                        mode: VolumeMode::Iso,
                        ..
                    }
                );
                if globe.is_some() && !iso && self.box_color[3] > 0.0 && r.coast_count > 0 {
                    pass.set_pipeline(&r.coast_top);
                    pass.set_vertex_buffer(0, r.coast_lines.slice(..));
                    pass.draw(0..r.coast_count, 0..1);
                }
            }
            (SceneContent::Points { .. }, Some(DataRes::Points { buffer, count, .. }))
                if *count > 0 =>
            {
                pass.set_pipeline(&r.points);
                pass.set_vertex_buffer(0, buffer.slice(..));
                pass.draw(0..6, 0..*count);
            }
            _ => {}
        }
        if self.box_color[3] > 0.0 && globe.is_none() {
            pass.set_pipeline(&r.bbox);
            pass.draw(0..24, 0..1);
        }
        drop(pass);
        vec![]
    }

    fn finish_prepare(
        &self,
        _device: &wgpu::Device,
        _queue: &wgpu::Queue,
        _encoder: &mut wgpu::CommandEncoder,
        resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        if let Some(r) = resources.get_mut::<SceneRenderer>() {
            r.new_frame = true;
        }
        vec![]
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        pass: &mut wgpu::RenderPass<'static>,
        resources: &egui_wgpu::CallbackResources,
    ) {
        let Some(r) = resources.get::<SceneRenderer>() else {
            return;
        };
        let Some(t) = r.targets.get(&self.paint_id) else {
            return;
        };
        pass.set_pipeline(&r.blit);
        pass.set_bind_group(0, &t.blit_bind, &[]);
        pass.draw(0..3, 0..1);
    }
}

/// IEEE 754 half-precision bits of `v` (round to nearest; NaN stays NaN).
pub fn f32_to_f16(v: f32) -> u16 {
    let b = v.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let exp = ((b >> 23) & 0xff) as i32;
    let man = b & 0x7f_ffff;
    if exp == 0xff {
        return sign | 0x7c00 | if man != 0 { 0x200 } else { 0 };
    }
    let e = exp - 127 + 15;
    if e >= 0x1f {
        return sign | 0x7c00; // overflow: infinity
    }
    if e <= 0 {
        if e < -10 {
            return sign; // underflow: zero
        }
        let m = (man | 0x80_0000) >> (1 - e);
        let round = (m >> 12) & 1;
        return sign | ((m >> 13) + round) as u16;
    }
    let half = sign as u32 | ((e as u32) << 10) | (man >> 13);
    let round = (man >> 12) & 1;
    (half + round) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_are_drawn_again_only_when_something_changes() {
        let grid = Grid2D {
            width: 2,
            height: 2,
            data: Arc::from(vec![0.0f32; 4]),
            version: 5,
        };
        let c = SceneContent::Surface { grid: grid.clone() };
        let mut u = Uniforms::zeroed();
        let k = frame_key(&u, &c, [100, 80]);
        assert_eq!(k, frame_key(&u, &c, [100, 80]));
        assert_ne!(k, frame_key(&u, &c, [101, 80]));
        let c2 = SceneContent::Surface {
            grid: Grid2D { version: 6, ..grid },
        };
        assert_ne!(k, frame_key(&u, &c2, [100, 80]));
        u.eye[0] = 1.0;
        assert_ne!(k, frame_key(&u, &c, [100, 80]));
    }

    #[test]
    fn uniform_size() {
        assert_eq!(std::mem::size_of::<Uniforms>(), 1888);
    }

    #[test]
    fn shaders_validate() {
        for src in [
            include_str!("shaders/scene.wgsl"),
            include_str!("shaders/blit.wgsl"),
        ] {
            let module = naga::front::wgsl::parse_str(src).expect("WGSL parses");
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::empty(),
            )
            .validate(&module)
            .expect("WGSL validates");
        }
    }

    #[test]
    fn volume_texels_keep_precision_at_any_magnitude() {
        // Raw half floats overflow above 65504 and flush tiny values; the
        // normalized texels keep ~11 bits of the data's own range.
        for (lo, hi) in [
            (99_000.0f32, 103_000.0),
            (1e-9, 5e-9),
            (-40.0, 30.0),
            (280.0, 280.5),
        ] {
            let data: Vec<f32> = (0..=100)
                .map(|i| lo + (hi - lo) * i as f32 / 100.0)
                .collect();
            let (off, half) = texture_range(&data);
            for &v in &data {
                let back = f16_to_f32(f32_to_f16((v - off) / half)) * half + off;
                assert!(
                    (back - v).abs() <= (hi - lo) * 1e-3,
                    "{v} came back as {back}"
                );
            }
        }
        assert_eq!(texture_range(&[f32::NAN, 3.0, 3.0]), (3.0, 1.0));
        assert_eq!(texture_range(&[]), (0.0, 1.0));
    }

    fn f16_to_f32(h: u16) -> f32 {
        let s = if h & 0x8000 != 0 { -1.0 } else { 1.0 };
        let e = ((h >> 10) & 0x1f) as i32;
        let m = (h & 0x3ff) as f32;
        match e {
            0 => s * m * 2f32.powi(-24),
            31 => f32::NAN,
            _ => s * (1.0 + m / 1024.0) * 2f32.powi(e - 15),
        }
    }

    #[test]
    fn fly_moves_the_eye_and_look_keeps_it() {
        let mut c = OrbitCamera::default();
        let e0 = c.eye();
        let f = (Vec3::from(c.target) - e0).normalize();
        c.fly(0.5, 0.0, 0.0);
        assert!(
            (c.eye() - (e0 + f * 0.5)).length() < 1e-5,
            "W moves along the view"
        );
        let e1 = c.eye();
        c.fly(0.0, 0.3, 0.2);
        let d = c.eye() - e1;
        // Sideways is level and across the view; up is straight up.
        let side = d - Vec3::Y * 0.2;
        assert!(
            side.dot(f).abs() < 1e-5 && side.y.abs() < 1e-5 && (side.length() - 0.3).abs() < 1e-5,
            "A/D sideways, Q/E up"
        );
        let e2 = c.eye();
        c.look(40.0, -25.0);
        assert!(
            (c.eye() - e2).length() < 1e-4,
            "looking around keeps the eye"
        );
        assert!(((Vec3::from(c.target) - c.eye()).length() - c.distance).abs() < 1e-4);
    }

    #[test]
    fn half_floats() {
        assert_eq!(f32_to_f16(0.0), 0);
        assert_eq!(f32_to_f16(1.0), 0x3c00);
        assert_eq!(f32_to_f16(-2.0), 0xc000);
        assert_eq!(f32_to_f16(65504.0), 0x7bff);
        assert_eq!(f32_to_f16(1e6), 0x7c00);
        assert!(f32_to_f16(f32::NAN) & 0x7c00 == 0x7c00 && f32_to_f16(f32::NAN) & 0x3ff != 0);
        assert_eq!(f32_to_f16(5.960_464_5e-8), 1); // smallest subnormal
    }

    #[test]
    fn picks_the_brightest_voxel_and_turns_around_it() {
        // A dark 8³ volume with one bright voxel off centre.
        let n = 8usize;
        let mut data = vec![0.0f32; n * n * n];
        // Texture index (i east, j north-to-south row, k up).
        let (i, j, k) = (5, 4, 4);
        data[(k * n + j) * n + i] = 1.0;
        let content = SceneContent::Volume {
            vol: Volume3D::new(n as u32, n as u32, n as u32, data.into(), 1),
            mode: VolumeMode::Mip,
            steps: 256,
            density: 1.0,
            opacity: vec![1.0f32; 256].into(),
            iso: 0.5,
        };
        let half = [1.0, 1.0, 1.0];
        // World position of that voxel's centre.
        let q = |idx: usize| (idx as f32 + 0.5) / n as f32;
        // As the shader samples: texture row = 1 - (z / 2h + 0.5).
        let want = Vec3::new((q(i) - 0.5) * 2.0, (q(k) - 0.5) * 2.0, (0.5 - q(j)) * 2.0);
        // Look straight at the voxel.
        let camera = OrbitCamera {
            target: want.into(),
            ..Default::default()
        };
        let hit = pick(&PickInput {
            camera,
            aspect: 1.0,
            ndc: [0.0, 0.0],
            half,
            crop: [[0.0, 1.0]; 3],
            crop_out: false,
            norm: crate::Norm::linear(0.0, 1.0),
            reversed: false,
            content: &content,
            globe: None,
        })
        .expect("a hit");
        // Inside that voxel (the ray meets it at its surface).
        let d = (Vec3::from(hit) - want).abs();
        assert!(
            d.max_element() <= 1.0 / n as f32 + 1e-4,
            "{hit:?} vs {want:?}"
        );
        // Turning keeps the target fixed in view.
        let mut c2 = camera;
        c2.target = hit;
        c2.orbit(120.0, -40.0);
        let p = c2.project(1.0, hit).unwrap();
        assert!(p[0].abs() < 1e-4 && p[1].abs() < 1e-4);
    }

    #[test]
    fn globe_positions_round_trip_and_pick_a_bright_level() {
        // Longitude 0 on +x, 90°E on −z, the north pole up.
        let w = GlobeGeom::world(90.0, 0.0, 1.0);
        assert!((w - Vec3::new(0.0, 0.0, -1.0)).length() < 1e-6);
        assert!((GlobeGeom::world(0.0, 90.0, 2.0) - Vec3::new(0.0, 2.0, 0.0)).length() < 1e-6);
        let (lon, lat, r) = GlobeGeom::coords(GlobeGeom::world(-120.0, 35.0, 0.7));
        assert!((lon + 120.0).abs() < 1e-4 && (lat - 35.0).abs() < 1e-4 && (r - 0.7).abs() < 1e-6);
        // A global 10° grid, four levels: only the top level is bright.
        let (nx, ny, nz) = (36usize, 18usize, 4usize);
        let mut data = vec![0.0f32; nx * ny * nz];
        for v in &mut data[(nz - 1) * nx * ny..] {
            *v = 1.0;
        }
        let g = GlobeGeom {
            lon0: 5.0,
            dlon: 10.0,
            lat0: -85.0,
            dlat: 10.0,
            global: true,
            r_in: 0.4,
            r_out: 0.6,
            zmap: EVEN_Z,
        };
        // Texel indices of a point: longitude 25°E is texel 2, latitude 5°N
        // is texel 9, half-way up is level fraction 0.5.
        let t = g.texel(GlobeGeom::world(25.0, 5.0, 0.5));
        assert!(
            (t[0] - 2.0).abs() < 1e-4 && (t[1] - 9.0).abs() < 1e-4 && (t[2] - 0.5).abs() < 1e-4
        );
        // West of the first texel centre wraps round to the end.
        assert!((g.texel(GlobeGeom::world(-5.0, 0.0, 0.5))[0] - 35.0).abs() < 1e-4);
        let data_arc: Arc<[f32]> = data.into();
        let content = SceneContent::Volume {
            vol: Volume3D::new(nx as u32, ny as u32, nz as u32, Arc::clone(&data_arc), 1),
            mode: VolumeMode::Mip,
            steps: 512,
            density: 1.0,
            opacity: vec![1.0f32; 256].into(),
            iso: 0.5,
        };
        let camera = OrbitCamera::default();
        let input = |crop: [[f32; 2]; 3]| PickInput {
            camera,
            aspect: 1.0,
            ndc: [0.0, 0.0],
            half: [0.6; 3],
            crop,
            crop_out: false,
            norm: crate::Norm::linear(0.0, 1.0),
            reversed: false,
            content: &content,
            globe: Some(g),
        };
        // Looking at the centre: the brightest sample is in the top level.
        let hit = Vec3::from(pick(&input([[0.0, 1.0]; 3])).expect("a hit"));
        let r = hit.length();
        assert!(r > 0.55 - 1e-3 && r <= 0.6 + 1e-3, "{r}");
        // With the top level cropped away, nothing is bright: the first
        // sample is picked, below the top level.
        let hit = Vec3::from(pick(&input([[0.0, 1.0], [0.0, 1.0], [0.0, 0.5]])).unwrap());
        assert!(hit.length() < 0.55, "{}", hit.length());
        // An isosurface half-way between the top level and the one below
        // is found where they meet.
        let iso = SceneContent::Volume {
            vol: Volume3D::new(nx as u32, ny as u32, nz as u32, Arc::clone(&data_arc), 1),
            mode: VolumeMode::Iso,
            steps: 512,
            density: 1.0,
            opacity: vec![1.0f32; 256].into(),
            iso: 0.5,
        };
        let hit = Vec3::from(
            pick(&PickInput {
                content: &iso,
                ..input([[0.0, 1.0]; 3])
            })
            .unwrap(),
        );
        assert!((hit.length() - 0.55).abs() < 0.01, "{}", hit.length());
        // Cutting the top half out does the same.
        let out = PickInput {
            crop_out: true,
            ..input([[0.0, 1.0], [0.0, 1.0], [0.5, 1.0]])
        };
        let hit = Vec3::from(pick(&out).unwrap());
        assert!(hit.length() < 0.55, "{}", hit.length());
    }

    #[test]
    fn camera_looks_at_the_origin() {
        let c = OrbitCamera::default();
        let (vp, inv) = c.matrices(1.5);
        let p = vp.project_point3(Vec3::ZERO);
        assert!(p.x.abs() < 1e-5 && p.y.abs() < 1e-5);
        let back = inv.project_point3(p);
        assert!(back.length() < 1e-4);
    }
}
