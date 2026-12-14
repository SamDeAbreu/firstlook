//! The parallel chunk decoder must return exactly what netCDF-C returns.
#![cfg(feature = "netcdf")]

use firstlook_core::backends::netcdf::NetcdfSource;
use firstlook_core::{CancelToken, DataSource, DimSlice, Hyperslab};
use std::path::PathBuf;

fn data(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/data")
        .join(name)
}

fn open_pair(name: &str) -> (NetcdfSource, NetcdfSource) {
    let fast = NetcdfSource::open(&data(name)).unwrap();
    let mut slow = NetcdfSource::open(&data(name)).unwrap();
    slow.disable_fast_chunks();
    assert!(fast.fast_chunks(), "{name}: HDF5 handle should open");
    (fast, slow)
}

/// A spread of selections: whole variable, strided, offsets that cut
/// chunks, single rows and columns, and single points.
fn slabs(shape: &[usize]) -> Vec<Hyperslab> {
    let mut v = vec![Hyperslab::full(shape)];
    let mk = |f: &dyn Fn(usize, usize) -> DimSlice| {
        Hyperslab(shape.iter().enumerate().map(|(d, &n)| f(d, n)).collect())
    };
    v.push(mk(&|_, n| DimSlice {
        start: 1.min(n - 1),
        count: (n - 1).max(1),
        stride: 1,
    }));
    v.push(mk(&|_, n| DimSlice {
        start: 0,
        count: n.div_ceil(3),
        stride: 3,
    }));
    v.push(mk(&|d, n| DimSlice {
        start: if d == 0 { n - 1 } else { n / 3 },
        count: if d == 0 { 1 } else { n - n / 3 },
        stride: 1,
    }));
    v.push(mk(&|d, n| DimSlice {
        start: if d + 1 == shape.len() { 0 } else { n / 2 },
        count: if d + 1 == shape.len() { n } else { 1 },
        stride: 1,
    }));
    v.push(mk(&|d, n| DimSlice {
        start: if d + 1 == shape.len() { n / 2 } else { 0 },
        count: if d + 1 == shape.len() { 1 } else { n },
        stride: 1,
    }));
    v.push(mk(&|_, n| DimSlice {
        start: n / 2,
        count: 1,
        stride: 1,
    }));
    v.push(mk(&|_, n| DimSlice {
        start: n % 5,
        count: (n - n % 5).div_ceil(7),
        stride: 7,
    }));
    v
}

fn same_f32(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}

fn same_f64(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}

#[test]
fn matches_netcdf_c_on_every_layout() {
    let (fast, slow) = open_pair("chunks.nc");
    let cancel = CancelToken::new();
    let vars = [
        "/f4_zlib",
        "/f8_plain",
        "/f4_fletcher",
        "/f4_big",
        "/i1",
        "/u1",
        "/i2",
        "/u2",
        "/i4",
        "/u4",
        "/i8",
        "/u8",
        "/partial",
        "/y",
        "/sub/deep",
    ];
    for var in vars {
        let shape: Vec<usize> = {
            let meta = fast.metadata();
            let v = meta.variable(var).unwrap_or_else(|| panic!("{var}"));
            v.dims.iter().map(|d| d.len).collect()
        };
        let before = fast.fast_reads();
        for slab in slabs(&shape) {
            let a = fast.read_f32(var, &slab, &cancel).unwrap();
            let b = slow.read_f32(var, &slab, &cancel).unwrap();
            assert_eq!(a.shape, b.shape);
            assert!(same_f32(&a.data, &b.data), "{var} f32 {slab:?}");
            let a = fast.read_f64(var, &slab, &cancel).unwrap();
            let b = slow.read_f64(var, &slab, &cancel).unwrap();
            assert!(same_f64(&a.data, &b.data), "{var} f64 {slab:?}");
        }
        assert!(fast.fast_reads() > before, "{var} never used the fast path");
    }
    assert_eq!(slow.fast_reads(), 0);
}

