//! `firstlook serve`: the browser front end and a data agent behind one
//! HTTP port.
//!
//! - It listens on 127.0.0.1 unless told otherwise.
//! - Every request must carry the server's random token as the first path
//!   segment (`/TOKEN/…`), so another user of the same machine who finds
//!   the port gets nothing. No cookies are used, so other local servers
//!   never see the token.
//! - The WebSocket at `/TOKEN/ws` must also come from the page itself
//!   (its `Origin` matches `Host`).
//! - The agent behind it lists and opens only the paths given on the
//!   command line (see [`crate::Roots`]).

use crate::{Config, Roots};
use std::borrow::Cow;
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::time::Duration;

// `EMBEDDED`: the web bundle compiled in by build.rs, if it was built.
include!(concat!(env!("OUT_DIR"), "/web_assets.rs"));

pub struct ServeOptions {
    /// Files and directories to share (nothing else is readable).
    pub paths: Vec<PathBuf>,
    pub bind: IpAddr,
    /// 0 picks a free port.
    pub port: u16,
    pub cache_bytes: Option<usize>,
    /// Serve the web bundle from this directory instead of the built-in one.
    pub web_dir: Option<PathBuf>,
    /// A fixed token (tests); otherwise a random one.
    pub token: Option<String>,
}

struct Asset {
    name: String,
    bytes: Cow<'static, [u8]>,
    gzip: Option<Vec<u8>>,
    mime: &'static str,
}

struct Shared {
    token: String,
    roots: Arc<Roots>,
    cache: Arc<firstlook_core::tiles::BlockCache>,
    cache_bytes: usize,
    assets: Vec<Asset>,
}

pub struct Server {
    listener: TcpListener,
    shared: Arc<Shared>,
}

fn mime(name: &str) -> &'static str {
    match name.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "wasm" => "application/wasm",
        "css" => "text/css; charset=utf-8",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "json" => "application/json",
        _ => "application/octet-stream",
    }
}

fn gzip(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() < 1024 {
        return None;
    }
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::new(6));
    e.write_all(bytes).ok()?;
    e.finish().ok()
}

