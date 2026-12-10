//! Derived variables against analytic fields.

use firstlook_core::analysis::{
    AlignDim, AlignHow, Axes, AxisMap, Component, DerivedSource, DerivedSpec, EARTH_RADIUS_M as A,
    Field, Method, Op, Pick, Step, expr,
};
use firstlook_core::model::AttrValue;
use firstlook_core::source::MemSource;
use firstlook_core::tiles::new_block_cache;
use firstlook_core::{CancelToken, DataSource, DimSlice, Hyperslab};
use std::f64::consts::PI;
use std::sync::Arc;

fn s(v: &str) -> AttrValue {
    AttrValue::Str(v.into())
}

/// A global 2° grid (periodic longitude, latitudes ±80°), 4 daily steps.
struct Grid {
    nt: usize,
    ny: usize,
    nx: usize,
    lon: Vec<f64>,
    lat: Vec<f64>,
}

impl Grid {
    fn new(step: f64) -> Grid {
        let nx = (360.0 / step) as usize;
        let ny = (160.0 / step) as usize + 1;
        Grid {
            nt: 4,
            ny,
            nx,
            lon: (0..nx).map(|i| i as f64 * step).collect(),
            lat: (0..ny).map(|j| -80.0 + j as f64 * step).collect(),
        }
    }

    fn field(&self, f: impl Fn(f64, f64, f64) -> f64) -> Vec<f64> {
        let mut v = Vec::with_capacity(self.nt * self.ny * self.nx);
        for t in 0..self.nt {
            for &la in &self.lat {
                for &lo in &self.lon {
                    v.push(f(t as f64, lo.to_radians(), la.to_radians()));
                }
            }
        }
        v
    }

    fn source(&self, fields: Vec<(&str, &str, Vec<f64>)>) -> DerivedSource {
        DerivedSource::new(Arc::new(self.mem(fields)), new_block_cache(64 << 20), None)
    }

    #[allow(clippy::type_complexity)]
    fn mem(&self, fields: Vec<(&str, &str, Vec<f64>)>) -> MemSource {
        let dims = vec![("time", self.nt), ("lat", self.ny), ("lon", self.nx)];
        let mut vars = vec![
            (
                "time",
                vec![("time", self.nt)],
                vec![("units", s("days since 2000-01-01"))],
                (0..self.nt).map(|t| t as f64).collect(),
            ),
            (
                "lat",
                vec![("lat", self.ny)],
                vec![("units", s("degrees_north"))],
                self.lat.clone(),
            ),
            (
                "lon",
                vec![("lon", self.nx)],
                vec![("units", s("degrees_east"))],
                self.lon.clone(),
            ),
        ];
        for (name, units, data) in fields {
            vars.push((name, dims.clone(), vec![("units", s(units))], data));
        }
        MemSource::new("sphere", vars)
    }
}

fn read_all(src: &dyn DataSource, path: &str) -> Vec<f64> {
    let var = src.metadata().variable(path).unwrap().clone();
    src.read_f64(path, &Hyperslab::full(&var.shape()), &CancelToken::new())
        .unwrap()
        .data
        .to_vec()
}

/// Max |got − want| / max |want| over points where `want` is finite.
fn rel_err(got: &[f64], want: &[f64]) -> f64 {
    let scale = want
        .iter()
        .filter(|x| x.is_finite())
        .fold(0.0f64, |m, x| m.max(x.abs()));
    got.iter()
        .zip(want)
        .filter(|(_, w)| w.is_finite())
        .map(|(g, w)| (g - w).abs())
        .fold(0.0, f64::max)
        / scale
}

fn deriv(var: &str, steps: &[(&str, u8)], method: Method, accuracy: u8) -> DerivedSpec {
    DerivedSpec {
        name: String::new(),
        op: Op::Derivative {
            var: var.into(),
            steps: steps
                .iter()
                .map(|(d, o)| Step {
                    dim: d.to_string(),
                    order: *o,
                })
                .collect(),
            method,
            accuracy,
        },
    }
}

fn lonlat() -> Axes {
    Axes {
        x: "lon".into(),
        y: "lat".into(),
        z: None,
    }
}

#[test]
fn derivatives_on_the_sphere() {
    let g = Grid::new(2.0);
    // f = sin λ cos φ: ∂f/∂x = cos λ / a, ∂f/∂y = −sin λ sin φ / a.
    let src = g.source(vec![("f", "K", g.field(|_, l, p| l.sin() * p.cos()))]);
    let dx = src
        .define(&deriv("/f", &[("lon", 1)], Method::FiniteDifference, 2))
        .unwrap();
    assert_eq!(dx.name, "df_dx");
    assert_eq!(dx.units(), Some("K m-1"));
    assert_eq!(dx.attr_str("long_name"), Some("∂f/∂x"));
    let want_x = g.field(|_, l, _| l.cos() / A);
    let e2 = rel_err(&read_all(&src, &dx.path), &want_x);
    let dx4 = src
        .define(&deriv("/f", &[("lon", 1)], Method::FiniteDifference, 4))
        .unwrap();
    let e4 = rel_err(&read_all(&src, &dx4.path), &want_x);
    let dxs = src
        .define(&deriv(
            "/f",
            &[("lon", 1)],
            Method::Spectral { filter: false },
            2,
        ))
        .unwrap();
    let es = rel_err(&read_all(&src, &dxs.path), &want_x);
    // 2° spacing: h² ≈ 1.2e-3, h⁴ ≈ 1.5e-6 (relative, times small constants);
    // spectral is limited by f32 storage of the input.
    assert!(e2 < 1e-3, "2nd order {e2}");
    assert!(e4 < 1e-5 && e4 < e2 / 50.0, "4th order {e4}");
    assert!(es < 1e-5, "spectral {es}");

    let dy = src
        .define(&deriv("/f", &[("lat", 1)], Method::FiniteDifference, 4))
        .unwrap();
    let want_y = g.field(|_, l, p| -l.sin() * p.sin() / A);
    assert!(rel_err(&read_all(&src, &dy.path), &want_y) < 1e-4);

    // Second derivative along x: −sin λ / (a² cos φ).
    let dxx = src
        .define(&deriv("/f", &[("lon", 2)], Method::FiniteDifference, 4))
        .unwrap();
    assert_eq!(dxx.name, "d2f_dx2");
    assert_eq!(dxx.units(), Some("K m-2"));
    let want = g.field(|_, l, p| -l.sin() / (A * A * p.cos()));
    let e = rel_err(&read_all(&src, &dxx.path), &want);
    // Inputs pass through the f32 block cache: rounding (≈6e-8) grows by
    // 1/h² ≈ 800 for a second derivative on a 2° grid, and by 1/cos φ near
    // 80°. The scheme's own order is checked in fd.rs on f64 data.
    assert!(e < 3e-4, "d2/dx2 {e}");
}

