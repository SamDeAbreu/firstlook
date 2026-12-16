//! `firstlook agent --stdio`: serves the FirstLook protocol on stdin/stdout,
//! reading files where it runs (e.g. a compute node). It is CPU-only:
//! tiles and series are computed here, and rendering happens on the client.
//!
//! Requests run concurrently on a worker pool; each can be cancelled by id.
//! Nothing but protocol frames is ever written to stdout (logs go to stderr).

pub mod web;

use firstlook_core::analysis::{DerivedSource, Resolver};
use firstlook_core::coords::read_decoded_f32;
use firstlook_core::diskcache::DiskCache;
use firstlook_core::open::open_path;
use firstlook_core::series::{area_mean_series, point_series};
use firstlook_core::tiles::{
    BlockCache, TileCache, get_tile_cached, new_block_cache, new_tile_cache,
};
use firstlook_core::{CancelToken, Error, SharedSource, Stats};
use firstlook_protocol::{
    Body, DirEntry, Envelope, ErrorKind, FIRSTLOOK_VERSION, Floats, FrameError, Handle, MAX_FRAME,
    PROTOCOL_VERSION, PackedTile, Request, Response, WireTile,
};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

pub struct Config {
    pub cache_bytes: usize,
    pub workers: usize,
    /// When set, the only files and directories this agent may list or
    /// open (each a canonical path: a file, or a directory and everything
    /// below it). `firstlook serve` sets it; the SSH agent does not.
    pub roots: Option<Arc<Roots>>,
    /// A block cache shared with other connections (else a new one).
    pub cache: Option<Arc<BlockCache>>,
    /// Largest reply frame sent (tests make it small); a larger reply is
    /// answered with an error instead.
    pub max_frame: usize,
}

impl Default for Config {
    fn default() -> Self {
        let cpus = cpus();
        Config {
            cache_bytes: 2 << 30,
            workers: workers_for(cpus),
            roots: None,
            cache: None,
            max_frame: MAX_FRAME,
        }
    }
}

/// zstd level for tiles: see `PackedTile` and docs/BENCHMARKS.md.
const ZSTD_LEVEL: i32 = 1;

/// Worker threads for `cpus` CPUs. The client keeps up to about
/// max(its own, the agent's CPUs) + a few requests in flight (at most 48),
/// and a request often waits on the file system rather than a CPU, so
/// there are a few more workers than CPUs: requests in flight then run at
/// once instead of queueing here.
pub fn workers_for(cpus: usize) -> usize {
    (cpus + 4).clamp(4, 48)
}

/// The paths a restricted agent may read.
#[derive(Debug, Clone)]
pub struct Roots(Vec<PathBuf>);

impl Roots {
    /// Canonicalize the given paths (they must exist).
    pub fn new(paths: &[PathBuf]) -> Result<Roots, String> {
        let mut out = Vec::new();
        for p in paths {
            let c = std::fs::canonicalize(p).map_err(|e| format!("{}: {e}", p.display()))?;
            if !out.contains(&c) {
                out.push(c);
            }
        }
        if out.is_empty() {
            return Err("give at least one file or directory to serve".into());
        }
        Ok(Roots(out))
    }

    pub fn paths(&self) -> &[PathBuf] {
        &self.0
    }

    /// The canonical form of `path` if it is one of the roots or inside a
    /// root directory. Symbolic links are resolved first, so a link cannot
    /// lead outside.
    pub fn allow(&self, path: &Path) -> Option<PathBuf> {
        // A pattern (`/data/tas_*.nc`): its folder must be allowed.
        if firstlook_core::multi::is_pattern(path) {
            let name = path.file_name()?;
            let dir = path.parent().filter(|d| !d.as_os_str().is_empty())?;
            let dir = std::fs::canonicalize(dir).ok()?;
            return self
                .0
                .iter()
                .any(|r| r.is_dir() && dir.starts_with(r))
                .then(|| dir.join(name));
        }
        let c = std::fs::canonicalize(path).ok()?;
        self.0
            .iter()
            .any(|r| c == *r || (r.is_dir() && c.starts_with(r)))
            .then_some(c)
    }

