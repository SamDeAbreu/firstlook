//! Grids that are not a regular longitude/latitude lattice: curvilinear
//! grids (2-D, or 3-D for cubed-sphere tiles, longitude and latitude) and
//! unstructured meshes (UGRID, MPAS, ICON and other cell-bounds layouts).
//!
//! A [`MeshGeometry`] lists the cells of the horizontal plane (in the
//! data's row-major order over its horizontal dimensions), each as a
//! polygon in longitude/latitude, with cell centres, neighbours (cells
//! sharing a corner) and a lookup from a point to its cell.

use crate::cf::{AxisKind, VarCf, classify};
use crate::coords::read_decoded_f64;
use crate::error::{Error, Result};
use crate::model::{DatasetMeta, Variable};
use crate::selection::{DimSlice, Hyperslab};
use crate::source::{CancelToken, DataSource};
use std::collections::HashMap;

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
    /// Polygon of cell `i`: `verts[offsets[i]..offsets[i + 1]]`.
    pub offsets: Vec<u32>,
    pub verts: Vec<[f32; 2]>,
    /// Cells sharing a corner with cell `i`:
    /// `neighbors[nbr_offsets[i]..nbr_offsets[i + 1]]`.
    pub nbr_offsets: Vec<u32>,
    pub neighbors: Vec<u32>,
    bins: Bins,
}

/// Longitude/latitude bins listing the cells whose bounding box touches them.
#[derive(Debug, Clone, Default)]
struct Bins {
    nx: usize,
    ny: usize,
    cells: Vec<Vec<u32>>,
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
        let cand = &b.cells[by * b.nx + bx.min(b.nx - 1)];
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
        let mut cells = vec![Vec::new(); nx * ny];
        for c in 0..self.ncells {
            let p = self.polygon(c);
            if p.is_empty() {
                continue;
            }
            let (mut x0, mut x1) = lon_range(p);
            let y0 = p.iter().map(|v| v[1] as f64).fold(f64::MAX, f64::min);
            let y1 = p.iter().map(|v| v[1] as f64).fold(f64::MIN, f64::max);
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
                    cells[by as usize * nx + bx].push(c as u32);
                }
            }
        }
        self.bins = Bins { nx, ny, cells };
    }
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
    let n = p.len();
    let pole = |q: &[f64; 2]| q[1].abs() > 89.99999;
    let Some(s) = (0..n).find(|&k| !pole(&p[k])) else {
        return p.iter().map(|q| [q[0] as f32, q[1] as f32]).collect();
    };
    // Unwrap corner to corner; a full turn means the cell holds a pole.
    let mut seq: Vec<[f64; 2]> = Vec::with_capacity(n + 2);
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
    let mut out: Vec<[f64; 2]> = Vec::with_capacity(n + 2);
    if swept.abs() > 180.0 {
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
        out.iter_mut().for_each(|q| q[0] -= shift);
    } else {
        for (j, q) in seq.iter().enumerate() {
            if q[0].is_finite() {
                out.push([unwrap_lon(q[0], lon0), q[1]]);
            } else {
                let m = seq.len();
                let before = (1..m)
                    .map(|k| seq[(j + m - k) % m])
                    .find(|x| x[0].is_finite());
                let after = (1..m).map(|k| seq[(j + k) % m]).find(|x| x[0].is_finite());
                if let (Some(b), Some(a)) = (before, after) {
                    out.push([unwrap_lon(b[0], lon0), q[1]]);
                    out.push([unwrap_lon(a[0], lon0), q[1]]);
                }
            }
        }
    }
    out.iter().map(|q| [q[0] as f32, q[1] as f32]).collect()
}

/// Read the geometry, thinning curvilinear grids above `max_cells`.
pub fn load(
    src: &dyn DataSource,
    meta: &DatasetMeta,
    spec: &MeshSpec,
    max_cells: usize,
    cancel: &CancelToken,
) -> Result<MeshGeometry> {
    let var = |p: &str| {
        meta.variable(p)
            .cloned()
            .ok_or_else(|| Error::NoSuchVariable(p.to_string()))
    };
    let read_file = |p: &str| -> Result<(Vec<usize>, Vec<f64>)> {
        let v = var(p)?;
        let a = read_decoded_f64(src, &v, &Hyperslab::full(&v.shape()), cancel)?;
        let k = if spec.radians {
            180.0 / std::f64::consts::PI
        } else {
            1.0
        };
        Ok((a.shape.clone(), a.data.iter().map(|x| x * k).collect()))
    };
    // Projected and wrapped grids: longitude/latitude computed per point.
    let computed = match &spec.synth {
        Some(sy) => Some(synth_lonlat(sy, &|p: &str| read_file(p).map(|r| r.1))?),
        None => None,
    };
    let read = |p: &str| -> Result<(Vec<usize>, Vec<f64>)> {
        match (&computed, p) {
            (Some((shape, lon, _)), SYNTH_LON) => Ok((shape.clone(), lon.clone())),
            (Some((shape, _, lat)), SYNTH_LAT) => Ok((shape.clone(), lat.clone())),
            _ => read_file(p),
        }
    };
    let mut g = match spec.kind {
        MeshKind::Curvilinear | MeshKind::CubedSphere | MeshKind::Projected | MeshKind::Wrapped => {
            curvilinear(&read, spec, max_cells)?
        }
        _ => unstructured(&read, spec)?,
    };
    g.build_bins();
    Ok(g)
}