#[test]
fn periodic_longitude_has_no_seam() {
    let g = Grid::new(2.0);
    let src = g.source(vec![(
        "f",
        "K",
        g.field(|_, l, p| (3.0 * l).cos() * p.cos()),
    )]);
    let d = src
        .define(&deriv("/f", &[("lon", 1)], Method::FiniteDifference, 2))
        .unwrap();
    let all = read_all(&src, &d.path);
    let want = g.field(|_, l, _| -3.0 * (3.0 * l).sin() / A);
    // Errors at the first and last longitudes match the interior.
    let col_err = |i: usize| -> f64 {
        (0..g.nt * g.ny)
            .map(|r| (all[r * g.nx + i] - want[r * g.nx + i]).abs())
            .fold(0.0, f64::max)
    };
    let interior = col_err(g.nx / 3 + 1);
    assert!(
        col_err(0) < 2.0 * interior + 1e-12,
        "{} vs {interior}",
        col_err(0)
    );
    assert!(col_err(g.nx - 1) < 2.0 * interior + 1e-12);
    // A window at the seam read on its own equals the same window of the whole.
    let slab = Hyperslab(vec![
        DimSlice::index(1),
        DimSlice::range(10, 20),
        DimSlice::range(g.nx - 3, g.nx),
    ]);
    let part = src.read_f64(&d.path, &slab, &CancelToken::new()).unwrap();
    for j in 0..10 {
        for i in 0..3 {
            let whole = all[(g.ny + 10 + j) * g.nx + g.nx - 3 + i];
            assert!((part.data[j * 3 + i] - whole).abs() < 1e-18);
        }
    }
}

#[test]
fn vorticity_and_divergence_of_rotations() {
    let g = Grid::new(2.0);
    let u0 = 20.0;
    // Solid-body rotation: u = U cos φ, v = 0 → ζ = 2U sin φ / a, div = 0.
    let src = g.source(vec![
        ("u", "m s-1", g.field(|_, _, p| u0 * p.cos())),
        ("v", "m s-1", g.field(|_, _, _| 0.0)),
        // A divergent wind: u = 0, v = V cos λ cos φ → div = −2V cos λ sin φ / a.
        ("u2", "m s-1", g.field(|_, _, _| 0.0)),
        ("v2", "m s-1", g.field(|_, l, p| 5.0 * l.cos() * p.cos())),
    ]);
    let vort = src
        .define(&DerivedSpec {
            name: String::new(),
            op: Op::Vorticity {
                u: "/u".into(),
                v: "/v".into(),
                axes: lonlat(),
                accuracy: 4,
            },
        })
        .unwrap();
    assert_eq!(vort.units(), Some("s-1"));
    let want = g.field(|_, _, p| 2.0 * u0 * p.sin() / A);
    assert!(rel_err(&read_all(&src, &vort.path), &want) < 1e-5);
    let div = src
        .define(&DerivedSpec {
            name: String::new(),
            op: Op::Divergence {
                u: "/u".into(),
                v: "/v".into(),
                axes: lonlat(),
                accuracy: 4,
            },
        })
        .unwrap();
    assert!(read_all(&src, &div.path).iter().all(|x| x.abs() < 1e-11));
    let div2 = src
        .define(&DerivedSpec {
            name: String::new(),
            op: Op::Divergence {
                u: "/u2".into(),
                v: "/v2".into(),
                axes: lonlat(),
                accuracy: 4,
            },
        })
        .unwrap();
    let want = g.field(|_, l, p| -2.0 * 5.0 * l.cos() * p.sin() / A);
    assert!(rel_err(&read_all(&src, &div2.path), &want) < 1e-4);
    // Curl z is the vorticity.
    let cz = src
        .define(&DerivedSpec {
            name: String::new(),
            op: Op::Curl {
                u: "/u".into(),
                v: "/v".into(),
                w: "/v".into(),
                axes: Axes {
                    z: Some("time".into()),
                    ..lonlat()
                },
                component: Component::Z,
                accuracy: 4,
            },
        })
        .unwrap();
    assert_eq!(read_all(&src, &cz.path), read_all(&src, &vort.path));
}

#[test]
fn time_derivatives_and_mixed_partials() {
    let g = Grid::new(10.0);
    // f = 3 t (t in days) + t sin λ cos φ.
    let src = g.source(vec![(
        "f",
        "K",
        g.field(|t, l, p| 3.0 * t + t * l.sin() * p.cos()),
    )]);
    let dt = src
        .define(&deriv("/f", &[("time", 1)], Method::FiniteDifference, 2))
        .unwrap();
    assert_eq!(dt.units(), Some("K day-1"));
    let want = g.field(|_, l, p| 3.0 + l.sin() * p.cos());
    assert!(rel_err(&read_all(&src, &dt.path), &want) < 1e-6);
    let dxt = src
        .define(&deriv(
            "/f",
            &[("lon", 1), ("time", 1)],
            Method::FiniteDifference,
            4,
        ))
        .unwrap();
    assert_eq!(dxt.name, "d2f_dxt");
    assert_eq!(dxt.attr_str("long_name"), Some("∂²f/∂x∂t"));
    assert_eq!(dxt.units(), Some("K m-1 day-1"));
    let want = g.field(|_, l, _| l.cos() / A);
    assert!(rel_err(&read_all(&src, &dxt.path), &want) < 1e-3);
}

#[test]
fn noleap_months_use_calendar_days() {
    // Monthly means in a 365-day calendar, as "days since" mid-month values.
    let days = [15.5, 45.0, 74.5, 105.0, 135.5, 166.0];
    let n = days.len();
    let mem = MemSource::new(
        "monthly",
        vec![
            (
                "time",
                vec![("time", n)],
                vec![
                    ("units", s("days since 2001-01-01")),
                    ("calendar", s("noleap")),
                ],
                days.to_vec(),
            ),
            (
                "f",
                vec![("time", n)],
                vec![("units", s("mm"))],
                days.iter().map(|d| 2.0 * d).collect(),
            ),
        ],
    );
    let src = DerivedSource::new(Arc::new(mem), new_block_cache(1 << 20), None);
    let d = src
        .define(&deriv("/f", &[("time", 1)], Method::FiniteDifference, 2))
        .unwrap();
    assert_eq!(d.units(), Some("mm day-1"));
    // Linear in calendar days: exact on the uneven spacing.
    for v in read_all(&src, &d.path) {
        assert!((v - 2.0).abs() < 1e-5, "{v}");
    }
}

