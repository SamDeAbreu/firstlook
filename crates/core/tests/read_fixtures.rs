//! Integration tests on the committed sample files (tests/data/).
#![cfg(feature = "netcdf")]

use firstlook_core::cf::{AxisKind, Calendar, VarCf};
use firstlook_core::coords::{read_coord, read_decoded_f32};
use firstlook_core::open::{FileKind, open_path, sniff};
use firstlook_core::{CancelToken, DType, DimSlice, Hyperslab};
use std::path::PathBuf;

fn data(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/data")
        .join(name)
}

#[test]
fn sniffs_formats() {
    assert_eq!(sniff(&data("classic.nc")).unwrap(), FileKind::NetCdf3);
    assert_eq!(sniff(&data("cf_basic.nc")).unwrap(), FileKind::Hdf5);
    assert_eq!(sniff(&data("plain.h5")).unwrap(), FileKind::Hdf5);
    assert!(open_path(&data("does_not_exist.nc")).is_err());
}

#[test]
fn netcdf4_metadata() {
    let src = open_path(&data("cf_basic.nc")).unwrap();
    let meta = src.metadata();
    assert!(meta.format.contains("NetCDF-4"), "{}", meta.format);
    assert_eq!(
        meta.root
            .attrs
            .iter()
            .find(|a| a.name == "Conventions")
            .unwrap()
            .value
            .as_str(),
        Some("CF-1.8")
    );
    let sst = meta.variable("/sst").unwrap();
    assert_eq!(sst.dtype, DType::I16);
    assert_eq!(sst.shape(), vec![4, 18, 36]);
    assert!(sst.dims[0].unlimited);
    assert_eq!(sst.storage.chunks, Some(vec![1, 9, 18]));
    assert!(
        sst.storage.filters.iter().any(|f| f.starts_with("deflate")),
        "{:?}",
        sst.storage.filters
    );
    assert!(sst.storage.filters.iter().any(|f| f == "shuffle"));
    // Group variable and scoping.
    let temp = meta.variable("/ocean/temp").unwrap();
    assert_eq!(temp.shape(), vec![3, 18, 36]);
    let cf = VarCf::analyze(&meta, temp);
    assert_eq!(cf.dims[0].var.as_deref(), Some("/ocean/depth"));
    assert_eq!(cf.dims[0].kind, AxisKind::Vertical { down: true });
    assert_eq!(
        cf.dims[1].var.as_deref(),
        Some("/lat"),
        "lat resolved from the parent group"
    );
}

#[test]
fn decodes_packed_values_and_fill() {
    let src = open_path(&data("cf_basic.nc")).unwrap();
    let meta = src.metadata();
    let sst = meta.variable("/sst").unwrap();
    let slab = Hyperslab(vec![
        DimSlice::index(0),
        DimSlice::full(18),
        DimSlice::full(36),
    ]);
    let arr = read_decoded_f32(src.as_ref(), sst, &slab, &CancelToken::new()).unwrap();
    assert_eq!(arr.shape, vec![1, 18, 36]);
    assert!(arr.data[0].is_nan(), "masked fill value");
    // value = t + j/10 + i/100
    let v = arr.data[5 * 36 + 7];
    assert!((v - (0.5 + 0.07)).abs() < 1e-3, "{v}");
    // Strided read of time step 3.
    let slab = Hyperslab(vec![
        DimSlice::index(3),
        DimSlice::strided(0, 18, 4),
        DimSlice::strided(1, 36, 5),
    ]);
    let arr = read_decoded_f32(src.as_ref(), sst, &slab, &CancelToken::new()).unwrap();
    assert_eq!(arr.shape, vec![1, 5, 7]);
    let v = arr.data[2 * 7 + 3]; // j = 8, i = 16
    assert!((v - (3.0 + 0.8 + 0.16)).abs() < 1e-3, "{v}");
}

#[test]
fn time_coordinates_decode() {
    let src = open_path(&data("cf_basic.nc")).unwrap();
    let meta = src.metadata();
    let cf = VarCf::analyze(&meta, meta.variable("/sst").unwrap());
    assert_eq!(cf.suggest_xy(), Some((2, 1)));
    let t = &cf.dims[0];
    assert_eq!(t.kind, AxisKind::Time);
    assert_eq!(t.time.unwrap().calendar, Calendar::NoLeap);
    let coord = read_coord(src.as_ref(), &meta, t).unwrap();
    assert_eq!(coord.format_index(0, true), "2000-01-01");
    assert_eq!(coord.format_index(2, true), "2000-03-04"); // day 62 in noleap
    let lat = read_coord(src.as_ref(), &meta, &cf.dims[1]).unwrap();
    assert_eq!(lat.format_index(0, true), "-85 °N");
}

#[test]
fn classic_file_with_missing_value_and_labels() {
    let src = open_path(&data("classic.nc")).unwrap();
    let meta = src.metadata();
    assert_eq!(meta.format, "NetCDF-3 classic");
    let ta = meta.variable("/ta").unwrap();
    let arr = read_decoded_f32(
        src.as_ref(),
        ta,
        &Hyperslab::full(&ta.shape()),
        &CancelToken::new(),
    )
    .unwrap();
    assert_eq!(arr.data[0], 200.0);
    assert!(arr.data[23].is_nan());
    let names = src.read_strings("/station_name").unwrap();
    assert_eq!(names, vec!["ALPHA", "BRAVO", "CHARLIE", "DELTA"]);
    let cf = VarCf::analyze(&meta, ta);
    assert_eq!(cf.dims[1].kind, AxisKind::Vertical { down: true });
    let t = read_coord(src.as_ref(), &meta, &cf.dims[0]).unwrap();
    assert_eq!(t.format_index(1, true), "1850-02-30");
}

#[test]
fn plain_hdf5_file() {
    let src = open_path(&data("plain.h5")).unwrap();
    let meta = src.metadata();
    assert_eq!(meta.format, "HDF5");
    let img = meta.variable("/image").unwrap();
    assert_eq!(img.shape(), vec![3, 5]);
    let cf = VarCf::analyze(&meta, img);
    assert_eq!(cf.dims[1].var.as_deref(), Some("/x"));
    let frame = meta.variable("/raw/frame").unwrap();
    assert_eq!(frame.dtype, DType::U16);
    assert_eq!(frame.shape(), vec![4, 3]);
    let arr = src
        .read_f32("/raw/frame", &Hyperslab::full(&[4, 3]), &CancelToken::new())
        .unwrap();
    assert_eq!(arr.data[11], 11.0);
}

#[test]
fn cancellation_and_bad_selection() {
    let src = open_path(&data("cf_basic.nc")).unwrap();
    let cancel = CancelToken::new();
    cancel.cancel();
    let err = src
        .read_f32("/sst", &Hyperslab::full(&[4, 18, 36]), &cancel)
        .unwrap_err();
    assert!(err.is_cancelled());
    let err = src
        .read_f32("/sst", &Hyperslab::full(&[5, 18, 36]), &CancelToken::new())
        .unwrap_err();
    assert!(err.to_string().contains("invalid selection"), "{err}");
    assert!(
        src.read_f32("/nope", &Hyperslab(vec![]), &CancelToken::new())
            .is_err()
    );
}