    /// Where a client's file browser starts: the first root directory.
    fn home(&self) -> PathBuf {
        self.0
            .iter()
            .find(|r| r.is_dir())
            .cloned()
            .unwrap_or_default()
    }
}

/// CPUs this process may use (Slurm's allocation when inside a job).
pub fn cpus() -> usize {
    if let Some(n) = std::env::var("SLURM_CPUS_PER_TASK")
        .ok()
        .and_then(|v| v.parse().ok())
    {
        return n;
    }
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(2)
}

fn hostname() -> String {
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        // SAFETY: buffer is valid and NUL-terminated on success.
        if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } == 0 {
            let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            return String::from_utf8_lossy(&buf[..end]).into_owned();
        }
    }
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .unwrap_or_else(|_| "unknown".into())
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn expand(path: &str) -> PathBuf {
    if path.is_empty() || path == "~" {
        home()
    } else if let Some(rest) = path.strip_prefix("~/") {
        home().join(rest)
    } else {
        PathBuf::from(path)
    }
}

struct State {
    roots: Option<Arc<Roots>>,
    sources: Mutex<HashMap<Handle, SharedSource>>,
    next: Mutex<Handle>,
    cache: Arc<BlockCache>,
    /// Tiles built here: coarser levels are merged from them.
    tiles: Arc<TileCache>,
    /// Overview tiles kept on disk across runs.
    disk: Option<Arc<DiskCache>>,
    running: Mutex<HashMap<u64, CancelToken>>,
}

/// Tiles the agent keeps, so a coarser overview (a smaller pane, the globe)
/// is merged from finer tiles instead of decoded again.
const TILE_CACHE_BYTES: usize = 256 << 20;

fn err(kind: ErrorKind, message: impl Into<String>) -> Response {
    Response::Error {
        kind,
        message: message.into(),
    }
}

/// A failed request (sent back as `Response::Error`).
struct Fail(ErrorKind, String);

impl From<Fail> for Response {
    fn from(f: Fail) -> Response {
        Response::Error {
            kind: f.0,
            message: f.1,
        }
    }
}

fn fail(kind: ErrorKind, message: impl Into<String>) -> Fail {
    Fail(kind, message.into())
}

fn from_core(e: Error) -> Fail {
    match e {
        Error::Cancelled => fail(ErrorKind::Cancelled, "cancelled"),
        Error::NoSuchVariable(v) => fail(ErrorKind::NotFound, format!("no variable {v}")),
        Error::Open { .. } => fail(ErrorKind::NotFound, e.to_string()),
        Error::InvalidSelection(m) => fail(ErrorKind::BadRequest, m),
        other => fail(ErrorKind::Other, other.to_string()),
    }
}

impl State {
    fn source(&self, h: Handle) -> Result<SharedSource, Fail> {
        self.sources
            .lock()
            .get(&h)
            .cloned()
            .ok_or_else(|| fail(ErrorKind::NotFound, format!("no open dataset {h}")))
    }

    fn var(&self, src: &SharedSource, path: &str) -> Result<firstlook_core::Variable, Fail> {
        src.metadata()
            .variable(path)
            .cloned()
            .ok_or_else(|| fail(ErrorKind::NotFound, format!("no variable {path}")))
    }

    #[cfg(test)]
    fn handle(&self, req: Request, cancel: &CancelToken) -> Response {
        self.handle_progress(req, cancel, &|_| {})
    }

    /// Answer `req`; long requests report how far they are through
    /// `progress`.
    fn handle_progress(
        &self,
        req: Request,
        cancel: &CancelToken,
        progress: &dyn Fn(f32),
    ) -> Response {
        // Requests that change values: cached tiles of that dataset go,
        // before (so none is merged from) and after (none built meanwhile).
        let changes = match &req {
            Request::Define { handle, .. }
            | Request::Undefine { handle, .. }
            | Request::SetRadius { handle, .. }
            | Request::SaveDerived { handle, .. }
            | Request::Redefine { handle, .. } => self.source(*handle).ok().map(|s| s.uid()),
            _ => None,
        };
        let forget = || {
            if let Some(uid) = changes {
                self.tiles.retain(|k| k.plane.source != uid);
            }
        };
        forget();
        let r = match self.handle_inner(req, cancel, progress) {
            Ok(r) => r,
            Err(f) => f.into(),
        };
        forget();
        r
    }

