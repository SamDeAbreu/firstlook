//! Integration tests on public sample files. They are skipped unless the
//! files exist: run `scripts/fetch_samples.sh` first (CI does).
//! Expected values come from netCDF4-python.
#![cfg(feature = "netcdf")]

use gridscope_core::cf::{AxisKind, Calendar, VarCf};
use gridscope_core::coords::{read_coord, read_decoded_f32};
use gridscope_core::open::open_path;
use gridscope_core::{CancelToken, DimSlice, Hyperslab};
use std::path::PathBuf;

fn sample(name: &str) -> Option<PathBuf> {
    let dir = std::env::var_os("GRIDSCOPE_SAMPLES")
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
