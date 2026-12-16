//! Saving a derived variable from a remote dataset: the agent computes it
//! and writes a new file on its machine, reporting progress; the data file
//! and the client's dataset stay as they were. Runs the agent in this process over pipes, on a copy of a
//! fixture.

use firstlook_agent::{Config, serve};
use firstlook_core::analysis::{DerivedSpec, Op};
use firstlook_core::coords::read_decoded_f32;
use firstlook_core::open::open_path;
use firstlook_core::{CancelToken, DataSource, Hyperslab, Variable};
use firstlook_protocol::{AGENT_MARKER, Request};
use firstlook_remote::{RemoteHost, Session};
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

fn copy() -> PathBuf {
    let d = std::env::temp_dir().join(format!("firstlook-agent-save-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let p = d.join("cf_basic.nc");
    std::fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/data/cf_basic.nc"),
        &p,
    )
    .unwrap();
    p.canonicalize().unwrap()
}

fn connect() -> Arc<Session> {
    let (agent_in, client_out) = std::io::pipe().unwrap();
    let (client_in, mut agent_out) = std::io::pipe().unwrap();
    std::thread::spawn(move || {
        agent_out.write_all(AGENT_MARKER).unwrap();
        let cfg = Config {
            cache_bytes: 64 << 20,
            workers: 4,
            ..Config::default()
        };
        serve(agent_in, agent_out, cfg)
    });
    Session::start(
        Box::new(client_in),
        Box::new(client_out),
        Duration::from_secs(10),
    )
    .expect("handshake")
}

fn values(src: &dyn DataSource, v: &Variable) -> Vec<u32> {
    read_decoded_f32(src, v, &Hyperslab::full(&v.shape()), &CancelToken::new())
        .unwrap()
        .data
        .iter()
        .map(|x| x.to_bits())
        .collect()
}

#[test]
fn the_agent_saves_derived_variables_to_new_files() {
    let path = copy();
    let before = std::fs::read(&path).unwrap();
    let s = connect();
    let host = RemoteHost::new("test");
    host.set_session(s.clone());
    let remote = host.open(&path.to_string_lossy()).unwrap();
    let target = remote.save_target().unwrap();
    let dest = target.default_dest("half");
    assert_eq!(
        PathBuf::from(&dest),
        path.parent().unwrap().join("cf_basic_half.nc")
    );
    let var = remote
        .define(&DerivedSpec {
            name: "half".into(),
            op: Op::Expr {
                src: "sst / 2".into(),
                units: None,
                align: vec![],
                accuracy: 2,
                axes: Default::default(),
            },
        })
        .unwrap();
    let want = values(remote.as_ref(), &var);
    let meta = remote.metadata();

    let steps = std::sync::Mutex::new(vec![]);
    let saved = remote
        .save_derived(&var.path, "half", &dest, false, &CancelToken::new(), &|f| {
            steps.lock().unwrap().push(f)
        })
        .unwrap();
    assert!(!steps.lock().unwrap().is_empty(), "no progress reported");
    assert_eq!(saved.file, dest);
    assert!(saved.with.contains(&"lat".to_string()), "{:?}", saved.with);
    // The dataset is as it was.
    let paths = |m: &firstlook_core::DatasetMeta| {
        m.all_variables()
            .map(|v| v.path.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(paths(&remote.metadata()), paths(&meta));
    assert!(remote.derived_specs().iter().any(|s| s.name == "half"));

    // An existing file is kept, and the data file is never replaced.
    let e = remote
        .save_derived(
            &var.path,
            "half",
            &dest,
            false,
            &CancelToken::new(),
            &|_| {},
        )
        .unwrap_err()
        .to_string();
    assert!(e.contains("exists"), "{e}");
    let e = remote
        .save_derived(
            &var.path,
            "half",
            &path.to_string_lossy(),
            true,
            &CancelToken::new(),
            &|_| {},
        )
        .unwrap_err()
        .to_string();
    assert!(e.contains("open in FirstLook"), "{e}");

    // Close the files before the test returns (the agent runs in this
    // process: see large_replies.rs).
    std::mem::forget(remote);
    for h in 0..=4 {
        let _ = s.call(Request::Close { handle: h }, &CancelToken::new());
    }
    assert!(std::fs::read(&path).unwrap() == before);
    let local = open_path(std::path::Path::new(&dest)).unwrap();
    let v = local.metadata().variable("/half").unwrap().clone();
    assert_eq!(values(local.as_ref(), &v), want);
    drop(local);
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

#[test]
fn a_served_folder_is_read_only() {
    let path = copy_named("served");
    let (agent_in, client_out) = std::io::pipe().unwrap();
    let (client_in, mut agent_out) = std::io::pipe().unwrap();
    let roots = firstlook_agent::Roots::new(&[path.parent().unwrap().to_path_buf()]).unwrap();
    std::thread::spawn(move || {
        agent_out.write_all(AGENT_MARKER).unwrap();
        let cfg = Config {
            cache_bytes: 16 << 20,
            workers: 2,
            roots: Some(Arc::new(roots)),
            ..Config::default()
        };
        serve(agent_in, agent_out, cfg)
    });
    let s = Session::start(
        Box::new(client_in),
        Box::new(client_out),
        Duration::from_secs(10),
    )
    .unwrap();
    let host = RemoteHost::new("served");
    host.set_session(s.clone());
    let remote = host.open(&path.to_string_lossy()).unwrap();
    let var = remote
        .define(&DerivedSpec {
            name: "twice".into(),
            op: Op::Expr {
                src: "sst * 2".into(),
                units: None,
                align: vec![],
                accuracy: 2,
                axes: Default::default(),
            },
        })
        .unwrap();
    let e = remote
        .save_derived(
            &var.path,
            "twice_saved",
            &path.with_file_name("t.nc").to_string_lossy(),
            false,
            &CancelToken::new(),
            &|_| {},
        )
        .unwrap_err()
        .to_string();
    assert!(e.contains("reading only"), "{e}");
    std::mem::forget(remote);
    for h in 0..=2 {
        let _ = s.call(Request::Close { handle: h }, &CancelToken::new());
    }
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

fn copy_named(test: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "firstlook-agent-save-{test}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let p = d.join("cf_basic.nc");
    std::fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/data/cf_basic.nc"),
        &p,
    )
    .unwrap();
    p.canonicalize().unwrap()
}
