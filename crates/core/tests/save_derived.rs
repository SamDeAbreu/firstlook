//! Saving derived variables into the file they are computed from: values
//! read back bit for bit, attributes, new dimensions, NetCDF-4 and
//! NetCDF-3, cancelling, and refusals. Always on copies of the fixtures.

use firstlook_core::analysis::{DerivedSource, DerivedSpec, Method, Op, Step};
use firstlook_core::coords::read_decoded_f32;
use firstlook_core::open::open_path;
use firstlook_core::tiles::new_block_cache;
use firstlook_core::{CancelToken, DataSource, Hyperslab, Variable};
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn data(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/data")
        .join(name)
}

/// A copy of fixture `name` in a fresh folder of this test.
fn copy(test: &str, name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("firstlook-save-{test}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let p = d.join(name);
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

fn same_bits(a: &[f32], b: &[f32]) -> bool {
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

/// Save `var` of `src` as `name`, then check the saved values against the
/// derived ones, in this source and in the file opened afresh.
fn save_and_compare(src: &DerivedSource, path: &Path, var: &str, name: &str) -> Variable {
    let meta = src.metadata();
    let derived = meta.variable(var).unwrap().clone();
    let want = values(src, &derived);
    // Everything already in the file, to check the save leaves it as it was.
    let before: Vec<(Variable, Vec<f32>)> = meta
        .all_variables()
        .filter(|v| !src.is_derived(&v.path) && v.dtype.is_numeric())
        .map(|v| (v.clone(), values(src, v)))
        .collect();
    let steps = std::sync::Mutex::new(vec![]);
    let saved = src
        .save_derived(var, name, &CancelToken::new(), &|f| {
            steps.lock().unwrap().push(f)
        })
        .unwrap();
    let steps = steps.into_inner().unwrap();
    assert!(steps.windows(2).all(|w| w[0] <= w[1]), "{steps:?}");
    assert_eq!(steps.last(), Some(&1.0));
    // In the same source: a stored variable now.
    let meta = src.metadata();
    let stored = meta.variable(&saved.path).unwrap().clone();
    assert!(!src.is_derived(&saved.path));
    assert_eq!(stored.dtype, firstlook_core::DType::F32);
    assert!(
        same_bits(&values(src, &stored), &want),
        "{name} in the source"
    );
    // Opened again from scratch.
    let fresh = open_path(path).unwrap();
    let v = fresh.metadata().variable(&saved.path).unwrap().clone();
    assert!(
        same_bits(&values(fresh.as_ref(), &v), &want),
        "{name} reopened"
    );
    let how = v.attr_str("firstlook_derivation").unwrap();
    assert!(how.contains("computed by FirstLook"), "{how}");
    assert!(v.attr("firstlook_derived").is_none());
    assert!(v.attr("_FillValue").is_some());
    assert!(v.attr(firstlook_core::save::INCOMPLETE_ATTR).is_none());
    // The variables that were there: same dimensions, type, attributes and
    // values, bit for bit (where the data sit in the file may change).
    let now = fresh.metadata();
    // (A variable left incomplete by a stopped save is completed: skipped.)
    for (old, vals) in before.iter().filter(|(v, _)| v.path != saved.path) {
        let new = now
            .variable(&old.path)
            .unwrap_or_else(|| panic!("{} gone", old.path));
        // Debug strings, as NaN fill values are not equal to themselves.
        assert_eq!(
            format!("{:?}", (&new.dims, new.dtype, &new.attrs)),
            format!("{:?}", (&old.dims, old.dtype, &old.attrs)),
            "{} changed",
            old.path
        );
        assert!(
            same_bits(&values(fresh.as_ref(), new), vals),
            "{} values changed",
            old.path
        );
    }
    drop(fresh);
    other_library_reads(path, &saved.path);
    v
}

/// Where Python's netCDF4 is installed (its own netCDF-C and HDF5, often
/// newer than FirstLook's), it opens the file and reads the variable.
/// Renaming a variable after writing it once left files that newer HDF5
/// versions refuse ("NetCDF: HDF error").
/// Python reads the saved variable, and every variable of the original
/// fixture (argv 3) is unchanged: dimensions, attributes and raw values.
const PY_CHECK: &str = r#"
import sys, netCDF4, numpy as np
new, old = netCDF4.Dataset(sys.argv[1]), netCDF4.Dataset(sys.argv[3])
new[sys.argv[2]][:]
def walk(g):
    yield g
    for s in g.groups.values():
        yield from walk(s)
for go in walk(old):
    gn = new[go.path] if go.path != "/" else new
    for name, vo in go.variables.items():
        vn = gn.variables[name]
        vo.set_auto_maskandscale(False); vn.set_auto_maskandscale(False)
        assert vn.dimensions == vo.dimensions, name
        assert vn.dtype == vo.dtype, name
        assert {k: str(vn.getncattr(k)) for k in vn.ncattrs()} == {k: str(vo.getncattr(k)) for k in vo.ncattrs()}, name
        a, b = np.asarray(vo[:]), np.asarray(vn[:])
        assert a.shape == b.shape and a.tobytes() == b.tobytes(), name + " values"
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
        data(path.file_name().unwrap().to_str().unwrap()).as_os_str(),
    ])
    .unwrap();
    assert!(
        out.status.success(),
        "Python's netCDF4: {var} unreadable or the file's other variables changed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn netcdf4_derivative_expression_mean_and_section() {
    let path = copy("nc4", "cf_basic.nc");
    let src = open(&path);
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
    let v = save_and_compare(&src, &path, &d.path, "dsst_dx_saved");
    assert_eq!(v.shape(), d.shape());
    assert_eq!(v.attr_str("units"), d.attr_str("units"));
    assert_eq!(v.attr_str("long_name"), d.attr_str("long_name"));
    // Chunked like its input, and compressed.
    assert_eq!(v.storage.chunks.as_deref(), Some(&[1, 9, 18][..]));
    assert!(v.storage.filters.iter().any(|f| f.starts_with("deflate")));
    // The derived variable stays.
    assert!(src.is_derived(&d.path));

    // An expression saved under its own name: the derived one is renamed.
    let e = src.define(&expr("twice", "sst * 2")).unwrap();
    let want = values(&src, &e);
    let saved = src
        .save_derived(&e.path, "twice", &CancelToken::new(), &|_| {})
        .unwrap();
    assert_eq!(
        saved.renamed,
        vec![("/twice".to_string(), "/twice_derived".to_string())]
    );
    assert!(!src.is_derived("/twice") && src.is_derived("/twice_derived"));
    let stored = src.metadata().variable("/twice").unwrap().clone();
    assert!(same_bits(&values(&src, &stored), &want));
    let renamed = src.metadata().variable("/twice_derived").unwrap().clone();
    assert!(same_bits(&values(&src, &renamed), &want));
    assert!(
        src.derived_specs()
            .iter()
            .any(|s| s.name == "twice_derived"),
        "the definition is kept under the new name"
    );

    // A time mean: its length-1 dimension is a new one, `time_mean`.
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
    assert_eq!(m.shape(), vec![1, 18, 36]);
    let want = values(&src, &m);
    let saved = src
        .save_derived(&m.path, "sst_tmean", &CancelToken::new(), &|_| {})
        .unwrap();
    assert_eq!(saved.dims, vec![("time_mean".to_string(), false)]);
    let v = open_path(&path)
        .unwrap()
        .metadata()
        .variable("/sst_tmean")
        .unwrap()
        .clone();
    assert_eq!(v.shape(), vec![1, 18, 36]);
    assert_eq!(v.dims[0].name, "time_mean");
    let stored = src.metadata().variable("/sst_tmean").unwrap().clone();
    assert!(same_bits(&values(&src, &stored), &want));

    // A section: a new distance dimension with its coordinate.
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
    let v = save_and_compare(&src, &path, &s.path, "cut_saved");
    assert_eq!(v.dims[1].name, "cut_distance");
    let fresh = open_path(&path).unwrap();
    let fm = fresh.metadata();
    assert!(
        fm.root
            .dims
            .iter()
            .any(|d| d.name == "cut_distance" && d.len == 25)
    );
    let coord = fm.variable("/cut_distance").unwrap().clone();
    let derived_coord = src.metadata().variable("/cut_distance").unwrap().clone();
    assert!(same_bits(
        &values(fresh.as_ref(), &coord),
        &values(&src, &derived_coord)
    ));
    assert_eq!(coord.attr_str("units"), Some("km"));
    // Its horizontal coordinates are not claimed.
    assert!(v.attr("coordinates").is_none());
    // A second section of another length cannot reuse that dimension name.
    drop(fresh);
    drop(src);
    // Nothing left next to the file.
    assert!(firstlook_core::save::temp_files_next_to(&path).is_empty());
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn netcdf3_classic_gets_variables_and_dimensions() {
    let path = copy("nc3", "classic.nc");
    let src = open(&path);
    let before = std::fs::metadata(&path).unwrap().len();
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
    assert!(src.save_target().unwrap().classic);
    save_and_compare(&src, &path, &d.path, "dta_dp");
    let m = src
        .define(&DerivedSpec {
            name: "ta_tmean".into(),
            op: Op::Mean {
                var: "/ta".into(),
                dim: "time".into(),
                range: None,
            },
        })
        .unwrap();
    let v = save_and_compare(&src, &path, &m.path, "ta_tmean");
    assert_eq!(v.shape(), vec![1, 3, 4]);
    let s = src
        .define(&DerivedSpec {
            name: "ta_cut".into(),
            op: Op::Section {
                var: "/ta".into(),
                x_dim: "station".into(),
                y_dim: "plev".into(),
                a: [0.5, 0.5],
                b: [3.5, 2.5],
                n: 6,
            },
        })
        .unwrap();
    let v = save_and_compare(&src, &path, &s.path, "ta_cut");
    assert_eq!(v.dims[1].name, "ta_cut_distance");
    assert!(std::fs::metadata(&path).unwrap().len() > before);
    // Stored data of the file are unchanged.
    let fresh = open_path(&path).unwrap();
    let orig = open_path(&data("classic.nc")).unwrap();
    let ta = orig.metadata().variable("/ta").unwrap().clone();
    assert!(same_bits(
        &values(fresh.as_ref(), &ta),
        &values(orig.as_ref(), &ta)
    ));
    assert!(fresh.metadata().format.starts_with("NetCDF-3"));
    drop((fresh, orig, src));
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn cancelling_leaves_the_file_readable() {
    let path = copy("cancel", "cf_basic.nc");
    let src = open(&path);
    let e = src.define(&expr("x3", "sst * 3")).unwrap();
    // Cancelled while computing: the file is not touched.
    let cancel = CancelToken::new();
    let c2 = cancel.clone();
    let r = src.save_derived(&e.path, "x3_saved", &cancel, &move |f| {
        if f > 0.0 {
            c2.cancel()
        }
    });
    assert!(r.unwrap_err().is_cancelled());
    let fresh = open_path(&path).unwrap();
    assert!(fresh.metadata().variable("/x3_saved").is_none());
    assert!(
        !fresh
            .metadata()
            .all_variables()
            .any(|v| v.name.contains("incomplete"))
    );
    drop(fresh);
    // Cancelled while writing: an incomplete variable that says so.
    let cancel = CancelToken::new();
    let c2 = cancel.clone();
    let r = src.save_derived(&e.path, "x3_saved", &cancel, &move |f| {
        if f > 0.85 {
            c2.cancel()
        }
    });
    let msg = r.unwrap_err().to_string();
    assert!(
        msg.contains("x3_saved") && msg.contains("firstlook_incomplete"),
        "{msg}"
    );
    let incomplete = |m: &firstlook_core::DatasetMeta| {
        m.variable("/x3_saved")
            .and_then(|v| v.attr_str(firstlook_core::save::INCOMPLETE_ATTR))
            .is_some()
    };
    let fresh = open_path(&path).unwrap();
    assert!(incomplete(&fresh.metadata()));
    // The source reads on, and a second try under the name completes it.
    assert!(incomplete(&src.metadata()));
    drop(fresh);
    // Not under another shape, nor over a complete variable.
    let other = src.define(&expr("y3", "mean(sst, time) * 3")).unwrap();
    let err = src
        .save_derived(&other.path, "x3_saved", &CancelToken::new(), &|_| {})
        .unwrap_err()
        .to_string();
    assert!(err.contains("other dimensions"), "{err}");
    save_and_compare(&src, &path, &e.path, "x3_saved");
    assert!(!incomplete(&src.metadata()));
    assert!(!incomplete(&open_path(&path).unwrap().metadata()));
    let err = src
        .save_derived(&e.path, "x3_saved", &CancelToken::new(), &|_| {})
        .unwrap_err()
        .to_string();
    assert!(err.contains("already has a variable"), "{err}");
    assert!(firstlook_core::save::temp_files_next_to(&path).is_empty());
    drop(src);
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn refusals_are_explained() {
    // Plain HDF5.
    let path = copy("refuse-h5", "plain.h5");
    let src = open(&path);
    let err = src.save_target().unwrap_err();
    assert!(err.contains("HDF5"), "{err}");
    drop(src);
    let _ = std::fs::remove_dir_all(path.parent().unwrap());

    let path = copy("refuse", "cf_basic.nc");
    let src = open(&path);
    let e = src.define(&expr("y", "sst + 1")).unwrap();
    let no = |name: &str| {
        src.save_derived(&e.path, name, &CancelToken::new(), &|_| {})
            .unwrap_err()
            .to_string()
    };
    assert!(no("sst").contains("already has a variable"));
    assert!(no("lat/x").contains("slash"));
    assert!(no("lon").contains("already has a variable"));
    assert!(no("").contains("name"));
    // A stored variable is not derived.
    assert!(
        src.save_derived("/sst", "z", &CancelToken::new(), &|_| {})
            .is_err()
    );
    // The file open twice in this process.
    let second = open_path(&path).unwrap();
    assert!(no("y2").contains("more than once"));
    drop(second);
    // Read-only.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
        // Root may write anyway.
        if std::fs::OpenOptions::new().write(true).open(&path).is_err() {
            assert!(no("y2").contains("cannot be written"), "{}", no("y2"));
        }
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    }
    // A section's dimension of another length than one in the file.
    let mk = |name: &str, n: usize| DerivedSpec {
        name: name.into(),
        op: Op::Section {
            var: "/sst".into(),
            x_dim: "lon".into(),
            y_dim: "lat".into(),
            a: [1.5, 1.5],
            b: [20.5, 10.5],
            n,
        },
    };
    let s = src.define(&mk("sec", 10)).unwrap();
    src.save_derived(&s.path, "sec_a", &CancelToken::new(), &|_| {})
        .unwrap();
    src.remove(&s.path).unwrap();
    let s = src.define(&mk("sec", 12)).unwrap();
    let msg = src
        .save_derived(&s.path, "sec_b", &CancelToken::new(), &|_| {})
        .unwrap_err()
        .to_string();
    assert!(msg.contains("sec_distance"), "{msg}");
    drop(src);
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn the_source_keeps_working_while_saving() {
    let path = copy("concurrent", "cf_basic.nc");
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
    for i in 0..3 {
        src.save_derived(&e.path, &format!("w{i}"), &CancelToken::new(), &|_| {})
            .unwrap();
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    for r in readers {
        assert!(r.join().unwrap() > 0);
    }
    let fresh = open_path(&path).unwrap();
    for i in 0..3 {
        assert!(fresh.metadata().variable(&format!("/w{i}")).is_some());
    }
    drop((fresh, src));
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}