    /// `path` (with `~` expanded) if this agent may read it.
    fn check(&self, path: &str) -> Result<PathBuf, Fail> {
        check_path(self.roots.as_deref(), path)
    }

    fn handle_inner(
        &self,
        req: Request,
        cancel: &CancelToken,
        progress: &dyn Fn(f32),
    ) -> Result<Response, Fail> {
        Ok(match req {
            Request::ListDir { path } => list_dir(&self.check(&path)?)?,
            Request::Roots => Response::Roots(match &self.roots {
                Some(r) => r.paths().iter().filter_map(|p| entry(p, true)).collect(),
                None => entry(&home(), true).into_iter().collect(),
            }),
            Request::Open { path } => {
                let p = self.check(&path)?;
                let base = open_path(&p).map_err(from_core)?;
                // Derived variables are computed here, next to the data;
                // differences against other files open them on this machine.
                let roots = self.roots.clone();
                // A relative path is relative to this file's folder.
                let dir = p.parent().map(|d| d.to_path_buf()).unwrap_or_default();
                let resolver: Resolver = Arc::new(move |file: &str| {
                    let full = if file.starts_with('~') {
                        file.to_string()
                    } else {
                        dir.join(file).to_string_lossy().into_owned()
                    };
                    let p = check_path(roots.as_deref(), &full)
                        .map_err(|f| firstlook_core::Error::Other(f.1))?;
                    open_path(&p)
                });
                let src: SharedSource =
                    Arc::new(DerivedSource::new(base, self.cache.clone(), Some(resolver)));
                let meta = (*src.metadata()).clone();
                let mut next = self.next.lock();
                *next += 1;
                let h = *next;
                self.sources.lock().insert(h, src);
                Response::Opened { handle: h, meta }
            }
            Request::Close { handle } => {
                if let Some(src) = self.sources.lock().remove(&handle) {
                    let uid = src.uid();
                    self.cache.retain(|k| k.source != uid);
                    self.tiles.retain(|k| k.plane.source != uid);
                }
                Response::Closed
            }
            Request::ReadF32 { handle, var, slab } => {
                let src = self.source(handle)?;
                let a = src.read_f32(&var, &slab, cancel).map_err(from_core)?;
                Response::F32 {
                    shape: a.shape,
                    data: Floats(a.data),
                }
            }
            Request::ReadDisplay { handle, var, slab } => {
                let src = self.source(handle)?;
                let meta = src.metadata();
                let v = meta
                    .variable(&var)
                    .ok_or_else(|| from_core(firstlook_core::Error::NoSuchVariable(var.clone())))?;
                let a = firstlook_core::coords::read_decoded_f32(src.as_ref(), v, &slab, cancel)
                    .map_err(from_core)?;
                Response::F16 {
                    shape: a.shape,
                    data: firstlook_protocol::Halves::quantize(&a.data),
                }
            }
            Request::ReadF64 { handle, var, slab } => {
                let src = self.source(handle)?;
                let a = src.read_f64(&var, &slab, cancel).map_err(from_core)?;
                Response::F64 {
                    shape: a.shape,
                    data: a.data.to_vec(),
                }
            }
            Request::ReadStrings { handle, var } => {
                let src = self.source(handle)?;
                Response::Strings(src.read_strings(&var).map_err(from_core)?)
            }
            Request::Tile {
                handle,
                var,
                mut key,
            } => {
                let src = self.source(handle)?;
                let v = self.var(&src, &var)?;
                key.plane.source = src.uid();
                let t = get_tile_cached(
                    src.as_ref(),
                    &self.cache,
                    &self.tiles,
                    &v,
                    &key,
                    cancel,
                    self.disk.as_deref(),
                )
                .map_err(from_core)?;
                // Above full resolution the values are means shown as
                // colour: 16 bits over the tile's range is plenty. The
                // stats stay those of the exact values.
                let data = if key.level == 0 {
                    PackedTile::exact(&t.data, t.w)
                } else {
                    PackedTile::means(&t.data, t.w)
                };
                Response::Tile(WireTile {
                    x0: t.x0,
                    y0: t.y0,
                    w: t.w,
                    h: t.h,
                    factor: t.factor,
                    data,
                    stats: t.stats,
                })
            }
            Request::PointSeries {
                handle,
                var,
                along,
                fixed,
            } => {
                let src = self.source(handle)?;
                let v = self.var(&src, &var)?;
                Response::Series(
                    point_series(src.as_ref(), &v, along, &fixed, cancel, &|_| {})
                        .map_err(from_core)?
                        .into(),
                )
            }
            Request::AreaSeries {
                handle,
                var,
                along,
                x,
                y,
                fixed,
                weights,
            } => {
                let src = self.source(handle)?;
                let v = self.var(&src, &var)?;
                let s = area_mean_series(
                    src.as_ref(),
                    &v,
                    along,
                    x,
                    y,
                    &fixed,
                    weights.as_deref(),
                    cancel,
                    &|_| {},
                )
                .map_err(from_core)?;
                Response::Series(s.into())
            }
            Request::Stats { handle, var, slab } => {
                let src = self.source(handle)?;
                let v = self.var(&src, &var)?;
                let a = read_decoded_f32(src.as_ref(), &v, &slab, cancel).map_err(from_core)?;
                Response::Stats(Stats::of(&a.data))
            }
            Request::Define { handle, spec } => {
                let src = self.source(handle)?;
                let before = src.metadata();
                let var = src.define(&spec).map_err(from_core)?;
                let added = src
                    .metadata()
                    .all_variables()
                    .filter(|v| v.path != var.path && before.variable(&v.path).is_none())
                    .cloned()
                    .collect();
                Response::Defined { var, added }
            }
            Request::Undefine { handle, path } => {
                let src = self.source(handle)?;
                let before = src.metadata();
                src.remove_derived(&path).map_err(from_core)?;
                let after = src.metadata();
                let mut removed: Vec<String> = before
                    .all_variables()
                    .filter(|v| after.variable(&v.path).is_none())
                    .map(|v| v.path.clone())
                    .collect();
                if !removed.contains(&path) {
                    removed.push(path);
                }
                Response::Removed(removed)
            }
            Request::Python {
                handle,
                path,
                ds,
                prefix,
            } => Response::Python(
                self.source(handle)?
                    .python_code(&path, &ds, &prefix)
                    .map_err(from_core)?,
            ),
            Request::SetRadius { handle, radius } => {
                self.source(handle)?.set_radius(radius).map_err(from_core)?;
                Response::Ok
            }
            Request::Redefine { handle, path, spec } => {
                let src = self.source(handle)?;
                let before = src.metadata();
                let (var, changed) = src.redefine(&path, &spec).map_err(from_core)?;
                let after = src.metadata();
                let removed = before
                    .all_variables()
                    .filter(|v| after.variable(&v.path) != Some(*v))
                    .map(|v| v.path.clone())
                    .collect();
                let added = after
                    .all_variables()
                    .filter(|v| before.variable(&v.path) != Some(*v))
                    .cloned()
                    .collect();
                Response::Redefined {
                    var,
                    changed,
                    removed,
                    added,
                    specs: src.derived_specs(),
                }
            }
            Request::SaveDerived { handle, var, name } => {
                // `firstlook serve` shares files for viewing only.
                if self.roots.is_some() {
                    return Err(fail(
                        ErrorKind::BadRequest,
                        "this server shares its files for reading only: saving into them is turned off",
                    ));
                }
                let src = self.source(handle)?;
                let saved = src
                    .save_derived(&var, &name, cancel, progress)
                    .map_err(from_core)?;
                Response::Saved {
                    saved,
                    meta: (*src.metadata()).clone(),
                    specs: src.derived_specs(),
                }
            }
            Request::SetCache { bytes } => {
                self.cache.set_budget(bytes as usize);
                Response::Ok
            }
            Request::Hello { .. } | Request::Ping { .. } | Request::Cancel { .. } => {
                return Err(fail(ErrorKind::BadRequest, "unexpected request"));
            }
        })
    }
}

