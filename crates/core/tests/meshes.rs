//! Unstructured and cubed-sphere grids (files from `scripts/gen_meshes.py`):
//! detection, geometry, and derivatives against the exact Rossby–Haurwitz
//! wave the files hold.
#![cfg(feature = "netcdf")]

use firstlook_core::analysis::{Axes, DerivedSource, DerivedSpec, Method, Op, Step};
use firstlook_core::mesh::{MeshKind, detect, load};
use firstlook_core::open::open_path;
use firstlook_core::tiles::new_block_cache;
use firstlook_core::{CancelToken, DataSource, DimSlice, Hyperslab};
use std::path::PathBuf;

const A: f64 = 6_371_000.0;

/// `FIRSTLOOK_MESH_DATA` points at other files from the same script (e.g.
/// finer ones, to check convergence).
fn data(name: &str) -> PathBuf {
    std::env::var_os("FIRSTLOOK_MESH_DATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/data/meshes")
        })
        .join(name)
}

const FILES: [(&str, MeshKind, usize); 4] = [
    ("ugrid_icosa.nc", MeshKind::Ugrid, 5120),
    ("icon_icosa.nc", MeshKind::CellBounds, 5120),
    ("mpas_hex.nc", MeshKind::Mpas, 2562),
    ("cubed_sphere.nc", MeshKind::CubedSphere, 6 * 24 * 24),
];

/// Every dimension in full except time, at step 0.
fn plane(src: &dyn DataSource, var: &str) -> Vec<f64> {
    let v = src.metadata().variable(var).unwrap().clone();
    let slab = Hyperslab(
        v.dims
            .iter()
            .map(|d| {
                if d.name == "time" {
                    DimSlice::index(0)
                } else {
                    DimSlice::range(0, d.len)
                }
            })
            .collect(),
    );
    src.read_f64(var, &slab, &CancelToken::new())
        .unwrap()
        .data
        .to_vec()
}

/// RMS of `a − b` relative to the RMS of `b`.
fn rel_rms(a: &[f64], b: &[f64]) -> f64 {
    let (mut e, mut n, mut cnt) = (0.0, 0.0, 0);
    for (x, y) in a.iter().zip(b) {
        if x.is_finite() && y.is_finite() {
            e += (x - y).powi(2);
            n += y * y;
            cnt += 1;
        }
    }
    assert!(cnt > a.len() * 99 / 100, "{cnt} of {} values", a.len());
    (e / n).sqrt()
}

fn derived(file: &str) -> DerivedSource {
    let src = open_path(&data(file)).unwrap();
    DerivedSource::new(src, new_block_cache(64 << 20), None)
}

fn any_axes() -> Axes {
    Axes {
        x: String::new(),
        y: String::new(),
        z: None,
    }
}

#[test]
fn grids_are_detected_and_cover_the_sphere() {
    for (file, kind, cells) in FILES {
        let src = open_path(&data(file)).unwrap();
        let meta = src.metadata();
        let v = meta.variable("/temp").unwrap().clone();
        let spec = detect(&meta, &v).unwrap_or_else(|| panic!("{file}: not detected"));
        assert_eq!(spec.kind, kind, "{file}");
        let g = load(src.as_ref(), &meta, &spec, usize::MAX, &CancelToken::new()).unwrap();
        if std::env::var_os("FIRSTLOOK_MESH_DATA").is_none() {
            assert_eq!(g.ncells, cells, "{file}");
        }
        // Cell areas (spherical excess of the polygons, approximately via
        // the planar area in lon/lat times cos φ) add up to the sphere.
        let mut area = 0.0;
        for c in 0..g.ncells {
            let p = g.polygon(c);
            let mut s = 0.0;
            for k in 0..p.len() {
                let (a, b) = (p[k], p[(k + 1) % p.len()]);
                s += (a[0] as f64) * (b[1] as f64) - (b[0] as f64) * (a[1] as f64);
            }
            area += (s / 2.0).abs() * g.centers[c][1].to_radians().cos();
        }
        let sphere = 4.0 * std::f64::consts::PI * (180.0 / std::f64::consts::PI).powi(2);
        // Polar cells are poorly measured this way; 3 % is plenty to catch
        // missing or overlapping cells.
        assert!(
            (area / sphere - 1.0).abs() < 0.03,
            "{file}: area ratio {}",
            area / sphere
        );
        // Every cell has neighbours; on the cubed sphere, all but the 24
        // cells at the cube's corners have 8 (across tile edges too).
        let counts: Vec<usize> = (0..g.ncells).map(|c| g.cell_neighbors(c).len()).collect();
        assert!(counts.iter().all(|&n| n >= 3), "{file}");
        if kind == MeshKind::CubedSphere {
            assert_eq!(
                counts.iter().filter(|&&n| n == 8).count(),
                g.ncells - 24,
                "{file}"
            );
            let _ = cells;
            assert_eq!(counts.iter().filter(|&&n| n == 7).count(), 24, "{file}");
        }
        // Each centre looks up its own cell.
        let misses: Vec<usize> = (0..g.ncells)
            .filter(|&c| g.cell_at(g.centers[c][0], g.centers[c][1]) != Some(c))
            .collect();
        for &c in misses.iter().take(3) {
            eprintln!(
                "{file}: cell {c} at {:?} -> {:?}, polygon {:?}",
                g.centers[c],
                g.cell_at(g.centers[c][0], g.centers[c][1]),
                g.polygon(c)
            );
        }
        assert!(misses.is_empty(), "{file}: {} lookups missed", misses.len());
    }
}

