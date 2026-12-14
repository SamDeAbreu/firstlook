//! End-to-end tests of the real `firstlook agent --stdio` binary through the
//! remote client, over a simulated slow link (25 ms each way).

use firstlook_core::coords::{read_decoded_f32, read_display_f32};
use firstlook_core::open::open_path;
use firstlook_core::series::{area_mean_series, point_series};
use firstlook_core::tiles::{PlaneKey, TileKey, get_tile, new_block_cache};
use firstlook_core::{CancelToken, DataSource, DimSlice, Error, Hyperslab};
use firstlook_remote::transport::{ChildTransport, Delay, delayed_reader, delayed_writer};
use firstlook_remote::{RemoteHost, Session};
use std::sync::Arc;
use std::time::{Duration, Instant};

const ONE_WAY: Duration = Duration::from_millis(25);
/// A slow link for timing checks, so that what they tell apart differs by
/// seconds, not milliseconds a busy CI machine (macOS especially) can eat.
const SLOW: Duration = Duration::from_millis(250);

fn data_dir() -> String {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/data")
        .canonicalize()
        .map(|p| firstlook_core::open::simplify_path(&p))
        .unwrap()
        .to_string_lossy()
        .into_owned()
}

fn connect(delay: bool) -> (Arc<Session>, Agent) {
    connect_with(delay.then_some(ONE_WAY))
}

fn connect_with(one_way: Option<Duration>) -> (Arc<Session>, Agent) {
    // The agent keeps overview tiles in a cache of this run, not the user's.
    static CACHE: std::sync::Once = std::sync::Once::new();
    CACHE.call_once(|| {
        let dir = std::env::temp_dir().join(format!("fl-agent-cache-{}", std::process::id()));
        // SAFETY: set once, before the first agent is spawned.
        unsafe { std::env::set_var("FIRSTLOOK_CACHE_DIR", dir) }
    });
    let t = ChildTransport::spawn(
        env!("CARGO_BIN_EXE_firstlook"),
        &["agent".into(), "--stdio".into()],
    )
    .expect("spawn agent");
    let (child, stdout, stdin, stderr) = (t.child, t.stdout, t.stdin, t.stderr);
    let (r, w): (
        Box<dyn std::io::Read + Send>,
        Box<dyn std::io::Write + Send>,
    ) = if let Some(one_way) = one_way {
        let d = Delay {
            one_way,
            bytes_per_sec: 0.0,
        };
        (delayed_reader(stdout, d), delayed_writer(stdin, d))
    } else {
        (Box::new(stdout), Box::new(stdin))
    };
    let s = Session::start(r, w, Duration::from_secs(10)).expect("handshake");
    (
        s,
        Agent {
            child,
            _stderr: stderr,
        },
    )
}