fn check_path(roots: Option<&Roots>, path: &str) -> Result<PathBuf, Fail> {
    let p = match roots {
        // "~" means the first served directory, not the home directory.
        Some(r) if path.is_empty() || path == "~" => r.home(),
        Some(r) => match path.strip_prefix("~/") {
            Some(rest) => r.home().join(rest),
            None => PathBuf::from(path),
        },
        None => return Ok(expand(path)),
    };
    roots.and_then(|r| r.allow(&p)).ok_or_else(|| {
        fail(
            ErrorKind::NotFound,
            format!("{path}: not one of the served paths"),
        )
    })
}

/// A directory entry for `path`, named by its full path if `full`.
fn entry(path: &Path, full: bool) -> Option<DirEntry> {
    let md = std::fs::metadata(path).ok()?;
    let name = if full {
        path.to_string_lossy().into_owned()
    } else {
        path.file_name()?.to_string_lossy().into_owned()
    };
    let ext = path
        .extension()
        .map(|x| x.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    Some(DirEntry {
        is_dir: md.is_dir(),
        size: md.len(),
        modified: md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64),
        data_file: !md.is_dir() && firstlook_core::open::EXTENSIONS.contains(&ext.as_str()),
        name,
    })
}

fn list_dir(path: &Path) -> Result<Response, Fail> {
    let rd = std::fs::read_dir(path)
        .map_err(|e| fail(ErrorKind::NotFound, format!("{}: {e}", path.display())))?;
    let mut entries: Vec<DirEntry> = rd
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            if e.file_name().to_string_lossy().starts_with('.') {
                return None;
            }
            // Follow symlinks so linked project directories browse normally.
            entry(&e.path(), false)
        })
        .collect();
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    let canonical = std::fs::canonicalize(path)
        .map(|p| firstlook_core::open::simplify_path(&p))
        .unwrap_or_else(|_| path.to_path_buf());
    Ok(Response::Dir {
        path: canonical.to_string_lossy().into_owned(),
        entries,
    })
}

