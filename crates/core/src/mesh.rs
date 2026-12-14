//! Grids that are not a regular longitude/latitude lattice: curvilinear
//! grids (2-D, or 3-D for cubed-sphere tiles, longitude and latitude) and
//! unstructured meshes (UGRID, MPAS, ICON and other cell-bounds layouts).
//!
//! A [`MeshGeometry`] lists the cells of the horizontal plane (in the
//! data's row-major order over its horizontal dimensions), each as a
//! polygon in longitude/latitude, with cell centres, neighbours (cells
//! sharing a corner) and a lookup from a point to its cell.

use crate::cf::{AxisKind, VarCf, classify};
use crate::coords::{read_decoded_f32, read_decoded_f64};
use crate::error::{Error, Result};
use crate::model::{DatasetMeta, Variable};
use crate::selection::{DimSlice, Hyperslab};
use crate::source::{CancelToken, DataSource};
use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeshKind {
    /// 2-D (or tiled 3-D) longitude/latitude arrays.
    Curvilinear,
    /// Six square tiles of 2-D longitude/latitude (FV3, GEOS).
    CubedSphere,
    /// UGRID mesh topology with face-node connectivity.
    Ugrid,
    /// MPAS Voronoi mesh (`lonCell`, `verticesOnCell`, …).
    Mpas,
    /// Cells with longitude/latitude bounds (ICON, FESOM, CF cell bounds).
    CellBounds,
    /// A projected grid placed by its grid mapping.
    Projected,
    /// A grid with no geography, stretched over the sphere.
    Wrapped,
}

impl MeshKind {
    pub fn label(self) -> &'static str {
        match self {
            MeshKind::Curvilinear => "curvilinear grid",
            MeshKind::CubedSphere => "cubed-sphere grid",
            MeshKind::Ugrid => "UGRID mesh",
            MeshKind::Mpas => "MPAS mesh",
            MeshKind::CellBounds => "unstructured cells",
            MeshKind::Projected => "projected grid",
            MeshKind::Wrapped => "grid wrapped onto a sphere (not geographic)",
        }
    }
}

/// Face-to-node connectivity of an unstructured mesh.
#[derive(Debug, Clone, PartialEq)]
pub struct Connectivity {
    pub node_lon: String,
    pub node_lat: String,
    /// (cells, max corners) node indices.
    pub cells: String,
    /// Corners per cell (MPAS `nEdgesOnCell`); otherwise the fill value
    /// marks unused slots.
    pub count: Option<String>,
    pub start_index: i64,
}

/// Where a variable's horizontal geometry comes from.
#[derive(Debug, Clone, PartialEq)]
pub struct MeshSpec {
    pub kind: MeshKind,
    /// Indices (into the variable's dims) of the horizontal dimensions, in
    /// the variable's order.
    pub dims: Vec<usize>,
    /// Cell centres.
    pub lon: String,
    pub lat: String,
    /// Per-cell corners (cells…, corners).
    pub lon_bnds: Option<String>,
    pub lat_bnds: Option<String>,
    pub conn: Option<Connectivity>,
    /// Coordinates in radians (MPAS, ICON) rather than degrees.
    pub radians: bool,
    /// Longitude/latitude computed rather than read (projected or
    /// wrapped grids; `lon`/`lat` are then empty).
    pub synth: Option<Synth>,
}

/// Where computed longitudes and latitudes come from.
#[derive(Debug, Clone, PartialEq)]
pub enum Synth {
    /// 1-D x/y coordinate variables (or indices) through a grid mapping;
    /// `scale` turns their units into metres.
    Projected {
        x: Option<String>,
        y: Option<String>,
        x_dim: usize,
        y_dim: usize,
        mapping: crate::cf::gridmap::GridMapping,
        scale: [f64; 2],
        len: [usize; 2],
    },
    /// x across 360° of longitude and y across 180° of latitude.
    Wrapped {
        x: Option<String>,
        y: Option<String>,
        x_dim: usize,
        y_dim: usize,
        len: [usize; 2],
    },
}

/// Names `load` gives computed longitudes and latitudes.
const SYNTH_LON: &str = "\u{0}lon";
const SYNTH_LAT: &str = "\u{0}lat";

impl Synth {
    pub fn dims(&self) -> (usize, usize) {
        match self {
            Synth::Projected { x_dim, y_dim, .. } | Synth::Wrapped { x_dim, y_dim, .. } => {
                (*x_dim, *y_dim)
            }
        }
    }
}

/// `var` on its grid dimensions `x_dim` and `y_dim` as cells on the
/// sphere: placed by its grid mapping when it has one this crate knows
/// (projected or rotated-pole grids), else stretched over the whole sphere
/// with no geographic meaning.
pub fn detect_flat(
    meta: &DatasetMeta,
    var: &Variable,
    x_dim: usize,
    y_dim: usize,
) -> Option<MeshSpec> {
    if x_dim == y_dim || x_dim >= var.ndim() || y_dim >= var.ndim() {
        return None;
    }
    let cf = VarCf::analyze(meta, var);
    let (xc, yc) = (cf.dims[x_dim].var.clone(), cf.dims[y_dim].var.clone());
    let mapping = cf
        .grid_mapping
        .as_deref()
        // `grid_mapping` may be "crs" or "crs: x y" (extended form).
        .and_then(|g| g.split([':', ' ']).next())
        .and_then(|g| meta.resolve_in_scope(&var.path, g))
        .and_then(crate::cf::gridmap::GridMapping::from_var);
    let mut dims = vec![x_dim, y_dim];
    dims.sort();
    let len = [var.dims[x_dim].len, var.dims[y_dim].len];
    let synth = match (mapping, &xc, &yc) {
        (Some(m), Some(xp), Some(yp)) => {
            let unit = |p: &str| {
                if m.uses_degrees() {
                    1.0
                } else {
                    crate::cf::gridmap::metres_per_unit(meta.variable(p).and_then(|v| v.units()))
                }
            };
            Synth::Projected {
                x: Some(xp.clone()),
                y: Some(yp.clone()),
                x_dim,
                y_dim,
                mapping: m,
                scale: [unit(xp), unit(yp)],
                len,
            }
        }
        _ => Synth::Wrapped {
            x: xc,
            y: yc,
            x_dim,
            y_dim,
            len,
        },
    };
    let kind = match synth {
        Synth::Projected { .. } => MeshKind::Projected,
        Synth::Wrapped { .. } => MeshKind::Wrapped,
    };
    Some(MeshSpec {
        kind,
        dims,
        lon: SYNTH_LON.into(),
        lat: SYNTH_LAT.into(),
        lon_bnds: None,
        lat_bnds: None,
        conn: None,
        radians: false,
        synth: Some(synth),
    })
}

/// The grid mapping's name for a variable, if it has one FirstLook can use.
pub fn mapping_of(meta: &DatasetMeta, var: &Variable) -> Option<crate::cf::gridmap::GridMapping> {
    var.attr_str("grid_mapping")
        .and_then(|g| g.trim().split([':', ' ']).next())
        .and_then(|g| meta.resolve_in_scope(&var.path, g))
        .and_then(crate::cf::gridmap::GridMapping::from_var)
}

fn is_radians(v: &Variable) -> bool {
    v.units()
        .is_some_and(|u| u.to_ascii_lowercase().starts_with("rad"))
}

