//! Replies larger than a frame may be: the agent answers with an error and
//! carries on, and the client reads large slabs in pieces. Runs the agent
//! in this process over pipes, with a small frame limit.

use firstlook_agent::{Config, serve};
use firstlook_core::open::open_path;
use firstlook_core::{CancelToken, DataSource, Error, Hyperslab};
use firstlook_protocol::{AGENT_MARKER, Request, Response};
use firstlook_remote::{RemoteHost, Session};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Largest frame the test agent sends.
const LIMIT: usize = 1024;

fn file() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/data/cf_basic.nc")
        .canonicalize()
        .unwrap()
}

fn connect() -> Arc<Session> {
    let (agent_in, client_out) = std::io::pipe().unwrap();
    let (client_in, mut agent_out) = std::io::pipe().unwrap();
    std::thread::spawn(move || {
        agent_out.write_all(AGENT_MARKER).unwrap();
        let cfg = Config {
            cache_bytes: 64 << 20,
            workers: 4,
            max_frame: LIMIT,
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

#[test]
fn large_replies_fail_alone_and_large_reads_come_in_pieces() {
    let s = connect();
    let host = RemoteHost::new("test");
    host.set_session(s.clone());
    let path = file().to_string_lossy().into_owned();
    let remote = host.open(&path).unwrap();
    let local = open_path(&file()).unwrap();
    let var = "/sst";
    let shape = local.metadata().variable(var).unwrap().shape();
    let slab = Hyperslab::full(&shape);
    let cancel = CancelToken::new();

    // One request for the whole variable: its reply is over the limit, so
    // it is an error, and the connection carries on.
    let Response::Opened { handle, .. } = s
        .call(Request::Open { path: path.clone() }, &cancel)
        .unwrap()
    else {
        panic!("not opened")
    };
    let whole = s.call(
        Request::ReadF32 {
            handle,
            var: var.into(),
            slab: slab.clone(),
        },
        &cancel,
    );
    match whole {
        Err(Error::Other(m)) => assert!(m.contains("larger than the protocol allows"), "{m}"),
        Ok(_) => panic!("expected a too-large error, got a reply"),
        Err(e) => panic!("expected a too-large error, got {e}"),
    }
    s.ping().expect("the agent still answers");

    // Through the remote source, in pieces of at most 256 bytes raw.
    host.set_piece_bytes(256);
    let a = remote.read_f32(var, &slab, &cancel).unwrap();
    let b = local.read_f32(var, &slab, &cancel).unwrap();
    assert_eq!(a.shape, b.shape);
    assert_eq!(a.data.len(), b.data.len());
    for (x, y) in a.data.iter().zip(b.data.iter()) {
        assert_eq!(x.to_bits(), y.to_bits());
    }
    let a = remote.read_f64(var, &slab, &cancel).unwrap();
    let b = local.read_f64(var, &slab, &cancel).unwrap();
    assert_eq!((a.shape, &a.data[..]), (b.shape, &b.data[..]));
    // Half floats, each piece over its own range: within 1/2048 of the
    // largest piece range.
    let d = remote.read_display(var, &slab, &cancel).unwrap().unwrap();
    let e = firstlook_core::coords::read_decoded_f32(
        local.as_ref(),
        local.metadata().variable(var).unwrap(),
        &slab,
        &cancel,
    )
    .unwrap();
    assert_eq!(d.shape, e.shape);
    let finite: Vec<f32> = e.data.iter().copied().filter(|v| v.is_finite()).collect();
    let range = finite.iter().fold(f32::MIN, |a, &b| a.max(b))
        - finite.iter().fold(f32::MAX, |a, &b| a.min(b));
    for (x, y) in d.data.iter().zip(e.data.iter()) {
        if y.is_nan() {
            assert!(x.is_nan());
        } else {
            assert!((x - y).abs() <= range / 2048.0, "{x} vs {y}");
        }
    }
    // Still one connection, still answering.
    assert!(!s.is_closed());
    s.ping().unwrap();

    // Close the files before the test returns. Dropping a RemoteSource
    // closes its file from a background thread, and this agent runs in the
    // test process: that close could race HDF5's own clean-up at exit (a
    // crash after the test passed). Handles count up from 0.
    std::mem::forget(remote);
    for h in 0..=handle {
        let _ = s.call(Request::Close { handle: h }, &cancel);
    }
}
