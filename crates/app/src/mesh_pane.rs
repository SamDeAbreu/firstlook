//! Map panes for curvilinear and unstructured grids: the cells are drawn as
//! polygons through a map projection (`firstlook_render::MeshRenderer`).

use crate::panes::animation_dim;
use crate::state::{ColorSettings, DatasetId};
use egui::Color32;
use firstlook_core::Variable;
use firstlook_core::cf::VarCf;
use firstlook_core::coords::Coord;
use firstlook_core::mesh::{MeshGeometry, MeshSpec};
use firstlook_core::model::DatasetMeta;
use firstlook_render::{MeshTriangles, MeshValues, ProjParams, Projection};
use std::sync::Arc;

/// Most cells drawn: larger curvilinear grids are thinned.
pub const MAX_CELLS: usize = 2_000_000;

/// A grid's geometry with its triangles, shared by panes of the same grid.
pub struct MeshGeom {
    pub geometry: MeshGeometry,
    pub triangles: MeshTriangles,
    /// Coarse stand-ins drawn instead when cells are under a pixel (none
    /// for small meshes), finest first.
    pub lod: firstlook_core::mesh::Lod,
    pub lod_triangles: Vec<MeshTriangles>,
}

impl MeshGeom {
    /// The level of detail to draw at `scale` (plane units, about radians,
    /// per pixel): `None` for the cells themselves, while they are at
    /// least a pixel across; else the finest level whose bins are at least
    /// 1.5 pixels.
    pub fn lod_at(&self, scale: f64) -> Option<usize> {
        let levels = &self.lod.levels;
        if levels.is_empty() || self.lod.cell_deg.to_radians() / scale >= 1.0 {
            return None;
        }
        levels
            .iter()
            .position(|l| l.deg.to_radians() / scale >= 1.5)
            .or(Some(levels.len() - 1))
    }
}

/// A picked cell, drawn as a marker.
#[derive(Debug, Clone, Copy)]
pub struct CellMarker {
    pub series: u64,
    pub cell: usize,
    pub color: Color32,
}

/// An averaged box or polygon drawn on a mesh: its outline in longitude/
/// latitude (degrees), sampled densely enough to bend with the projection.
#[derive(Debug, Clone)]
pub struct MeshArea {
    pub series: u64,
    pub outline: Vec<[f64; 2]>,
    pub color: Color32,
}

pub struct MeshPane {
    pub dataset: DatasetId,
    pub source_uid: u64,
    pub var: Variable,
    pub cf: VarCf,
    pub coords: Vec<Coord>,
    pub spec: MeshSpec,
    pub indices: Vec<usize>,
    pub geom: Option<Arc<MeshGeom>>,
    pub geom_loading: bool,
    pub values: Option<MeshValues>,
    /// The values of each level of detail, for `values`.
    pub lod_values: Option<Arc<[MeshValues]>>,
    pub values_key: Option<String>,
    pub loading: Option<String>,
    pub color: ColorSettings,
    pub range: (f64, f64),
    pub stats: Option<(f32, f32)>,
    pub robust: Option<(f64, f64)>,
    pub projection: ProjParams,
    pub geo_view: Option<crate::panes::GeoView>,
    pub geo_target: Option<crate::panes::GeoView>,
    pub needs_fit: bool,
    /// Pane size at the last frame, to keep the view when it changes.
    pub last_size: Option<egui::Vec2>,
    pub coastlines: bool,
    pub graticule: bool,
    pub markers: Vec<CellMarker>,
    pub areas: Vec<MeshArea>,
    /// Lines drawn for sections (longitude/latitude ends).
    pub transects: Vec<crate::panes::Transect>,
    /// Shift-drag start (projection plane) while drawing an area box.
    pub area_drag: Option<[f64; 2]>,
    /// Draw the markers (where series were taken).
    pub show_marks: bool,
    pub error: Option<String>,
    /// Follow (and lead) the pan and zoom of other panes with this on.
    pub link_view: bool,
    /// The tool chosen in the strip in the pane's corner.
    pub tool: crate::ui::tools::Tool,
    pub draft: crate::ui::tools::Draft,
    /// Where the pane was last drawn.
    pub last_rect: Option<egui::Rect>,
}

impl MeshPane {
    pub fn new(
        dataset: DatasetId,
        source_uid: u64,
        meta: &DatasetMeta,
        var: &Variable,
        spec: MeshSpec,
    ) -> MeshPane {
        let cf = VarCf::analyze(meta, var);
        let coords = cf.dims.iter().cloned().map(Coord::index_only).collect();
        let mut color = ColorSettings::default();
        if crate::panes::is_signed(var) {
            color.cmap = "balance".into();
            color.symmetric = true;
        }
        MeshPane {
            dataset,
            source_uid,
            var: var.clone(),
            cf,
            coords,
            spec,
            indices: vec![0; var.ndim()],
            geom: None,
            geom_loading: false,
            values: None,
            lod_values: None,
            values_key: None,
            loading: None,
            color,
            range: (0.0, 1.0),
            stats: None,
            robust: None,
            projection: ProjParams::new(Projection::PlateCarree),
            geo_view: None,
            geo_target: None,
            needs_fit: true,
            last_size: None,
            coastlines: true,
            show_marks: true,
            graticule: true,
            markers: vec![],
            areas: vec![],
            transects: vec![],
            area_drag: None,
            error: None,
            link_view: false,
            tool: Default::default(),
            draft: Default::default(),
            last_rect: None,
        }
    }