#[test]
fn missing_values_stay_local() {
    let g = Grid::new(4.0);
    let mut f = g.field(|_, l, p| l.sin() * p.cos());
    // A "continent": NaN over a block of the first step.
    for j in 10..15 {
        for i in 20..30 {
            f[j * g.nx + i] = f64::NAN;
        }
    }
    let src = g.source(vec![("f", "K", f)]);
    let d = src
        .define(&deriv("/f", &[("lon", 1)], Method::FiniteDifference, 2))
        .unwrap();
    let all = read_all(&src, &d.path);
    let want = g.field(|_, l, _| l.cos() / A);
    for j in 0..g.ny {
        for i in 0..g.nx {
            let k = j * g.nx + i;
            let masked = (10..15).contains(&j) && (20..30).contains(&i);
            assert_eq!(all[k].is_nan(), masked, "({j}, {i})");
            if !masked {
                // One-sided next to the coast: first order, still close.
                assert!(
                    (all[k] - want[k]).abs() < 0.02 / A,
                    "({j}, {i}) {} vs {}",
                    all[k],
                    want[k]
                );
            }
        }
    }
    // Spectral refuses non-periodic axes and leaves gappy lines missing.
    assert!(
        src.define(&deriv(
            "/f",
            &[("lat", 1)],
            Method::Spectral { filter: false },
            2
        ))
        .is_err()
    );
    let sp = src
        .define(&deriv(
            "/f",
            &[("lon", 1)],
            Method::Spectral { filter: true },
            2,
        ))
        .unwrap();
    let sv = read_all(&src, &sp.path);
    assert!(sv[12 * g.nx].is_nan() && !sv[2 * g.nx].is_nan());
}

#[test]
fn gradient_mean_anomaly_difference_convert() {
    let g = Grid::new(10.0);
    let src = g.source(vec![
        (
            "t",
            "K",
            g.field(|t, l, p| 280.0 + t + 10.0 * l.sin() * p.cos()),
        ),
        ("t2", "K", g.field(|t, _, _| 270.0 + t)),
    ]);
    let grad = src
        .define(&DerivedSpec {
            name: "grad".into(),
            op: Op::GradientMagnitude {
                var: "/t".into(),
                axes: lonlat(),
                accuracy: 4,
            },
        })
        .unwrap();
    assert_eq!(grad.units(), Some("K m-1"));
    let want = g.field(|_, l, p| 10.0 * (l.cos().powi(2) + (l.sin() * p.sin()).powi(2)).sqrt() / A);
    assert!(rel_err(&read_all(&src, &grad.path), &want) < 5e-3);

    let mean = src
        .define(&DerivedSpec {
            name: String::new(),
            op: Op::Mean {
                var: "/t".into(),
                dim: "time".into(),
                range: None,
            },
        })
        .unwrap();
    assert_eq!(mean.shape(), vec![1, g.ny, g.nx]);
    let m = read_all(&src, &mean.path);
    let want: Vec<f64> =
        g.field(|_, l, p| 281.5 + 10.0 * l.sin() * p.cos())[..g.ny * g.nx].to_vec();
    assert!(rel_err(&m, &want) < 1e-6);

    let anom = src
        .define(&DerivedSpec {
            name: String::new(),
            op: Op::Anomaly {
                var: "/t".into(),
                dim: "time".into(),
                range: None,
            },
        })
        .unwrap();
    assert_eq!(anom.name, "t_anom_time");
    let a = read_all(&src, &anom.path);
    for (k, v) in a.iter().enumerate() {
        let t = (k / (g.ny * g.nx)) as f64;
        assert!((v - (t - 1.5)).abs() < 1e-4, "{v}");
    }
    // Against a base period (the first two steps): t − 0.5.
    let base = src
        .define(&DerivedSpec {
            name: String::new(),
            op: Op::Anomaly {
                var: "/t".into(),
                dim: "time".into(),
                range: Some((0, 2)),
            },
        })
        .unwrap();
    assert_eq!(base.name, "t_anom_time_0_1");
    let a = read_all(&src, &base.path);
    for (k, v) in a.iter().enumerate() {
        let t = (k / (g.ny * g.nx)) as f64;
        assert!((v - (t - 0.5)).abs() < 1e-4, "{v}");
    }
    assert!(
        src.define(&DerivedSpec {
            name: String::new(),
            op: Op::Mean {
                var: "/t".into(),
                dim: "time".into(),
                range: Some((3, 3)),
            },
        })
        .is_err()
    );
    // The helper mean is not listed.
    assert!(
        src.metadata()
            .all_variables()
            .all(|v| !v.name.starts_with("__"))
    );

    let diff = src
        .define(&DerivedSpec {
            name: String::new(),
            op: Op::Difference {
                a: Field::here("/t"),
                b: Field::here("/t2"),
            },
        })
        .unwrap();
    let d = read_all(&src, &diff.path);
    let want = g.field(|_, l, p| 10.0 + 10.0 * l.sin() * p.cos());
    assert!(rel_err(&d, &want) < 1e-6);

    let c = src
        .define(&DerivedSpec {
            name: String::new(),
            op: Op::Convert {
                var: anom.path.clone(),
                scale: 1.0,
                offset: -273.15,
                units: "degC".into(),
            },
        })
        .unwrap();
    assert_eq!(c.units(), Some("degC"));
    assert!((read_all(&src, &c.path)[0] - (-1.5 - 273.15)).abs() < 1e-4);

    // Removing: refused while used, then allowed.
    assert!(src.remove(&anom.path).is_err());
    src.remove(&c.path).unwrap();
    src.remove(&anom.path).unwrap();
    assert!(src.metadata().variable(&anom.path).is_none());
}

#[test]
fn cartesian_curl_components() {
    // A box with z (m), y (m), x (m): u = z·y, v = x·z, w = x·y.
    // curl = (∂w/∂y − ∂v/∂z, ∂u/∂z − ∂w/∂x, ∂v/∂x − ∂u/∂y) = (x − x, y − y, z − z) = 0;
    // and for u = −y, v = x, w = 0: curl = (0, 0, 2).
    let (nz, ny, nx) = (5, 6, 7);
    let grid = |f: &dyn Fn(f64, f64, f64) -> f64| -> Vec<f64> {
        let mut v = vec![];
        for k in 0..nz {
            for j in 0..ny {
                for i in 0..nx {
                    v.push(f(k as f64 * 10.0, j as f64 * 1000.0, i as f64 * 1000.0));
                }
            }
        }
        v
    };
    let dims = vec![("z", nz), ("y", ny), ("x", nx)];
    let m = |n: usize, step: f64| (0..n).map(|i| i as f64 * step).collect::<Vec<_>>();
    let mem = MemSource::new(
        "box",
        vec![
            (
                "z",
                vec![("z", nz)],
                vec![("units", s("m")), ("axis", s("Z"))],
                m(nz, 10.0),
            ),
            (
                "y",
                vec![("y", ny)],
                vec![("units", s("km")), ("axis", s("Y"))],
                m(ny, 1.0),
            ),
            (
                "x",
                vec![("x", nx)],
                vec![("units", s("km")), ("axis", s("X"))],
                m(nx, 1.0),
            ),
            (
                "u",
                dims.clone(),
                vec![("units", s("m s-1"))],
                grid(&|_, y, _| -y),
            ),
            (
                "v",
                dims.clone(),
                vec![("units", s("m s-1"))],
                grid(&|_, _, x| x),
            ),
            (
                "w",
                dims.clone(),
                vec![("units", s("m s-1"))],
                grid(&|_, _, _| 0.0),
            ),
        ],
    );
    let src = DerivedSource::new(Arc::new(mem), new_block_cache(1 << 20), None);
    let axes = Axes {
        x: "x".into(),
        y: "y".into(),
        z: Some("z".into()),
    };
    for (c, want) in [
        (Component::X, 0.0),
        (Component::Y, 0.0),
        (Component::Z, 2.0),
    ] {
        let v = src
            .define(&DerivedSpec {
                name: String::new(),
                op: Op::Curl {
                    u: "/u".into(),
                    v: "/v".into(),
                    w: "/w".into(),
                    axes: axes.clone(),
                    component: c,
                    accuracy: 2,
                },
            })
            .unwrap();
        assert_eq!(v.units(), Some("s-1"));
        for x in read_all(&src, &v.path) {
            assert!((x - want).abs() < 1e-9, "{c:?}: {x}");
        }
    }
}