#[test]
fn vorticity_and_divergence_match_the_exact_wave() {
    for (file, _, _) in FILES {
        let src = derived(file);
        let vort = src
            .define(&DerivedSpec {
                name: String::new(),
                op: Op::Vorticity {
                    u: "/u".into(),
                    v: "/v".into(),
                    axes: any_axes(),
                    accuracy: 2,
                },
            })
            .unwrap();
        assert_eq!(vort.units(), Some("s-1"), "{file}");
        let div = src
            .define(&DerivedSpec {
                name: String::new(),
                op: Op::Divergence {
                    u: "/u".into(),
                    v: "/v".into(),
                    axes: any_axes(),
                    accuracy: 2,
                },
            })
            .unwrap();
        let t = std::time::Instant::now();
        let z = plane(&src, &vort.path);
        eprintln!(
            "{file}: first vorticity plane (stencils + values) in {:?}",
            t.elapsed()
        );
        let t = std::time::Instant::now();
        let _ = plane(&src, &div.path);
        eprintln!("{file}: divergence plane in {:?}", t.elapsed());
        let truth = plane(&src, "/zeta_true");
        let e = rel_rms(&z, &truth);
        eprintln!("{file}: vorticity relative RMS error {e:.4}");
        assert!(e < 0.06, "{file}: vorticity error {e}");
        // The wave has no divergence.
        let d = plane(&src, &div.path);
        let rms_d = (d
            .iter()
            .filter(|x| x.is_finite())
            .map(|x| x * x)
            .sum::<f64>()
            / d.len() as f64)
            .sqrt();
        let rms_z = (truth.iter().map(|x| x * x).sum::<f64>() / truth.len() as f64).sqrt();
        eprintln!("{file}: divergence / vorticity RMS {:.4}", rms_d / rms_z);
        assert!(
            rms_d / rms_z < 0.06,
            "{file}: divergence {rms_d} vs vorticity {rms_z}"
        );
    }
}

#[test]
fn gradient_matches_the_exact_field() {
    for (file, _, _) in FILES {
        let src = derived(file);
        let gx = src
            .define(&DerivedSpec {
                name: String::new(),
                op: Op::Gradient {
                    var: "/temp".into(),
                    axes: any_axes(),
                    y: false,
                    accuracy: 2,
                },
            })
            .unwrap();
        let gy = src
            .define(&DerivedSpec {
                name: String::new(),
                op: Op::Gradient {
                    var: "/temp".into(),
                    axes: any_axes(),
                    y: true,
                    accuracy: 2,
                },
            })
            .unwrap();
        assert_eq!(gx.units(), Some("K m-1"), "{file}");
        let meta = src.metadata();
        let spec = detect(&meta, meta.variable("/temp").unwrap()).unwrap();
        let g = load(&src, &meta, &spec, usize::MAX, &CancelToken::new()).unwrap();
        // T = 230 + 55c² + 6c⁴cos4λ + 3c²s cos(2λ + 0.4), c = cos φ, s = sin φ
        let (mut ex, mut ey) = (Vec::new(), Vec::new());
        for &[lon, lat] in &g.centers {
            let (l, p) = (lon.to_radians(), lat.to_radians());
            let (c, s) = (p.cos(), p.sin());
            let dl = -24.0 * c.powi(4) * (4.0 * l).sin() - 6.0 * c * c * s * (2.0 * l + 0.4).sin();
            let dp = -110.0 * c * s - 24.0 * c.powi(3) * s * (4.0 * l).cos()
                + 3.0 * c * (c * c - 2.0 * s * s) * (2.0 * l + 0.4).cos();
            ex.push(if c > 1e-9 { dl / (A * c) } else { 0.0 });
            ey.push(dp / A);
        }
        let (x, y) = (plane(&src, &gx.path), plane(&src, &gy.path));
        let (e1, e2) = (rel_rms(&x, &ex), rel_rms(&y, &ey));
        eprintln!("{file}: gradient relative RMS errors {e1:.4} {e2:.4}");
        assert!(e1 < 0.03 && e2 < 0.03, "{file}: {e1} {e2}");
    }
}