    /// Identifies the grid (for the geometry cache).
    pub fn geom_key(&self) -> String {
        format!(
            "{}|{}|{}|{:?}|{:?}|{:?}",
            self.source_uid,
            self.spec.lon,
            self.spec.lat,
            self.spec.lon_bnds,
            self.spec.conn.as_ref().map(|c| &c.cells),
            self.spec.synth
        )
    }

    /// Identifies the plane of values shown.
    pub fn values_key(&self) -> String {
        self.key_at(&self.indices)
    }

    /// The key of the plane at other indices (another time step).
    pub fn key_at(&self, indices: &[usize]) -> String {
        let fixed: Vec<usize> = (0..self.var.ndim())
            .filter(|d| !self.spec.dims.contains(d))
            .map(|d| indices[d])
            .collect();
        format!("{}|{}|{:?}", self.dataset, self.var.path, fixed)
    }

    pub fn free_dims(&self) -> Vec<usize> {
        (0..self.var.ndim())
            .filter(|d| !self.spec.dims.contains(d))
            .collect()
    }

    pub fn animation_dim(&self) -> Option<usize> {
        animation_dim(&self.cf, &self.free_dims())
    }

    pub fn title(&self) -> String {
        self.var.name.clone()
    }

    /// The extent of the cells in plane coordinates, fitted to `rect`.
    pub fn fit(&self, rect: egui::Rect) -> crate::panes::GeoView {
        let [x0, y0, x1, y1] = self.bounds();
        let (w, h) = (rect.width().max(1.0) as f64, rect.height().max(1.0) as f64);
        crate::panes::GeoView {
            center: [(x0 + x1) / 2.0, (y0 + y1) / 2.0],
            scale: ((x1 - x0) / w).max((y1 - y0) / h) * 1.08,
        }
    }

    /// The cells' extent on the projected plane: [x0, y0, x1, y1] (the
    /// projection's whole extent until the geometry has loaded).
    pub fn bounds(&self) -> [f64; 4] {
        let p = &self.projection;
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        if let Some(g) = &self.geom {
            let step = (g.geometry.ncells / 20_000).max(1);
            for c in (0..g.geometry.ncells).step_by(step) {
                let [lon, lat] = g.geometry.centers[c];
                if let Some(q) = p.forward(lon, lat) {
                    x0 = x0.min(q[0]);
                    x1 = x1.max(q[0]);
                    y0 = y0.min(q[1]);
                    y1 = y1.max(q[1]);
                }
            }
        }
        if !(x1 > x0 && y1 > y0) {
            let e = p.extent();
            (x0, y0, x1, y1) = (e[0], e[1], e[2], e[3]);
        }
        [x0, y0, x1, y1]
    }
}

static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1 << 50);

pub fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Read a grid's geometry and triangulate its cells.
pub fn load_geom(
    src: &dyn firstlook_core::DataSource,
    meta: &DatasetMeta,
    spec: &MeshSpec,
) -> Result<MeshGeom, String> {
    let g = firstlook_core::mesh::load(
        src,
        meta,
        spec,
        MAX_CELLS,
        &firstlook_core::CancelToken::new(),
    )
    .map_err(|e| e.to_string())?;
    let triangles = MeshTriangles::new(next_id(), g.offsets.clone(), g.verts.clone());
    let lod = g.lod();
    let lod_triangles = lod
        .levels
        .iter()
        .map(|l| MeshTriangles::new(next_id(), l.offsets.clone(), l.verts.clone()))
        .collect();
    Ok(MeshGeom {
        geometry: g,
        triangles,
        lod,
        lod_triangles,
    })
}

/// One plane of values with its statistics, read on a background job.
#[derive(Clone)]
pub struct MeshStep {
    pub values: MeshValues,
    /// Per level of detail.
    pub lod: Arc<[MeshValues]>,
    pub stats: Option<(f32, f32)>,
    pub robust: Option<(f64, f64)>,
}

impl MeshStep {
    pub fn bytes(&self) -> usize {
        (self.values.data.len() + self.lod.iter().map(|v| v.data.len()).sum::<usize>()) * 4
    }
}

/// Read one plane of values (cells in geometry order).
pub fn load_values(
    src: &dyn firstlook_core::DataSource,
    var: &Variable,
    spec: &MeshSpec,
    geom: &MeshGeom,
    indices: &[usize],
    cancel: &firstlook_core::CancelToken,
) -> Result<MeshStep, String> {
    let slab = geom.geometry.slab(spec, var, indices);
    let a = firstlook_core::coords::read_decoded_f32(src, var, &slab, cancel)
        .map_err(|e| e.to_string())?;
    let mut v = a.data.to_vec();
    v.resize(geom.geometry.ncells, f32::NAN);
    let lod = geom
        .lod
        .levels
        .iter()
        .map(|l| values(l.values(&v)))
        .collect();
    let stats = firstlook_render::scene::minmax(&v);
    let robust = firstlook_core::stats::quantile_range(&v, 0.02, 0.98, 1 << 18);
    Ok(MeshStep {
        values: values(v),
        lod,
        stats,
        robust,
    })
}

pub fn values(data: Vec<f32>) -> MeshValues {
    MeshValues {
        version: next_id(),
        data: data.into(),
    }
}