struct Agent {
    child: std::process::Child,
    _stderr: firstlook_remote::transport::StderrLog,
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn handshake_list_and_ping() {
    let (s, _t) = connect(true);
    assert_eq!(s.info.version, firstlook_core::VERSION);
    assert!(s.info.cpus >= 1);
    let host = RemoteHost::new("test");
    host.set_session(s.clone());
    let (path, entries) = host.list_dir(&data_dir()).unwrap();
    assert!(path.replace('\\', "/").ends_with("tests/data"), "{path}");
    let nc = entries
        .iter()
        .find(|e| e.name == "cf_basic.nc")
        .expect("listed");
    assert!(nc.data_file && !nc.is_dir && nc.size > 0);
    let rtt = s.ping().unwrap();
    assert!(rtt >= 2 * ONE_WAY, "{rtt:?}");
    // Generous: shared CI machines (macOS especially) stall threads.
    assert!(rtt < 2 * ONE_WAY + Duration::from_millis(500), "{rtt:?}");
    assert!(host.list_dir("/definitely/not/here").is_err());
}

#[test]
fn remote_reads_match_local() {
    let (s, _t) = connect(true);
    let host = RemoteHost::new("test");
    host.set_session(s);
    let path = format!("{}/cf_basic.nc", data_dir());
    let remote = host.open(&path).unwrap();
    let local = open_path(std::path::Path::new(&path)).unwrap();
    assert_eq!(remote.metadata().root, local.metadata().root);
    assert!(remote.is_remote() && !local.is_remote());

    let var = local.metadata().variable("/sst").unwrap().clone();
    let slab = Hyperslab(vec![
        DimSlice::index(1),
        DimSlice::full(18),
        DimSlice::strided(0, 36, 2),
    ]);
    let a = read_decoded_f32(remote.as_ref(), &var, &slab, &CancelToken::new()).unwrap();
    let b = read_decoded_f32(local.as_ref(), &var, &slab, &CancelToken::new()).unwrap();
    assert_eq!(a.shape, b.shape);
    assert!(
        a.data
            .iter()
            .zip(b.data.iter())
            .all(|(x, y)| x.to_bits() == y.to_bits())
    );

    // Values for display come as half floats over their own range: within
    // 1/2048 of it, and NaN where the data is missing.
    let d = read_display_f32(remote.as_ref(), &var, &slab, &CancelToken::new()).unwrap();
    assert_eq!(d.shape, b.shape);
    let (lo, hi) = b
        .data
        .iter()
        .filter(|v| v.is_finite())
        .fold((f32::MAX, f32::MIN), |(l, h), &v| (l.min(v), h.max(v)));
    for (x, y) in d.data.iter().zip(b.data.iter()) {
        assert_eq!(x.is_nan(), y.is_nan());
        if y.is_finite() {
            assert!((x - y).abs() <= (hi - lo) / 2048.0, "{y} came back as {x}");
        }
    }
    // Local files are read exactly.
    let e = read_display_f32(local.as_ref(), &var, &slab, &CancelToken::new()).unwrap();
    assert!(
        e.data
            .iter()
            .zip(b.data.iter())
            .all(|(x, y)| x.to_bits() == y.to_bits())
    );

    // Tiles computed on the agent equal local ones.
    let ops = remote.server_ops().expect("remote computes tiles");
    let key = TileKey {
        plane: PlaneKey {
            source: remote.uid(),
            var: "/sst".into(),
            x_dim: 2,
            y_dim: 1,
            fixed: vec![0, 0, 0],
        },
        level: 1,
        tx: 0,
        ty: 0,
    };
    let rt = ops.tile(&var, &key, &CancelToken::new()).unwrap();
    let lt = get_tile(
        local.as_ref(),
        &new_block_cache(1 << 26),
        &var,
        &TileKey {
            plane: PlaneKey {
                source: local.uid(),
                ..key.plane.clone()
            },
            ..key.clone()
        },
        &CancelToken::new(),
    )
    .unwrap();
    assert_eq!((rt.w, rt.h, rt.factor), (lt.w, lt.h, lt.factor));
    // Above level 0, means travel as 16 bits over the tile's range; the
    // stats stay exact.
    let tol = (lt.stats.max - lt.stats.min) / 131068.0 * 1.01;
    assert!(
        rt.data
            .iter()
            .zip(lt.data.iter())
            .all(|(x, y)| (x.is_nan() && y.is_nan()) || (x - y).abs() <= tol)
    );
    assert_eq!(rt.stats, lt.stats);
    // Level 0 is exact.
    let key0 = TileKey {
        level: 0,
        ..key.clone()
    };
    let rt0 = ops.tile(&var, &key0, &CancelToken::new()).unwrap();
    let lt0 = get_tile(
        local.as_ref(),
        &new_block_cache(1 << 26),
        &var,
        &TileKey {
            plane: PlaneKey {
                source: local.uid(),
                ..key0.plane.clone()
            },
            ..key0.clone()
        },
        &CancelToken::new(),
    )
    .unwrap();
    assert!(
        rt0.data
            .iter()
            .zip(lt0.data.iter())
            .all(|(x, y)| x.to_bits() == y.to_bits())
    );

    // Series.
    let rs = ops
        .point_series(&var, 0, &[0, 3, 4], &CancelToken::new(), &|_| {})
        .unwrap();
    let ls = point_series(
        local.as_ref(),
        &var,
        0,
        &[0, 3, 4],
        &CancelToken::new(),
        &|_| {},
    )
    .unwrap();
    assert_eq!(rs, ls);
    let ra = ops
        .area_series(
            &var,
            0,
            (2, 10, 14),
            (1, 2, 4),
            &[0, 0, 0],
            Some(&[1.0, 2.0]),
            &CancelToken::new(),
            &|_| {},
        )
        .unwrap();
    let la = area_mean_series(
        local.as_ref(),
        &var,
        0,
        (2, 10, 14),
        (1, 2, 4),
        &[0, 0, 0],
        Some(&[1.0, 2.0]),
        &CancelToken::new(),
        &|_| {},
    )
    .unwrap();
    assert_eq!(ra, la);

    // Strings and errors.
    let classic = host.open(&format!("{}/classic.nc", data_dir())).unwrap();
    assert_eq!(classic.read_strings("/station_name").unwrap()[2], "CHARLIE");
    assert!(
        remote
            .read_f32("/nope", &Hyperslab(vec![]), &CancelToken::new())
            .is_err()
    );
    assert!(host.open("/no/such/file.nc").is_err());
}

#[test]
fn requests_overlap_on_a_slow_link() {
    let (s, _t) = connect_with(Some(SLOW));
    let host = RemoteHost::new("test");
    host.set_session(s);
    let src = host.open(&format!("{}/cf_basic.nc", data_dir())).unwrap();
    let var = src.metadata().variable("/sst").unwrap().clone();
    let t0 = Instant::now();
    std::thread::scope(|sc| {
        for t in 0..8 {
            let src = src.clone();
            let var = var.clone();
            sc.spawn(move || {
                let key = TileKey {
                    plane: PlaneKey {
                        source: 0,
                        var: "/sst".into(),
                        x_dim: 2,
                        y_dim: 1,
                        fixed: vec![t % 4, 0, 0],
                    },
                    level: 0,
                    tx: 0,
                    ty: 0,
                };
                src.server_ops()
                    .unwrap()
                    .tile(&var, &key, &CancelToken::new())
                    .unwrap();
            });
        }
    });
    // Eight sequential round trips would take at least 16 × SLOW (4 s);
    // overlapping ones take about one.
    assert!(t0.elapsed() < 8 * SLOW, "{:?}", t0.elapsed());
}

#[test]
fn cancel_returns_at_once() {
    // A reply takes at least 2 × SLOW, so it can't be mistaken for a prompt
    // cancel.
    let (s, _t) = connect_with(Some(SLOW));
    let host = RemoteHost::new("test");
    host.set_session(s.clone());
    let src = host.open(&format!("{}/cf_basic.nc", data_dir())).unwrap();
    let cancel = CancelToken::new();
    let c2 = cancel.clone();
    let cancelled_at = std::sync::Arc::new(std::sync::Mutex::new(None::<Instant>));
    let at = cancelled_at.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(10));
        *at.lock().unwrap() = Some(Instant::now());
        c2.cancel();
    });
    let r = src.read_f32("/sst", &Hyperslab::full(&[4, 18, 36]), &cancel);
    let done = Instant::now();
    assert!(matches!(r, Err(Error::Cancelled)), "{r:?}");
    // Measured from the cancel (the sleep before it can overshoot on busy
    // machines): the read returns without waiting for the reply, which
    // takes at least a full round trip.
    let after = done - cancelled_at.lock().unwrap().expect("cancelled");
    assert!(after < SLOW, "{after:?}");
    // The session is still usable.
    assert!(s.ping().is_ok());
}

