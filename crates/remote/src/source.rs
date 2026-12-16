//! Remote datasets: a [`RemoteHost`] holds the current connection to one
//! machine (replaced on reconnect); a [`RemoteSource`] is a file there.

use crate::session::Session;
use firstlook_core::analysis::DerivedSpec;
use firstlook_core::model::{DatasetMeta, Variable};
use firstlook_core::selection::{DimSlice, Hyperslab};
use firstlook_core::source::next_uid;
use firstlook_core::tiles::{Tile, TileKey};
use firstlook_core::{CancelToken, DataSource, Error, Location, NdArray, Result, ServerOps};
use firstlook_protocol::{DirEntry, Handle, Request, Response};
use parking_lot::{Mutex, RwLock};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// Largest read asked for in one request (raw bytes). Larger reads go in
/// pieces of whole rows, a few in flight at once, so no reply comes near
/// the protocol's frame limit and the agent reads one piece while the
/// last travels.
pub const PIECE_BYTES: usize = 64 << 20;
/// Pieces of one read in flight at once.
const PIECES_IN_FLIGHT: usize = 3;

pub struct RemoteHost {
    /// The name the user connected to (an `~/.ssh/config` alias or host).
    pub name: String,
    session: RwLock<Option<Arc<Session>>>,
    generation: AtomicU64,
    piece_bytes: AtomicUsize,
}

impl std::fmt::Debug for RemoteHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteHost")
            .field("name", &self.name)
            .finish()
    }
}

impl RemoteHost {
    pub fn new(name: impl Into<String>) -> Arc<RemoteHost> {
        Arc::new(RemoteHost {
            name: name.into(),
            session: RwLock::new(None),
            generation: AtomicU64::new(0),
            piece_bytes: AtomicUsize::new(PIECE_BYTES),
        })
    }

