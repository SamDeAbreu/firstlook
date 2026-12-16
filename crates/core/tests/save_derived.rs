//! Saving derived variables to new NetCDF files: values read back bit for
//! bit, coordinates and attributes, the data file never changed (byte for
//! byte), cancelling, replacing and refusals. Always on copies of the
//! fixtures.

use firstlook_core::analysis::{DerivedSource, DerivedSpec, Method, Op, Step};
use firstlook_core::backends::netcdf::{OutData, OutVar, write_netcdf};
use firstlook_core::coords::{read_decoded_f32, read_decoded_f64};
use firstlook_core::model::{AttrValue, Attribute};
use firstlook_core::open::open_path;
use firstlook_core::save::{SavedFile, part_files_next_to};
use firstlook_core::tiles::new_block_cache;
use firstlook_core::{CancelToken, DataSource, Hyperslab, Variable};
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn data(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/data")
        .join(name)
}

/// A fresh folder of this test.
fn folder(test: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("firstlook-save-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A copy of fixture `name` in a fresh folder of this test.
fn copy(test: &str, name: &str) -> PathBuf {
    let p = folder(test).join(name);
    std::fs::copy(data(name), &p).unwrap();
    p
}

fn open(path: &Path) -> DerivedSource {
    DerivedSource::new(open_path(path).unwrap(), new_block_cache(64 << 20), None)
}

fn values(src: &dyn DataSource, v: &Variable) -> Vec<f32> {
    read_decoded_f32(src, v, &Hyperslab::full(&v.shape()), &CancelToken::new())
        .unwrap()
        .data
        .to_vec()
}

fn values64(src: &dyn DataSource, v: &Variable) -> Vec<f64> {
    read_decoded_f64(src, v, &Hyperslab::full(&v.shape()), &CancelToken::new())
        .unwrap()
        .data
        .to_vec()
}

fn same_bits(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}

fn same_bits64(a: &[f64], b: &[f64]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}

fn expr(name: &str, src: &str) -> DerivedSpec {
    DerivedSpec {
        name: name.into(),
        op: Op::Expr {
            src: src.into(),
            units: None,
            align: vec![],
            accuracy: 2,
            axes: Default::default(),
        },
    }
}

fn save(src: &DerivedSource, var: &str, name: &str, dest: &Path) -> SavedFile {
    src.save_derived(
        var,
        name,
        dest.to_str().unwrap(),
        false,
        &CancelToken::new(),
        &|_| {},
    )
    .unwrap()
}

fn save_err(src: &DerivedSource, var: &str, name: &str, dest: &Path, replace: bool) -> String {
    src.save_derived(
        var,
        name,
        dest.to_str().unwrap(),
        replace,
        &CancelToken::new(),
        &|_| {},
    )
    .unwrap_err()
    .to_string()
}

/// Save `var` of `src` as `name` in the new file `dest`, then check: the
/// values against the derived ones, the coordinates against the data's,
/// and that the data file did not change by a byte. Returns the new file's
/// variable.
fn save_and_compare(src: &DerivedSource, var: &str, name: &str, dest: &Path) -> Variable {
    let meta = src.metadata();
    let derived = meta.variable(var).unwrap().clone();
    let want = values(src, &derived);
    let data_file = match src.location() {
        firstlook_core::Location::Local(p) => p.clone(),
        _ => unreachable!(),
    };
    let before = std::fs::read(&data_file).unwrap();
    let steps = std::sync::Mutex::new(vec![]);
    let saved = src
        .save_derived(
            var,
            name,
            dest.to_str().unwrap(),
            false,
            &CancelToken::new(),
            &|f| steps.lock().unwrap().push(f),
        )
        .unwrap();
    let steps = steps.into_inner().unwrap();
    assert!(steps.windows(2).all(|w| w[0] <= w[1]), "{steps:?}");
    assert_eq!(steps.last(), Some(&1.0));
    assert_eq!(saved.file, dest.display().to_string());
    assert_eq!(saved.var, name);
    assert!(!saved.replaced);
    // The data file is untouched, and the derived variable stays.
    assert!(
        std::fs::read(&data_file).unwrap() == before,
        "the data file changed"
    );
    assert!(src.is_derived(var));
    assert!(part_files_next_to(dest).is_empty());
    // The new file.
    let fresh = open_path(dest).unwrap();
    let fm = fresh.metadata();
    assert!(fm.format.starts_with("NetCDF-4"), "{}", fm.format);
    let v = fm.variable(&format!("/{name}")).unwrap().clone();
    assert_eq!(v.dtype, firstlook_core::DType::F32);
    assert_eq!(
        v.dims.iter().map(|d| (&d.name, d.len)).collect::<Vec<_>>(),
        derived
            .dims
            .iter()
            .map(|d| (&d.name, d.len))
            .collect::<Vec<_>>()
    );
    assert!(
        same_bits(&values(fresh.as_ref(), &v), &want),
        "{name} values"
    );
    let how = v.attr_str("firstlook_derivation").unwrap();
    assert!(how.contains("computed by FirstLook"), "{how}");
    assert!(v.attr("firstlook_derived").is_none());
    assert!(v.attr("_FillValue").is_some());
    assert!(v.storage.filters.iter().any(|f| f.starts_with("deflate")));
    // Each dimension's coordinate, as the data have it, decoded.
    for d in &derived.dims {
        let Some(c) = meta.resolve_in_scope(var, &d.name) else {
            continue;
        };
        if c.dims.len() != 1 || !c.dtype.is_numeric() {
            continue;
        }
        let nc = fm
            .variable(&format!("/{}", d.name))
            .unwrap_or_else(|| panic!("no coordinate {}", d.name));
        assert!(
            same_bits64(&values64(fresh.as_ref(), nc), &values64(src, c)),
            "coordinate {}",
            d.name
        );
        for a in ["units", "calendar", "standard_name", "axis"] {
            assert_eq!(nc.attr_str(a), c.attr_str(a), "{}: {a}", d.name);
        }
        assert!(nc.attr("scale_factor").is_none());
    }
    // A line in `history`.
    let history = fm
        .global_attrs()
        .iter()
        .find(|a| a.name == "history")
        .and_then(|a| a.value.as_str())
        .unwrap()
        .to_string();
    assert!(history.contains("saved by FirstLook"), "{history}");
    drop(fresh);
    other_library_reads(dest, name);
    v
}

/// Where Python's netCDF4 is installed (its own netCDF-C and HDF5, often
/// newer than FirstLook's), it opens the new file and reads all of it.
const PY_CHECK: &str = r#"
import sys, netCDF4
d = netCDF4.Dataset(sys.argv[1])
d[sys.argv[2]][:]
for v in d.variables.values():
    v[:]
"#;

fn other_library_reads(path: &Path, var: &str) {
    // Started like the app starts programs: see `fdlimit::spawning`.
    let run = |args: &[&std::ffi::OsStr]| {
        let mut cmd = std::process::Command::new("python3");
        cmd.args(args)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        firstlook_core::fdlimit::spawning(|| cmd.spawn()).and_then(|c| c.wait_with_output())
    };
    let has = run(&["-c".as_ref(), "import netCDF4".as_ref()]).is_ok_and(|o| o.status.success());
    if !has {
        return;
    }
    let out = run(&[
        "-c".as_ref(),
        PY_CHECK.as_ref(),
        path.as_os_str(),
        var.as_ref(),
    ])
    .unwrap();
    assert!(
        out.status.success(),
        "Python's netCDF4 cannot read {}: {}",
        path.display(),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn netcdf4_derivative_expression_mean_and_section() {
    let path = copy("nc4", "cf_basic.nc");
    let dir = path.parent().unwrap().to_path_buf();
    let src = open(&path);
    assert_eq!(
        src.save_target().unwrap().default_dest("vort"),
        dir.join("cf_basic_vort.nc").display().to_string()
    );
    // A derivative along longitude.
    let d = src
        .define(&DerivedSpec {
            name: "dsst_dx".into(),
            op: Op::Derivative {
                var: "/sst".into(),
                steps: vec![Step {
                    dim: "lon".into(),
                    order: 1,
                }],
                method: Method::FiniteDifference,
                accuracy: 2,
            },
        })
        .unwrap();
    let v = save_and_compare(&src, &d.path, "dsst_dx", &dir.join("dx.nc"));
    assert_eq!(v.attr_str("units"), d.attr_str("units"));
    assert_eq!(v.attr_str("long_name"), d.attr_str("long_name"));
    // Chunked like its input.
    assert_eq!(v.storage.chunks.as_deref(), Some(&[1, 9, 18][..]));
    // The time coordinate keeps its calendar.
    let f = open_path(&dir.join("dx.nc")).unwrap();
    assert_eq!(
        f.metadata().variable("/time").unwrap().attr_str("calendar"),
        Some("noleap")
    );
    drop(f);

    // An expression, under its own name, and a name taken by the data.
    let e = src.define(&expr("twice", "sst * 2")).unwrap();
    save_and_compare(&src, &e.path, "twice", &dir.join("twice.nc"));
    save_and_compare(&src, &e.path, "sst", &dir.join("as_sst.nc"));

    // A time mean keeps its length-1 dimension.
    let m = src
        .define(&DerivedSpec {
            name: "sst_mean".into(),
            op: Op::Mean {
                var: "/sst".into(),
                dim: "time".into(),
                range: None,
            },
        })
        .unwrap();
    let v = save_and_compare(&src, &m.path, "sst_tmean", &dir.join("mean.nc"));
    assert_eq!(v.shape(), vec![1, 18, 36]);

    // A section: its distance coordinate comes along.
    let s = src
        .define(&DerivedSpec {
            name: "cut".into(),
            op: Op::Section {
                var: "/sst".into(),
                x_dim: "lon".into(),
                y_dim: "lat".into(),
                a: [2.5, 3.5],
                b: [30.5, 14.5],
                n: 25,
            },
        })
        .unwrap();
    let v = save_and_compare(&src, &s.path, "cut", &dir.join("cut.nc"));
    assert_eq!(v.dims[1].name, "cut_distance");
    let f = open_path(&dir.join("cut.nc")).unwrap();
    let coord = f.metadata().variable("/cut_distance").unwrap().clone();
    assert_eq!(coord.attr_str("units"), Some("km"));
    // Its horizontal coordinates are not claimed.
    assert!(v.attr("coordinates").is_none());
    drop((f, src));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn variables_in_groups_and_netcdf3_and_hdf5_sources() {
    // A variable in a subgroup: the new file holds it at its root.
    let path = copy("groups", "cf_basic.nc");
    let dir = path.parent().unwrap().to_path_buf();
    let src = open(&path);
    let e = src.define(&expr("/ocean/warm", "temp + 1")).unwrap();
    assert!(e.path.starts_with("/ocean/"), "{}", e.path);
    save_and_compare(&src, &e.path, "warm", &dir.join("warm.nc"));
    drop(src);

    // NetCDF-3 data.
    let path = copy("nc3", "classic.nc");
    let dir = path.parent().unwrap().to_path_buf();
    let src = open(&path);
    let d = src
        .define(&DerivedSpec {
            name: "dta_dp".into(),
            op: Op::Derivative {
                var: "/ta".into(),
                steps: vec![Step {
                    dim: "plev".into(),
                    order: 1,
                }],
                method: Method::FiniteDifference,
                accuracy: 2,
            },
        })
        .unwrap();
    save_and_compare(&src, &d.path, "dta_dp", &dir.join("dta_dp.nc"));
    // A character coordinate (station names) is left out.
    let f = open_path(&dir.join("dta_dp.nc")).unwrap();
    assert!(f.metadata().variable("/station_name").is_none());
    drop((f, src));
    let _ = std::fs::remove_dir_all(dir);

    // Plain HDF5 data.
    let path = copy("h5", "plain.h5");
    let dir = path.parent().unwrap().to_path_buf();
    let src = open(&path);
    let first = src
        .metadata()
        .all_variables()
        .find(|v| v.dtype.is_numeric() && v.ndim() >= 1)
        .unwrap()
        .clone();
    let e = src
        .define(&expr("h", &format!("{} * 2", first.name)))
        .unwrap();
    save_and_compare(&src, &e.path, "h", &dir.join("h.nc"));
    drop(src);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn bounds_auxiliary_coordinates_and_grid_mapping_come_along() {
    let dir = folder("aux");
    let path = dir.join("aux.nc");
    let s = |n: &str, v: &str| Attribute {
        name: n.into(),
        value: AttrValue::Str(v.into()),
    };
    let (ny, nx) = (3usize, 4usize);
    let field: Vec<f32> = (0..ny * nx).map(|i| i as f32 * 0.5).collect();
    write_netcdf(
        &path,
        &[("y".into(), ny), ("x".into(), nx), ("nv".into(), 2)],
        &[
            OutVar {
                name: "y".into(),
                dims: vec!["y".into()],
                data: OutData::F64(vec![0.0, 1000.0, 2000.0]),
                attrs: vec![
                    s("units", "m"),
                    s("standard_name", "projection_y_coordinate"),
                    s("bounds", "y_bnds"),
                ],
            },
            OutVar {
                name: "y_bnds".into(),
                dims: vec!["y".into(), "nv".into()],
                data: OutData::F64(vec![-500.0, 500.0, 500.0, 1500.0, 1500.0, 2500.0]),
                attrs: vec![],
            },
            OutVar {
                name: "x".into(),
                dims: vec!["x".into()],
                data: OutData::F64(vec![0.0, 1000.0, 2000.0, 3000.0]),
                attrs: vec![s("units", "m")],
            },
            OutVar {
                name: "lat".into(),
                dims: vec!["y".into(), "x".into()],
                data: OutData::F64((0..ny * nx).map(|i| 40.0 + i as f64 * 0.1).collect()),
                attrs: vec![s("units", "degrees_north")],
            },
            OutVar {
                name: "lon".into(),
                dims: vec!["y".into(), "x".into()],
                data: OutData::F64((0..ny * nx).map(|i| -70.0 + i as f64 * 0.1).collect()),
                attrs: vec![s("units", "degrees_east")],
            },
            OutVar {
                name: "crs".into(),
                dims: vec![],
                data: OutData::F64(vec![0.0]),
                attrs: vec![s("grid_mapping_name", "lambert_conformal_conic")],
            },
            OutVar {
                name: "t2m".into(),
                dims: vec!["y".into(), "x".into()],
                data: OutData::F32(field),
                attrs: vec![
                    s("units", "K"),
                    s("coordinates", "lat lon"),
                    s("grid_mapping", "crs"),
                ],
            },
        ],
        &[s("title", "a test"), s("history", "made by a test")],
    )
    .unwrap();
    let src = open(&path);
    let e = src.define(&expr("t_c", "t2m - 273.15")).unwrap();
    // Derived variables keep their input's grid attributes.
    let dest = dir.join("t_c.nc");
    let v = save_and_compare(&src, &e.path, "t_c", &dest);
    let f = open_path(&dest).unwrap();
    let fm = f.metadata();
    let names: Vec<&str> = fm.all_variables().map(|v| v.name.as_str()).collect();
    for n in ["y", "x", "y_bnds"] {
        assert!(names.contains(&n), "{n} in {names:?}");
    }
    assert!(e.attr_str("coordinates").is_some() && e.attr_str("grid_mapping").is_some());
    {
        assert!(
            names.contains(&"lat") && names.contains(&"lon"),
            "{names:?}"
        );
        assert_eq!(v.attr_str("coordinates"), Some("lat lon"));
        let lat = fm.variable("/lat").unwrap();
        let orig = src.metadata().variable("/lat").unwrap().clone();
        assert!(same_bits64(
            &values64(f.as_ref(), lat),
            &values64(&src, &orig)
        ));
    }
    {
        assert_eq!(v.attr_str("grid_mapping"), Some("crs"));
        assert_eq!(
            fm.variable("/crs").unwrap().attr_str("grid_mapping_name"),
            Some("lambert_conformal_conic")
        );
    }
    assert_eq!(
        fm.variable("/y").unwrap().attr_str("bounds"),
        Some("y_bnds")
    );
    let g = fm.global_attrs();
    assert!(g.iter().any(|a| a.name == "title"));
    let h = g.iter().find(|a| a.name == "history").unwrap();
    let h = h.value.as_str().unwrap();
    assert!(
        h.ends_with("made by a test") && h.contains("t_c saved by"),
        "{h}"
    );
    drop((f, src));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn cancelling_leaves_no_file() {
    let path = copy("cancel", "cf_basic.nc");
    let dir = path.parent().unwrap().to_path_buf();
    let src = open(&path);
    let before = std::fs::read(&path).unwrap();
    let e = src.define(&expr("x3", "sst * 3")).unwrap();
    let dest = dir.join("x3.nc");
    for at in [0.0, 0.5] {
        let cancel = CancelToken::new();
        let c2 = cancel.clone();
        let r = src.save_derived(
            &e.path,
            "x3",
            dest.to_str().unwrap(),
            false,
            &cancel,
            &move |f| {
                if f > at {
                    c2.cancel()
                }
            },
        );
        assert!(r.unwrap_err().is_cancelled());
        assert!(!dest.exists());
        assert!(part_files_next_to(&dest).is_empty());
    }
    // A replaced file stays as it was when the save stops.
    std::fs::write(&dest, b"keep me").unwrap();
    let cancel = CancelToken::new();
    let c2 = cancel.clone();
    let r = src.save_derived(
        &e.path,
        "x3",
        dest.to_str().unwrap(),
        true,
        &cancel,
        &move |f| {
            if f > 0.5 {
                c2.cancel()
            }
        },
    );
    assert!(r.unwrap_err().is_cancelled());
    assert_eq!(std::fs::read(&dest).unwrap(), b"keep me");
    assert!(part_files_next_to(&dest).is_empty());
    assert!(std::fs::read(&path).unwrap() == before);
    drop(src);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn existing_and_open_files_are_protected() {
    let path = copy("refuse", "cf_basic.nc");
    let dir = path.parent().unwrap().to_path_buf();
    let before = std::fs::read(&path).unwrap();
    let src = open(&path);
    let e = src.define(&expr("y", "sst + 1")).unwrap();
    // The data file itself, even when asked to replace.
    for replace in [false, true] {
        let msg = save_err(&src, &e.path, "y", &path, replace);
        assert!(msg.contains("open in FirstLook"), "{msg}");
    }
    // Another dataset's file.
    let other = copy("refuse-other", "classic.nc");
    let other_src = open_path(&other).unwrap();
    let msg = save_err(&src, &e.path, "y", &other, true);
    assert!(msg.contains("open in FirstLook"), "{msg}");
    drop(other_src);
    let _ = std::fs::remove_dir_all(other.parent().unwrap());
    // An existing file: kept unless replacing is asked for.
    let dest = dir.join("y.nc");
    std::fs::write(&dest, b"old").unwrap();
    let msg = save_err(&src, &e.path, "y", &dest, false);
    assert!(msg.contains("exists"), "{msg}");
    assert_eq!(std::fs::read(&dest).unwrap(), b"old");
    let saved = src
        .save_derived(
            &e.path,
            "y",
            dest.to_str().unwrap(),
            true,
            &CancelToken::new(),
            &|_| {},
        )
        .unwrap();
    assert!(saved.replaced);
    assert!(
        open_path(&dest)
            .unwrap()
            .metadata()
            .variable("/y")
            .is_some()
    );
    // Paths and names.
    let rel = save_err(&src, &e.path, "y", Path::new("rel.nc"), false);
    assert!(rel.contains("full path"), "{rel}");
    let missing = save_err(&src, &e.path, "y", &dir.join("no/such/x.nc"), false);
    assert!(missing.contains("does not exist"), "{missing}");
    let folder_msg = save_err(&src, &e.path, "y", &dir, true);
    assert!(folder_msg.contains("folder"), "{folder_msg}");
    let f = dir.join("n.nc");
    assert!(save_err(&src, &e.path, "a/b", &f, false).contains("slash"));
    assert!(save_err(&src, &e.path, "", &f, false).contains("name"));
    assert!(save_err(&src, &e.path, "lat", &f, false).contains("dimension"));
    // A stored variable is not derived.
    assert!(save_err(&src, "/sst", "z", &f, false).contains("stored"));
    assert!(!f.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let ro = dir.join("ro");
        std::fs::create_dir(&ro).unwrap();
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o555)).unwrap();
        // Root may write anyway.
        if std::fs::write(ro.join("probe"), b"").is_err() {
            let msg = save_err(&src, &e.path, "y", &ro.join("y.nc"), false);
            assert!(msg.contains("could not create"), "{msg}");
        }
        std::fs::set_permissions(&ro, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert!(part_files_next_to(&dest).is_empty());
    assert!(std::fs::read(&path).unwrap() == before);
    drop(src);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn the_source_keeps_working_while_saving() {
    let path = copy("concurrent", "cf_basic.nc");
    let dir = path.parent().unwrap().to_path_buf();
    let src = Arc::new(open(&path));
    let e = src.define(&expr("w", "sst - 1")).unwrap();
    let sst = src.metadata().variable("/sst").unwrap().clone();
    let want = values(src.as_ref(), &sst);
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let readers: Vec<_> = (0..3)
        .map(|_| {
            let (src, sst, want, stop) = (src.clone(), sst.clone(), want.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut n = 0;
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    assert!(same_bits(&values(src.as_ref(), &sst), &want));
                    n += 1;
                }
                n
            })
        })
        .collect();
    // Several at once, too.
    let savers: Vec<_> = (0..3)
        .map(|i| {
            let (src, path, dest) = (src.clone(), e.path.clone(), dir.join(format!("w{i}.nc")));
            std::thread::spawn(move || save(&src, &path, "w", &dest))
        })
        .collect();
    for s in savers {
        s.join().unwrap();
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    for r in readers {
        assert!(r.join().unwrap() > 0);
    }
    let want = values(src.as_ref(), &e);
    for i in 0..3 {
        let f = open_path(&dir.join(format!("w{i}.nc"))).unwrap();
        let v = f.metadata().variable("/w").unwrap().clone();
        assert!(same_bits(&values(f.as_ref(), &v), &want));
    }
    drop(src);
    let _ = std::fs::remove_dir_all(dir);
}