/// Serve the protocol on a byte stream until the client disconnects.
pub fn serve<R: Read + Send + 'static, W: Write + Send + 'static>(
    mut reader: R,
    writer: W,
    cfg: Config,
) -> Result<(), String> {
    // Native zstd for tiles: several times faster than the pure-Rust
    // encoder the protocol falls back to (which the browser never needs).
    firstlook_protocol::set_compressor(|b| zstd::bulk::compress(b, ZSTD_LEVEL).unwrap_or_default());
    let state = Arc::new(State {
        roots: cfg.roots.clone(),
        sources: Mutex::new(HashMap::new()),
        next: Mutex::new(0),
        cache: cfg
            .cache
            .clone()
            .unwrap_or_else(|| new_block_cache(cfg.cache_bytes)),
        tiles: new_tile_cache(TILE_CACHE_BYTES),
        disk: DiskCache::from_env(),
        running: Mutex::new(HashMap::new()),
    });

    // One writer: responses from every worker funnel through it, as whole
    // frames (encoded and compressed by the worker, not here).
    let max_frame = cfg.max_frame;
    let (out_tx, out_rx): (Sender<Vec<u8>>, Receiver<Vec<u8>>) = channel();
    let writer_thread = std::thread::Builder::new()
        .name("agent-writer".into())
        .spawn(move || {
            let mut w = writer;
            for frame in out_rx {
                if let Err(e) = w.write_all(&frame).and_then(|_| w.flush()) {
                    log::error!("agent: write failed: {e}");
                    break;
                }
            }
        })
        .map_err(|e| e.to_string())?;
    // A reply as a frame; one too large becomes an error for that request,
    // so the connection carries on.
    let frame = move |id: u64, body: Response| -> Vec<u8> {
        let env = Envelope {
            id,
            body: Body::Response(body),
        };
        match env.frame(max_frame) {
            Ok(f) => f,
            Err(e) => {
                log::warn!("agent: reply to request {id} not sent: {e}");
                let message = match e {
                    FrameError::TooLarge(n) => format!(
                        "the reply ({} MB) is larger than the protocol allows ({} MB): read a smaller part",
                        n >> 20,
                        max_frame >> 20
                    ),
                    other => other.to_string(),
                };
                Envelope {
                    id,
                    body: Body::Response(err(ErrorKind::Other, message)),
                }
                .frame(max_frame)
                .unwrap_or_default()
            }
        }
    };

    // Worker pool.
    let (job_tx, job_rx) = channel::<(u64, Request, CancelToken)>();
    let job_rx = Arc::new(Mutex::new(job_rx));
    for i in 0..cfg.workers.max(1) {
        let job_rx = job_rx.clone();
        let out_tx = out_tx.clone();
        let state = state.clone();
        std::thread::Builder::new()
            .name(format!("agent-worker-{i}"))
            .spawn(move || {
                loop {
                    let job = job_rx.lock().recv();
                    let Ok((id, req, cancel)) = job else { break };
                    let resp = if cancel.is_cancelled() {
                        err(ErrorKind::Cancelled, "cancelled")
                    } else {
                        // At most ten progress replies a second.
                        let last = Mutex::new(None::<std::time::Instant>);
                        let progress = |f: f32| {
                            let mut last = last.lock();
                            if last.is_some_and(|t| t.elapsed().as_millis() < 100) {
                                return;
                            }
                            *last = Some(std::time::Instant::now());
                            let _ = out_tx.send(frame(id, Response::Progress(f)));
                        };
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            state.handle_progress(req, &cancel, &progress)
                        }))
                        .unwrap_or_else(|_| err(ErrorKind::Other, "internal error"))
                    };
                    state.running.lock().remove(&id);
                    if out_tx.send(frame(id, resp)).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| e.to_string())?;
    }

    // Handshake first.
    let mut greeted = false;
    loop {
        let env = match Envelope::recv_lenient(&mut reader) {
            Ok((Ok(env), _)) => env,
            // A request this agent does not know (the app is newer): say
            // so and carry on, rather than hang up.
            Ok((Err(u), _)) => {
                log::warn!("agent: unreadable request: {}", u.reason);
                if let Some(id) = u.id {
                    let _ = out_tx.send(frame(
                        id,
                        err(
                            ErrorKind::Version,
                            "the FirstLook agent on the remote machine is older than this app and does not know this request: reconnect and accept the offer to update it",
                        ),
                    ));
                }
                continue;
            }
            Err(FrameError::Closed) => break,
            Err(e) => {
                log::error!("agent: {e}");
                break;
            }
        };
        let Body::Request(req) = env.body else {
            continue;
        };
        let reply = |body: Response| out_tx.send(frame(env.id, body)).is_ok();
        match req {
            Request::Hello {
                protocol,
                client_version,
            } => {
                if protocol != PROTOCOL_VERSION {
                    let _ = reply(err(
                        ErrorKind::Version,
                        format!("agent speaks protocol {PROTOCOL_VERSION}, client {protocol}"),
                    ));
                    break;
                }
                if client_version != FIRSTLOOK_VERSION {
                    log::warn!("client {client_version} talks to agent {FIRSTLOOK_VERSION}");
                }
                greeted = true;
                let _ = reply(Response::Hello {
                    protocol: PROTOCOL_VERSION,
                    agent_version: FIRSTLOOK_VERSION.to_string(),
                    hostname: hostname(),
                    cpus: cpus(),
                    home: match &cfg.roots {
                        Some(r) => r.home().to_string_lossy().into_owned(),
                        None => home().to_string_lossy().into_owned(),
                    },
                    cache_bytes: cfg.cache_bytes as u64,
                    slurm_job: std::env::var("SLURM_JOB_ID").ok(),
                });
            }
            _ if !greeted => {
                let _ = reply(err(ErrorKind::BadRequest, "send Hello first"));
            }
            // Pings are answered at once, so they measure the link, not the queue.
            Request::Ping { t } => {
                let _ = reply(Response::Pong { t });
            }
            Request::Cancel { id } => {
                if let Some(c) = state.running.lock().get(&id) {
                    c.cancel();
                }
            }
            other => {
                let cancel = CancelToken::new();
                state.running.lock().insert(env.id, cancel.clone());
                if job_tx.send((env.id, other, cancel)).is_err() {
                    break;
                }
            }
        }
    }
    // Stop work in progress and let the writer drain.
    for c in state.running.lock().values() {
        c.cancel();
    }
    drop(job_tx);
    drop(out_tx);
    let _ = writer_thread.join();
    Ok(())
}