type Reader<'a> = dyn Fn(&str) -> Result<(Vec<usize>, Vec<f64>)> + 'a;

/// Longitude and latitude of every point of a projected or wrapped grid,
/// shaped like the variable's two grid dimensions (in its order).
#[allow(clippy::type_complexity)]
fn synth_lonlat(
    sy: &Synth,
    read: &dyn Fn(&str) -> Result<Vec<f64>>,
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
    let (n0, n1) = if x_first { (nx, ny) } else { (ny, nx) };
    let mut lon = Vec::with_capacity(n0 * n1);
    let mut lat = Vec::with_capacity(n0 * n1);
    for a in 0..n0 {
        for b in 0..n1 {
            let (ix, iy) = if x_first { (a, b) } else { (b, a) };
            let (l, p) = lonlat(ix, iy);
            lon.push(l);
            lat.push(p);
        }
    }
    // Points outside a projection's domain (off an orthographic disk)
    // take their row neighbour's position, so no cell has NaN corners.
    for row in 0..n0 {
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
    Ok((vec![n0, n1], lon, lat))
}

fn curvilinear(read: &Reader, spec: &MeshSpec, max_cells: usize) -> Result<MeshGeometry> {
    let (shape, lon) = read(&spec.lon)?;
    let (_, lat) = read(&spec.lat)?;
    let rank = shape.len();
    let (ny, nx) = (shape[rank - 2], shape[rank - 1]);
    let tiles: usize = shape[..rank - 2].iter().product();
    // Thin by the same stride along both horizontal axes.
    let total = tiles * ny * nx;
    let s = ((total as f64 / max_cells.max(1) as f64).sqrt().ceil() as usize).max(1);
    let (my, mx) = (ny.div_ceil(s), nx.div_ceil(s));
    let mut stride = vec![1; rank];
    stride[rank - 2] = s;
    stride[rank - 1] = s;
    let bounds = match (&spec.lon_bnds, &spec.lat_bnds) {
        (Some(a), Some(b)) if s == 1 => Some((read(a)?.1, read(b)?.1)),
        _ => None,
    };
    let at = |t: usize, j: usize, i: usize| (t * ny + j) * nx + i;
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
                let k = at(t, j * s, i * s);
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
    let mut offsets = vec![0u32];
    let mut verts = Vec::new();
    for t in 0..tiles {
        for j in 0..my {
            for i in 0..mx {
                let ctr = centers[cell(t, j, i)];
                let g = |j: usize, i: usize| from_xyz(grid[(t * h + j) * w + i]);
                let poly: Vec<[f64; 2]> = match &bounds {
                    Some((lb, ab)) => {
                        let k = at(t, j, i);
                        let nv = lb.len() / total;
                        (0..nv).map(|v| [lb[k * nv + v], ab[k * nv + v]]).collect()
                    }
                    None => vec![g(j, i), g(j, i + 1), g(j + 1, i + 1), g(j + 1, i)],
                };
                verts.extend(lonlat_polygon(&poly, ctr[0]));
                offsets.push(verts.len() as u32);
            }
        }
    }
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

fn unstructured(read: &Reader, spec: &MeshSpec) -> Result<MeshGeometry> {
    // Polygons as lists of corner coordinates, plus a key per corner so
    // cells sharing a corner can be found.
    let mut polys: Vec<Vec<[f64; 2]>> = Vec::new();
    let mut keys: Vec<Vec<u64>> = Vec::new();
    match (&spec.conn, &spec.lon_bnds, &spec.lat_bnds) {
        (Some(conn), _, _) => {
            let (_, nlon) = read(&conn.node_lon)?;
            let (_, nlat) = read(&conn.node_lat)?;
            let (cshape, cells) = read(&conn.cells)?;
            // Connectivity values are indices: undo the radians factor.
            let k = if spec.radians {
                std::f64::consts::PI / 180.0
            } else {
                1.0
            };
            let ncell = cshape[0];
            let maxv = cshape.get(1).copied().unwrap_or(1);
            let count = match &conn.count {
                Some(c) => Some(
                    read(c)?
                        .1
                        .iter()
                        .map(|x| (x * k).round() as usize)
                        .collect::<Vec<_>>(),
                ),
                None => None,
            };
            for c in 0..ncell {
                let n = count.as_ref().map(|v| v[c].min(maxv)).unwrap_or(maxv);
                let mut p = Vec::with_capacity(n);
                let mut kk = Vec::with_capacity(n);
                for v in 0..n {
                    let raw = cells[c * maxv + v] * k;
                    if !raw.is_finite() {
                        continue;
                    }
                    let idx = raw.round() as i64 - conn.start_index;
                    if idx < 0 || idx as usize >= nlon.len() {
                        continue; // fill value: fewer corners
                    }
                    p.push([nlon[idx as usize], nlat[idx as usize]]);
                    kk.push(idx as u64);
                }
                polys.push(p);
                keys.push(kk);
            }
        }
        (None, Some(lb), Some(ab)) => {
            let (bshape, lb) = read(lb)?;
            let (_, ab) = read(ab)?;
            let (ncell, nv) = (bshape[0], bshape[1]);
            for c in 0..ncell {
                let p: Vec<[f64; 2]> = (0..nv)
                    .map(|v| [lb[c * nv + v], ab[c * nv + v]])
                    .filter(|p| p[0].is_finite() && p[1].is_finite())
                    .collect();
                // Corners shared between cells have the same coordinates.
                let kk = p
                    .iter()
                    .map(|q| {
                        let lon = ((q[0] + 180.0).rem_euclid(360.0) * 1e5).round() as u64;
                        let lat = ((q[1] + 90.0) * 1e5).round() as u64;
                        if lat == 0 || lat == 180 * 100_000 {
                            lat
                        } else {
                            (lat << 32) | lon
                        }
                    })
                    .collect();
                polys.push(p);
                keys.push(kk);
            }
        }
        _ => return Err(Error::Other("this mesh has no cell corners".into())),
    }
    let ncells = polys.len();
    // Centres: from the file when given, else the mean of the corners.
    let given = if !spec.lon.is_empty() && !spec.lat.is_empty() {
        match (read(&spec.lon), read(&spec.lat)) {
            (Ok((_, a)), Ok((_, b))) if a.len() == ncells => Some((a, b)),
            _ => None,
        }
    } else {
        None
    };
    let mut centers = Vec::with_capacity(ncells);
    let mut offsets = vec![0u32];
    let mut verts = Vec::new();
    for (c, p) in polys.iter().enumerate() {
        let ctr = match &given {
            Some((a, b)) => [a[c], b[c]],
            None if !p.is_empty() => {
                let r = p[0][0];
                [
                    p.iter().map(|q| unwrap_lon(q[0], r)).sum::<f64>() / p.len() as f64,
                    p.iter().map(|q| q[1]).sum::<f64>() / p.len() as f64,
                ]
            }
            None => [f64::NAN, f64::NAN],
        };
        let ctr = [((ctr[0] + 180.0).rem_euclid(360.0)) - 180.0, ctr[1]];
        centers.push(ctr);
        verts.extend(lonlat_polygon(p, ctr[0]));
        offsets.push(verts.len() as u32);
    }
    // Neighbours through shared corners.
    let mut by_corner: HashMap<u64, Vec<u32>> = HashMap::new();
    for (c, kk) in keys.iter().enumerate() {
        for k in kk {
            by_corner.entry(*k).or_default().push(c as u32);
        }
    }
    let mut nbr_offsets = vec![0u32];
    let mut neighbors = Vec::new();
    for (c, kk) in keys.iter().enumerate() {
        let start = neighbors.len();
        for k in kk {
            for &o in &by_corner[k] {
                if o as usize != c && !neighbors[start..].contains(&o) {
                    neighbors.push(o);
                }
            }
        }
        nbr_offsets.push(neighbors.len() as u32);
    }
    Ok(MeshGeometry {
        kind: spec.kind,
        shape: vec![ncells],
        stride: vec![1],
        ncells,
        centers,
        offsets,
        verts,
        nbr_offsets,
        neighbors,
        bins: Bins::default(),
    })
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
        let (shape, lon, lat) = synth_lonlat(&w, &read).unwrap();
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
        let (shape, lon, lat) = synth_lonlat(&w, &read).unwrap();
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
        let (_, lon, lat) = synth_lonlat(&p, &read).unwrap();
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