/// The horizontal geometry of `var`, if it is not a regular lon/lat grid.
pub fn detect(meta: &DatasetMeta, var: &Variable) -> Option<MeshSpec> {
    let dim_pos = |name: &str| var.dims.iter().position(|d| d.name == name);
    let cf = VarCf::analyze(meta, var);

    // Curvilinear: n-D longitude and latitude from `coordinates`.
    if let (Some(lon), Some(lat)) = (&cf.aux_lon, &cf.aux_lat) {
        let (lv, la) = (meta.variable(lon)?, meta.variable(lat)?);
        if lv.dims.len() >= 2 && lv.dims == la.dims {
            let mut dims: Vec<usize> = lv.dims.iter().filter_map(|d| dim_pos(&d.name)).collect();
            if dims.len() == lv.dims.len() {
                dims.sort();
                let bnds = |v: &Variable| {
                    v.attr_str("bounds")
                        .and_then(|b| meta.resolve_in_scope(&v.path, b))
                        .map(|b| b.path.clone())
                };
                let n = &lv.dims;
                let cubed = n.len() == 3 && n[0].len == 6 && n[1].len == n[2].len;
                return Some(MeshSpec {
                    kind: if cubed {
                        MeshKind::CubedSphere
                    } else {
                        MeshKind::Curvilinear
                    },
                    dims,
                    lon: lon.clone(),
                    lat: lat.clone(),
                    lon_bnds: bnds(lv),
                    lat_bnds: bnds(la),
                    conn: None,
                    radians: is_radians(lv),
                    synth: None,
                });
            }
        }
    }

    // UGRID: `mesh` names a topology variable with face-node connectivity.
    if let Some(mesh) = var
        .attr_str("mesh")
        .and_then(|m| meta.resolve_in_scope(&var.path, m.trim()))
        && var.attr_str("location").unwrap_or("face") == "face"
    {
        let fnc = mesh
            .attr_str("face_node_connectivity")
            .and_then(|n| meta.resolve_in_scope(&mesh.path, n))?;
        let nodes: Vec<&Variable> = mesh
            .attr_str("node_coordinates")?
            .split_whitespace()
            .filter_map(|n| meta.resolve_in_scope(&mesh.path, n))
            .collect();
        let node_lon = nodes
            .iter()
            .find(|v| classify(v).is_horizontal_x())
            .or(nodes.first())?;
        let node_lat = nodes
            .iter()
            .find(|v| classify(v).is_horizontal_y())
            .or(nodes.get(1))?;
        let face_dim = &fnc.dims.first()?.name;
        let d = dim_pos(face_dim)?;
        let centers: Vec<&Variable> = mesh
            .attr_str("face_coordinates")
            .map(|s| {
                s.split_whitespace()
                    .filter_map(|n| meta.resolve_in_scope(&mesh.path, n))
                    .collect()
            })
            .unwrap_or_default();
        let clon = centers
            .iter()
            .find(|v| classify(v).is_horizontal_x())
            .map(|v| v.path.clone());
        let clat = centers
            .iter()
            .find(|v| classify(v).is_horizontal_y())
            .map(|v| v.path.clone());
        let start = fnc
            .attr("start_index")
            .and_then(|a| a.as_f64s().first().copied())
            .unwrap_or(0.0) as i64;
        return Some(MeshSpec {
            kind: MeshKind::Ugrid,
            dims: vec![d],
            lon: clon.unwrap_or_default(),
            lat: clat.unwrap_or_default(),
            lon_bnds: None,
            lat_bnds: None,
            conn: Some(Connectivity {
                node_lon: node_lon.path.clone(),
                node_lat: node_lat.path.clone(),
                cells: fnc.path.clone(),
                count: None,
                start_index: start,
            }),
            radians: is_radians(node_lon),
            synth: None,
        });
    }

    // MPAS: cells on nCells with vertex connectivity.
    if let Some(d) = dim_pos("nCells") {
        let find = |n: &str| meta.resolve_in_scope(&var.path, n).map(|v| v.path.clone());
        if let (Some(lon), Some(lat), Some(voc), Some(nedges), Some(vlon), Some(vlat)) = (
            find("lonCell"),
            find("latCell"),
            find("verticesOnCell"),
            find("nEdgesOnCell"),
            find("lonVertex"),
            find("latVertex"),
        ) {
            return Some(MeshSpec {
                kind: MeshKind::Mpas,
                dims: vec![d],
                lon,
                lat,
                lon_bnds: None,
                lat_bnds: None,
                conn: Some(Connectivity {
                    node_lon: vlon,
                    node_lat: vlat,
                    cells: voc,
                    count: Some(nedges),
                    start_index: 1,
                }),
                radians: true,
                synth: None,
            });
        }
    }

    // Cell bounds: 1-D longitude/latitude over one of the variable's dims,
    // with (cells, corners) bounds (ICON's clon/clat, CF cell bounds).
    let coords: Vec<&Variable> = var
        .attr_str("coordinates")
        .map(|s| {
            s.split_whitespace()
                .filter_map(|n| meta.resolve_in_scope(&var.path, n))
                .collect()
        })
        .unwrap_or_default();
    let lon = coords
        .iter()
        .find(|v| v.ndim() == 1 && classify(v) == AxisKind::Longitude)?;
    let lat = coords
        .iter()
        .find(|v| v.ndim() == 1 && classify(v) == AxisKind::Latitude)?;
    if lon.dims != lat.dims {
        return None;
    }
    let d = dim_pos(&lon.dims[0].name)?;
    let bnds = |v: &Variable| {
        v.attr_str("bounds")
            .and_then(|b| meta.resolve_in_scope(&v.path, b))
            .filter(|b| b.ndim() == 2)
            .map(|b| b.path.clone())
    };
    let (lb, ab) = (bnds(lon)?, bnds(lat)?);
    Some(MeshSpec {
        kind: MeshKind::CellBounds,
        dims: vec![d],
        lon: lon.path.clone(),
        lat: lat.path.clone(),
        lon_bnds: Some(lb),
        lat_bnds: Some(ab),
        conn: None,
        radians: is_radians(lon),
        synth: None,
    })
}

/// Cells of a horizontal plane, ready to draw, query and differentiate.
#[derive(Debug, Clone)]
pub struct MeshGeometry {
    pub kind: MeshKind,
    /// Sizes of the horizontal dimensions (variable order) and the stride
    /// used to thin large curvilinear grids.
    pub shape: Vec<usize>,
    pub stride: Vec<usize>,
    /// Cells after thinning, row-major over the thinned horizontal dims.
    pub ncells: usize,
    /// Centre of each cell (longitude, latitude in degrees).
    pub centers: Vec<[f64; 2]>,
    /// Polygon of cell `i`: `verts[offsets[i]..offsets[i + 1]]` (shared with
    /// the renderer, which draws them as they are).
    pub offsets: Arc<[u32]>,
    pub verts: Arc<[[f32; 2]]>,
    /// Cells sharing a corner with cell `i`:
    /// `neighbors[nbr_offsets[i]..nbr_offsets[i + 1]]`.
    pub nbr_offsets: Vec<u32>,
    pub neighbors: Vec<u32>,
    bins: Bins,
}

/// Longitude/latitude bins listing the cells whose bounding box touches
/// them: bin `b` holds `cells[off[b]..off[b + 1]]`.
#[derive(Debug, Clone, Default)]
struct Bins {
    nx: usize,
    ny: usize,
    off: Vec<u32>,
    cells: Vec<u32>,
}

/// Angle (radians) between two longitude/latitude points in degrees.
pub fn angle_between(a: [f64; 2], b: [f64; 2]) -> f64 {
    let (p, q) = (to_xyz(a[0], a[1]), to_xyz(b[0], b[1]));
    let dot = p[0] * q[0] + p[1] * q[1] + p[2] * q[2];
    let cross = [
        p[1] * q[2] - p[2] * q[1],
        p[2] * q[0] - p[0] * q[2],
        p[0] * q[1] - p[1] * q[0],
    ];
    (cross[0].hypot(cross[1]).hypot(cross[2])).atan2(dot)
}

/// The point a fraction `t` of the way from `a` to `b` along the great
/// circle (longitude/latitude in degrees).
pub fn great_circle_at(a: [f64; 2], b: [f64; 2], t: f64) -> [f64; 2] {
    let (p, q) = (to_xyz(a[0], a[1]), to_xyz(b[0], b[1]));
    let w = angle_between(a, b);
    if w < 1e-12 {
        return a;
    }
    let (s0, s1) = (((1.0 - t) * w).sin() / w.sin(), (t * w).sin() / w.sin());
    from_xyz([
        s0 * p[0] + s1 * q[0],
        s0 * p[1] + s1 * q[1],
        s0 * p[2] + s1 * q[2],
    ])
}

/// Unit vector of a longitude/latitude in degrees.
pub fn to_xyz(lon: f64, lat: f64) -> [f64; 3] {
    let (l, p) = (lon.to_radians(), lat.to_radians());
    [p.cos() * l.cos(), p.cos() * l.sin(), p.sin()]
}

/// Longitude/latitude in degrees of a (not necessarily unit) vector.
pub fn from_xyz(v: [f64; 3]) -> [f64; 2] {
    let h = (v[0] * v[0] + v[1] * v[1]).sqrt();
    [v[1].atan2(v[0]).to_degrees(), v[2].atan2(h).to_degrees()]
}

/// Wrap `lon` to within 180° of `reference`.
pub fn unwrap_lon(lon: f64, reference: f64) -> f64 {
    lon - 360.0 * ((lon - reference) / 360.0).round()
}

impl MeshGeometry {
    /// The slab that reads this plane: horizontal dims (thinned) in full,
    /// other dims at `indices`.
    pub fn slab(&self, spec: &MeshSpec, var: &Variable, indices: &[usize]) -> Hyperslab {
        Hyperslab(
            var.dims
                .iter()
                .enumerate()
                .map(|(d, dim)| match spec.dims.iter().position(|&h| h == d) {
                    Some(k) => DimSlice {
                        start: 0,
                        count: dim.len.div_ceil(self.stride[k]),
                        stride: self.stride[k],
                    },
                    None => DimSlice::index(
                        indices
                            .get(d)
                            .copied()
                            .unwrap_or(0)
                            .min(dim.len.saturating_sub(1)),
                    ),
                })
                .collect(),
        )
    }

    /// Indices along the horizontal dims (full resolution) of a cell.
    pub fn cell_indices(&self, cell: usize) -> Vec<usize> {
        let counts: Vec<usize> = self
            .shape
            .iter()
            .zip(&self.stride)
            .map(|(n, s)| n.div_ceil(*s))
            .collect();
        let mut rem = cell;
        let mut out = vec![0; counts.len()];
        for k in (0..counts.len()).rev() {
            out[k] = (rem % counts[k]) * self.stride[k];
            rem /= counts[k];
        }
        out
    }

    /// Area of a cell on the unit sphere (its polygon flattened about the
    /// centre; fine for cells much smaller than the sphere), or 1 for a cell
    /// without corners. Weights for area means.
    pub fn cell_area(&self, cell: usize) -> f64 {
        let p = self.polygon(cell);
        if p.len() < 3 {
            return 1.0;
        }
        let [lon0, lat0] = self.centers[cell];
        let k = lat0.to_radians().cos();
        let xy: Vec<[f64; 2]> = p
            .iter()
            .map(|v| {
                let lon = unwrap_lon(v[0] as f64, lon0);
                [((lon - lon0) * k).to_radians(), (v[1] as f64).to_radians()]
            })
            .collect();
        let mut a = 0.0;
        for i in 0..xy.len() {
            let (u, w) = (xy[i], xy[(i + 1) % xy.len()]);
            a += u[0] * w[1] - w[0] * u[1];
        }
        let a = (a / 2.0).abs();
        if a.is_finite() && a > 0.0 { a } else { 1.0 }
    }

    pub fn polygon(&self, cell: usize) -> &[[f32; 2]] {
        &self.verts[self.offsets[cell] as usize..self.offsets[cell + 1] as usize]
    }

    pub fn cell_neighbors(&self, cell: usize) -> &[u32] {
        &self.neighbors[self.nbr_offsets[cell] as usize..self.nbr_offsets[cell + 1] as usize]
    }