/// Entry point for `firstlook agent --stdio`.
pub fn run_stdio(cache_bytes: Option<usize>) -> Result<(), String> {
    // Datasets of many files hold descriptors for every file.
    firstlook_core::fdlimit::raise_fd_limit();
    let mut cfg = Config::default();
    if let Some(b) = cache_bytes {
        cfg.cache_bytes = b;
    }
    log::info!(
        "firstlook {FIRSTLOOK_VERSION} agent on {} ({} workers)",
        hostname(),
        cfg.workers
    );
    // Shell start-up files may print to stdout before we run; the client
    // skips everything up to this line.
    let mut out = std::io::stdout();
    out.write_all(firstlook_protocol::AGENT_MARKER)
        .map_err(|e| e.to_string())?;
    out.flush().map_err(|e| e.to_string())?;
    serve(std::io::stdin(), out, cfg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_are_allowed_inside_served_folders_only() {
        let base = std::env::temp_dir().join(format!("fl-roots-{}", std::process::id()));
        let inside = base.join("in");
        let outside = base.join("out");
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let roots = Roots::new(std::slice::from_ref(&inside)).unwrap();
        let ok = roots.allow(&inside.join("tas_*.nc")).expect("allowed");
        assert!(ok.ends_with("tas_*.nc"));
        assert!(roots.allow(&outside.join("tas_*.nc")).is_none());
        assert!(roots.allow(&inside.join("../out/*.nc")).is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn coarser_tiles_merge_from_cached_ones_until_values_change() {
        use firstlook_core::tiles::{PlaneKey, TileKey};
        let state = State {
            roots: None,
            sources: Mutex::new(HashMap::new()),
            next: Mutex::new(0),
            cache: new_block_cache(64 << 20),
            tiles: new_tile_cache(64 << 20),
            disk: None,
            running: Mutex::new(HashMap::new()),
        };
        let cancel = CancelToken::new();
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/data/cf_basic.nc");
        let Response::Opened { handle, .. } = state.handle(
            Request::Open {
                path: path.to_string_lossy().into_owned(),
            },
            &cancel,
        ) else {
            panic!("open failed");
        };
        let tile = |level| {
            let key = TileKey {
                plane: PlaneKey {
                    source: 0,
                    var: "/sst".into(),
                    x_dim: 2,
                    y_dim: 1,
                    fixed: vec![1, 0, 0],
                },
                level,
                tx: 0,
                ty: 0,
            };
            let var = "/sst".to_string();
            match state.handle(Request::Tile { handle, var, key }, &cancel) {
                Response::Tile(t) => t,
                _ => panic!("no tile"),
            }
        };
        let fine = tile(0);
        let blocks = state.cache.stats();
        let coarse = tile(1);
        // Merged from the cached level-0 tile: no block was asked for.
        assert_eq!(state.cache.stats().hits, blocks.hits);
        assert_eq!(state.cache.stats().misses, blocks.misses);
        assert_eq!((coarse.w, coarse.h, coarse.factor), (18, 9, 2));
        let (f, c) = (fine.data.values().unwrap(), coarse.data.values().unwrap());
        let want = (f[0] + f[1] + f[36] + f[37]) / 4.0;
        // Level 1 travels as 16-bit codes over the tile's range.
        let range = coarse.stats.max - coarse.stats.min;
        assert!((c[0] - want).abs() <= range / 65534.0 + 1e-4);
        assert_eq!(coarse.stats.total, fine.stats.total);
        assert_eq!(state.tiles.stats().entries, 2);
        // New values (another radius): the dataset's tiles are dropped.
        state.handle(
            Request::SetRadius {
                handle,
                radius: 6.0e6,
            },
            &cancel,
        );
        assert_eq!(state.tiles.stats().entries, 0);
    }
}