    /// Install a (new) connection; open files re-open on next use.
    pub fn set_session(&self, s: Arc<Session>) {
        *self.session.write() = Some(s);
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    /// Read in pieces of at most this many raw bytes (default
    /// [`PIECE_BYTES`]; tests make it small).
    pub fn set_piece_bytes(&self, bytes: usize) {
        self.piece_bytes.store(bytes.max(1), Ordering::Relaxed);
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    /// The live session, or why there is none.
    pub fn session(&self) -> Result<Arc<Session>> {
        match &*self.session.read() {
            Some(s) if !s.is_closed() => Ok(s.clone()),
            Some(s) => Err(Error::Disconnected(
                s.close_reason().unwrap_or_else(|| "connection lost".into()),
            )),
            None => Err(Error::Disconnected("not connected".into())),
        }
    }

    pub fn current(&self) -> Option<Arc<Session>> {
        self.session.read().clone()
    }

    pub fn call(&self, req: Request, cancel: &CancelToken) -> Result<Response> {
        self.session()?.call(req, cancel)
    }

    /// List a remote directory ("" = home). Returns the canonical path.
    pub fn list_dir(&self, path: &str) -> Result<(String, Vec<DirEntry>)> {
        match self.call(
            Request::ListDir {
                path: path.to_string(),
            },
            &CancelToken::new(),
        )? {
            Response::Dir { path, entries } => Ok((path, entries)),
            _ => Err(Error::Other("unexpected reply".into())),
        }
    }

    /// Open a remote file.
    pub fn open(self: &Arc<Self>, path: &str) -> Result<Arc<RemoteSource>> {
        let session = self.session()?;
        let (handle, meta) = open_on(&session, path)?;
        let title = path.rsplit('/').next().unwrap_or(path).to_string();
        let meta = DatasetMeta { title, ..meta };
        Ok(Arc::new(RemoteSource {
            host: self.clone(),
            path: path.to_string(),
            location: Location::Remote {
                host: self.name.clone(),
                path: path.to_string(),
            },
            meta: RwLock::new(Arc::new(meta)),
            uid: next_uid(),
            handle: Mutex::new((self.generation(), handle)),
            defined: Mutex::new(Vec::new()),
            radius: Mutex::new(None),
        }))
    }
}

fn open_on(s: &Session, path: &str) -> Result<(Handle, DatasetMeta)> {
    match s.call(
        Request::Open {
            path: path.to_string(),
        },
        &CancelToken::new(),
    ) {
        Ok(Response::Opened { handle, meta }) => Ok((handle, meta)),
        Ok(_) => Err(Error::Other("unexpected reply".into())),
        Err(Error::Open { reason, .. }) => Err(Error::Open {
            path: path.to_string(),
            reason,
        }),
        Err(e) => Err(e),
    }
}

pub struct RemoteSource {
    pub host: Arc<RemoteHost>,
    pub path: String,
    location: Location,
    meta: RwLock<Arc<DatasetMeta>>,
    uid: u64,
    /// (connection generation, server handle).
    handle: Mutex<(u64, Handle)>,
    /// Derived variables defined on the agent, in order, with their final
    /// names, so a reconnect can define them again.
    defined: Mutex<Vec<DerivedSpec>>,
    /// The planet radius set here (m), if not the default, so a reconnect
    /// can set it again.
    radius: Mutex<Option<f64>>,
}

impl RemoteSource {
    /// The server handle on the current connection (re-opening the file
    /// after a reconnect).
    fn handle(&self) -> Result<(Arc<Session>, Handle)> {
        let s = self.host.session()?;
        let generation = self.host.generation();
        let mut h = self.handle.lock();
        if h.0 != generation {
            let (handle, _) = open_on(&s, &self.path)?;
            *h = (generation, handle);
            // A new agent knows nothing of our radius or derived variables.
            if let Some(radius) = *self.radius.lock() {
                let r = s.call(Request::SetRadius { handle, radius }, &CancelToken::new());
                if let Err(e) = r {
                    log::warn!("could not set the planet radius after reconnecting: {e}");
                }
            }
            for spec in self.defined.lock().iter() {
                let r = s.call(
                    Request::Define {
                        handle,
                        spec: spec.clone(),
                    },
                    &CancelToken::new(),
                );
                if let Err(e) = r {
                    log::warn!("could not re-create {} after reconnecting: {e}", spec.name);
                }
            }
        }
        Ok((s, h.1))
    }

    fn call(&self, make: impl Fn(Handle) -> Request, cancel: &CancelToken) -> Result<Response> {
        let (s, h) = self.handle()?;
        s.call(make(h), cancel)
    }

    /// Read `slab` (`elem_bytes` per value on the wire, uncompressed) in
    /// one request, or in pieces joined end to end when it is large.
    fn read_slab<T: Copy>(
        &self,
        slab: &Hyperslab,
        elem_bytes: usize,
        make: impl Fn(Handle, Hyperslab) -> Request,
        take: impl Fn(Response) -> Result<NdArray<T>>,
        cancel: &CancelToken,
    ) -> Result<NdArray<T>> {
        let max = (self.host.piece_bytes.load(Ordering::Relaxed) / elem_bytes.max(1)).max(1);
        let pieces = split_slab(slab, max);
        let (s, h) = self.handle()?;
        if pieces.len() == 1 {
            return take(s.call(make(h, slab.clone()), cancel)?);
        }
        let reqs = pieces.into_iter().map(|p| make(h, p)).collect();
        let mut data = Vec::with_capacity(slab.num_elements().unwrap_or(0));
        for r in s.call_all(reqs, PIECES_IN_FLIGHT, cancel)? {
            data.extend_from_slice(&take(r)?.data);
        }
        let shape = slab.shape();
        if shape.iter().product::<usize>() != data.len() {
            return Err(Error::Other("the pieces of a read do not add up".into()));
        }
        Ok(NdArray::new(shape, data))
    }
}

/// `slab` cut into pieces of at most `max` elements that, joined in order,
/// are the whole slab in row-major order: consecutive runs along its
/// outermost dimension with more than one element (whose outer dimensions
/// are then single), each row cut further only if one row is too large.
pub fn split_slab(slab: &Hyperslab, max: usize) -> Vec<Hyperslab> {
    let mut out = Vec::new();
    split_into(slab, max.max(1), &mut out);
    out
}

fn split_into(slab: &Hyperslab, max: usize, out: &mut Vec<Hyperslab>) {
    let total: usize = slab.0.iter().map(|s| s.count).product();
    let Some(d) = slab
        .0
        .iter()
        .position(|s| s.count > 1)
        .filter(|_| total > max)
    else {
        out.push(slab.clone());
        return;
    };
    let s = slab.0[d];
    let inner: usize = slab.0[d + 1..].iter().map(|s| s.count).product();
    let per = (max / inner.max(1)).max(1);
    for k in (0..s.count).step_by(per) {
        let mut p = slab.clone();
        p.0[d] = DimSlice {
            start: s.start + k * s.stride,
            count: per.min(s.count - k),
            stride: s.stride,
        };
        if inner > max {
            split_into(&p, max, out);
        } else {
            out.push(p);
        }
    }
}

impl Drop for RemoteSource {
    fn drop(&mut self) {
        // Best effort, without waiting: the agent frees the file and its cache.
        if let Ok(s) = self.host.session() {
            let generation = self.host.generation();
            let h = *self.handle.lock();
            if h.0 == generation {
                #[cfg(not(target_arch = "wasm32"))]
                std::thread::spawn(move || {
                    let _ = s.call(Request::Close { handle: h.1 }, &CancelToken::new());
                });
                #[cfg(target_arch = "wasm32")]
                s.send_only(Request::Close { handle: h.1 });
            }
        }
    }
}

impl DataSource for RemoteSource {
    fn location(&self) -> &Location {
        &self.location
    }

    fn uid(&self) -> u64 {
        self.uid
    }

    fn metadata(&self) -> Arc<DatasetMeta> {
        self.meta.read().clone()
    }

    fn define(&self, spec: &DerivedSpec) -> Result<Variable> {
        let (var, added) = match self.call(
            |handle| Request::Define {
                handle,
                spec: spec.clone(),
            },
            &CancelToken::new(),
        )? {
            Response::Defined { var, added } => (var, added),
            _ => return Err(Error::Other("unexpected reply".into())),
        };
        let mut meta = (**self.meta.read()).clone();
        for v in added {
            meta.insert_variable(v);
        }
        meta.insert_variable(var.clone());
        *self.meta.write() = Arc::new(meta);
        let mut spec = spec.clone();
        spec.name = var.name.clone();
        self.defined.lock().push(spec);
        Ok(var)
    }

    fn redefine(&self, path: &str, spec: &DerivedSpec) -> Result<(Variable, Vec<String>)> {
        let Response::Redefined {
            var,
            changed,
            removed,
            added,
            specs,
        } = self.call(
            |handle| Request::Redefine {
                handle,
                path: path.to_string(),
                spec: spec.clone(),
            },
            &CancelToken::new(),
        )?
        else {
            return Err(Error::Other("unexpected reply".into()));
        };
        let mut meta = (**self.meta.read()).clone();
        for p in &removed {
            meta.remove_variable(p);
        }
        for v in added {
            meta.insert_variable(v);
        }
        *self.meta.write() = Arc::new(meta);
        *self.defined.lock() = specs;
        Ok((var, changed))
    }

    fn derived_specs(&self) -> Vec<firstlook_core::analysis::DerivedSpec> {
        self.defined.lock().clone()
    }

    fn save_target(&self) -> std::result::Result<firstlook_core::save::SaveTarget, String> {
        if cfg!(target_arch = "wasm32") {
            return Err("saving into a file is not available in the browser".into());
        }
        if firstlook_core::multi::is_pattern(std::path::Path::new(&self.path)) {
            return Err("a dataset made of several files cannot take new variables".into());
        }
        let format = self.metadata().format.clone();
        if !format.starts_with("NetCDF") {
            return Err(format!(
                "{} is {format}, not NetCDF: FirstLook adds variables only to NetCDF files",
                self.location.file_name()
            ));
        }
        Ok(firstlook_core::save::SaveTarget {
            file: self.location.display(),
            classic: format.starts_with("NetCDF-3"),
        })
    }

    /// Saved by the agent, next to the data.
    #[cfg(not(target_arch = "wasm32"))]
    fn save_derived(
        &self,
        var: &str,
        name: &str,
        cancel: &CancelToken,
        progress: &dyn Fn(f32),
    ) -> Result<firstlook_core::save::SavedVar> {
        self.save_target().map_err(Error::Other)?;
        let (s, handle) = self.handle()?;
        let Response::Saved { saved, meta, specs } = s.call_progress(
            Request::SaveDerived {
                handle,
                var: var.to_string(),
                name: name.to_string(),
            },
            cancel,
            progress,
        )?
        else {
            return Err(Error::Other("unexpected reply".into()));
        };
        let title = self.meta.read().title.clone();
        *self.meta.write() = Arc::new(DatasetMeta { title, ..meta });
        *self.defined.lock() = specs;
        Ok(saved)
    }

    fn radius(&self) -> Option<f64> {
        Some(
            self.radius
                .lock()
                .unwrap_or(firstlook_core::analysis::EARTH_RADIUS_M),
        )
    }

    fn set_radius(&self, radius: f64) -> Result<()> {
        match self.call(
            |handle| Request::SetRadius { handle, radius },
            &CancelToken::new(),
        )? {
            Response::Ok => {
                *self.radius.lock() = Some(radius);
                Ok(())
            }
            _ => Err(Error::Other("unexpected reply".into())),
        }
    }

    fn python_code(
        &self,
        path: &str,
        ds: &str,
        prefix: &str,
    ) -> Result<firstlook_core::analysis::PythonCode> {
        match self.call(
            |handle| Request::Python {
                handle,
                path: path.to_string(),
                ds: ds.to_string(),
                prefix: prefix.to_string(),
            },
            &CancelToken::new(),
        )? {
            Response::Python(code) => Ok(code),
            _ => Err(Error::Other("unexpected reply".into())),
        }
    }

    fn remove_derived(&self, path: &str) -> Result<()> {
        let removed = match self.call(
            |handle| Request::Undefine {
                handle,
                path: path.to_string(),
            },
            &CancelToken::new(),
        )? {
            Response::Removed(paths) => paths,
            _ => vec![path.to_string()],
        };
        let mut meta = (**self.meta.read()).clone();
        for p in &removed {
            meta.remove_variable(p);
        }
        *self.meta.write() = Arc::new(meta);
        let name = path.rsplit('/').next().unwrap_or(path);
        self.defined.lock().retain(|s| s.name != name);
        Ok(())
    }

    fn read_f32(&self, var: &str, slab: &Hyperslab, cancel: &CancelToken) -> Result<NdArray<f32>> {
        self.read_slab(
            slab,
            4,
            |handle, slab| Request::ReadF32 {
                handle,
                var: var.to_string(),
                slab,
            },
            |r| match r {
                Response::F32 { shape, data } => Ok(NdArray {
                    shape,
                    data: data.0,
                }),
                _ => Err(Error::Other("unexpected reply".into())),
            },
            cancel,
        )
    }

    fn read_display(
        &self,
        var: &str,
        slab: &Hyperslab,
        cancel: &CancelToken,
    ) -> Option<Result<NdArray<f32>>> {
        Some(self.read_slab(
            slab,
            2,
            |handle, slab| Request::ReadDisplay {
                handle,
                var: var.to_string(),
                slab,
            },
            |r| match r {
                Response::F16 { shape, data } => Ok(NdArray::new(shape, data.values())),
                _ => Err(Error::Other("unexpected reply".into())),
            },
            cancel,
        ))
    }

    fn read_f64(&self, var: &str, slab: &Hyperslab, cancel: &CancelToken) -> Result<NdArray<f64>> {
        self.read_slab(
            slab,
            8,
            |handle, slab| Request::ReadF64 {
                handle,
                var: var.to_string(),
                slab,
            },
            |r| match r {
                Response::F64 { shape, data } => Ok(NdArray::new(shape, data)),
                _ => Err(Error::Other("unexpected reply".into())),
            },
            cancel,
        )
    }

    fn read_strings(&self, var: &str) -> Result<Vec<String>> {
        match self.call(
            |handle| Request::ReadStrings {
                handle,
                var: var.to_string(),
            },
            &CancelToken::new(),
        )? {
            Response::Strings(v) => Ok(v),
            _ => Err(Error::Other("unexpected reply".into())),
        }
    }

    fn server_ops(&self) -> Option<&dyn ServerOps> {
        Some(self)
    }

    fn is_remote(&self) -> bool {
        true
    }
}

impl ServerOps for RemoteSource {
    fn parallelism(&self) -> Option<usize> {
        self.host.current().map(|s| s.info.cpus.max(1))
    }

    fn tile(&self, var: &Variable, key: &TileKey, cancel: &CancelToken) -> Result<Tile> {
        match self.call(
            |handle| Request::Tile {
                handle,
                var: var.path.clone(),
                key: key.clone(),
            },
            cancel,
        )? {
            Response::Tile(t) => Ok(Tile {
                key: key.clone(),
                x0: t.x0,
                y0: t.y0,
                w: t.w,
                h: t.h,
                factor: t.factor,
                data: t.data.values().map_err(Error::Other)?.into(),
                stats: t.stats,
                // Not sent: known anyway when no value is missing.
                counts: None,
            }),
            _ => Err(Error::Other("unexpected reply".into())),
        }
    }

    fn point_series(
        &self,
        var: &Variable,
        along: usize,
        fixed: &[usize],
        cancel: &CancelToken,
        progress: &dyn Fn(f32),
    ) -> Result<Vec<f32>> {
        let r = self.call(
            |handle| Request::PointSeries {
                handle,
                var: var.path.clone(),
                along,
                fixed: fixed.to_vec(),
            },
            cancel,
        )?;
        progress(1.0);
        match r {
            Response::Series(f) => Ok(f.0.to_vec()),
            _ => Err(Error::Other("unexpected reply".into())),
        }
    }

    fn area_series(
        &self,
        var: &Variable,
        along: usize,
        x: (usize, usize, usize),
        y: (usize, usize, usize),
        fixed: &[usize],
        weights: Option<&[f64]>,
        cancel: &CancelToken,
        progress: &dyn Fn(f32),
    ) -> Result<Vec<f32>> {
        let w = weights.map(|w| w.to_vec());
        let r = self.call(
            |handle| Request::AreaSeries {
                handle,
                var: var.path.clone(),
                along,
                x,
                y,
                fixed: fixed.to_vec(),
                weights: w.clone(),
            },
            cancel,
        )?;
        progress(1.0);
        match r {
            Response::Series(f) => Ok(f.0.to_vec()),
            _ => Err(Error::Other("unexpected reply".into())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The flat indices a slab selects from an array of `shape`, in order.
    fn indices(slab: &Hyperslab, shape: &[usize]) -> Vec<usize> {
        let mut out = vec![0usize];
        for (d, s) in slab.0.iter().enumerate() {
            out = out
                .iter()
                .flat_map(|&base| (0..s.count).map(move |i| base * shape[d] + s.source_index(i)))
                .collect();
        }
        out
    }

    #[test]
    fn pieces_join_into_the_slab() {
        let shape = [3, 7, 11, 13];
        let slabs = [
            Hyperslab::full(&shape),
            Hyperslab(vec![
                DimSlice::index(1),
                DimSlice::strided(1, 7, 2),
                DimSlice::range(2, 11),
                DimSlice::strided(0, 13, 3),
            ]),
            Hyperslab(vec![
                DimSlice::index(2),
                DimSlice::index(3),
                DimSlice::index(4),
                DimSlice::range(0, 13),
            ]),
        ];
        for slab in &slabs {
            let whole = indices(slab, &shape);
            for max in [1, 2, 5, 13, 40, 143, 1000, 100_000] {
                let pieces = split_slab(slab, max);
                let joined: Vec<usize> = pieces.iter().flat_map(|p| indices(p, &shape)).collect();
                assert_eq!(joined, whole, "max {max}");
                for p in &pieces {
                    assert!(p.num_elements().unwrap() <= max.max(1), "max {max}");
                }
                if whole.len() <= max {
                    assert_eq!(pieces.len(), 1);
                }
            }
        }
        // Rows fit: whole rows per piece, not a piece per element.
        assert_eq!(split_slab(&Hyperslab::full(&[100, 1000]), 25_000).len(), 4);
    }
}