    /// The cell containing (lon, lat), or the nearest centre among nearby
    /// cells.
    pub fn cell_at(&self, lon: f64, lat: f64) -> Option<usize> {
        let b = &self.bins;
        if b.nx == 0 {
            return None;
        }
        let bx = (((lon + 180.0).rem_euclid(360.0)) / 360.0 * b.nx as f64) as usize;
        let by = (((lat + 90.0) / 180.0 * b.ny as f64) as usize).min(b.ny - 1);
        let bin = by * b.nx + bx.min(b.nx - 1);
        let cand = &b.cells[b.off[bin] as usize..b.off[bin + 1] as usize];
        let mut best: Option<(f64, usize)> = None;
        for &c in cand {
            let c = c as usize;
            if inside(self.polygon(c), lon, lat) {
                return Some(c);
            }
            let ctr = self.centers[c];
            let d = (unwrap_lon(ctr[0], lon) - lon).powi(2) + (ctr[1] - lat).powi(2);
            if best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, c));
            }
        }
        // Only accept a nearby centre (within about a cell).
        best.filter(|(d, c)| {
            let p = self.polygon(*c);
            let r = p
                .iter()
                .map(|v| {
                    (unwrap_lon(v[0] as f64, self.centers[*c][0]) - self.centers[*c][0]).powi(2)
                        + (v[1] as f64 - self.centers[*c][1]).powi(2)
                })
                .fold(0.0, f64::max);
            *d <= r * 1.5
        })
        .map(|(_, c)| c)
    }

    fn build_bins(&mut self) {
        let n = self.ncells.max(1);
        // About four cells per bin on average over the globe.
        let k = ((n as f64 / 4.0).sqrt() as usize).clamp(8, 2048);
        let (nx, ny) = (2 * k, k);
        // (bin, cell) pairs in cell order, then a stable counting sort by bin
        // (so each bin lists its cells in ascending order).
        let pairs: Vec<Vec<[u32; 2]>> = par_map(self.ncells, 50_000, |r| {
            let mut out = Vec::with_capacity(r.len() * 2);
            for c in r {
                let p = self.polygon(c);
                if p.is_empty() {
                    continue;
                }
                let (mut x0, mut x1) = lon_range(p);
                let (y0, y1) = p.iter().fold((f64::MAX, f64::MIN), |(a, b), v| {
                    (a.min(v[1] as f64), b.max(v[1] as f64))
                });
                if x1 - x0 > 180.0 {
                    // A polar cap: every longitude.
                    (x0, x1) = (-180.0, 180.0 - 1e-9);
                }
                let fx = |l: f64| ((l + 180.0) / 360.0 * nx as f64).floor() as isize;
                let fy = |l: f64| {
                    (((l + 90.0) / 180.0 * ny as f64).floor() as isize).clamp(0, ny as isize - 1)
                };
                for by in fy(y0)..=fy(y1) {
                    for bx in fx(x0)..=fx(x1) {
                        let bx = bx.rem_euclid(nx as isize) as usize;
                        out.push([(by as usize * nx + bx) as u32, c as u32]);
                    }
                }
            }
            out
        });
        let mut off = vec![0u32; nx * ny + 1];
        for &[b, _] in pairs.iter().flatten() {
            off[b as usize + 1] += 1;
        }
        for b in 0..nx * ny {
            off[b + 1] += off[b];
        }
        let mut fill = off.clone();
        let mut cells = vec![0u32; off[nx * ny] as usize];
        for &[b, c] in pairs.iter().flatten() {
            cells[fill[b as usize] as usize] = c;
            fill[b as usize] += 1;
        }
        self.bins = Bins { nx, ny, off, cells };
    }
}

/// Meshes with fewer cells are always drawn cell by cell.
pub const LOD_MIN_CELLS: usize = 200_000;

/// Coarse stand-ins for a large mesh seen from afar, finest first.
#[derive(Debug, Clone, Default)]
pub struct Lod {
    /// Typical cell size (degrees of arc).
    pub cell_deg: f64,
    pub levels: Vec<LodLevel>,
}

/// Longitude/latitude bins of `deg` degrees, kept where the mesh has
/// cells. A bin shows the mean of the cells centred in it or, with none
/// (bins smaller than cells, near the poles), the cell under its centre.
#[derive(Debug, Clone)]
pub struct LodLevel {
    pub deg: f64,
    /// The kept bins as quads: bin `b` is `verts[offsets[b]..offsets[b + 1]]`.
    pub offsets: Arc<[u32]>,
    pub verts: Arc<[[f32; 2]]>,
    /// Per cell, the bin its centre is in (`u32::MAX`: none).
    member: Vec<u32>,
    /// Per bin, the cell under its centre when no centre is in it
    /// (`u32::MAX` otherwise).
    fill: Vec<u32>,
}

impl LodLevel {
    pub fn len(&self) -> usize {
        self.fill.len()
    }

    pub fn is_empty(&self) -> bool {
        self.fill.is_empty()
    }

    /// The bins' values from the cells' values (NaN where no value).
    pub fn values(&self, cells: &[f32]) -> Vec<f32> {
        let mut sum = vec![0.0f64; self.len()];
        let mut n = vec![0u32; self.len()];
        for (c, &b) in self.member.iter().enumerate() {
            if b != u32::MAX
                && let Some(&v) = cells.get(c)
                && v.is_finite()
            {
                sum[b as usize] += v as f64;
                n[b as usize] += 1;
            }
        }
        (0..self.len())
            .map(|b| match (n[b], self.fill[b]) {
                (0, u32::MAX) => f32::NAN,
                (0, c) => cells.get(c as usize).copied().unwrap_or(f32::NAN),
                (k, _) => (sum[b] / k as f64) as f32,
            })
            .collect()
    }
}

impl MeshGeometry {
    /// Levels of detail: bins about twice the typical cell, then doubling
    /// down to 4° bins. None below [`LOD_MIN_CELLS`] cells.
    pub fn lod(&self) -> Lod {
        if self.ncells < LOD_MIN_CELLS {
            return Lod::default();
        }
        // The median cell size, from a sample.
        let step = (self.ncells / 20_000).max(1);
        let mut areas: Vec<f64> = (0..self.ncells)
            .step_by(step)
            .filter(|&c| self.polygon(c).len() >= 3)
            .map(|c| self.cell_area(c))
            .filter(|a| a.is_finite() && *a < 1.0)
            .collect();
        if areas.is_empty() {
            return Lod::default();
        }
        let mid = areas.len() / 2;
        let area = *areas.select_nth_unstable_by(mid, f64::total_cmp).1;
        let cell_deg = area.sqrt().to_degrees();
        let mut levels = vec![];
        let mut nx = ((360.0 / (2.0 * cell_deg)) as usize).min(8192) & !1;
        while nx >= 90 {
            levels.push(self.lod_level(nx));
            nx /= 2;
        }
        Lod { cell_deg, levels }
    }

    fn lod_level(&self, nx: usize) -> LodLevel {
        let ny = nx / 2;
        let deg = 360.0 / nx as f64;
        let bin_of = |lon: f64, lat: f64| -> Option<usize> {
            if !(lon.is_finite() && lat.is_finite()) {
                return None;
            }
            let bx = (((lon + 180.0).rem_euclid(360.0) / deg) as usize).min(nx - 1);
            let by = (((lat + 90.0) / deg).max(0.0) as usize).min(ny - 1);
            Some(by * nx + bx)
        };
        let mut count = vec![0u32; nx * ny];
        let bins: Vec<u32> = self
            .centers
            .iter()
            .map(|c| match bin_of(c[0], c[1]) {
                Some(b) => {
                    count[b] += 1;
                    b as u32
                }
                None => u32::MAX,
            })
            .collect();
        // Empty bins take the cell under their centre, if any.
        let under: Vec<u32> = par_map(nx * ny, 20_000, |r| {
            r.map(|b| {
                if count[b] > 0 {
                    return u32::MAX;
                }
                let (bx, by) = (b % nx, b / nx);
                let lon = -180.0 + (bx as f64 + 0.5) * deg;
                let lat = -90.0 + (by as f64 + 0.5) * deg;
                self.cell_at(lon, lat).map_or(u32::MAX, |c| c as u32)
            })
            .collect::<Vec<_>>()
        })
        .concat();
        let mut kept = vec![u32::MAX; nx * ny];
        let mut fill = vec![];
        let mut offsets = vec![0u32];
        let mut verts = vec![];
        for b in 0..nx * ny {
            if count[b] == 0 && under[b] == u32::MAX {
                continue;
            }
            kept[b] = fill.len() as u32;
            fill.push(under[b]);
            let (x0, y0) = (
                -180.0 + (b % nx) as f64 * deg,
                -90.0 + (b / nx) as f64 * deg,
            );
            let (x1, y1) = (x0 + deg, (y0 + deg).min(90.0));
            verts.extend(
                [[x0, y0], [x1, y0], [x1, y1], [x0, y1]].map(|q| [q[0] as f32, q[1] as f32]),
            );
            offsets.push(verts.len() as u32);
        }
        let member = bins
            .iter()
            .map(|&b| if b == u32::MAX { b } else { kept[b as usize] })
            .collect();
        LodLevel {
            deg,
            offsets: offsets.into(),
            verts: verts.into(),
            member,
            fill,
        }
    }
}

/// Run `f` over `0..n` split into contiguous ranges, one per core (one
/// range below `min` items), and return the results in order.
pub(crate) fn par_map<R: Send>(
    n: usize,
    min: usize,
    f: impl Fn(Range<usize>) -> R + Sync,
) -> Vec<R> {
    #[cfg(target_arch = "wasm32")]
    let threads = {
        let _ = min;
        1
    };
    #[cfg(not(target_arch = "wasm32"))]
    let threads = if n < min.max(1) {
        1
    } else {
        std::thread::available_parallelism()
            .map(|t| t.get())
            .unwrap_or(1)
            .min(32)
    };
    if threads <= 1 {
        return vec![f(0..n)];
    }
    let step = n.div_ceil(threads);
    std::thread::scope(|s| {
        let f = &f;
        let handles: Vec<_> = (0..threads)
            .map(|t| s.spawn(move || f((t * step).min(n)..((t + 1) * step).min(n))))
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("mesh worker panicked"))
            .collect()
    })
}