#[test]
fn blocks_and_sub_windows_agree_with_whole_reads() {
    let g = Grid::new(2.0);
    let src = g.source(vec![(
        "f",
        "K",
        g.field(|t, l, p| (2.0 * l).sin() * p.cos().powi(2) + t),
    )]);
    let d = src
        .define(&deriv(
            "/f",
            &[("lat", 2), ("lon", 1)],
            Method::FiniteDifference,
            4,
        ))
        .unwrap();
    let all = read_all(&src, &d.path);
    let cancel = CancelToken::new();
    for (j0, j1, i0, i1) in [
        (0, 9, 0, 7),
        (30, 50, 100, 140),
        (g.ny - 5, g.ny, g.nx - 9, g.nx),
    ] {
        let slab = Hyperslab(vec![
            DimSlice::index(2),
            DimSlice::range(j0, j1),
            DimSlice::range(i0, i1),
        ]);
        let part = src.read_f64(&d.path, &slab, &cancel).unwrap();
        for j in j0..j1 {
            for i in i0..i1 {
                let a = part.data[(j - j0) * (i1 - i0) + (i - i0)];
                let b = all[(2 * g.ny + j) * g.nx + i];
                // Equal up to rounding (wrapped longitudes are re-derived).
                assert!(
                    (a - b).abs() <= 1e-9 * b.abs() || (a.is_nan() && b.is_nan()),
                    "({j},{i}): {a} vs {b}"
                );
            }
        }
    }
    // Strided reads pick the same values.
    let slab = Hyperslab(vec![
        DimSlice::index(0),
        DimSlice {
            start: 1,
            count: 20,
            stride: 4,
        },
        DimSlice {
            start: 3,
            count: 30,
            stride: 6,
        },
    ]);
    let part = src.read_f64(&d.path, &slab, &cancel).unwrap();
    for a in 0..20 {
        for b in 0..30 {
            let (x, y) = (part.data[a * 30 + b], all[(1 + 4 * a) * g.nx + 3 + 6 * b]);
            assert!((x - y).abs() <= 1e-9 * y.abs(), "{x} vs {y}");
        }
    }
    let _ = PI;
}

#[test]
fn rossby_haurwitz_vorticity() {
    // Williamson et al. (1992), test case 6: wavenumber R = 4.
    let (w, k, r) = (7.848e-6, 7.848e-6, 4.0f64);
    let g = Grid::new(1.0);
    let u = g.field(|_, l, p| {
        A * w * p.cos()
            + A * k
                * p.cos().powf(r - 1.0)
                * (r * p.sin().powi(2) - p.cos().powi(2))
                * (r * l).cos()
    });
    let v = g.field(|_, l, p| -A * k * r * p.cos().powf(r - 1.0) * p.sin() * (r * l).sin());
    let src = g.source(vec![("u", "m s-1", u), ("v", "m s-1", v)]);
    let want = g.field(|_, l, p| {
        2.0 * w * p.sin() - k * p.sin() * p.cos().powf(r) * (r * r + 3.0 * r + 2.0) * (r * l).cos()
    });
    for (acc, tol) in [(2u8, 2e-3), (4, 2e-5)] {
        let z = src
            .define(&DerivedSpec {
                name: String::new(),
                op: Op::Vorticity {
                    u: "/u".into(),
                    v: "/v".into(),
                    axes: lonlat(),
                    accuracy: acc,
                },
            })
            .unwrap();
        let e = rel_err(&read_all(&src, &z.path), &want);
        assert!(e < tol, "accuracy {acc}: {e}");
    }
}