fn load_assets(dir: Option<&PathBuf>) -> Result<Vec<Asset>, String> {
    let mut raw: Vec<(String, Cow<'static, [u8]>)> = Vec::new();
    match dir {
        Some(d) => {
            for e in std::fs::read_dir(d).map_err(|e| format!("{}: {e}", d.display()))? {
                let e = e.map_err(|e| e.to_string())?;
                if e.file_type().map(|t| t.is_file()).unwrap_or(false) {
                    let bytes = std::fs::read(e.path()).map_err(|e| e.to_string())?;
                    raw.push((e.file_name().to_string_lossy().into_owned(), bytes.into()));
                }
            }
        }
        None => {
            for (name, bytes) in EMBEDDED {
                raw.push((name.to_string(), Cow::Borrowed(*bytes)));
            }
        }
    }
    if !raw.iter().any(|(n, _)| n == "index.html") {
        return Err(match dir {
            Some(d) => format!("{} has no index.html (build it with scripts/web/build.sh)", d.display()),
            None => "this build of FirstLook has no web front end; build one with scripts/web/build.sh and pass --web-dir DIR".into(),
        });
    }
    Ok(raw
        .into_iter()
        .map(|(name, bytes)| Asset {
            mime: mime(&name),
            gzip: if name.ends_with(".wasm") || name.ends_with(".js") {
                gzip(&bytes)
            } else {
                None
            },
            name,
            bytes,
        })
        .collect())
}

/// 32 random bytes as hex.
fn random_token() -> Result<String, String> {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).map_err(|e| format!("no randomness for the token: {e}"))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// Compare without leaking where the first difference is.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

impl Server {
    pub fn bind(opts: ServeOptions) -> Result<Server, String> {
        let roots = Arc::new(Roots::new(&opts.paths)?);
        let assets = load_assets(opts.web_dir.as_ref())?;
        let token = match opts.token {
            Some(t) => t,
            None => random_token()?,
        };
        let listener = TcpListener::bind(SocketAddr::new(opts.bind, opts.port))
            .map_err(|e| format!("cannot listen on {}:{}: {e}", opts.bind, opts.port))?;
        let cfg = Config::default();
        let cache_bytes = opts.cache_bytes.unwrap_or(cfg.cache_bytes);
        Ok(Server {
            listener,
            shared: Arc::new(Shared {
                token,
                roots,
                cache: firstlook_core::tiles::new_block_cache(cache_bytes),
                cache_bytes,
                assets,
            }),
        })
    }

    pub fn addr(&self) -> SocketAddr {
        self.listener
            .local_addr()
            .unwrap_or_else(|_| SocketAddr::from(([127, 0, 0, 1], 0)))
    }

    pub fn token(&self) -> &str {
        &self.shared.token
    }

    pub fn roots(&self) -> &[PathBuf] {
        self.shared.roots.paths()
    }

    /// The address to open, as seen from this machine.
    pub fn url(&self) -> String {
        let a = self.addr();
        let host = match a.ip() {
            ip if ip.is_unspecified() => "127.0.0.1".to_string(),
            IpAddr::V6(ip) => format!("[{ip}]"),
            ip => ip.to_string(),
        };
        format!("http://{host}:{}/{}/", a.port(), self.shared.token)
    }

    /// Accept connections until the process ends.
    pub fn run(self) -> Result<(), String> {
        for stream in self.listener.incoming() {
            let Ok(stream) = stream else { continue };
            let shared = self.shared.clone();
            let _ = std::thread::Builder::new()
                .name("serve-conn".into())
                .spawn(move || {
                    if let Err(e) = handle(stream, &shared) {
                        log::debug!("serve: {e}");
                    }
                });
        }
        Ok(())
    }
}

struct Head {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
}

impl Head {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn read_head(stream: &mut TcpStream) -> Result<Head, String> {
    let mut buf = Vec::with_capacity(2048);
    let mut chunk = [0u8; 2048];
    loop {
        let n = stream.read(&mut chunk).map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("closed".into());
        }
        buf.extend_from_slice(&chunk[..n]);
        let mut headers = [httparse::EMPTY_HEADER; 64];
        let mut req = httparse::Request::new(&mut headers);
        match req.parse(&buf) {
            Ok(httparse::Status::Complete(_)) => {
                return Ok(Head {
                    method: req.method.unwrap_or("").to_string(),
                    target: req.path.unwrap_or("").to_string(),
                    headers: req
                        .headers
                        .iter()
                        .map(|h| {
                            (
                                h.name.to_string(),
                                String::from_utf8_lossy(h.value).into_owned(),
                            )
                        })
                        .collect(),
                });
            }
            Ok(httparse::Status::Partial) if buf.len() < 16 * 1024 => {}
            Ok(httparse::Status::Partial) => return Err("request head too large".into()),
            Err(e) => return Err(e.to_string()),
        }
    }
}

const SECURITY_HEADERS: &str = "X-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nX-Frame-Options: DENY\r\nCache-Control: no-store\r\n";

fn respond(stream: &mut TcpStream, status: &str, extra: &str, body: &[u8]) -> Result<(), String> {
    let head = format!(
        "HTTP/1.1 {status}\r\n{SECURITY_HEADERS}{extra}Content-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream
        .write_all(head.as_bytes())
        .and_then(|_| stream.write_all(body))
        .and_then(|_| stream.flush())
        .map_err(|e| e.to_string())
}

fn refuse(stream: &mut TcpStream) -> Result<(), String> {
    respond(
        stream,
        "403 Forbidden",
        "Content-Type: text/plain; charset=utf-8\r\n",
        b"FirstLook: open the full address that `firstlook serve` printed (it includes the access token).\n",
    )
}

fn handle(mut stream: TcpStream, sh: &Shared) -> Result<(), String> {
    stream
        .set_read_timeout(Some(Duration::from_secs(15)))
        .map_err(|e| e.to_string())?;
    let head = read_head(&mut stream)?;
    let path = head.target.split(['?', '#']).next().unwrap_or("");
    // "/TOKEN/rest": the token first, on every request.
    let mut parts = path.trim_start_matches('/').splitn(2, '/');
    let token = parts.next().unwrap_or("");
    let rest = parts.next();
    if !same(token.as_bytes(), sh.token.as_bytes()) {
        return refuse(&mut stream);
    }
    if head.method != "GET" && head.method != "HEAD" {
        return respond(&mut stream, "405 Method Not Allowed", "Allow: GET\r\n", b"");
    }
    let Some(rest) = rest else {
        // "/TOKEN" without the slash: relative URLs need it.
        return respond(
            &mut stream,
            "308 Permanent Redirect",
            &format!("Location: /{}/\r\n", sh.token),
            b"",
        );
    };
    if rest == "ws" {
        return websocket(stream, &head, sh);
    }
    let name = if rest.is_empty() { "index.html" } else { rest };
    let Some(asset) = sh.assets.iter().find(|a| a.name == name) else {
        return respond(&mut stream, "404 Not Found", "", b"not found\n");
    };
    let gz = asset.gzip.as_ref().filter(|_| {
        head.header("Accept-Encoding")
            .is_some_and(|v| v.split(',').any(|e| e.trim().starts_with("gzip")))
    });
    let (body, enc) = match gz {
        Some(g) => (
            g.as_slice(),
            "Content-Encoding: gzip\r\nVary: Accept-Encoding\r\n",
        ),
        None => (asset.bytes.as_ref(), ""),
    };
    let extra = format!("Content-Type: {}\r\n{enc}", asset.mime);
    if head.method == "HEAD" {
        let h = format!(
            "HTTP/1.1 200 OK\r\n{SECURITY_HEADERS}{extra}Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        return stream.write_all(h.as_bytes()).map_err(|e| e.to_string());
    }
    respond(&mut stream, "200 OK", &extra, body)
}

/// Upgrade to a WebSocket and run an agent over it.
fn websocket(mut stream: TcpStream, head: &Head, sh: &Shared) -> Result<(), String> {
    let upgrade = head
        .header("Upgrade")
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
    let key = head.header("Sec-WebSocket-Key");
    // Same-origin only: the page this server sent, not another site.
    let same_origin = match (head.header("Origin"), head.header("Host")) {
        (Some(o), Some(h)) => {
            o.strip_prefix("http://")
                .or_else(|| o.strip_prefix("https://"))
                == Some(h)
        }
        _ => false,
    };
    let (true, Some(key), true) = (upgrade, key, same_origin) else {
        return refuse(&mut stream);
    };
    let accept = tungstenite::handshake::derive_accept_key(key.as_bytes());
    let reply = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    stream
        .write_all(reply.as_bytes())
        .map_err(|e| e.to_string())?;
    // Short reads let one loop both receive and send.
    stream
        .set_read_timeout(Some(Duration::from_millis(4)))
        .map_err(|e| e.to_string())?;
    let _ = stream.set_nodelay(true);
    let config = tungstenite::protocol::WebSocketConfig::default()
        .max_message_size(Some(256 << 20))
        .max_frame_size(Some(256 << 20));
    let mut ws = tungstenite::WebSocket::from_raw_socket(
        stream,
        tungstenite::protocol::Role::Server,
        Some(config),
    );

    let (in_tx, in_rx) = channel::<Vec<u8>>();
    let (out_tx, out_rx) = channel::<Vec<u8>>();
    let cfg = Config {
        cache_bytes: sh.cache_bytes,
        roots: Some(sh.roots.clone()),
        cache: Some(sh.cache.clone()),
        ..Config::default()
    };
    let agent = std::thread::Builder::new()
        .name("serve-agent".into())
        .spawn(move || {
            crate::serve(
                ChanReader {
                    rx: in_rx,
                    cur: Vec::new(),
                    pos: 0,
                },
                ChanWriter {
                    tx: out_tx,
                    buf: Vec::new(),
                },
                cfg,
            )
        })
        .map_err(|e| e.to_string())?;

    use tungstenite::{Error as WsError, Message};
    let mut agent_done = false;
    loop {
        match ws.read() {
            Ok(Message::Binary(b)) => {
                if in_tx.send(b.to_vec()).is_err() {
                    agent_done = true;
                }
            }
            Ok(Message::Close(_)) => break,
            Ok(_) => {}
            Err(WsError::Io(e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(WsError::ConnectionClosed | WsError::AlreadyClosed) => break,
            Err(e) => {
                log::info!("serve: connection ended: {e}");
                break;
            }
        }
        loop {
            match out_rx.try_recv() {
                Ok(frame) => {
                    if let Err(e) = ws.write(Message::Binary(frame.into())) {
                        log::info!("serve: send failed: {e}");
                        agent_done = true;
                        break;
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    agent_done = true;
                    break;
                }
            }
        }
        match ws.flush() {
            Ok(()) => {}
            Err(WsError::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(_) => break,
        }
        if agent_done {
            let _ = ws.close(None);
            let _ = ws.flush();
            break;
        }
    }
    // The agent sees end of input, cancels its work and stops.
    drop(in_tx);
    drop(out_rx);
    let _ = agent.join();
    Ok(())
}

/// Bytes from WebSocket messages, as a stream.
struct ChanReader {
    rx: Receiver<Vec<u8>>,
    cur: Vec<u8>,
    pos: usize,
}

impl Read for ChanReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        while self.pos >= self.cur.len() {
            match self.rx.recv() {
                Ok(b) => {
                    self.cur = b;
                    self.pos = 0;
                }
                Err(_) => return Ok(0),
            }
        }
        let n = out.len().min(self.cur.len() - self.pos);
        out[..n].copy_from_slice(&self.cur[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

/// One WebSocket message per flushed frame.
struct ChanWriter {
    tx: Sender<Vec<u8>>,
    buf: Vec<u8>,
}

impl Write for ChanWriter {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.buf.extend_from_slice(b);
        Ok(b.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        self.tx
            .send(std::mem::take(&mut self.buf))
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "closed"))
    }
}

/// Entry point for `firstlook serve`: prints where to connect, then serves.
pub fn run(opts: ServeOptions, info_file: Option<PathBuf>) -> Result<(), String> {
    firstlook_core::fdlimit::raise_fd_limit();
    let server = Server::bind(opts)?;
    let url = server.url();
    let addr = server.addr();
    println!("FirstLook is serving:");
    for p in server.roots() {
        println!("  {}", p.display());
    }
    println!();
    println!("Open this address in a browser (it contains the access token):");
    println!("  {url}");
    if addr.ip().is_loopback() {
        println!(
            "From another computer, forward the port first, e.g. ssh -N -L {0}:127.0.0.1:{0} HOST",
            addr.port()
        );
    }
    println!("Stop with Ctrl+C.");
    let _ = std::io::stdout().flush();
    if let Some(f) = info_file {
        write_private(
            &f,
            &format!(
                "host={}\nport={}\ntoken={}\nurl={url}\n",
                crate::hostname(),
                addr.port(),
                server.token()
            ),
        )?;
    }
    server.run()
}

/// Write a file only its owner can read (it holds the token).
fn write_private(path: &std::path::Path, text: &str) -> Result<(), String> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o
        .open(path)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = f.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    f.write_all(text.as_bytes())
        .map_err(|e| format!("{}: {e}", path.display()))
}