/// Longitude span of a polygon (already unwrapped around its centre).
fn lon_range(poly: &[[f32; 2]]) -> (f64, f64) {
    poly.iter().fold((f64::MAX, f64::MIN), |(a, b), v| {
        (a.min(v[0] as f64), b.max(v[0] as f64))
    })
}

/// Point-in-polygon in longitude/latitude. Polygons are unwrapped around
/// their centre; polar caps span a full 360°.
fn inside(poly: &[[f32; 2]], lon: f64, lat: f64) -> bool {
    let n = poly.len();
    if n < 3 {
        return false;
    }
    let (x0, x1) = lon_range(poly);
    let lon = if x1 - x0 > 180.0 {
        x0 + (lon - x0).rem_euclid(360.0)
    } else {
        unwrap_lon(lon, (x0 + x1) / 2.0)
    };
    let mut c = false;
    let mut j = n - 1;
    for i in 0..n {
        let (xi, yi) = (poly[i][0] as f64, poly[i][1] as f64);
        let (xj, yj) = (poly[j][0] as f64, poly[j][1] as f64);
        if (yi > lat) != (yj > lat) && lon < (xj - xi) * (lat - yi) / (yj - yi) + xi {
            c = !c;
        }
        j = i;
    }
    c
}

/// A cell's corners as a polygon in longitude/latitude that covers the cell
/// on a plate carrée: longitudes unwrapped around `lon0`, a corner at a
/// pole split in two (at the neighbouring corners' longitudes), and a
/// polygon around a pole closed along the pole.
pub fn lonlat_polygon(p: &[[f64; 2]], lon0: f64) -> Vec<[f32; 2]> {
    let mut out = Vec::with_capacity(p.len() + 2);
    lonlat_polygon_into(p, lon0, &mut Scratch::default(), &mut out);
    out
}

/// Buffers reused from cell to cell while building polygons.
#[derive(Default)]
struct Scratch {
    seq: Vec<[f64; 2]>,
    out: Vec<[f64; 2]>,
}

/// [`lonlat_polygon`], appended to `dst`.
fn lonlat_polygon_into(p: &[[f64; 2]], lon0: f64, sc: &mut Scratch, dst: &mut Vec<[f32; 2]>) {
    let n = p.len();
    let pole = |q: &[f64; 2]| q[1].abs() > 89.99999;
    let Some(s) = (0..n).find(|&k| !pole(&p[k])) else {
        dst.extend(p.iter().map(|q| [q[0] as f32, q[1] as f32]));
        return;
    };
    // Unwrap corner to corner; a full turn means the cell holds a pole.
    let seq = &mut sc.seq;
    seq.clear();
    let mut prev = unwrap_lon(p[s][0], lon0);
    for j in 0..n {
        let q = p[(s + j) % n];
        if pole(&q) {
            seq.push([f64::NAN, q[1].signum() * 90.0]);
        } else {
            prev = unwrap_lon(q[0], prev);
            seq.push([prev, q[1]]);
        }
    }
    let first = seq[0][0];
    let swept = prev - first + (unwrap_lon(first, prev) - prev);
    if swept.abs() > 180.0 {
        let out = &mut sc.out;
        out.clear();
        let lat = if p.iter().map(|q| q[1]).sum::<f64>() >= 0.0 {
            90.0
        } else {
            -90.0
        };
        out.extend(seq.iter().filter(|q| q[0].is_finite()));
        let last = out.last().copied().unwrap_or([first, lat]);
        out.push([last[0], lat]);
        out.push([first, lat]);
        // Centre the full turn on lon0.
        let mid = (out.iter().map(|q| q[0]).fold(f64::MAX, f64::min)
            + out.iter().map(|q| q[0]).fold(f64::MIN, f64::max))
            / 2.0;
        let shift = 360.0 * ((mid - lon0) / 360.0).round();
        dst.extend(out.iter().map(|q| [(q[0] - shift) as f32, q[1] as f32]));
    } else {
        let m = seq.len();
        for (j, q) in seq.iter().enumerate() {
            if q[0].is_finite() {
                dst.push([unwrap_lon(q[0], lon0) as f32, q[1] as f32]);
            } else {
                let before = (1..m)
                    .map(|k| seq[(j + m - k) % m])
                    .find(|x| x[0].is_finite());
                let after = (1..m).map(|k| seq[(j + k) % m]).find(|x| x[0].is_finite());
                if let (Some(b), Some(a)) = (before, after) {
                    dst.push([unwrap_lon(b[0], lon0) as f32, q[1] as f32]);
                    dst.push([unwrap_lon(a[0], lon0) as f32, q[1] as f32]);
                }
            }
        }
    }
}

/// Read the geometry, thinning curvilinear grids above `max_cells`.
pub fn load(
    src: &dyn DataSource,
    meta: &DatasetMeta,
    spec: &MeshSpec,
    max_cells: usize,
    cancel: &CancelToken,
) -> Result<MeshGeometry> {
    let io = Io {
        src,
        meta,
        cancel,
        k: if spec.radians {
            180.0 / std::f64::consts::PI
        } else {
            1.0
        },
    };
    let mut g = match spec.kind {
        MeshKind::Curvilinear | MeshKind::CubedSphere | MeshKind::Projected | MeshKind::Wrapped => {
            curvilinear(&io, spec, max_cells)?
        }
        _ => unstructured(&io, spec)?,
    };
    g.build_bins();
    Ok(g)
}

/// Reads for `load`: coordinates in degrees (`k` per file unit).
struct Io<'a> {
    src: &'a dyn DataSource,
    meta: &'a DatasetMeta,
    cancel: &'a CancelToken,
    k: f64,
}

impl Io<'_> {
    fn var(&self, p: &str) -> Result<Variable> {
        self.meta
            .variable(p)
            .cloned()
            .ok_or_else(|| Error::NoSuchVariable(p.to_string()))
    }

    /// A whole coordinate variable, exact.
    fn f64(&self, p: &str) -> Result<(Vec<usize>, Vec<f64>)> {
        let v = self.var(p)?;
        let a = read_decoded_f64(self.src, &v, &Hyperslab::full(&v.shape()), self.cancel)?;
        Ok((a.shape, a.data.iter().map(|x| x * self.k).collect()))
    }

    /// A coordinate variable in single precision (half the bytes read,
    /// remote included), every `stride`-th point along its last two dims.
    fn f32(&self, p: &str, stride: usize) -> Result<(Vec<usize>, Vec<f32>)> {
        let v = self.var(p)?;
        let shape = v.shape();
        let r = shape.len();
        let slab = Hyperslab(
            shape
                .iter()
                .enumerate()
                .map(|(d, &n)| {
                    if d + 2 >= r && stride > 1 {
                        DimSlice {
                            start: 0,
                            count: n.div_ceil(stride),
                            stride,
                        }
                    } else {
                        DimSlice::full(n)
                    }
                })
                .collect(),
        );
        let a = read_decoded_f32(self.src, &v, &slab, self.cancel)?;
        let k = self.k as f32;
        let data = if k == 1.0 {
            a.data.to_vec()
        } else {
            a.data.iter().map(|x| x * k).collect()
        };
        Ok((a.shape, data))
    }

    /// Node indices (`start` subtracted), `u32::MAX` where missing or not
    /// below `nodes`. Read in blocks of rows, in single precision when that
    /// holds every index exactly.
    fn indices(&self, p: &str, start: i64, nodes: usize) -> Result<(Vec<usize>, Vec<u32>)> {
        let v = self.var(p)?;
        let shape = v.shape();
        let Some(&rows) = shape.first() else {
            return Err(Error::Other(format!("{p} is not an array")));
        };
        let per: usize = shape[1..].iter().product::<usize>().max(1);
        let exact32 = (nodes as i64 + start.abs()) < (1 << 24);
        let block = ((1usize << 22) / per).max(1);
        let conv = |x: f64| -> u32 {
            if !x.is_finite() {
                return u32::MAX;
            }
            let i = x.round() as i64 - start;
            if i < 0 || i as usize >= nodes {
                u32::MAX
            } else {
                i as u32
            }
        };
        let mut out = Vec::with_capacity(rows * per);
        for r0 in (0..rows).step_by(block) {
            let slab = Hyperslab(
                std::iter::once(DimSlice {
                    start: r0,
                    count: block.min(rows - r0),
                    stride: 1,
                })
                .chain(shape[1..].iter().map(|&n| DimSlice::full(n)))
                .collect(),
            );
            if exact32 {
                let a = read_decoded_f32(self.src, &v, &slab, self.cancel)?;
                out.extend(a.data.iter().map(|&x| conv(x as f64)));
            } else {
                let a = read_decoded_f64(self.src, &v, &slab, self.cancel)?;
                out.extend(a.data.iter().map(|&x| conv(x)));
            }
        }
        Ok((shape, out))
    }

    /// Small integers (corner counts), as stored.
    fn counts(&self, p: &str) -> Result<Vec<usize>> {
        let v = self.var(p)?;
        let a = read_decoded_f32(self.src, &v, &Hyperslab::full(&v.shape()), self.cancel)?;
        Ok(a.data
            .iter()
            .map(|x| {
                if x.is_finite() {
                    x.round().max(0.0) as usize
                } else {
                    0
                }
            })
            .collect())
    }
}