#[test]
fn sections_sample_along_a_line() {
    // f = 100·lev + 2x + y on cell centres: bilinear sampling is exact.
    let (nl, ny, nx) = (3usize, 10usize, 20usize);
    let mut data = Vec::with_capacity(nl * ny * nx);
    for l in 0..nl {
        for y in 0..ny {
            for x in 0..nx {
                data.push(100.0 * l as f64 + 2.0 * x as f64 + y as f64);
            }
        }
    }
    let mem = MemSource::new(
        "box",
        vec![(
            "f",
            vec![("lev", nl), ("y", ny), ("x", nx)],
            vec![("units", s("K"))],
            data,
        )],
    );
    let src = DerivedSource::new(Arc::new(mem), new_block_cache(1 << 20), None);
    let (a, b, n) = ([2.5, 1.5], [12.5, 6.5], 11);
    let sec = src
        .define(&DerivedSpec {
            name: String::new(),
            op: Op::Section {
                var: "/f".into(),
                x_dim: "x".into(),
                y_dim: "y".into(),
                a,
                b,
                n,
            },
        })
        .unwrap();
    assert_eq!(sec.name, "f_section");
    assert_eq!(sec.shape(), vec![nl, n]);
    assert_eq!(sec.dims[1].name, "f_section_distance");
    assert_eq!(sec.units(), Some("K"));
    let v = read_all(&src, &sec.path);
    for l in 0..nl {
        for k in 0..n {
            let t = k as f64 / (n - 1) as f64;
            let (x, y) = (
                a[0] + (b[0] - a[0]) * t - 0.5,
                a[1] + (b[1] - a[1]) * t - 0.5,
            );
            let want = 100.0 * l as f64 + 2.0 * x + y;
            assert!(
                (v[l * n + k] - want).abs() < 1e-9,
                "{l} {k}: {} vs {want}",
                v[l * n + k]
            );
        }
    }
    // Its distance coordinate (cells here: no physical coordinates).
    let d = read_all(&src, "/f_section_distance");
    assert!((d[n - 1] - 10f64.hypot(5.0)).abs() < 1e-9 && d[0] == 0.0);
    // A partial read (one level, some points) matches.
    let part = src
        .read_f64(
            &sec.path,
            &Hyperslab(vec![
                DimSlice::index(2),
                DimSlice {
                    start: 3,
                    count: 3,
                    stride: 2,
                },
            ]),
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(&part.data[..], &[v[2 * n + 3], v[2 * n + 5], v[2 * n + 7]]);
    // Removing the section removes its coordinate too.
    src.remove(&sec.path).unwrap();
    assert!(src.metadata().variable("/f_section_distance").is_none());
}

#[test]
fn sections_measure_km_on_the_sphere() {
    let g = Grid::new(2.0);
    let src = g.source(vec![("t", "K", g.field(|_, l, p| l.sin() * p.cos()))]);
    let sec = src
        .define(&DerivedSpec {
            name: String::new(),
            op: Op::Section {
                var: "/t".into(),
                x_dim: "lon".into(),
                y_dim: "lat".into(),
                // Along the equator (row 40 is 0°N), 10 cells (20°) of longitude.
                a: [0.5, 40.5],
                b: [10.5, 40.5],
                n: 11,
            },
        })
        .unwrap();
    let d = read_all(&src, &format!("/{}_distance", sec.name));
    let want = 6371.229 * 20f64.to_radians();
    assert!((d[10] - want).abs() / want < 0.01, "{} vs {want}", d[10]);
    let dist = src
        .metadata()
        .variable(&format!("/{}_distance", sec.name))
        .cloned()
        .unwrap();
    assert_eq!(dist.units(), Some("km"));
}

fn expr(src: &str) -> DerivedSpec {
    DerivedSpec {
        name: String::new(),
        op: Op::Expr {
            src: src.into(),
            units: None,
            align: vec![],
            accuracy: 2,
            axes: Default::default(),
        },
    }
}

#[test]
fn expressions_elementwise_and_names() {
    let g = Grid::new(10.0);
    let src = g.source(vec![
        (
            "u",
            "m s-1",
            g.field(|t, l, p| (t + 1.0) * p.cos() * l.sin()),
        ),
        ("v", "m s-1", g.field(|_, l, _| l.cos())),
    ]);
    let v = src
        .define(&expr("speed = sqrt(u**2 + v**2)\n# the speed"))
        .unwrap();
    assert_eq!(v.name, "speed");
    assert_eq!(v.units(), Some("m s-1"));
    assert!(v.attr_str(firstlook_core::analysis::SIGNED_ATTR).is_none());
    let d = src.define(&expr("u - v")).unwrap();
    assert!(d.attr_str(firstlook_core::analysis::SIGNED_ATTR).is_some());
    src.remove(&d.path).unwrap();
    assert_eq!(v.shape(), vec![g.nt, g.ny, g.nx]);
    let want = g.field(|t, l, p| ((t + 1.0) * p.cos() * l.sin()).hypot(l.cos()));
    assert!(rel_err(&read_all(&src, &v.path), &want) < 1e-6);
    // Coordinates broadcast by name; trig of degrees takes degrees.
    let w = src
        .define(&expr("u * cos(lat) + where(lon > 180, 1, 0)"))
        .unwrap();
    let want = g.field(|t, l, p| {
        (t + 1.0) * p.cos() * l.sin() * p.cos() + if l.to_degrees() > 180.0 { 1.0 } else { 0.0 }
    });
    assert!(rel_err(&read_all(&src, &w.path), &want) < 1e-6);
    // An expression of another derived variable.
    let x = src
        .define(&DerivedSpec {
            name: "w2".into(),
            op: Op::Expr {
                src: format!("{} * 2", w.name),
                units: Some("bananas".into()),
                align: vec![],
                accuracy: 2,
                axes: Default::default(),
            },
        })
        .unwrap();
    assert_eq!(x.units(), Some("bananas"));
    let e = src.remove(&w.path).unwrap_err().to_string();
    assert!(e.contains("w2"), "{e}");
    src.remove(&x.path).unwrap();
    src.remove(&w.path).unwrap();
    // Errors say where.
    let e = src.define(&expr("u +\n nope")).unwrap_err().to_string();
    assert!(e.contains("line 2") && e.contains("nope"), "{e}");
}

#[test]
fn expressions_use_the_derivative_engine() {
    let g = Grid::new(4.0);
    let src = g.source(vec![
        ("f", "K", g.field(|_, l, p| l.sin() * p.cos())),
        ("u", "m s-1", g.field(|_, _, p| p.cos())),
        ("v", "m s-1", g.field(|_, l, _| l.cos())),
    ]);
    let before = src.metadata().all_variables().count();
    let ddx = src.define(&expr("ddx(f)")).unwrap();
    assert_eq!(ddx.units(), Some("K m-1"));
    // An unnamed one-liner is named after itself.
    assert_eq!(ddx.name, "ddx_f");
    let grad = src
        .define(&DerivedSpec {
            name: String::new(),
            op: Op::Gradient {
                var: "/f".into(),
                axes: lonlat(),
                y: false,
                accuracy: 2,
            },
        })
        .unwrap();
    assert!(rel_err(&read_all(&src, &ddx.path), &read_all(&src, &grad.path)) < 1e-6);
    // The accuracy applies to every derivative in the expression.
    let mut four = expr("ddx(f)");
    if let Op::Expr { accuracy, .. } = &mut four.op {
        *accuracy = 4;
    }
    let ddx4 = src.define(&four).unwrap();
    let grad4 = src
        .define(&DerivedSpec {
            name: String::new(),
            op: Op::Gradient {
                var: "/f".into(),
                axes: lonlat(),
                y: false,
                accuracy: 4,
            },
        })
        .unwrap();
    let (a4, a2) = (read_all(&src, &ddx4.path), read_all(&src, &ddx.path));
    assert!(rel_err(&a4, &read_all(&src, &grad4.path)) < 1e-6);
    assert!(rel_err(&a4, &a2) > 1e-6, "4th order differs from 2nd");
    if let Op::Expr { accuracy, .. } = &mut four.op {
        *accuracy = 3;
    }
    assert!(src.define(&four).is_err());
    src.remove(&ddx4.path).unwrap();
    src.remove(&grad4.path).unwrap();
    // ∇² of a degree-1 spherical harmonic is −2/a² times itself.
    let lap = src
        .define(&expr("laplacian(f) * 6371229**2 / 2 + f"))
        .unwrap();
    let got = read_all(&src, &lap.path);
    let scale = 1.0;
    let err = got
        .iter()
        .zip(g.field(|_, _, p| p.abs()))
        .filter(|(_, p)| *p < 70f64.to_radians())
        .map(|(x, _)| x.abs())
        .fold(0.0, f64::max)
        / scale;
    assert!(err < 2e-2, "{err}");
    // A derivative of an expression, and the vorticity.
    let z = src
        .define(&expr("vort(u * 2, v * 2) - 2 * vort(u, v)"))
        .unwrap();
    assert!(read_all(&src, &z.path).iter().all(|x| x.abs() < 1e-12));
    // Removing an expression removes its hidden helpers.
    for p in [&ddx.path, &lap.path, &z.path, &grad.path] {
        src.remove(p).unwrap();
    }
    assert_eq!(src.metadata().all_variables().count(), before);
    assert!(src.specs().is_empty());
}

#[test]
fn expressions_reduce_over_ranges() {
    let g = Grid::new(10.0);
    let src = g.source(vec![(
        "t",
        "K",
        g.field(|t, l, p| 280.0 + t + 10.0 * l.sin() * p.cos()),
    )]);
    let anom = src.define(&expr("t - mean(t, time)")).unwrap();
    let a = read_all(&src, &anom.path);
    for (k, v) in a.iter().enumerate() {
        let t = (k / (g.ny * g.nx)) as f64;
        assert!((v - (t - 1.5)).abs() < 1e-4, "{v}");
    }
    assert_eq!(anom.shape(), vec![g.nt, g.ny, g.nx]);
    let rng = src.define(&expr("max(t, time) - min(t, time)")).unwrap();
    assert_eq!(rng.shape(), vec![g.ny, g.nx]);
    assert!(
        read_all(&src, &rng.path)
            .iter()
            .all(|x| (x - 3.0).abs() < 1e-4)
    );
    // Days 1 and 2 (2000-01-02 and 2000-01-03): t = 281 + …, 282 + ….
    let s = src
        .define(&expr(
            "sum(t, time, \"2000-01-02\", \"2000-01-03\") - 2 * mean(t, time, 1, 2)",
        ))
        .unwrap();
    assert!(read_all(&src, &s.path).iter().all(|x| x.abs() < 1e-3));
    let sd = src.define(&expr("std(t, t)")).unwrap();
    let want = (1.25f64).sqrt(); // std of 0, 1, 2, 3
    assert!(
        read_all(&src, &sd.path)
            .iter()
            .all(|x| (x - want).abs() < 1e-4)
    );
    // ∫ cos φ dy from −80° to 80° = 2 a sin 80°.
    let i = src
        .define(&expr("integrate(cos(lat) + 0 * t / t, lat)"))
        .unwrap();
    assert_eq!(i.units(), Some("m"));
    let want = 2.0 * A * 80f64.to_radians().sin();
    for x in read_all(&src, &i.path) {
        assert!((x - want).abs() / want < 1e-2, "{x} {want}");
    }
    let e = src
        .define(&expr("mean(t, time, \"1990\", \"1991\")"))
        .unwrap_err()
        .to_string();
    assert!(e.contains("no time"), "{e}");
}

#[test]
fn expressions_ask_before_aligning_grids() {
    let coarse = Grid::new(4.0);
    let fine = Grid::new(2.0);
    let lat = |_: f64, _: f64, p: f64| p.to_degrees();
    let other: firstlook_core::SharedSource = Arc::new(fine.mem(vec![("g", "K", fine.field(lat))]));
    let resolver: firstlook_core::analysis::Resolver = Arc::new(move |f: &str| {
        if f == "fine.nc" {
            Ok(other.clone())
        } else {
            Err(firstlook_core::Error::Other(format!("no {f}")))
        }
    });
    let src = DerivedSource::new(
        Arc::new(coarse.mem(vec![("g", "K", coarse.field(lat))])),
        new_block_cache(64 << 20),
        Some(resolver),
    );
    let text = "g - \"fine.nc\":g";
    let e = src.define(&expr(text)).unwrap_err().to_string();
    let (shown, mism) = expr::parse_mismatch(&e).expect(&e);
    assert!(shown.contains("lat") && shown.contains("lon"), "{shown}");
    let align: Vec<AlignDim> = mism
        .iter()
        .map(|m| AlignDim {
            dim: m.dim.clone(),
            how: AlignHow::Linear,
        })
        .collect();
    let d = src
        .define(&DerivedSpec {
            name: "diff".into(),
            op: Op::Expr {
                src: text.into(),
                units: None,
                align,
                accuracy: 2,
                axes: Default::default(),
            },
        })
        .unwrap();
    assert_eq!(d.shape(), vec![coarse.nt, coarse.ny, coarse.nx]);
    let v = read_all(&src, &d.path);
    assert!(v.iter().all(|x| x.abs() < 1e-4), "{:?}", &v[..10]);
    // The other way round: the coarse field interpolated onto the fine grid
    // (a sub-expression, then a derivative of it).
    let e = src
        .define(&expr("ddy(\"fine.nc\":g)"))
        .unwrap_err()
        .to_string();
    assert!(e.contains("this file"), "{e}");
}

#[test]
fn redefining_updates_dependents_or_restores() {
    let g = Grid::new(10.0);
    let src = g.source(vec![(
        "u",
        "m s-1",
        g.field(|t, l, p| (t + 1.0) * p.cos() * l.sin()),
    )]);
    let u = g.field(|t, l, p| (t + 1.0) * p.cos() * l.sin());
    let a = src.define(&expr("a = u * 2")).unwrap();
    let b = src.define(&expr("b = a + 1")).unwrap();
    let mean = src.define(&expr("m = mean(a, time)")).unwrap();
    let scaled = |k: f64, c: f64| u.iter().map(|x| x * k + c).collect::<Vec<_>>();
    assert!(rel_err(&read_all(&src, &b.path), &scaled(2.0, 1.0)) < 1e-6);
    // The variable keeps its name and path; b follows it.
    let (a2, changed) = src.redefine(&a.path, &expr("u * 3")).unwrap();
    assert_eq!(a2.path, a.path);
    assert!(changed.contains(&b.path) && changed.contains(&mean.path));
    assert!(rel_err(&read_all(&src, &a.path), &scaled(3.0, 0.0)) < 1e-6);
    assert!(rel_err(&read_all(&src, &b.path), &scaled(3.0, 1.0)) < 1e-6);
    assert_eq!(read_all(&src, &mean.path).len(), g.ny * g.nx);
    // A change b cannot follow (a no longer exists by that name), and a
    // broken formula: nothing changes.
    for bad in [
        DerivedSpec {
            name: "renamed".into(),
            op: Op::Expr {
                src: "u".into(),
                units: None,
                align: vec![],
                accuracy: 2,
                axes: Default::default(),
            },
        },
        expr("u +* 2"),
    ] {
        assert!(src.redefine(&a.path, &bad).is_err());
        assert!(rel_err(&read_all(&src, &b.path), &scaled(3.0, 1.0)) < 1e-6);
        let names: Vec<String> = src.specs().into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["a", "b", "m"]);
    }
    // The last variable can be renamed.
    let (m2, _) = src
        .redefine(
            &mean.path,
            &DerivedSpec {
                name: "m_max".into(),
                op: Op::Expr {
                    src: "max(a, time)".into(),
                    units: None,
                    align: vec![],
                    accuracy: 2,
                    axes: Default::default(),
                },
            },
        )
        .unwrap();
    assert_eq!(m2.name, "m_max");
    assert!(src.metadata().variable(&mean.path).is_none());
    // A saved view replays the specs on a fresh file: the same variables.
    let fresh = g.source(vec![(
        "u",
        "m s-1",
        g.field(|t, l, p| (t + 1.0) * p.cos() * l.sin()),
    )]);
    for s in src.specs() {
        fresh.define(&s).unwrap();
    }
    for p in [&a.path, &b.path, &m2.path] {
        assert_eq!(read_all(&src, p), read_all(&fresh, p), "{p}");
    }
}