#[test]
fn partial_reads_match_the_full_plane() {
    // A point series (one cell, all times) and a strided plane read the
    // same values as the full plane.
    for (file, _, _) in FILES {
        let src = derived(file);
        let v = src
            .define(&DerivedSpec {
                name: String::new(),
                op: Op::Vorticity {
                    u: "/u".into(),
                    v: "/v".into(),
                    axes: any_axes(),
                    accuracy: 2,
                },
            })
            .unwrap();
        let full = plane(&src, &v.path);
        let dims = &v.dims;
        let cells: usize = dims[1..].iter().map(|d| d.len).product();
        let pick = cells / 3 + 7;
        // Unravel `pick` over the horizontal dims.
        let mut idx = vec![0; dims.len() - 1];
        let mut r = pick;
        for k in (0..idx.len()).rev() {
            idx[k] = r % dims[k + 1].len;
            r /= dims[k + 1].len;
        }
        let mut slab = vec![DimSlice::range(0, dims[0].len)];
        slab.extend(idx.iter().map(|&i| DimSlice::index(i)));
        let series = src
            .read_f64(&v.path, &Hyperslab(slab), &CancelToken::new())
            .unwrap();
        assert_eq!(series.data[0], full[pick], "{file}");
        assert!(series.data.iter().all(|x| x.is_finite()), "{file}");
        // Every 5th cell along the last dim.
        let mut slab = vec![DimSlice::index(0)];
        slab.extend(dims[1..].iter().map(|d| DimSlice::range(0, d.len)));
        let last = slab.len() - 1;
        slab[last] = DimSlice {
            start: 0,
            count: dims[last].len.div_ceil(5),
            stride: 5,
        };
        let thin = src
            .read_f64(&v.path, &Hyperslab(slab), &CancelToken::new())
            .unwrap();
        let n_last = dims[last].len;
        for (k, x) in thin.data.iter().enumerate() {
            let m = thin.shape[last];
            let (row, col) = (k / m, k % m);
            assert_eq!(*x, full[row * n_last + col * 5], "{file} at {k}");
        }
    }
}

#[test]
fn index_derivatives_on_meshes_are_refused() {
    let src = derived("mpas_hex.nc");
    let err = src
        .define(&DerivedSpec {
            name: String::new(),
            op: Op::Derivative {
                var: "/temp".into(),
                steps: vec![Step {
                    dim: "nCells".into(),
                    order: 1,
                }],
                method: Method::FiniteDifference,
                accuracy: 2,
            },
        })
        .unwrap_err()
        .to_string();
    assert!(err.contains("gradient"), "{err}");
    // Along time is fine.
    src.define(&DerivedSpec {
        name: String::new(),
        op: Op::Derivative {
            var: "/temp".into(),
            steps: vec![Step {
                dim: "time".into(),
                order: 1,
            }],
            method: Method::FiniteDifference,
            accuracy: 2,
        },
    })
    .unwrap();
    // A gradient along a non-mesh axis is refused.
    let err = src
        .define(&DerivedSpec {
            name: String::new(),
            op: Op::Gradient {
                var: "/temp".into(),
                axes: Axes {
                    x: "time".into(),
                    y: String::new(),
                    z: None,
                },
                y: false,
                accuracy: 2,
            },
        })
        .unwrap_err()
        .to_string();
    assert!(err.contains("not one of them"), "{err}");
}