#[test]
fn zstd_reads_on_both_paths() {
    // Written by netCDF4-python with compression="zstd" (filter 32015).
    let (fast, slow) = open_pair("zstd.nc");
    let cancel = CancelToken::new();
    let shape = [3, 21, 35];
    for var in ["/f4", "/f4_fletcher", "/i2"] {
        let before = fast.fast_reads();
        for slab in slabs(&shape) {
            let want = slow.read_f64("/ref", &slab, &cancel).unwrap();
            let want: Vec<f64> = if var == "/i2" {
                want.data
                    .iter()
                    .map(|v| v.round_ties_even() + 0.0)
                    .collect()
            } else {
                want.data.to_vec()
            };
            // Small selections go through netCDF-C, with the zstd decoder
            // registered with HDF5; larger ones through the chunk decoder.
            for src in [&fast, &slow] {
                let a = src.read_f64(var, &slab, &cancel).unwrap();
                assert!(same_f64(&a.data, &want), "{var} {slab:?}");
                let a = src.read_f32(var, &slab, &cancel).unwrap();
                let w: Vec<f32> = want.iter().map(|&v| v as f32).collect();
                assert!(same_f32(&a.data, &w), "{var} f32 {slab:?}");
            }
        }
        assert!(fast.fast_reads() > before, "{var} never used the fast path");
    }
    let meta = fast.metadata();
    let storage = &meta.variable("/f4").unwrap().storage;
    assert_eq!(storage.filters, vec!["zstd".to_string()]);
}

#[test]
fn undecodable_filter_says_which() {
    let src = NetcdfSource::open(&data("zstd.nc")).unwrap();
    let e = src
        .read_f32(
            "/bzip2",
            &Hyperslab::full(&[3, 21, 35]),
            &CancelToken::new(),
        )
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("compressed with filter 307 (bzip2), which FirstLook can't decode"),
        "{e}"
    );
}

#[test]
fn unwritten_chunks_read_as_fill() {
    let (fast, _) = open_pair("chunks.nc");
    let a = fast
        .read_f32(
            "/partial",
            &Hyperslab::full(&[4, 21, 35]),
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(a.data[0], -999.0);
    assert_eq!(a.data[21 * 35], 1.0); // t=1, y=0, x=0 was written
}

#[test]
fn other_fixtures_match() {
    for (name, var, chunked) in [("cf_basic.nc", "/sst", true), ("plain.h5", "/image", true)] {
        let (fast, slow) = open_pair(name);
        let meta = fast.metadata();
        let v = meta.variable(var).unwrap();
        let shape: Vec<usize> = v.dims.iter().map(|d| d.len).collect();
        for slab in slabs(&shape) {
            let a = fast.read_f32(var, &slab, &CancelToken::new()).unwrap();
            let b = slow.read_f32(var, &slab, &CancelToken::new()).unwrap();
            assert!(same_f32(&a.data, &b.data), "{name} {var} {slab:?}");
        }
        assert_eq!(fast.fast_reads() > 0, chunked, "{name}");
    }
}

#[test]
fn cancellation_is_honoured() {
    let (fast, _) = open_pair("chunks.nc");
    let cancel = CancelToken::new();
    cancel.cancel();
    let r = fast.read_f32("/f4_zlib", &Hyperslab::full(&[4, 21, 35]), &cancel);
    assert!(r.unwrap_err().is_cancelled());
}

#[test]
fn writes_netcdf_that_reads_back() {
    use firstlook_core::backends::netcdf::{OutData, OutVar, write_netcdf};
    use firstlook_core::model::{AttrValue, Attribute};
    let dir = std::env::temp_dir().join(format!("fl-write-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("out.nc");
    let attr = |n: &str, v: &str| Attribute {
        name: n.into(),
        value: AttrValue::Str(v.into()),
    };
    write_netcdf(
        &path,
        &[("lat".into(), 2), ("lon".into(), 3)],
        &[
            OutVar {
                name: "lat".into(),
                dims: vec!["lat".into()],
                data: OutData::F64(vec![10.0, 20.0]),
                attrs: vec![attr("units", "degrees_north")],
            },
            OutVar {
                name: "lon".into(),
                dims: vec!["lon".into()],
                data: OutData::F64(vec![0.0, 1.0, 2.0]),
                attrs: vec![attr("units", "degrees_east")],
            },
            OutVar {
                name: "t".into(),
                dims: vec!["lat".into(), "lon".into()],
                data: OutData::F32(vec![1.0, 2.0, f32::NAN, 4.0, 5.0, 6.0]),
                attrs: vec![attr("units", "K"), attr("long_name", "temperature")],
            },
        ],
        &[attr("history", "test")],
    )
    .unwrap();
    let src = NetcdfSource::open(&path).unwrap();
    let meta = src.metadata();
    let v = meta.variable("/t").unwrap();
    assert_eq!(v.units(), Some("K"));
    let a = src
        .read_f32(
            "/t",
            &Hyperslab(vec![DimSlice::range(0, 2), DimSlice::range(0, 3)]),
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(a.data[1], 2.0);
    assert!(a.data[2].is_nan());
    let _ = std::fs::remove_dir_all(&dir);
}