#[test]
fn longitude_ranges_wrap_eastward() {
    let g = Grid::new(10.0);
    let src = g.source(vec![(
        "u",
        "m s-1",
        g.field(|t, l, p| (t + 1.0) * p.cos() * l.sin()),
    )]);
    let first = |e: &str| {
        let v = src.define(&expr(e)).unwrap();
        let x = read_all(&src, &v.path)[0];
        src.remove(&v.path).unwrap();
        x
    };
    let c = |d: f64| d.to_radians().cos();
    // 350, 0 and 10 degrees: across the seam of a 0..360 grid.
    let seam = (c(350.0) + c(0.0) + c(10.0)) / 3.0;
    assert!((first("mean(cos(lon) + 0*u, lon, 350, 10)") - seam).abs() < 1e-6);
    assert!((first("mean(cos(lon) + 0*u, lon, -10, 10)") - seam).abs() < 1e-6);
    // The other way round is the rest of the circle.
    let rest: f64 = (1..=35).map(|k| c(10.0 * k as f64)).sum::<f64>() / 35.0;
    assert!((first("mean(cos(lon) + 0*u, lon, 10, 350)") - rest).abs() < 1e-6);
    // Latitude does not wrap: the order of the bounds does not matter.
    assert_eq!(
        first("mean(u, lat, -30, 30)"),
        first("mean(u, lat, 30, -30)")
    );
}