/// Longitude and latitude of every `step`-th point (along both dims) of a
/// projected or wrapped grid, shaped like the variable's two grid
/// dimensions thinned (in its order).
#[allow(clippy::type_complexity)]
fn synth_lonlat(
    sy: &Synth,
    read: &dyn Fn(&str) -> Result<Vec<f64>>,
    step: usize,
) -> Result<(Vec<usize>, Vec<f64>, Vec<f64>)> {
    let coord = |p: &Option<String>, n: usize| -> Result<Vec<f64>> {
        match p {
            Some(p) => {
                let v = read(p)?;
                Ok(if v.len() == n {
                    v
                } else {
                    (0..n).map(|i| i as f64).collect()
                })
            }
            None => Ok((0..n).map(|i| i as f64).collect()),
        }
    };
    let (xd, yd) = sy.dims();
    let (x, y, len) = match sy {
        Synth::Projected { x, y, len, .. } | Synth::Wrapped { x, y, len, .. } => (x, y, *len),
    };
    let (xs, ys) = (coord(x, len[0])?, coord(y, len[1])?);
    let (nx, ny) = (len[0], len[1]);
    // Coordinate ranges, worked out once (not per cell).
    let range = |v: &[f64]| {
        v.iter()
            .fold((f64::MAX, f64::MIN), |m, &x| (m.0.min(x), m.1.max(x)))
    };
    let (xr, yr) = (range(&xs), range(&ys));
    let lonlat = |ix: usize, iy: usize| -> (f64, f64) {
        match sy {
            Synth::Projected { mapping, scale, .. } => mapping
                .inverse(xs[ix] * scale[0], ys[iy] * scale[1])
                .unwrap_or((f64::NAN, f64::NAN)),
            Synth::Wrapped { .. } => {
                // Cell centres spread evenly by coordinate value: larger x
                // further east, larger y further north (as the heatmap
                // draws them).
                let frac = |v: &[f64], (lo, hi): (f64, f64), i: usize| -> f64 {
                    let n = v.len().max(1);
                    let t = if n > 1 && hi > lo {
                        (v[i] - lo) / (hi - lo)
                    } else {
                        0.5
                    };
                    (t * (n as f64 - 1.0) + 0.5) / n as f64
                };
                (
                    -180.0 + 360.0 * frac(&xs, xr, ix),
                    -90.0 + 180.0 * frac(&ys, yr, iy),
                )
            }
        }
    };
    // Row-major over the two dims in the variable's order.
    let x_first = xd < yd;
    let step = step.max(1);
    let (n0, n1) = if x_first { (nx, ny) } else { (ny, nx) };
    let (m0, m1) = (n0.div_ceil(step), n1.div_ceil(step));
    // Only the points kept, rows on all cores (inverse projections are
    // the cost).
    let rows = par_map(m0, 64, |r| {
        let mut out = Vec::with_capacity(r.len() * m1);
        for a in r {
            for b in 0..m1 {
                let (a, b) = (a * step, b * step);
                let (ix, iy) = if x_first { (a, b) } else { (b, a) };
                out.push(lonlat(ix, iy));
            }
        }
        out
    });
    let (mut lon, mut lat): (Vec<f64>, Vec<f64>) = rows.into_iter().flatten().unzip();
    let n1 = m1;
    // Points outside a projection's domain (off an orthographic disk)
    // take their row neighbour's position, so no cell has NaN corners.
    for row in 0..m0 {
        let r = row * n1;
        let first = (0..n1).find(|&k| lon[r + k].is_finite());
        let Some(f) = first else { continue };
        let mut last = (lon[r + f], lat[r + f]);
        for k in 0..n1 {
            if lon[r + k].is_finite() {
                last = (lon[r + k], lat[r + k]);
            } else {
                lon[r + k] = last.0;
                lat[r + k] = last.1;
            }
        }
    }
    if lon.iter().any(|v| !v.is_finite()) {
        return Err(Error::Other(
            "the grid mapping places no point of some rows".into(),
        ));
    }
    Ok((vec![m0, m1], lon, lat))
}

fn curvilinear(io: &Io, spec: &MeshSpec, max_cells: usize) -> Result<MeshGeometry> {
    // Sizes from the metadata, so only the points kept are read.
    let shape: Vec<usize> = match &spec.synth {
        Some(sy) => {
            let (xd, yd) = sy.dims();
            let len = match sy {
                Synth::Projected { len, .. } | Synth::Wrapped { len, .. } => *len,
            };
            if xd < yd {
                vec![len[0], len[1]]
            } else {
                vec![len[1], len[0]]
            }
        }
        None => io.var(&spec.lon)?.shape(),
    };
    let rank = shape.len();
    if rank < 2 {
        return Err(Error::Other("the grid's coordinates are not 2-D".into()));
    }
    let (ny, nx) = (shape[rank - 2], shape[rank - 1]);
    let tiles: usize = shape[..rank - 2].iter().product();
    // Thin by the same stride along both horizontal axes.
    let total = tiles * ny * nx;
    let s = ((total as f64 / max_cells.max(1) as f64).sqrt().ceil() as usize).max(1);
    let (my, mx) = (ny.div_ceil(s), nx.div_ceil(s));
    let mut stride = vec![1; rank];
    stride[rank - 2] = s;
    stride[rank - 1] = s;
    // The centres kept: exact at full resolution, single precision when
    // thinned (cells are then far larger than its error).
    let (lon, lat) = match &spec.synth {
        Some(sy) => {
            let (_, lon, lat) = synth_lonlat(sy, &|p: &str| io.f64(p).map(|r| r.1), s)?;
            (lon, lat)
        }
        None if s == 1 => (io.f64(&spec.lon)?.1, io.f64(&spec.lat)?.1),
        None => {
            let wide = |p: &str| -> Result<Vec<f64>> {
                Ok(io.f32(p, s)?.1.iter().map(|&x| x as f64).collect())
            };
            (wide(&spec.lon)?, wide(&spec.lat)?)
        }
    };
    if lon.len() != tiles * my * mx || lat.len() != lon.len() {
        return Err(Error::Other(
            "the grid's longitudes and latitudes do not match its shape".into(),
        ));
    }
    let bounds = match (&spec.lon_bnds, &spec.lat_bnds) {
        (Some(a), Some(b)) if s == 1 => Some((io.f32(a, 1)?.1, io.f32(b, 1)?.1)),
        _ => None,
    };
    let ncells = tiles * my * mx;
    let (h, w) = (my + 1, mx + 1);
    let cell = |t: usize, j: usize, i: usize| (t * my + j) * mx + i;
    let mut centers = Vec::with_capacity(ncells);
    // Corner grid of each tile, as unit vectors.
    let mut grid = vec![[0.0f64; 3]; tiles * h * w];
    for t in 0..tiles {
        // Thinned centres of this tile, longitude unwrapped along rows and
        // columns so neighbours are continuous.
        let mut c = vec![[0.0f64; 2]; my * mx];
        for j in 0..my {
            for i in 0..mx {
                let k = cell(t, j, i);
                let mut l = lon[k];
                if i > 0 {
                    l = unwrap_lon(l, c[j * mx + i - 1][0]);
                } else if j > 0 {
                    l = unwrap_lon(l, c[(j - 1) * mx][0]);
                }
                c[j * mx + i] = [l, lat[k]];
            }
        }
        centers.extend(
            c.iter()
                .map(|p| [((p[0] + 180.0).rem_euclid(360.0)) - 180.0, p[1]]),
        );
        // Corners: the mean of the four surrounding centres, extending the
        // grid by one cell (linear extrapolation) at the edges. Done on unit
        // vectors so tiles over a pole (cubed-sphere faces) stay correct.
        let xyz: Vec<[f64; 3]> = c.iter().map(|p| to_xyz(p[0], p[1])).collect();
        let ext = |j: isize, i: isize| -> [f64; 3] {
            let cj = j.clamp(0, my as isize - 1) as usize;
            let ci = i.clamp(0, mx as isize - 1) as usize;
            let base = xyz[cj * mx + ci];
            let mut p = base;
            if j != cj as isize && my > 1 {
                let q = xyz[(if cj == 0 { 1 } else { cj - 1 }) * mx + ci];
                p = [0, 1, 2].map(|a| p[a] + base[a] - q[a]);
            }
            if i != ci as isize && mx > 1 {
                let q = xyz[cj * mx + if ci == 0 { 1 } else { ci - 1 }];
                p = [0, 1, 2].map(|a| p[a] + base[a] - q[a]);
            }
            p
        };
        for j in 0..h {
            for i in 0..w {
                let (jj, ii) = (j as isize, i as isize);
                let pts = [
                    ext(jj - 1, ii - 1),
                    ext(jj - 1, ii),
                    ext(jj, ii - 1),
                    ext(jj, ii),
                ];
                grid[(t * h + j) * w + i] =
                    normalize([0, 1, 2].map(|a| pts.iter().map(|p| p[a]).sum::<f64>()));
            }
        }
    }
    // Tiles of one grid (cubed-sphere faces) meet along their edges, but
    // corners extrapolated from either side differ slightly: snap them
    // together so no cracks show, and make the cells meeting there
    // neighbours.
    let mut cross: Vec<Vec<u32>> = vec![Vec::new(); if tiles > 1 { ncells } else { 0 }];
    if tiles > 1 && bounds.is_none() && my > 1 && mx > 1 {
        let edge: Vec<usize> = (0..tiles)
            .flat_map(|t| (0..h).flat_map(move |j| (0..w).map(move |i| (t, j, i))))
            .filter(|&(_, j, i)| j == 0 || i == 0 || j == my || i == mx)
            .map(|(t, j, i)| (t * h + j) * w + i)
            .collect();
        let chord = |a: [f64; 3], b: [f64; 3]| {
            ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
        };
        let spacing = (0..tiles)
            .flat_map(|t| (1..w).map(move |i| (t * h * w + i - 1, t * h * w + i)))
            .map(|(a, b)| chord(grid[a], grid[b]))
            .fold(f64::MAX, f64::min);
        let tol = 0.45 * spacing;
        let bucket = |p: [f64; 3]| p.map(|x| (x / tol).floor() as i64);
        let mut buckets: HashMap<[i64; 3], Vec<usize>> = HashMap::new();
        for (k, &g) in edge.iter().enumerate() {
            buckets.entry(bucket(grid[g])).or_default().push(k);
        }
        let mut parent: Vec<usize> = (0..edge.len()).collect();
        fn root(p: &mut [usize], mut k: usize) -> usize {
            while p[k] != k {
                p[k] = p[p[k]];
                k = p[k];
            }
            k
        }
        for (k, &g) in edge.iter().enumerate() {
            let b = bucket(grid[g]);
            for d in 0..27i64 {
                let key = [b[0] + d % 3 - 1, b[1] + (d / 3) % 3 - 1, b[2] + d / 9 - 1];
                for &o in buckets.get(&key).map(|v| v.as_slice()).unwrap_or(&[]) {
                    if o != k
                        && edge[o] / (h * w) != g / (h * w)
                        && chord(grid[edge[o]], grid[g]) < tol
                    {
                        let (ra, rb) = (root(&mut parent, k), root(&mut parent, o));
                        parent[ra] = rb;
                    }
                }
            }
        }
        let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
        for (k, &g) in edge.iter().enumerate() {
            let r = root(&mut parent, k);
            groups.entry(r).or_default().push(g);
        }
        for members in groups.values().filter(|m| m.len() > 1) {
            let mean =
                normalize([0, 1, 2].map(|a| members.iter().map(|&g| grid[g][a]).sum::<f64>()));
            let mut cells = Vec::new();
            for &g in members {
                grid[g] = mean;
                let (t, j, i) = (g / (h * w), (g / w) % h, g % w);
                for (cj, ci) in [
                    (j.wrapping_sub(1), i.wrapping_sub(1)),
                    (j.wrapping_sub(1), i),
                    (j, i.wrapping_sub(1)),
                    (j, i),
                ] {
                    if cj < my && ci < mx {
                        cells.push((t, cell(t, cj, ci) as u32));
                    }
                }
            }
            for &(t, a) in &cells {
                for &(u, b) in &cells {
                    if t != u && !cross[a as usize].contains(&b) {
                        cross[a as usize].push(b);
                    }
                }
            }
        }
    }
    let nv = bounds.as_ref().map_or(0, |(lb, _)| lb.len() / total.max(1));
    let parts = par_map(ncells, 50_000, |r| {
        let mut sc = Scratch::default();
        let mut corners = Vec::with_capacity(nv.max(4));
        let mut verts = Vec::with_capacity(r.len() * 4);
        let mut counts = Vec::with_capacity(r.len());
        for c in r {
            let (t, j, i) = (c / (my * mx), (c / mx) % my, c % mx);
            let g = |j: usize, i: usize| from_xyz(grid[(t * h + j) * w + i]);
            corners.clear();
            match &bounds {
                Some((lb, ab)) => {
                    corners.extend((0..nv).map(|v| [lb[c * nv + v] as f64, ab[c * nv + v] as f64]))
                }
                None => corners.extend([g(j, i), g(j, i + 1), g(j + 1, i + 1), g(j + 1, i)]),
            }
            let before = verts.len();
            lonlat_polygon_into(&corners, centers[c][0], &mut sc, &mut verts);
            counts.push((verts.len() - before) as u32);
        }
        (counts, verts)
    });
    let (offsets, verts) = join_polygons(parts);
    // Neighbours: the 8 surrounding cells of the same tile, plus cells of
    // other tiles sharing a corner.
    let mut nbr_offsets = vec![0u32];
    let mut neighbors = Vec::new();
    for t in 0..tiles {
        for j in 0..my as isize {
            for i in 0..mx as isize {
                for dj in -1..=1isize {
                    for di in -1..=1isize {
                        let (jj, ii) = (j + dj, i + di);
                        if (dj, di) != (0, 0)
                            && jj >= 0
                            && ii >= 0
                            && (jj as usize) < my
                            && (ii as usize) < mx
                        {
                            neighbors.push(cell(t, jj as usize, ii as usize) as u32);
                        }
                    }
                }
                if let Some(x) = cross.get(cell(t, j as usize, i as usize)) {
                    neighbors.extend_from_slice(x);
                }
                nbr_offsets.push(neighbors.len() as u32);
            }
        }
    }
    Ok(MeshGeometry {
        kind: spec.kind,
        shape,
        stride,
        ncells,
        centers,
        offsets,
        verts,
        nbr_offsets,
        neighbors,
        bins: Bins::default(),
    })
}

