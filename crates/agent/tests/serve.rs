//! `firstlook serve`: the token, the WebSocket origin check, and the
//! agent restricted to the served paths.

use firstlook_agent::web::{ServeOptions, Server};
use firstlook_protocol::{
    Body, Envelope, ErrorKind, FIRSTLOOK_VERSION, PROTOCOL_VERSION, Request, Response,
};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};

const TOKEN: &str = "0123456789abcdef0123456789abcdef";

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/data")
}

/// A temporary tree: served/ (a data file, a link out), outside/.
fn tree() -> PathBuf {
    let d = std::env::temp_dir().join(format!("fl-serve-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("served/sub")).unwrap();
    std::fs::create_dir_all(d.join("outside")).unwrap();
    std::fs::create_dir_all(d.join("web")).unwrap();
    std::fs::copy(fixture().join("cf_basic.nc"), d.join("served/sub/a.nc")).unwrap();
    std::fs::copy(fixture().join("cf_basic.nc"), d.join("outside/secret.nc")).unwrap();
    std::fs::write(d.join("web/index.html"), "<html>FirstLook</html>").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(d.join("outside"), d.join("served/escape")).unwrap();
    d
}

fn start(dir: &Path) -> std::net::SocketAddr {
    let server = Server::bind(ServeOptions {
        paths: vec![dir.join("served")],
        bind: "127.0.0.1".parse().unwrap(),
        port: 0,
        cache_bytes: Some(64 << 20),
        web_dir: Some(dir.join("web")),
        token: Some(TOKEN.into()),
    })
    .unwrap();
    let addr = server.addr();
    assert!(
        server
            .url()
            .ends_with(&format!(":{}/{TOKEN}/", addr.port()))
    );
    std::thread::spawn(move || server.run());
    addr
}

fn get(addr: std::net::SocketAddr, target: &str) -> (u16, String) {
    let mut s = TcpStream::connect(addr).unwrap();
    write!(s, "GET {target} HTTP/1.1\r\nHost: {addr}\r\n\r\n").unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    let code = out[9..12].parse().unwrap();
    (code, out)
}

type Ws = tungstenite::WebSocket<TcpStream>;

fn ws(addr: std::net::SocketAddr, path: &str, origin: Option<&str>) -> Result<Ws, String> {
    let mut req =
        tungstenite::client::IntoClientRequest::into_client_request(format!("ws://{addr}{path}"))
            .unwrap();
    if let Some(o) = origin {
        req.headers_mut().insert("Origin", o.parse().unwrap());
    }
    let s = TcpStream::connect(addr).unwrap();
    tungstenite::client(req, s)
        .map(|(ws, _)| ws)
        .map_err(|e| e.to_string())
}

fn call(ws: &mut Ws, id: u64, req: Request) -> Response {
    let mut out = Vec::new();
    Envelope {
        id,
        body: Body::Request(req),
    }
    .send(&mut out)
    .unwrap();
    ws.send(tungstenite::Message::Binary(out.into())).unwrap();
    let mut buf = Vec::new();
    loop {
        if let tungstenite::Message::Binary(b) = ws.read().unwrap() {
            buf.extend_from_slice(&b);
            if let Ok((env, _)) = Envelope::recv(&mut std::io::Cursor::new(&buf)) {
                assert_eq!(env.id, id);
                let Body::Response(r) = env.body else {
                    panic!()
                };
                return r;
            }
        }
    }
}

#[test]
fn serve_checks_token_origin_and_paths() {
    let dir = tree();
    let addr = start(&dir);

    // Every request needs the token.
    assert_eq!(get(addr, "/").0, 403);
    assert_eq!(get(addr, "/index.html").0, 403);
    assert_eq!(get(addr, "/0123456789abcdef0123456789abcdee/").0, 403);
    assert_eq!(get(addr, &format!("/{TOKEN}")).0, 308);
    let (code, body) = get(addr, &format!("/{TOKEN}/"));
    assert_eq!(code, 200);
    assert!(body.contains("FirstLook") && body.contains("no-store"));
    assert_eq!(get(addr, &format!("/{TOKEN}/nothing.js")).0, 404);
    assert_eq!(get(addr, &format!("/{TOKEN}/../../etc/passwd")).0, 404);

    // The WebSocket needs the token and a same-origin page.
    let origin = format!("http://{addr}");
    assert!(ws(addr, "/ws", Some(&origin)).is_err());
    assert!(ws(addr, &format!("/{TOKEN}/ws"), None).is_err());
    assert!(ws(addr, &format!("/{TOKEN}/ws"), Some("http://evil.example")).is_err());
    let mut w = ws(addr, &format!("/{TOKEN}/ws"), Some(&origin)).unwrap();

    let served = std::fs::canonicalize(dir.join("served")).unwrap();
    match call(
        &mut w,
        1,
        Request::Hello {
            protocol: PROTOCOL_VERSION,
            client_version: FIRSTLOOK_VERSION.into(),
        },
    ) {
        Response::Hello { home, .. } => assert_eq!(Path::new(&home), served),
        r => panic!("{r:?}"),
    }
    match call(&mut w, 2, Request::Roots) {
        Response::Roots(r) => {
            assert_eq!(r.len(), 1);
            assert_eq!(Path::new(&r[0].name), served);
            assert!(r[0].is_dir);
        }
        r => panic!("{r:?}"),
    }
    let denied = |r: Response| {
        assert!(
            matches!(r, Response::Error { kind: ErrorKind::NotFound, ref message } if message.contains("served")),
            "{r:?}"
        )
    };
    // Inside: allowed ("~" is the served directory).
    match call(&mut w, 3, Request::ListDir { path: "~".into() }) {
        Response::Dir { entries, .. } => assert!(entries.iter().any(|e| e.name == "sub")),
        r => panic!("{r:?}"),
    }
    match call(
        &mut w,
        4,
        Request::Open {
            path: served.join("sub/a.nc").to_string_lossy().into(),
        },
    ) {
        Response::Opened { handle, .. } => {
            // A derived variable, and the Python that computes it there.
            let spec = firstlook_core::analysis::DerivedSpec {
                name: "twice".into(),
                op: firstlook_core::analysis::Op::Expr {
                    src: "sst * 2".into(),
                    units: None,
                    align: vec![],
                    accuracy: 2,
                    axes: Default::default(),
                },
            };
            match call(&mut w, 5, Request::Define { handle, spec }) {
                Response::Defined { .. } => {}
                r => panic!("{r:?}"),
            }
            match call(
                &mut w,
                6,
                Request::Python {
                    handle,
                    path: "/twice".into(),
                    ds: "ds".into(),
                    prefix: String::new(),
                },
            ) {
                Response::Python(code) => {
                    assert!(code.body.contains("fl.read(\"sst\")"), "{}", code.body);
                    assert_eq!(code.object, "compute_twice");
                }
                r => panic!("{r:?}"),
            }
        }
        r => panic!("{r:?}"),
    }
    // Outside, by any route: refused.
    for (i, p) in [
        dir.to_string_lossy().into_owned(),
        "/".into(),
        served.join("..").to_string_lossy().into(),
        served.join("sub/../../outside").to_string_lossy().into(),
        dir.join("outside/secret.nc").to_string_lossy().into(),
    ]
    .into_iter()
    .enumerate()
    {
        denied(call(
            &mut w,
            10 + i as u64,
            Request::ListDir { path: p.clone() },
        ));
        denied(call(&mut w, 20 + i as u64, Request::Open { path: p }));
    }
    #[cfg(unix)]
    {
        // A symbolic link inside that points outside.
        let link = served
            .join("escape/secret.nc")
            .to_string_lossy()
            .into_owned();
        denied(call(&mut w, 30, Request::Open { path: link }));
        denied(call(
            &mut w,
            31,
            Request::ListDir {
                path: served.join("escape").to_string_lossy().into(),
            },
        ));
    }
    // A request from a newer app: answered with an error, and the
    // connection carries on.
    let mut raw = Vec::new();
    firstlook_protocol::write_frame(&mut raw, &[42, 0, 250, 1, 7]).unwrap();
    w.send(tungstenite::Message::Binary(raw.into())).unwrap();
    let mut buf = Vec::new();
    let env = loop {
        if let tungstenite::Message::Binary(b) = w.read().unwrap() {
            buf.extend_from_slice(&b);
            if let Ok((env, _)) = Envelope::recv(&mut std::io::Cursor::new(&buf)) {
                break env;
            }
        }
    };
    assert_eq!(env.id, 42);
    assert!(
        matches!(
            &env.body,
            Body::Response(Response::Error {
                kind: ErrorKind::Version,
                ..
            })
        ),
        "{env:?}"
    );
    assert!(matches!(
        call(&mut w, 50, Request::Roots),
        Response::Roots(_)
    ));
    // Hang up and let the agent close the file before the process exits
    // (HDF5 cleans up at exit).
    let _ = w.close(None);
    while w.read().is_ok() {}
    std::thread::sleep(std::time::Duration::from_millis(300));
    let _ = std::fs::remove_dir_all(&dir);
}