#[test]
fn an_edited_variable_cannot_use_itself() {
    let g = Grid::new(10.0);
    let src = g.source(vec![("u", "m s-1", g.field(|_, l, _| l.cos()))]);
    let a = src.define(&expr("a = u * 2")).unwrap();
    let e = src
        .redefine(
            &a.path,
            &DerivedSpec {
                name: String::new(),
                op: Op::Mean {
                    var: a.path.clone(),
                    dim: "time".into(),
                    range: None,
                },
            },
        )
        .unwrap_err()
        .to_string();
    assert!(e.contains("cannot be defined from itself"), "{e}");
    assert!(src.metadata().variable(&a.path).is_some());
}

#[test]
fn an_expression_renamed_in_its_text_takes_the_new_name() {
    let g = Grid::new(10.0);
    let src = g.source(vec![("t", "K", g.field(|t, _, _| t))]);
    let a = src.define(&expr("a = t * 2")).unwrap();
    let other = src.define(&expr("other = t + 1")).unwrap();
    let user = src.define(&expr("user = a / 2")).unwrap();
    let user2 = src.define(&expr("user2 = mean(user, time)")).unwrap();
    // Only it and what reads it change (not `other`, defined after it).
    let (_, changed) = src.redefine(&a.path, &expr("a = t * 5")).unwrap();
    assert_eq!(
        changed,
        vec![a.path.clone(), user.path.clone(), user2.path.clone()]
    );
    for p in [&user2.path, &user.path, &other.path] {
        src.remove(p).unwrap();
    }
    let (b, changed) = src.redefine(&a.path, &expr("b = t * 3")).unwrap();
    assert_eq!(b.name, "b");
    assert_eq!(changed, vec![a.path.clone(), b.path.clone()]);
    assert!(src.metadata().variable(&a.path).is_none());
    // Without a name of its own, an edit keeps the old one.
    let (c, _) = src.redefine(&b.path, &expr("t * 4")).unwrap();
    assert_eq!(c.name, "b");
}

/// A (z, y, x) box whose y has one point, as many models write a 2-D x–z
/// run. f = x² + 3z, u = x·z, w = z².
fn one_point_y(dims: [&str; 3]) -> DerivedSource {
    let (nz, ny, nx) = (5, 1, 7);
    let mut f = vec![];
    let mut u = vec![];
    let mut w = vec![];
    for k in 0..nz {
        for i in 0..nx {
            let (z, x) = (k as f64 * 2.0, i as f64 * 0.5);
            f.push(x * x + 3.0 * z);
            u.push(x * z);
            w.push(z * z);
        }
    }
    let shape = vec![(dims[0], nz), (dims[1], ny), (dims[2], nx)];
    let m = |n: usize, step: f64| (0..n).map(|i| i as f64 * step).collect::<Vec<_>>();
    let mem = MemSource::new(
        "slab",
        vec![
            (
                dims[0],
                vec![(dims[0], nz)],
                vec![("units", s("m"))],
                m(nz, 2.0),
            ),
            (
                dims[1],
                vec![(dims[1], ny)],
                vec![("units", s("m"))],
                m(ny, 1.0),
            ),
            (
                dims[2],
                vec![(dims[2], nx)],
                vec![("units", s("m"))],
                m(nx, 0.5),
            ),
            ("f", shape.clone(), vec![], f),
            ("u", shape.clone(), vec![], u),
            ("w", shape, vec![], w),
        ],
    );
    DerivedSource::new(Arc::new(mem), new_block_cache(1 << 20), None)
}

fn with_axes(src: &str, axes: AxisMap) -> DerivedSpec {
    let mut e = expr(src);
    if let Op::Expr { axes: a, .. } = &mut e.op {
        *a = axes;
    }
    e
}

/// Values of f at (z index, x index) of a one-point-y box.
fn at_zx(src: &DerivedSource, path: &str) -> Vec<Vec<f64>> {
    read_all(src, path).chunks(7).map(|c| c.to_vec()).collect()
}