fn normalize(v: [f64; 3]) -> [f64; 3] {
    let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-300);
    v.map(|x| x / n)
}

/// Concatenate per-range (corner counts, corners) into offsets and corners,
/// copying each range into the shared arrays and freeing it.
fn join_polygons(parts: Vec<(Vec<u32>, Vec<[f32; 2]>)>) -> (Arc<[u32]>, Arc<[[f32; 2]]>) {
    let ncells: usize = parts.iter().map(|p| p.0.len()).sum();
    let mut offsets = Vec::with_capacity(ncells + 1);
    offsets.push(0u32);
    let mut n = 0u32;
    for (counts, _) in &parts {
        for &k in counts {
            n += k;
            offsets.push(n);
        }
    }
    let mut verts = Arc::<[[f32; 2]]>::new_uninit_slice(n as usize);
    let dst = Arc::get_mut(&mut verts).expect("unique");
    let mut at = 0;
    for (_, v) in parts {
        for (d, s) in dst[at..at + v.len()].iter_mut().zip(&v) {
            d.write(*s);
        }
        at += v.len();
    }
    // SAFETY: the parts' lengths add up to `n`, so every element was written.
    let verts = unsafe { verts.assume_init() };
    (offsets.into(), verts)
}

/// Neighbours through shared nodes: cell `c` has corners
/// `node[off[c]..off[c + 1]]` (ids below `nodes`). Returns the CSR
/// (offsets, neighbours), each cell's neighbours in the order its corners
/// meet them.
fn neighbours_by_node(off: &[u32], node: &[u32], nodes: usize) -> (Vec<u32>, Vec<u32>) {
    let ncells = off.len().saturating_sub(1);
    let mut start = vec![0u32; nodes + 1];
    for &n in node {
        start[n as usize + 1] += 1;
    }
    for k in 0..nodes {
        start[k + 1] += start[k];
    }
    let mut fill = start.clone();
    let mut cells_of = vec![0u32; node.len()];
    for c in 0..ncells {
        for &n in &node[off[c] as usize..off[c + 1] as usize] {
            cells_of[fill[n as usize] as usize] = c as u32;
            fill[n as usize] += 1;
        }
    }
    drop(fill);
    let parts = par_map(ncells, 50_000, |r| {
        let mut counts = Vec::with_capacity(r.len());
        let mut list = Vec::with_capacity(r.len() * 8);
        for c in r {
            let s0 = list.len();
            for &n in &node[off[c] as usize..off[c + 1] as usize] {
                let n = n as usize;
                for &o in &cells_of[start[n] as usize..start[n + 1] as usize] {
                    if o as usize != c && !list[s0..].contains(&o) {
                        list.push(o);
                    }
                }
            }
            counts.push((list.len() - s0) as u32);
        }
        (counts, list)
    });
    let mut offsets = Vec::with_capacity(ncells + 1);
    offsets.push(0u32);
    let mut neighbors = Vec::with_capacity(parts.iter().map(|p| p.1.len()).sum());
    for (counts, list) in parts {
        for k in counts {
            offsets.push(offsets.last().unwrap() + k);
        }
        neighbors.extend_from_slice(&list);
    }
    (offsets, neighbors)
}

/// A fast hash for corner keys (already spread over 64 bits).
#[derive(Default)]
struct KeyHasher(u64);

impl std::hash::Hasher for KeyHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(self.0 ^ b as u64);
        }
    }
    fn write_u64(&mut self, k: u64) {
        self.0 = mix(k);
    }
}