#[test]
fn reconnect_reopens_files() {
    let (s, mut t) = connect(false);
    let host = RemoteHost::new("test");
    host.set_session(s);
    let src = host.open(&format!("{}/cf_basic.nc", data_dir())).unwrap();
    assert!(
        src.read_f32("/lat", &Hyperslab::full(&[18]), &CancelToken::new())
            .is_ok()
    );
    // The agent dies (job ended, network dropped).
    t.child.kill().unwrap();
    let _ = t.child.wait();
    let deadline = Instant::now() + Duration::from_secs(5);
    let err = loop {
        match src.read_f32("/lat", &Hyperslab::full(&[18]), &CancelToken::new()) {
            Err(e) => break e,
            Ok(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            Ok(_) => panic!("still reading after the agent died"),
        }
    };
    assert!(matches!(err, Error::Disconnected(_)), "{err:?}");
    // A new agent: the same source works again.
    let (s2, _t2) = connect(false);
    host.set_session(s2);
    let a = src
        .read_f32("/lat", &Hyperslab::full(&[18]), &CancelToken::new())
        .unwrap();
    assert_eq!(a.data.len(), 18);
}

#[test]
fn derived_variables_are_computed_on_the_agent() {
    use firstlook_core::analysis::{DerivedSource, DerivedSpec, Method, Op, Step};
    let (s, mut t) = connect(true);
    let host = RemoteHost::new("test");
    host.set_session(s);
    let path = format!("{}/cf_basic.nc", data_dir());
    let remote = host.open(&path).unwrap();
    let local = DerivedSource::new(
        open_path(std::path::Path::new(&path)).unwrap(),
        new_block_cache(64 << 20),
        None,
    );
    let spec = DerivedSpec {
        name: String::new(),
        op: Op::Derivative {
            var: "/sst".into(),
            steps: vec![Step {
                dim: "lon".into(),
                order: 1,
            }],
            method: Method::FiniteDifference,
            accuracy: 4,
        },
    };
    let rv = remote.define(&spec).unwrap();
    let lv = local.define(&spec).unwrap();
    assert_eq!(rv, lv);
    assert_eq!(rv.units(), Some("degC m-1"));
    assert!(remote.metadata().variable(&rv.path).is_some());

    // Tiles of the derived variable, computed remotely, equal local ones.
    let key = TileKey {
        plane: PlaneKey {
            source: remote.uid(),
            var: rv.path.clone(),
            x_dim: 2,
            y_dim: 1,
            fixed: vec![2, 0, 0],
        },
        level: 0,
        tx: 0,
        ty: 0,
    };
    let rt = remote
        .server_ops()
        .unwrap()
        .tile(&rv, &key, &CancelToken::new())
        .unwrap();
    let mut lkey = key.clone();
    lkey.plane.source = local.uid();
    let lt = get_tile(
        &local,
        &new_block_cache(16 << 20),
        &lv,
        &lkey,
        &CancelToken::new(),
    )
    .unwrap();
    assert!(
        rt.data
            .iter()
            .zip(lt.data.iter())
            .all(|(a, b)| a.to_bits() == b.to_bits())
    );
    assert!(rt.data.iter().any(|v| v.is_finite() && *v != 0.0));

    // An expression with a derivative and a reduction: hidden helpers are
    // defined on the agent too, and the values match local ones.
    let expr = DerivedSpec {
        name: String::new(),
        op: Op::Expr {
            src: "g = ddx(sst) * 1e5\nwhere(lat > 0, g, -g) + (sst - mean(sst, time)) ** 2".into(),
            units: None,
            align: vec![],
            accuracy: 2,
            axes: Default::default(),
        },
    };
    let rv = remote.define(&expr).unwrap();
    let lv = local.define(&expr).unwrap();
    assert_eq!(rv, lv);
    let slab = Hyperslab(vec![
        DimSlice::index(1),
        DimSlice::full(18),
        DimSlice::full(36),
    ]);
    let r = remote
        .read_f32(&rv.path, &slab, &CancelToken::new())
        .unwrap();
    let l = local
        .read_f32(&lv.path, &slab, &CancelToken::new())
        .unwrap();
    assert!(
        r.data
            .iter()
            .zip(l.data.iter())
            .all(|(a, b)| a.to_bits() == b.to_bits())
    );
    assert!(r.data.iter().any(|v| v.is_finite() && *v != 0.0));

    // Editing it on the agent: same path, new values, a variable defined
    // from it follows, and the metadata the client holds is updated.
    let follow = DerivedSpec {
        name: "follow".into(),
        op: Op::Expr {
            src: format!("{} + 1", rv.name),
            units: None,
            align: vec![],
            accuracy: 2,
            axes: Default::default(),
        },
    };
    let rf = remote.define(&follow).unwrap();
    local.define(&follow).unwrap();
    let edit = DerivedSpec {
        name: String::new(),
        op: Op::Expr {
            src: "sst * 2".into(),
            units: Some("twice".into()),
            align: vec![],
            accuracy: 2,
            axes: Default::default(),
        },
    };
    let (rv2, changed) = remote.redefine(&rv.path, &edit).unwrap();
    let (lv2, _) = local.redefine(&lv.path, &edit).unwrap();
    assert_eq!(rv2, lv2);
    assert_eq!(rv2.path, rv.path);
    assert!(changed.contains(&rf.path));
    assert_eq!(
        remote.metadata().variable(&rv.path).and_then(|v| v.units()),
        Some("twice")
    );
    for p in [&rv.path, &rf.path] {
        let r = remote.read_f32(p, &slab, &CancelToken::new()).unwrap();
        let l = local.read_f32(p, &slab, &CancelToken::new()).unwrap();
        assert!(
            r.data
                .iter()
                .zip(l.data.iter())
                .all(|(a, b)| a.to_bits() == b.to_bits())
        );
    }
    assert!(remote.derived_specs().iter().any(|s| s.op == edit.op));
    remote.remove_derived(&rf.path).unwrap();
    local.remove(&rf.path).unwrap();
    // Renaming it (nothing uses it now): the old path is gone, the new one
    // reads, and the connection carries on.
    let renamed = DerivedSpec {
        name: "renamed".into(),
        op: edit.op.clone(),
    };
    let (rn, _) = remote.redefine(&rv.path, &renamed).unwrap();
    assert_eq!(rn.name, "renamed");
    assert!(remote.metadata().variable(&rv.path).is_none());
    let r = remote
        .read_f32(&rn.path, &slab, &CancelToken::new())
        .unwrap();
    assert!(r.data.iter().any(|v| v.is_finite()));
    assert!(
        remote
            .read_f32(&rv.path, &slab, &CancelToken::new())
            .is_err()
    );
    remote
        .read_f32("/lat", &Hyperslab::full(&[18]), &CancelToken::new())
        .unwrap();
    // And back, for the reconnect below.
    let back = DerivedSpec {
        name: rv.name.clone(),
        op: edit.op.clone(),
    };
    assert_eq!(remote.redefine(&rn.path, &back).unwrap().0.path, rv.path);

    // Another file by a path relative to this one's folder.
    let beside = DerivedSpec {
        name: "beside".into(),
        op: Op::Expr {
            src: "sst - \"cf_basic.nc\":sst".into(),
            units: None,
            align: vec![],
            accuracy: 2,
            axes: Default::default(),
        },
    };
    let b = remote.define(&beside).unwrap();
    let r = remote
        .read_f32(&b.path, &slab, &CancelToken::new())
        .unwrap();
    assert!(r.data.iter().all(|v| v.is_nan() || *v == 0.0));
    remote.remove_derived(&b.path).unwrap();

    // Errors come back as errors.
    let bad = DerivedSpec {
        name: String::new(),
        op: Op::Derivative {
            var: "/sst".into(),
            steps: vec![Step {
                dim: "lat".into(),
                order: 1,
            }],
            method: Method::Spectral { filter: false },
            accuracy: 2,
        },
    };
    assert!(
        remote
            .define(&bad)
            .unwrap_err()
            .to_string()
            .contains("periodic")
    );

    // Another planet: the agent computes with the radius set here.
    let dx = DerivedSpec {
        name: "dx_planet".into(),
        op: Op::Expr {
            src: "ddx(sst)".into(),
            units: None,
            align: vec![],
            accuracy: 2,
            axes: Default::default(),
        },
    };
    let rdx = remote.define(&dx).unwrap();
    local.define(&dx).unwrap();
    let earth = remote
        .read_f32(&rdx.path, &slab, &CancelToken::new())
        .unwrap();
    remote.set_radius(3_389_500.0).unwrap();
    local.set_radius(3_389_500.0).unwrap();
    assert_eq!(remote.radius(), Some(3_389_500.0));
    let mars = remote
        .read_f32(&rdx.path, &slab, &CancelToken::new())
        .unwrap();
    let want = local
        .read_f32(&rdx.path, &slab, &CancelToken::new())
        .unwrap();
    assert!(
        mars.data
            .iter()
            .zip(want.data.iter())
            .all(|(a, b)| a.to_bits() == b.to_bits())
    );
    let k = earth
        .data
        .iter()
        .zip(mars.data.iter())
        .find(|(e, _)| e.is_finite() && e.abs() > 1e-12)
        .map(|(e, m)| m / e)
        .unwrap();
    assert!((k - 6_371_229.0 / 3_389_500.0).abs() < 1e-4, "{k}");
    assert!(remote.set_radius(-1.0).is_err());

    // After a reconnect the variable is defined again on the new agent.
    t.child.kill().unwrap();
    let _ = t.child.wait();
    std::thread::sleep(Duration::from_millis(200));
    let (s2, _t2) = connect(false);
    host.set_session(s2);
    let slab = Hyperslab(vec![
        DimSlice::index(0),
        DimSlice::full(18),
        DimSlice::full(36),
    ]);
    let a = remote
        .read_f32(&rv.path, &slab, &CancelToken::new())
        .unwrap();
    let b = local
        .read_f32(&lv.path, &slab, &CancelToken::new())
        .unwrap();
    assert!(
        a.data
            .iter()
            .zip(b.data.iter())
            .all(|(x, y)| x.to_bits() == y.to_bits())
    );
    // ... with the radius set again before it.
    let a = remote
        .read_f32(&rdx.path, &slab, &CancelToken::new())
        .unwrap();
    let b = local
        .read_f32(&rdx.path, &slab, &CancelToken::new())
        .unwrap();
    assert!(
        a.data
            .iter()
            .zip(b.data.iter())
            .all(|(x, y)| x.to_bits() == y.to_bits())
    );

    remote.remove_derived(&rv.path).unwrap();
    assert!(remote.metadata().variable(&rv.path).is_none());
}