#[test]
fn a_one_point_dimension_is_left_out() {
    for dims in [["z", "y", "x"], ["a", "b", "c"]] {
        let src = one_point_y(dims);
        // ddx along x, ddz along z (named); y has one point.
        let v = src.define(&expr("ddx(f)")).unwrap();
        for row in at_zx(&src, &v.path) {
            for (i, d) in row.iter().enumerate() {
                assert!((d - 2.0 * i as f64 * 0.5).abs() < 1e-9, "{dims:?} ddx {d}");
            }
        }
        let e = src.define(&expr("ddy(f)")).unwrap_err().to_string();
        assert!(e.contains("no y dimension"), "{e}");
        // gradmag = |ddx|, laplacian = d²f/dx² = 2, div(u, w) = du/dx = z.
        let g = src.define(&expr("gradmag(f)")).unwrap();
        for row in at_zx(&src, &g.path) {
            for (i, d) in row.iter().enumerate() {
                assert!((d - i as f64).abs() < 1e-9, "{dims:?} gradmag {d}");
            }
        }
        let l = src.define(&expr("laplacian(f)")).unwrap();
        for x in read_all(&src, &l.path) {
            assert!((x - 2.0).abs() < 1e-9, "{dims:?} laplacian {x}");
        }
        let dv = src.define(&expr("div(u, w)")).unwrap();
        for (k, row) in at_zx(&src, &dv.path).iter().enumerate() {
            for d in row {
                assert!((d - k as f64 * 2.0).abs() < 1e-9, "{dims:?} div {d}");
            }
        }
    }
    let src = one_point_y(["z", "y", "x"]);
    let v = src.define(&expr("ddz(f)")).unwrap();
    for x in read_all(&src, &v.path) {
        assert!((x - 3.0).abs() < 1e-9, "ddz {x}");
    }
    let e = src.define(&expr("d(f, y)")).unwrap_err().to_string();
    assert!(e.contains("one point"), "{e}");
}

#[test]
fn chosen_dimensions_drive_the_derivatives() {
    let src = one_point_y(["z", "y", "x"]);
    // An x–z plane: y is z.
    let xz = AxisMap {
        y: Pick::Dim("z".into()),
        ..Default::default()
    };
    let v = src.define(&with_axes("ddy(f)", xz.clone())).unwrap();
    for x in read_all(&src, &v.path) {
        assert!((x - 3.0).abs() < 1e-9, "ddy {x}");
    }
    // ∇²f = 2 + 0; vort(u, w) = dw/dx − du/dy = 0 − x; div = du/dx + dw/dz = z + 2z.
    let l = src.define(&with_axes("laplacian(f)", xz.clone())).unwrap();
    for x in read_all(&src, &l.path) {
        assert!((x - 2.0).abs() < 1e-9, "laplacian {x}");
    }
    let vo = src.define(&with_axes("vort(u, w)", xz.clone())).unwrap();
    for row in at_zx(&src, &vo.path) {
        for (i, d) in row.iter().enumerate() {
            assert!((d + i as f64 * 0.5).abs() < 1e-9, "vort {d}");
        }
    }
    let dv = src.define(&with_axes("div(u, w)", xz.clone())).unwrap();
    for (k, row) in at_zx(&src, &dv.path).iter().enumerate() {
        for d in row {
            assert!((d - 3.0 * k as f64 * 2.0).abs() < 1e-9, "div {d}");
        }
    }
    // d(f, x) and ddx follow the choice too; none leaves a direction out.
    let swap = AxisMap {
        x: Pick::Dim("z".into()),
        z: Pick::Dim("x".into()),
        ..Default::default()
    };
    for f in ["ddx(f)", "d(f, x)"] {
        let v = src.define(&with_axes(f, swap.clone())).unwrap();
        for x in read_all(&src, &v.path) {
            assert!((x - 3.0).abs() < 1e-9, "{f} {x}");
        }
    }
    let v = src.define(&with_axes("ddz(f)", swap.clone())).unwrap();
    for row in at_zx(&src, &v.path) {
        for (i, d) in row.iter().enumerate() {
            assert!((d - i as f64).abs() < 1e-9, "ddz {d}");
        }
    }
    let off = AxisMap {
        x: Pick::Off,
        ..Default::default()
    };
    let e = src
        .define(&with_axes("gradmag(f)", off.clone()))
        .unwrap_err()
        .to_string();
    assert!(e.contains("no x or y"), "{e}");
    let e = src
        .define(&with_axes("ddx(f)", off))
        .unwrap_err()
        .to_string();
    assert!(e.contains("no x"), "{e}");
}

#[test]
fn cell_paths_pick_the_listed_cells_with_their_distances() {
    // f(t, lev, cell) = 100 t + 10 lev + cell on a 6-cell mesh.
    let (nt, nl, nc) = (2, 3, 6);
    let mut f = vec![];
    for t in 0..nt {
        for l in 0..nl {
            for c in 0..nc {
                f.push((100 * t + 10 * l + c) as f64);
            }
        }
    }
    let r = |n: usize| (0..n).map(|i| i as f64).collect::<Vec<_>>();
    let mem = MemSource::new(
        "mesh",
        vec![
            (
                "time",
                vec![("time", nt)],
                vec![("units", s("days since 2000-01-01"))],
                r(nt),
            ),
            ("lev", vec![("lev", nl)], vec![("units", s("m"))], r(nl)),
            (
                "f",
                vec![("time", nt), ("lev", nl), ("nCells", nc)],
                vec![("units", s("K"))],
                f,
            ),
        ],
    );
    let src = DerivedSource::new(Arc::new(mem), new_block_cache(1 << 20), None);
    let cells = vec![vec![4], vec![1], vec![5]];
    let v = src
        .define(&DerivedSpec {
            name: String::new(),
            op: Op::CellPath {
                var: "/f".into(),
                dims: vec!["nCells".into()],
                cells,
                km: vec![0.0, 120.0, 250.0],
                ends: [[10.0, -5.0], [20.0, 5.0]],
            },
        })
        .unwrap();
    // (time, lev, points), the points along the last dimension.
    assert_eq!(v.shape(), vec![nt, nl, 3]);
    assert_eq!(v.units(), Some("K"));
    let got = read_all(&src, &v.path);
    let mut want = vec![];
    for t in 0..nt {
        for l in 0..nl {
            for c in [4, 1, 5] {
                want.push((100 * t + 10 * l + c) as f64);
            }
        }
    }
    assert_eq!(got, want);
    // A part of it: the second level, last two points.
    let part = src
        .read_f64(
            &v.path,
            &Hyperslab(vec![
                DimSlice {
                    start: 1,
                    count: 1,
                    stride: 1,
                },
                DimSlice {
                    start: 1,
                    count: 1,
                    stride: 1,
                },
                DimSlice {
                    start: 1,
                    count: 2,
                    stride: 1,
                },
            ]),
            &CancelToken::new(),
        )
        .unwrap();
    assert_eq!(part.data.to_vec(), vec![111.0, 115.0]);
    // Its distance coordinate.
    let dist = &v.dims[2].name;
    let dpath = src
        .metadata()
        .all_variables()
        .find(|x| x.name == *dist)
        .map(|x| x.path.clone())
        .unwrap();
    assert_eq!(read_all(&src, &dpath), vec![0.0, 120.0, 250.0]);
    // A cell outside the mesh is refused.
    let bad = src.define(&DerivedSpec {
        name: String::new(),
        op: Op::CellPath {
            var: "/f".into(),
            dims: vec!["nCells".into()],
            cells: vec![vec![9]],
            km: vec![0.0],
            ends: [[0.0, 0.0], [1.0, 1.0]],
        },
    });
    assert!(bad.is_err());
}
