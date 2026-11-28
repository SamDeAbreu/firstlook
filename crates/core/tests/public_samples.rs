//! Integration tests on public sample files. They are skipped unless the
//! files exist: run `scripts/fetch_samples.sh` first (CI does).
//! Expected values come from netCDF4-python.
#![cfg(feature = "netcdf")]

use firstlook_core::cf::{AxisKind, Calendar, VarCf};
use firstlook_core::coords::{read_coord, read_decoded_f32};
use firstlook_core::open::open_path;
use firstlook_core::{CancelToken, DataSource, DimSlice, Hyperslab};
use std::path::PathBuf;

fn sample(name: &str) -> Option<PathBuf> {
    let dir = std::env::var_os("FIRSTLOOK_SAMPLES")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/samples"));
    let p = dir.join(name);
    if p.exists() {
        Some(p)
    } else {
        eprintln!(
            "skipping: {} not found (run scripts/fetch_samples.sh)",
            p.display()
        );
        None
    }
}

#[test]
fn ncep_air_temperature() {
    let Some(path) = sample("air_temperature.nc") else {
        return;
    };
    let src = open_path(&path).unwrap();
    let meta = src.metadata();
    let air = meta.variable("/air").unwrap();
    assert_eq!(air.shape(), vec![2920, 25, 53]);
    let cf = VarCf::analyze(&meta, air);
    assert_eq!(cf.suggest_xy(), Some((2, 1)));
    let slab = Hyperslab(vec![
        DimSlice::index(100),
        DimSlice::index(10),
        DimSlice::index(20),
    ]);
    let v = read_decoded_f32(src.as_ref(), air, &slab, &CancelToken::new()).unwrap();
    assert!((v.data[0] - 277.7).abs() < 1e-3, "{}", v.data[0]);
    let t = read_coord(src.as_ref(), &meta, &cf.dims[0]).unwrap();
    assert_eq!(t.format_index(100, true), "2013-01-26 00:00");
}

#[test]
fn rasm_noleap_curvilinear() {
    let Some(path) = sample("rasm.nc") else {
        return;
    };
    let src = open_path(&path).unwrap();
    let meta = src.metadata();
    let tair = meta.variable("/Tair").unwrap();
    let cf = VarCf::analyze(&meta, tair);
    assert_eq!(cf.dims[0].kind, AxisKind::Time);
    assert_eq!(cf.dims[0].time.unwrap().calendar, Calendar::NoLeap);
    assert_eq!(cf.aux_lon.as_deref(), Some("/xc"));
    assert_eq!(cf.aux_lat.as_deref(), Some("/yc"));
    let t = read_coord(src.as_ref(), &meta, &cf.dims[0]).unwrap();
    assert_eq!(t.format_index(5, true), "1981-02-15 12:00");
    let slab = Hyperslab(vec![
        DimSlice::index(0),
        DimSlice::full(205),
        DimSlice::full(275),
    ]);
    let v = read_decoded_f32(src.as_ref(), tair, &slab, &CancelToken::new()).unwrap();
    assert!((v.data[100 * 275 + 100] - -3.419_416).abs() < 1e-4);
    assert_eq!(v.data.iter().filter(|x| x.is_nan()).count(), 30379);
}

#[test]
fn roms_example() {
    let Some(path) = sample("ROMS_example.nc") else {
        return;
    };
    let src = open_path(&path).unwrap();
    let meta = src.metadata();
    let salt = meta.variable("/salt").unwrap();
    assert_eq!(salt.ndim(), 4);
    let cf = VarCf::analyze(&meta, salt);
    assert!(cf.suggest_xy().is_some());
}

#[test]
fn curvilinear_samples_as_meshes() {
    use firstlook_core::mesh::{MeshKind, detect, load};
    for (file, var, cells) in [
        ("rasm.nc", "/Tair", 205 * 275),
        ("ROMS_example.nc", "/zeta", 191 * 371),
    ] {
        let Some(path) = sample(file) else { continue };
        let src = open_path(&path).unwrap();
        let meta = src.metadata();
        let v = meta.variable(var).unwrap().clone();
        let spec = detect(&meta, &v).unwrap_or_else(|| panic!("{file}: not detected"));
        assert_eq!(spec.kind, MeshKind::Curvilinear, "{file}");
        let g = load(src.as_ref(), &meta, &spec, 1 << 20, &CancelToken::new()).unwrap();
        assert_eq!(g.ncells, cells, "{file}");
        // Every cell centre maps back to its cell.
        let mut misses = 0;
        for c in (0..g.ncells).step_by(97) {
            let [lon, lat] = g.centers[c];
            if g.cell_at(lon, lat) != Some(c) {
                misses += 1;
            }
        }
        assert!(
            misses <= g.ncells / 97 / 100 + 1,
            "{file}: {misses} lookups missed"
        );
    }
}

#[test]
fn gradient_on_a_curvilinear_ocean_grid() {
    // ROMS sea-surface height with land masked: the gradient is defined
    // wherever the water has enough neighbours, missing on land, and of a
    // plausible size (|∇ζ| well under 1e-3).
    use firstlook_core::analysis::{Axes, DerivedSource, DerivedSpec, Op};
    use firstlook_core::tiles::new_block_cache;
    let Some(path) = sample("ROMS_example.nc") else {
        return;
    };
    let src = DerivedSource::new(open_path(&path).unwrap(), new_block_cache(64 << 20), None);
    let v = src
        .define(&DerivedSpec {
            name: String::new(),
            op: Op::GradientMagnitude {
                var: "/zeta".into(),
                axes: Axes {
                    x: String::new(),
                    y: String::new(),
                    z: None,
                },
                accuracy: 2,
            },
        })
        .unwrap();
    assert_eq!(v.units(), Some("meter m-1"));
    let slab = Hyperslab(vec![
        DimSlice::index(0),
        DimSlice::range(0, 191),
        DimSlice::range(0, 371),
    ]);
    let zeta = read_decoded_f32(
        &src,
        &src.metadata().variable("/zeta").unwrap().clone(),
        &slab,
        &CancelToken::new(),
    )
    .unwrap();
    let grad = src.read_f64(&v.path, &slab, &CancelToken::new()).unwrap();
    let water = zeta.data.iter().filter(|x| x.is_finite()).count();
    let got = grad.data.iter().filter(|x| x.is_finite()).count();
    assert!(got as f64 > 0.95 * water as f64, "{got} of {water}");
    for (z, g) in zeta.data.iter().zip(grad.data.iter()) {
        if !z.is_finite() {
            assert!(g.is_nan());
        } else if g.is_finite() {
            assert!(*g < 1e-4, "{g}");
        }
    }
}