/// SplitMix64's finaliser.
fn mix(k: u64) -> u64 {
    let mut z = k.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// Number equal keys 0, 1, … (in no particular order): the id of each key
/// and the number of distinct keys. Keys are split by hash into one map per
/// core.
fn dedupe(keys: &[u64]) -> (Vec<u32>, usize) {
    type Map = HashMap<u64, u32, std::hash::BuildHasherDefault<KeyHasher>>;
    #[cfg(target_arch = "wasm32")]
    let shards = 1;
    #[cfg(not(target_arch = "wasm32"))]
    let shards = if keys.len() < 100_000 {
        1
    } else {
        std::thread::available_parallelism()
            .map(|t| t.get())
            .unwrap_or(1)
            .min(32)
    };
    let shard = |k: u64| ((mix(k) >> 20) % shards as u64) as usize;
    let maps: Vec<Map> = par_map(shards, 2, |r| {
        r.map(|sh| {
            let mut m = Map::default();
            for &k in keys {
                if shard(k) == sh {
                    let next = m.len() as u32;
                    m.entry(k).or_insert(next);
                }
            }
            m
        })
        .collect::<Vec<_>>()
    })
    .into_iter()
    .flatten()
    .collect();
    let mut base = vec![0u32; shards + 1];
    for (k, m) in maps.iter().enumerate() {
        base[k + 1] = base[k] + m.len() as u32;
    }
    let ids = par_map(keys.len(), 100_000, |r| {
        keys[r]
            .iter()
            .map(|&k| {
                let sh = shard(k);
                base[sh] + maps[sh][&k]
            })
            .collect::<Vec<_>>()
    })
    .concat();
    (ids, base[shards] as usize)
}

/// A cell-bounds corner's identity: cells sharing a corner have the same
/// coordinates (to 1e-5°); every point of a pole is the same corner.
fn corner_key(lon: f64, lat: f64) -> u64 {
    let x = ((lon + 180.0).rem_euclid(360.0) * 1e5).round() as u64;
    let y = ((lat + 90.0) * 1e5).round() as u64;
    if y == 0 || y == 180 * 100_000 {
        y
    } else {
        (y << 32) | x
    }
}

fn unstructured(io: &Io, spec: &MeshSpec) -> Result<MeshGeometry> {
    // Centres from the file when given (exact), else the mean of the
    // corners.
    let given = |n: usize| -> Option<(Vec<f64>, Vec<f64>)> {
        if spec.lon.is_empty() || spec.lat.is_empty() {
            return None;
        }
        match (io.f64(&spec.lon), io.f64(&spec.lat)) {
            (Ok((_, a)), Ok((_, b))) if a.len() == n && b.len() == n => Some((a, b)),
            _ => None,
        }
    };
    // Corners as flat lists: cell `c`'s are `idx[off[c]..off[c + 1]]`,
    // indices into the coordinate arrays.
    match (&spec.conn, &spec.lon_bnds, &spec.lat_bnds) {
        (Some(conn), _, _) => {
            let (_, nlon) = io.f64(&conn.node_lon)?;
            let (_, nlat) = io.f64(&conn.node_lat)?;
            let nodes = nlon.len().min(nlat.len());
            let (cshape, cells) = io.indices(&conn.cells, conn.start_index, nodes)?;
            let ncell = cshape[0];
            let maxv = cshape.get(1).copied().unwrap_or(1);
            let count = match &conn.count {
                Some(c) => Some(io.counts(c)?),
                None => None,
            };
            let mut off = Vec::with_capacity(ncell + 1);
            off.push(0u32);
            let mut idx = Vec::with_capacity(cells.len());
            for c in 0..ncell {
                let n = count
                    .as_ref()
                    .map(|v| v.get(c).copied().unwrap_or(0).min(maxv))
                    .unwrap_or(maxv);
                // Fill values: fewer corners.
                idx.extend(
                    cells[c * maxv..c * maxv + n]
                        .iter()
                        .filter(|&&i| i != u32::MAX),
                );
                off.push(idx.len() as u32);
            }
            drop(cells);
            let centres = given(ncell);
            Ok(assemble(
                spec.kind, &nlon, &nlat, &off, &idx, None, nodes, centres,
            ))
        }
        (None, Some(lb), Some(ab)) => {
            let (bshape, lb) = io.f32(lb, 1)?;
            let (_, ab) = io.f32(ab, 1)?;
            if bshape.len() != 2 || lb.len() != ab.len() {
                return Err(Error::Other("cell bounds of different shapes".into()));
            }
            let (ncell, nv) = (bshape[0], bshape[1]);
            let mut off = Vec::with_capacity(ncell + 1);
            off.push(0u32);
            let mut idx = Vec::with_capacity(lb.len());
            for c in 0..ncell {
                idx.extend(
                    (c * nv..(c + 1) * nv)
                        .filter(|&k| lb[k].is_finite() && ab[k].is_finite())
                        .map(|k| k as u32),
                );
                off.push(idx.len() as u32);
            }
            let keys = par_map(idx.len(), 100_000, |r| {
                idx[r]
                    .iter()
                    .map(|&k| corner_key(lb[k as usize] as f64, ab[k as usize] as f64))
                    .collect::<Vec<_>>()
            })
            .concat();
            let (node, nodes) = dedupe(&keys);
            drop(keys);
            let centres = given(ncell);
            Ok(assemble(
                spec.kind,
                &lb,
                &ab,
                &off,
                &idx,
                Some(&node),
                nodes,
                centres,
            ))
        }
        _ => Err(Error::Other("this mesh has no cell corners".into())),
    }
}

/// Centres, polygons and neighbours of cells whose corners are
/// `(xs[k], ys[k])` for `k` in `idx[off[c]..off[c + 1]]`, sharing corners
/// through `node` (parallel to `idx`; `idx` itself when `None`).
#[allow(clippy::too_many_arguments)]
fn assemble<T: Copy + Into<f64> + Sync>(
    kind: MeshKind,
    xs: &[T],
    ys: &[T],
    off: &[u32],
    idx: &[u32],
    node: Option<&[u32]>,
    nodes: usize,
    given: Option<(Vec<f64>, Vec<f64>)>,
) -> MeshGeometry {
    let ncells = off.len() - 1;
    let pos = |k: u32| -> [f64; 2] { [xs[k as usize].into(), ys[k as usize].into()] };
    let corners = |c: usize| &idx[off[c] as usize..off[c + 1] as usize];
    let centers: Vec<[f64; 2]> = par_map(ncells, 50_000, |r| {
        r.map(|c| {
            let p = corners(c);
            let ctr = match &given {
                Some((a, b)) => [a[c], b[c]],
                None if !p.is_empty() => {
                    let r = pos(p[0])[0];
                    let n = p.len() as f64;
                    [
                        p.iter().map(|&k| unwrap_lon(pos(k)[0], r)).sum::<f64>() / n,
                        p.iter().map(|&k| pos(k)[1]).sum::<f64>() / n,
                    ]
                }
                None => [f64::NAN, f64::NAN],
            };
            [((ctr[0] + 180.0).rem_euclid(360.0)) - 180.0, ctr[1]]
        })
        .collect::<Vec<_>>()
    })
    .concat();
    drop(given);
    let parts = par_map(ncells, 50_000, |r| {
        let mut sc = Scratch::default();
        let mut buf = Vec::new();
        let mut verts = Vec::with_capacity(r.len() * 6);
        let mut counts = Vec::with_capacity(r.len());
        for c in r {
            buf.clear();
            buf.extend(corners(c).iter().map(|&k| pos(k)));
            let before = verts.len();
            lonlat_polygon_into(&buf, centers[c][0], &mut sc, &mut verts);
            counts.push((verts.len() - before) as u32);
        }
        (counts, verts)
    });
    let (offsets, verts) = join_polygons(parts);
    let (nbr_offsets, neighbors) = neighbours_by_node(off, node.unwrap_or(idx), nodes);
    MeshGeometry {
        kind,
        shape: vec![ncells],
        stride: vec![1],
        ncells,
        centers,
        offsets,
        verts,
        nbr_offsets,
        neighbors,
        bins: Bins::default(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn large_wrapped_grid_positions_in_linear_time() {
        // 2000 × 1000 cells: the coordinate ranges are found once, not per
        // cell (which took 3.4 s in a release build).
        let (nx, ny) = (2000, 1000);
        let w = Synth::Wrapped {
            x: Some("x".into()),
            y: Some("y".into()),
            x_dim: 1,
            y_dim: 0,
            len: [nx, ny],
        };
        let read = |p: &str| -> Result<Vec<f64>> {
            let n = if p == "x" { nx } else { ny };
            Ok((0..n).map(|i| i as f64 * 0.5).collect())
        };
        let t = std::time::Instant::now();
        let (shape, lon, lat) = synth_lonlat(&w, &read, 1).unwrap();
        eprintln!("wrapped {nx}x{ny}: {:?}", t.elapsed());
        assert_eq!(shape, vec![ny, nx]);
        assert!((lon[0] - (-180.0 + 180.0 / nx as f64)).abs() < 1e-9);
        assert!((lon[nx - 1] - (180.0 - 180.0 / nx as f64)).abs() < 1e-9);
        assert!((lat[0] - (-90.0 + 90.0 / ny as f64)).abs() < 1e-9);
        assert!((lat[nx * ny - 1] - (90.0 - 90.0 / ny as f64)).abs() < 1e-9);
    }

    #[test]
    fn wrapped_and_projected_grids_get_positions() {
        // (y, x) order, x ascending, y descending: y's first row is north.
        let w = Synth::Wrapped {
            x: Some("x".into()),
            y: Some("y".into()),
            x_dim: 1,
            y_dim: 0,
            len: [4, 2],
        };
        let read = |p: &str| -> Result<Vec<f64>> {
            Ok(match p {
                "x" => vec![0.0, 1.0, 2.0, 3.0],
                _ => vec![10.0, 0.0],
            })
        };
        let (shape, lon, lat) = synth_lonlat(&w, &read, 1).unwrap();
        assert_eq!(shape, vec![2, 4]);
        assert_eq!(lon[..4], [-135.0, -45.0, 45.0, 135.0]);
        // Descending y: the first row (y = 10, the largest) is north.
        assert_eq!((lat[0], lat[4]), (45.0, -45.0));
        // A rotated-pole grid: its (0, 0) is at 18°E, 50.75°N.
        let m = crate::cf::gridmap::GridMapping {
            kind: crate::cf::gridmap::MappingKind::RotatedPole {
                pole_lat: 39.25,
                pole_lon: -162.0,
                north_pole_grid_lon: 0.0,
            },
            a: 6371229.0,
            e: 0.0,
            false_easting: 0.0,
            false_northing: 0.0,
        };
        let p = Synth::Projected {
            x: Some("rlon".into()),
            y: Some("rlat".into()),
            x_dim: 1,
            y_dim: 0,
            mapping: m,
            scale: [1.0, 1.0],
            len: [3, 3],
        };
        let read = |_: &str| -> Result<Vec<f64>> { Ok(vec![-1.0, 0.0, 1.0]) };
        let (_, lon, lat) = synth_lonlat(&p, &read, 1).unwrap();
        assert!((lon[4] - 18.0).abs() < 1e-9 && (lat[4] - 50.75).abs() < 1e-9);
    }

    use super::*;
    use crate::model::AttrValue;
    use crate::source::MemSource;

    fn s(v: &str) -> AttrValue {
        AttrValue::Str(v.into())
    }

    /// A rotated curvilinear grid crossing the antimeridian.
    fn curvi() -> MemSource {
        let (ny, nx) = (20, 30);
        let mut lon = vec![];
        let mut lat = vec![];
        for j in 0..ny {
            for i in 0..nx {
                let (x, y) = (i as f64, j as f64);
                lon.push((165.0 + x * 1.0 + y * 0.3 + 180.0).rem_euclid(360.0) - 180.0);
                lat.push(10.0 + y * 1.0 - x * 0.2);
            }
        }
        MemSource::new(
            "curvi",
            vec![
                (
                    "lon",
                    vec![("y", ny), ("x", nx)],
                    vec![("units", s("degrees_east"))],
                    lon,
                ),
                (
                    "lat",
                    vec![("y", ny), ("x", nx)],
                    vec![("units", s("degrees_north"))],
                    lat,
                ),
                (
                    "t",
                    vec![("time", 2), ("y", ny), ("x", nx)],
                    vec![("coordinates", s("lat lon"))],
                    (0..2 * ny * nx).map(|k| k as f64).collect(),
                ),
            ],
        )
    }

    #[test]
    fn curvilinear_cells_and_lookup() {
        let m = curvi();
        let meta = m.metadata();
        let v = meta.variable("/t").unwrap().clone();
        let spec = detect(&meta, &v).expect("curvilinear");
        assert_eq!(spec.kind, MeshKind::Curvilinear);
        assert_eq!(spec.dims, vec![1, 2]);
        let g = load(&m, &meta, &spec, 1_000_000, &CancelToken::new()).unwrap();
        assert_eq!(g.ncells, 600);
        // An interior cell has 8 neighbours; each polygon is a quad.
        assert_eq!(g.cell_neighbors(5 * 30 + 5).len(), 8);
        assert_eq!(g.polygon(0).len(), 4);
        // Each centre is found in its own cell, including across ±180°.
        for c in [0, 31, 15 * 30 + 29, 599, 10 * 30 + 16] {
            let [lon, lat] = g.centers[c];
            assert_eq!(g.cell_at(lon, lat), Some(c), "cell {c} at {lon},{lat}");
        }
        assert_eq!(g.cell_at(0.0, -60.0), None);
        // Indices back to the data.
        assert_eq!(g.cell_indices(2 * 30 + 7), vec![2, 7]);
        // Thinning.
        let g2 = load(&m, &meta, &spec, 150, &CancelToken::new()).unwrap();
        assert_eq!(g2.stride, vec![2, 2]);
        assert_eq!(g2.ncells, 10 * 15);
        assert_eq!(g2.cell_indices(15 + 1), vec![2, 2]);
    }

    /// A UGRID mesh of two triangles and an MPAS-like hexagon pair.
    #[test]
    fn ugrid_and_cell_bounds() {
        let nodes_x = vec![0.0, 1.0, 0.0, 1.0];
        let nodes_y = vec![0.0, 0.0, 1.0, 1.0];
        let m = MemSource::new(
            "ugrid",
            vec![
                (
                    "mesh",
                    vec![],
                    vec![
                        ("cf_role", s("mesh_topology")),
                        ("node_coordinates", s("node_x node_y")),
                        ("face_node_connectivity", s("faces")),
                    ],
                    vec![0.0],
                ),
                (
                    "node_x",
                    vec![("nnode", 4)],
                    vec![
                        ("units", s("degrees_east")),
                        ("standard_name", s("longitude")),
                    ],
                    nodes_x,
                ),
                (
                    "node_y",
                    vec![("nnode", 4)],
                    vec![
                        ("units", s("degrees_north")),
                        ("standard_name", s("latitude")),
                    ],
                    nodes_y,
                ),
                (
                    "faces",
                    vec![("nface", 2), ("nv", 3)],
                    vec![("start_index", AttrValue::Floats(vec![1.0]))],
                    vec![1., 2., 3., 2., 4., 3.],
                ),
                (
                    "zeta",
                    vec![("time", 3), ("nface", 2)],
                    vec![("mesh", s("mesh")), ("location", s("face"))],
                    vec![0.0; 6],
                ),
            ],
        );
        let meta = m.metadata();
        let v = meta.variable("/zeta").unwrap().clone();
        let spec = detect(&meta, &v).expect("ugrid");
        assert_eq!(spec.kind, MeshKind::Ugrid);
        assert_eq!(spec.dims, vec![1]);
        let g = load(&m, &meta, &spec, 1 << 20, &CancelToken::new()).unwrap();
        assert_eq!(g.ncells, 2);
        assert_eq!(g.polygon(1), &[[1.0, 0.0], [1.0, 1.0], [0.0, 1.0]]);
        assert_eq!(g.cell_neighbors(0), &[1]);
        assert_eq!(g.cell_at(0.2, 0.2), Some(0));
        assert_eq!(g.cell_at(0.8, 0.8), Some(1));

        // The same mesh as ICON-style cell bounds (radians).
        let r = |d: f64| d.to_radians();
        let m2 = MemSource::new(
            "icon",
            vec![
                (
                    "clon",
                    vec![("ncells", 2)],
                    vec![
                        ("units", s("radian")),
                        ("standard_name", s("longitude")),
                        ("bounds", s("clon_bnds")),
                    ],
                    vec![r(1.0 / 3.0), r(2.0 / 3.0)],
                ),
                (
                    "clat",
                    vec![("ncells", 2)],
                    vec![
                        ("units", s("radian")),
                        ("standard_name", s("latitude")),
                        ("bounds", s("clat_bnds")),
                    ],
                    vec![r(1.0 / 3.0), r(2.0 / 3.0)],
                ),
                (
                    "clon_bnds",
                    vec![("ncells", 2), ("vertices", 3)],
                    vec![],
                    vec![r(0.), r(1.), r(0.), r(1.), r(1.), r(0.)],
                ),
                (
                    "clat_bnds",
                    vec![("ncells", 2), ("vertices", 3)],
                    vec![],
                    vec![r(0.), r(0.), r(1.), r(0.), r(1.), r(1.)],
                ),
                (
                    "t",
                    vec![("time", 1), ("ncells", 2)],
                    vec![("coordinates", s("clon clat"))],
                    vec![0.0; 2],
                ),
            ],
        );
        let meta = m2.metadata();
        let v = meta.variable("/t").unwrap().clone();
        let spec = detect(&meta, &v).expect("cell bounds");
        assert_eq!(spec.kind, MeshKind::CellBounds);
        assert!(spec.radians);
        let g = load(&m2, &meta, &spec, 1 << 20, &CancelToken::new()).unwrap();
        assert!((g.centers[0][0] - 1.0 / 3.0).abs() < 1e-9);
        assert_eq!(g.cell_neighbors(0), &[1]);
        assert_eq!(g.cell_at(0.8, 0.8), Some(1));
    }

    #[test]
    fn levels_of_detail_average_the_cells() {
        // 0.1° cells over 50° × 50°.
        let n = 500;
        let mut lon = vec![];
        let mut lat = vec![];
        for j in 0..n {
            for i in 0..n {
                lon.push(-10.0 + 0.1 * i as f64 + 0.05);
                lat.push(0.1 * j as f64 + 0.05);
            }
        }
        let m = MemSource::new(
            "big",
            vec![
                ("lon", vec![("y", n), ("x", n)], vec![], lon),
                ("lat", vec![("y", n), ("x", n)], vec![], lat),
                (
                    "t",
                    vec![("y", n), ("x", n)],
                    vec![("coordinates", s("lat lon"))],
                    vec![0.0; n * n],
                ),
            ],
        );
        let meta = m.metadata();
        let spec = detect(&meta, meta.variable("/t").unwrap()).unwrap();
        let g = load(&m, &meta, &spec, usize::MAX, &CancelToken::new()).unwrap();
        let lod = g.lod();
        assert!((lod.cell_deg - 0.1 * 25f64.to_radians().cos().sqrt()).abs() < 0.01);
        assert!(lod.levels.len() >= 4, "{} levels", lod.levels.len());
        let values: Vec<f32> = (0..g.ncells).map(|c| g.centers[c][0] as f32).collect();
        for l in &lod.levels {
            assert!(l.deg > 0.15 && l.deg <= 4.0);
            // Bins cover the cells and no more (a margin of one bin).
            let area = l.len() as f64 * l.deg * l.deg;
            assert!(
                area >= 2500.0 && area < (50.0 + 2.0 * l.deg).powi(2),
                "{area}"
            );
            let v = l.values(&values);
            assert!(v.iter().all(|x| x.is_finite()));
            // Each bin's mean longitude is within it.
            for b in (0..l.len()).step_by(97) {
                let x0 = l.verts[l.offsets[b] as usize][0];
                assert!(v[b] >= x0 - 1e-3 && v[b] <= x0 + l.deg as f32 + 1e-3);
            }
        }
        // A missing cell is left out of its bin's mean.
        let mut v2 = values.clone();
        v2[0] = f32::NAN;
        let coarse = lod.levels.last().unwrap();
        let (a, b) = (coarse.values(&values), coarse.values(&v2));
        assert!(b.iter().all(|x| x.is_finite()));
        assert!(b[0] != a[0] && (b[0] - a[0]).abs() < 0.01);
        assert_eq!(a[1..], b[1..]);
        // Small meshes have none.
        assert!(
            load(
                &curvi(),
                &curvi().metadata(),
                &spec_of(&curvi()),
                1 << 20,
                &CancelToken::new()
            )
            .unwrap()
            .lod()
            .levels
            .is_empty()
        );
    }

    fn spec_of(m: &MemSource) -> MeshSpec {
        let meta = m.metadata();
        detect(&meta, meta.variable("/t").unwrap()).unwrap()
    }

    #[test]
    fn regular_grids_are_not_meshes() {
        let m = MemSource::new(
            "reg",
            vec![
                (
                    "lat",
                    vec![("lat", 3)],
                    vec![("units", s("degrees_north"))],
                    vec![0.0, 1.0, 2.0],
                ),
                (
                    "lon",
                    vec![("lon", 4)],
                    vec![("units", s("degrees_east"))],
                    vec![0.0, 1.0, 2.0, 3.0],
                ),
                ("t", vec![("lat", 3), ("lon", 4)], vec![], vec![0.0; 12]),
            ],
        );
        let meta = m.metadata();
        assert!(detect(&meta, meta.variable("/t").unwrap()).is_none());
    }
}
