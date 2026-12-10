//! The Python written for derived variables computes what FirstLook does.
//! Needs python3 with numpy and netCDF4; skipped (with a note) without them.

use firstlook_core::analysis::{
    AlignDim, AlignHow, AxisMap, DerivedSource, DerivedSpec, Field, Op, Pick, PythonCode,
};
use firstlook_core::tiles::new_block_cache;
use firstlook_core::{CancelToken, DataSource, DimSlice, Hyperslab};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

fn python_ok() -> bool {
    Command::new("python3")
        .args(["-c", "import numpy, netCDF4"])
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Two files on a 10° global grid with uneven levels and some missing
/// values; the second is shifted by 5° in longitude.
const MAKE: &str = r#"
import sys, numpy as np, netCDF4
d = sys.argv[1]
def make(name, shift):
    ds = netCDF4.Dataset(f"{d}/{name}", "w")
    nt, nz, ny, nx = 5, 6, 17, 36
    for n, k in (("time", nt), ("lev", nz), ("lat", ny), ("lon", nx)):
        ds.createDimension(n, k)
    t = ds.createVariable("time", "f8", ("time",)); t.units = "days since 2000-01-01"; t[:] = [0, 1, 2, 4, 7]
    z = ds.createVariable("lev", "f8", ("lev",)); z.units = "m"; z.positive = "down"; z[:] = [0, 10, 30, 60, 100, 150]
    la = ds.createVariable("lat", "f8", ("lat",)); la.units = "degrees_north"; la[:] = np.linspace(-80, 80, ny)
    lo = ds.createVariable("lon", "f8", ("lon",)); lo.units = "degrees_east"; lo[:] = np.arange(nx) * 10.0 + shift
    T, Z, Y, X = np.meshgrid(t[:], z[:], np.deg2rad(la[:]), np.deg2rad(lo[:]), indexing="ij")
    temp = 280 + 10 * np.cos(Y) * np.sin(2 * X) + 0.05 * Z + 0.3 * T + 2 * np.sin(Z / 40 + X)
    v = ds.createVariable("temp", "f4", ("time", "lev", "lat", "lon"), fill_value=-999.0)
    v.units = "K"
    temp[1, 2, 5, 7] = -999.0
    temp[3, 0, 9, 0:3] = -999.0
    v[:] = temp
    u = ds.createVariable("u", "f4", ("time", "lat", "lon")); u.units = "m s-1"
    u[:] = 10 * np.cos(Y[:, 0]) + 3 * np.sin(X[:, 0]) * np.cos(T[:, 0])
    w = ds.createVariable("v", "f4", ("time", "lat", "lon")); w.units = "m s-1"
    w[:] = 5 * np.sin(2 * X[:, 0]) * np.cos(Y[:, 0]) + T[:, 0]
    ds.close()
make("a.nc", 0.0)
make("b.nc", 5.0)
"#;

fn expr(src: &str, accuracy: u8, align: Vec<AlignDim>) -> DerivedSpec {
    DerivedSpec {
        name: String::new(),
        op: Op::Expr {
            src: src.into(),
            units: None,
            align,
            accuracy,
            axes: Default::default(),
        },
    }
}

fn script(code: &PythonCode, ds: &Path, idx: &str) -> String {
    let mut s = String::from("import json, warnings\nimport numpy as np\nimport netCDF4\n\n");
    for (_, h) in &code.helpers {
        s.push_str(h);
        s.push_str("\n\n");
    }
    s.push_str(&format!(
        "ds = netCDF4.Dataset({:?})\n",
        ds.display().to_string()
    ));
    s.push_str(&code.body);
    s.push_str(&format!(
        "\nout = np.ma.filled(np.ma.asarray({}[{idx}], dtype=np.float64), np.nan)\n\
         print(json.dumps([None if np.isnan(x) else float(x) for x in np.ravel(out)]))\n",
        code.indexed("ds")
    ));
    s
}

fn run(script: &str, dir: &Path, name: &str) -> Vec<f64> {
    let file = dir.join(format!("{name}.py"));
    std::fs::write(&file, script).unwrap();
    let out = Command::new("python3").arg(&file).output().unwrap();
    assert!(
        out.status.success(),
        "{name}:\n{}\n{script}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: Vec<Option<f64>> = serde_json::from_slice(&out.stdout).unwrap();
    v.into_iter().map(|x| x.unwrap_or(f64::NAN)).collect()
}

fn read(src: &dyn DataSource, path: &str, slab: &Hyperslab) -> Vec<f64> {
    src.read_f64(path, slab, &CancelToken::new())
        .unwrap()
        .data
        .to_vec()
}

fn same(name: &str, got: &[f64], want: &[f64], atol: f64) {
    assert_eq!(got.len(), want.len(), "{name}: sizes");
    let scale = want
        .iter()
        .filter(|x| x.is_finite())
        .fold(0.0f64, |m, x| m.max(x.abs()))
        .max(1e-30);
    for (i, (g, w)) in got.iter().zip(want).enumerate() {
        assert_eq!(g.is_nan(), w.is_nan(), "{name}[{i}]: {g} against {w}");
        if w.is_finite() {
            assert!(
                (g - w).abs() <= 1e-5 * scale + atol,
                "{name}[{i}]: {g} against {w} (scale {scale})"
            );
        }
    }
}

#[test]
fn python_computes_what_firstlook_does() {
    if !python_ok() {
        eprintln!("skipped: python3 with numpy and netCDF4 is not available");
        return;
    }
    let dir: PathBuf = std::env::temp_dir().join(format!("fl-py-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let make = dir.join("make.py");
    std::fs::write(&make, MAKE).unwrap();
    let st = Command::new("python3")
        .arg(&make)
        .arg(&dir)
        .status()
        .unwrap();
    assert!(st.success());
    let a = dir.join("a.nc");
    let base = firstlook_core::open::open_path(&a).unwrap();
    let d2 = dir.clone();
    let resolver: firstlook_core::analysis::Resolver =
        Arc::new(move |p: &str| firstlook_core::open::open_path(&d2.join(p)));
    let src = DerivedSource::new(base, new_block_cache(64 << 20), Some(resolver));
    let lon = |how| {
        vec![AlignDim {
            dim: "lon".into(),
            how,
        }]
    };
    let cases: Vec<(&str, DerivedSpec)> = vec![
        ("speed", expr("sqrt(u**2 + v**2)", 2, vec![])),
        ("ddx", expr("ddx(temp)", 2, vec![])),
        ("ddy4", expr("ddy(temp)", 4, vec![])),
        ("dz2", expr("d(temp, lev, 2)", 2, vec![])),
        ("ddt6", expr("ddt(temp)", 6, vec![])),
        ("gradmag", expr("gradmag(u)", 2, vec![])),
        ("lap", expr("laplacian(temp)", 2, vec![])),
        ("div", expr("div(u, v)", 4, vec![])),
        ("vort", expr("vort(u, v)", 2, vec![])),
        ("anom", expr("temp - mean(temp, time)", 2, vec![])),
        (
            "ranges",
            expr(
                "sum(temp, time, \"2000-01-02\", \"2000-01-05\") - median(temp, time)",
                2,
                vec![],
            ),
        ),
        ("lonrange", expr("mean(u, lon, 340, 20)", 2, vec![])),
        (
            "stats",
            expr(
                "std(temp, lev) + var(u, time) - max(u, lat) + min(v, lon)",
                2,
                vec![],
            ),
        ),
        ("intz", expr("integrate(temp, lev)", 2, vec![])),
        ("intx", expr("integrate(u, lon)", 2, vec![])),
        ("inty", expr("integrate(u, lat)", 2, vec![])),
        (
            "logic",
            expr(
                "where(temp > 285 and not (u < 0), round(temp / 3) % 4, fillnan(temp, -1) ** 0.5)",
                2,
                vec![],
            ),
        ),
        (
            "nested",
            expr(
                "w = u * cos(rad(lat))\nddx(w) + atan2(v, u) + clip(hypot(u, v), 2, 9)",
                2,
                vec![],
            ),
        ),
        ("other", expr("u - \"b.nc\":u", 2, lon(AlignHow::Linear))),
        (
            "nearest",
            expr("v * 0 + \"b.nc\":v", 2, lon(AlignHow::Nearest)),
        ),
        (
            "curlx",
            expr("curl(temp, temp * 2, temp * 3, x)", 2, vec![]),
        ),
        (
            "curly",
            expr("curl(temp, temp * 2, temp * 3, y)", 4, vec![]),
        ),
        (
            "section",
            DerivedSpec {
                name: "sec".into(),
                op: Op::Section {
                    var: "/temp".into(),
                    x_dim: "lon".into(),
                    y_dim: "lat".into(),
                    a: [3.2, 1.5],
                    b: [30.7, 15.2],
                    n: 40,
                },
            },
        ),
        (
            "distance",
            DerivedSpec {
                name: "dist".into(),
                op: Op::SectionDistance {
                    var: "/temp".into(),
                    x_dim: "lon".into(),
                    y_dim: "lat".into(),
                    a: [3.2, 1.5],
                    b: [30.7, 15.2],
                    n: 40,
                },
            },
        ),
        (
            "cellpath",
            DerivedSpec {
                name: "cpath".into(),
                op: Op::CellPath {
                    var: "/temp".into(),
                    dims: vec!["lat".into(), "lon".into()],
                    cells: (0..12).map(|k| vec![k % 5, (3 * k) % 11]).collect(),
                    km: (0..12).map(|k| k as f64 * 37.5).collect(),
                    ends: [[0.0, 0.0], [30.0, 10.0]],
                },
            },
        ),
        (
            "convert",
            DerivedSpec {
                name: "celsius".into(),
                op: Op::Convert {
                    var: "/temp".into(),
                    scale: 1.0,
                    offset: -273.15,
                    units: "degC".into(),
                },
            },
        ),
        (
            "difference",
            DerivedSpec {
                name: "du".into(),
                op: Op::Difference {
                    a: Field::here("/u"),
                    b: Field {
                        file: Some("b.nc".into()),
                        var: "/u".into(),
                    },
                },
            },
        ),
    ];
    let full = |v: &firstlook_core::model::Variable| Hyperslab::full(&v.shape());
    // FirstLook keeps intermediate steps (a mean, a reduction) as float32:
    // a difference of two values near 280 is good to about 1e-4 there.
    let cancels = [
        "anom",
        "ranges",
        "stats",
        "logic",
        "other",
        "convert",
        "difference",
    ];
    let mut defined = vec![];
    for (name, spec) in cases {
        let var = src.define(&spec).unwrap_or_else(|e| panic!("{name}: {e}"));
        defined.push((name, var.clone()));
        let code = src
            .python_code(&var.path, "ds", "")
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let want = read(&src, &var.path, &full(&var));
        let got = run(&script(&code, &a, "..."), &dir, name);
        let atol = if cancels.contains(&name) { 1e-4 } else { 0.0 };
        same(name, &got, &want, atol);
        // One step of the first dimension and a window of the last: the
        // dimensions read only where indexed give the same values.
        let shape = var.shape();
        if shape.len() >= 2 && shape[0] > 2 {
            let n = shape.len();
            let mut slab: Vec<DimSlice> = shape.iter().map(|&k| DimSlice::range(0, k)).collect();
            slab[0] = DimSlice::index(2);
            slab[n - 1] = DimSlice::range(3, 9);
            let mut idx = vec!["2".to_string()];
            idx.extend(std::iter::repeat_n(":".to_string(), n - 2));
            idx.push("3:9".into());
            let want = read(&src, &var.path, &Hyperslab(slab));
            let got = run(&script(&code, &a, &idx.join(", ")), &dir, name);
            same(&format!("{name} (window)"), &got, &want, atol);
        }
    }
    // The class on its own, at one time step: a derivative written by hand
    // (and a vorticity of fields read at that step) match FirstLook's.
    let (_, ddx) = defined.iter().find(|(n, _)| *n == "ddx").unwrap();
    let (_, vort) = defined.iter().find(|(n, _)| *n == "vort").unwrap();
    let code = src.python_code(&ddx.path, "ds", "").unwrap();
    for (name, var, user) in [
        (
            "by hand: ddx",
            ddx,
            "fl.at(fl.ddx(fl.read(\"temp\")), (\"lev\", \"lat\", \"lon\"))",
        ),
        (
            "by hand: vort",
            vort,
            "fl.at(fl.vort(fl.read(\"u\"), fl.read(\"v\")), (\"lat\", \"lon\"))",
        ),
    ] {
        let mut py = script(&code, &a, "...");
        let cut = py.rfind("\nout = ").unwrap();
        py.truncate(cut);
        py.push_str(&format!(
            "\nfl = FirstLook(ds, grid, time=2)\nout = np.asarray({user})\n\
             print(json.dumps([None if np.isnan(x) else float(x) for x in np.ravel(out)]))\n"
        ));
        let got = run(&py, &dir, "by_hand");
        let mut slab: Vec<DimSlice> = var.shape().iter().map(|&k| DimSlice::range(0, k)).collect();
        slab[0] = DimSlice::index(2);
        let want = read(&src, &var.path, &Hyperslab(slab));
        same(name, &got, &want, 0.0);
    }
    // Several time steps with a gap and a range of longitudes: each step's
    // derivatives read just its neighbours, and the values still match.
    let mut py = script(&code, &a, "...");
    py.truncate(py.rfind("\nout = ").unwrap());
    py.push_str(
        "\nfl = FirstLook(ds, grid, time=(3, 1), lon=range(2, 9))\n\
         out = np.asarray(fl.at(fl.vort(fl.read(\"u\"), fl.read(\"v\")), (\"time\", \"lat\", \"lon\")))\n\
         print(json.dumps([None if np.isnan(x) else float(x) for x in np.ravel(out)]))\n",
    );
    let got = run(&py, &dir, "by_hand_steps");
    let mut want = Vec::new();
    for t in [1, 3] {
        let mut slab: Vec<DimSlice> = vort
            .shape()
            .iter()
            .map(|&k| DimSlice::range(0, k))
            .collect();
        slab[0] = DimSlice::index(t);
        let last = slab.len() - 1;
        slab[last] = DimSlice::range(2, 9);
        want.extend(read(&src, &vort.path, &Hyperslab(slab)));
    }
    same("by hand: vort at steps", &got, &want, 0.0);

    // Another planet: the values follow the radius, and the Python uses it.
    src.set_radius(3_389_500.0).unwrap();
    for (name, var) in &defined {
        if !["ddx", "ddy4", "div", "vort", "lap", "inty", "distance"].contains(name) {
            continue;
        }
        let code = src.python_code(&var.path, "ds", "").unwrap();
        assert!(
            code.body.contains("\"R\": 3389500.0"),
            "{name}: {}",
            code.body
        );
        let want = read(&src, &var.path, &full(var));
        let got = run(&script(&code, &a, "..."), &dir, name);
        same(&format!("{name} (R = 3389.5 km)"), &got, &want, 0.0);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// On x/y (metres) the Python has nothing about longitude, latitude or the
/// planet radius, and still computes what FirstLook does.
#[test]
fn python_on_xy_has_no_sphere() {
    if !python_ok() {
        eprintln!("skipped: python3 with numpy and netCDF4 is not available");
        return;
    }
    let dir: PathBuf = std::env::temp_dir().join(format!("fl-pyxy-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let make = r#"
import sys, numpy as np, netCDF4
ds = netCDF4.Dataset(sys.argv[1] + "/xy.nc", "w")
nt, ny, nx = 3, 20, 30
for d, k in (("time", nt), ("y", ny), ("x", nx)):
    ds.createDimension(d, k)
x = ds.createVariable("x", "f8", ("x",)); x.units = "m"; x[:] = np.arange(nx) * 250.0
y = ds.createVariable("y", "f8", ("y",)); y.units = "m"; y[:] = np.arange(ny) * 300.0
T, Y, X = np.meshgrid(np.arange(nt), y[:], x[:], indexing="ij")
for name, k in (("u", 1.0), ("v", 2.0)):
    v = ds.createVariable(name, "f4", ("time", "y", "x"), fill_value=np.float32(-999))
    v.units = "m s-1"
    f = np.sin(X / 2000 * k + T) * np.cos(Y / 1500)
    f[0, 4, 5] = -999
    v[:] = f
ds.close()
"#;
    let mk = dir.join("make.py");
    std::fs::write(&mk, make).unwrap();
    assert!(
        Command::new("python3")
            .arg(&mk)
            .arg(&dir)
            .status()
            .unwrap()
            .success()
    );
    let a = dir.join("xy.nc");
    let src = DerivedSource::new(
        firstlook_core::open::open_path(&a).unwrap(),
        new_block_cache(64 << 20),
        None,
    );
    for (name, s) in [
        ("ddx", "ddx(u)"),
        ("ddy4", "ddy(u)"),
        ("vort", "vort(u, v)"),
        ("div", "div(u, v)"),
        ("gradmag", "gradmag(u)"),
        ("lap", "laplacian(u)"),
        ("intx", "integrate(u, x)"),
    ] {
        let acc = if name.ends_with('4') { 4 } else { 2 };
        let var = src.define(&expr(s, acc, vec![])).unwrap();
        let code = src.python_code(&var.path, "ds", "").unwrap();
        let mut text = code.body.clone();
        for (_, h) in &code.helpers {
            text.push_str(h);
        }
        let words: std::collections::HashSet<&str> = text
            .split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .collect();
        for word in ["R", "lat", "lon", "cos", "_dphys", "_inv", "radius"] {
            assert!(!words.contains(word), "{name}: {word} in\n{text}");
        }
        let want = read(&src, &var.path, &Hyperslab::full(&var.shape()));
        let got = run(&script(&code, &a, "..."), &dir, name);
        same(name, &got, &want, 0.0);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn python_follows_chosen_dimensions() {
    if !python_ok() {
        eprintln!("skipped: python3 with numpy and netCDF4 is not available");
        return;
    }
    let dir: PathBuf = std::env::temp_dir().join(format!("fl-pyax-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // An x–z slab whose y has one point, and a zonally symmetric sphere
    // (one longitude).
    let make = r#"
import sys, numpy as np, netCDF4
ds = netCDF4.Dataset(sys.argv[1] + "/slab.nc", "w")
for d, k in (("z", 6), ("y", 1), ("x", 9)):
    ds.createDimension(d, k)
x = ds.createVariable("x", "f8", ("x",)); x.units = "m"; x[:] = np.arange(9) * 50.0
y = ds.createVariable("y", "f8", ("y",)); y.units = "m"; y[:] = [0.0]
z = ds.createVariable("z", "f8", ("z",)); z.units = "m"; z[:] = np.arange(6) ** 1.5 * 20.0
Z, Y, X = np.meshgrid(z[:], y[:], x[:], indexing="ij")
for name, k in (("u", 1.0), ("w", 2.0)):
    v = ds.createVariable(name, "f8", ("z", "y", "x"))
    v[:] = np.sin(X / 150 * k) * np.cos(Z / 90) + Z / 100
ds.close()
ds = netCDF4.Dataset(sys.argv[1] + "/zonal.nc", "w")
ds.createDimension("lat", 30); ds.createDimension("lon", 1)
la = ds.createVariable("lat", "f8", ("lat",)); la.units = "degrees_north"; la[:] = np.linspace(-70, 70, 30)
lo = ds.createVariable("lon", "f8", ("lon",)); lo.units = "degrees_east"; lo[:] = [0.0]
P = np.deg2rad(la[:])[:, None]
for name, k in (("u", 1.0), ("v", 3.0)):
    v = ds.createVariable(name, "f8", ("lat", "lon"))
    v.units = "m s-1"
    v[:] = np.sin(k * P) * 10
ds.close()
"#;
    let mk = dir.join("make.py");
    std::fs::write(&mk, make).unwrap();
    assert!(
        Command::new("python3")
            .arg(&mk)
            .arg(&dir)
            .status()
            .unwrap()
            .success()
    );
    let xz = AxisMap {
        y: Pick::Dim("z".into()),
        ..Default::default()
    };
    let cases: Vec<(&str, &str, &str, AxisMap)> = vec![
        ("slab.nc", "ddx", "ddx(u)", AxisMap::default()),
        ("slab.nc", "ddz", "ddz(u)", AxisMap::default()),
        ("slab.nc", "gradmag", "gradmag(u)", AxisMap::default()),
        ("slab.nc", "lap", "laplacian(u)", AxisMap::default()),
        ("slab.nc", "div", "div(u, w)", AxisMap::default()),
        ("slab.nc", "vort", "vort(u, w)", AxisMap::default()),
        ("slab.nc", "xz_ddy", "ddy(u)", xz.clone()),
        ("slab.nc", "xz_gradmag", "gradmag(u)", xz.clone()),
        ("slab.nc", "xz_lap", "laplacian(u)", xz.clone()),
        ("slab.nc", "xz_div", "div(u, w)", xz.clone()),
        ("slab.nc", "xz_vort", "vort(u, w)", xz),
        ("zonal.nc", "zonal_div", "div(u, v)", AxisMap::default()),
        ("zonal.nc", "zonal_vort", "vort(u, v)", AxisMap::default()),
        (
            "zonal.nc",
            "zonal_gradmag",
            "gradmag(u)",
            AxisMap::default(),
        ),
    ];
    for (file, name, s, axes) in cases {
        let a = dir.join(file);
        let src = DerivedSource::new(
            firstlook_core::open::open_path(&a).unwrap(),
            new_block_cache(64 << 20),
            None,
        );
        let mut spec = expr(s, 2, vec![]);
        if let Op::Expr { axes: m, .. } = &mut spec.op {
            *m = axes;
        }
        let var = src.define(&spec).unwrap_or_else(|e| panic!("{name}: {e}"));
        let code = src.python_code(&var.path, "ds", "").unwrap();
        let want = read(&src, &var.path, &Hyperslab::full(&var.shape()));
        assert!(
            want.iter().any(|x| x.is_finite() && *x != 0.0),
            "{name}: {want:?}"
        );
        let got = run(&script(&code, &a, "..."), &dir, name);
        same(name, &got, &want, 1e-12);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The scripts for a 4096² field, to time by hand:
/// `FL_PY_BIG=DIR cargo test -p firstlook-core --test python_export big -- --ignored`
/// writes DIR/big.nc and DIR/<name>.py, and prints how long FirstLook takes.
#[test]
#[ignore]
fn big_grid_scripts() {
    let Ok(dir) = std::env::var("FL_PY_BIG") else {
        return;
    };
    let dir = PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let make = r#"
import sys, numpy as np, netCDF4
n = 4096
ds = netCDF4.Dataset(sys.argv[1] + "/big.nc", "w")
for d in ("time", "y", "x"):
    ds.createDimension(d, 2 if d == "time" else n)
x = ds.createVariable("x", "f8", ("x",)); x.units = "m"; x[:] = np.arange(n) * 10.0
y = ds.createVariable("y", "f8", ("y",)); y.units = "m"; y[:] = np.arange(n) * 10.0
X, Y = np.meshgrid(np.arange(n) / n, np.arange(n) / n)
for name in ("u", "v"):
    v = ds.createVariable(name, "f4", ("time", "y", "x"), zlib=True, chunksizes=(1, 512, 512), fill_value=np.float32(-9999))
    v.units = "m s-1"
    for t in range(2):
        f = np.sin(7 * X + t) * np.cos(5 * Y) + (0.3 if name == "v" else 0) * X
        f[100:140, 200:260] = np.nan   # an island
        v[t] = f
ds.close()
"#;
    let mk = dir.join("make.py");
    std::fs::write(&mk, make).unwrap();
    assert!(
        Command::new("python3")
            .arg(&mk)
            .arg(&dir)
            .status()
            .unwrap()
            .success()
    );
    let a = dir.join("big.nc");
    let src = DerivedSource::new(
        firstlook_core::open::open_path(&a).unwrap(),
        new_block_cache(1 << 30),
        None,
    );
    for (name, s) in [
        ("ddx", "ddx(u)"),
        ("vort", "vort(u, v)"),
        ("gradmag4", "gradmag(u)"),
        ("lap", "laplacian(u)"),
        ("speed", "sqrt(u**2 + v**2)"),
    ] {
        let acc = if name.ends_with('4') { 4 } else { 2 };
        let var = src.define(&expr(s, acc, vec![])).unwrap();
        let code = src.python_code(&var.path, "ds", "").unwrap();
        let shape = var.shape();
        let mut slab: Vec<DimSlice> = shape.iter().map(|&k| DimSlice::range(0, k)).collect();
        slab[0] = DimSlice::index(1);
        let t0 = std::time::Instant::now();
        let _ = read(&src, &var.path, &Hyperslab(slab));
        println!("{name}: FirstLook {:.2} s", t0.elapsed().as_secs_f64());
        let mut py = String::from("import time, warnings\nimport numpy as np\nimport netCDF4\n\n");
        for (_, h) in &code.helpers {
            py.push_str(h);
            py.push_str("\n\n");
        }
        py.push_str(&format!(
            "ds = netCDF4.Dataset({:?})\n",
            a.display().to_string()
        ));
        py.push_str(&code.body);
        py.push_str(&format!(
            "\nt0 = time.time()\nout = {}[1]\nprint({:?}, out.shape, f\"{{time.time() - t0:.2f}} s\")\n",
            code.indexed("ds"), name
        ));
        std::fs::write(dir.join(format!("{name}.py")), py).unwrap();
    }
}
