//! Remote datasets: a [`RemoteHost`] holds the current connection to one
//! machine (replaced on reconnect); a [`RemoteSource`] is a file there.

use crate::session::Session;
use firstlook_core::analysis::DerivedSpec;
use firstlook_core::model::{DatasetMeta, Variable};
use firstlook_core::selection::Hyperslab;
use firstlook_core::source::next_uid;
use firstlook_core::tiles::{Tile, TileKey};
use firstlook_core::{CancelToken, DataSource, Error, Location, NdArray, Result, ServerOps};
use firstlook_protocol::{DirEntry, Handle, Request, Response};
use parking_lot::{Mutex, RwLock};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

pub struct RemoteHost {
    /// The name the user connected to (an `~/.ssh/config` alias or host).
    pub name: String,
    session: RwLock<Option<Arc<Session>>>,
    generation: AtomicU64,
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
        })
    }

    /// Install a (new) connection; open files re-open on next use.
    pub fn set_session(&self, s: Arc<Session>) {
        *self.session.write() = Some(s);
        self.generation.fetch_add(1, Ordering::SeqCst);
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
        match self.call(
            |handle| Request::ReadF32 {
                handle,
                var: var.to_string(),
                slab: slab.clone(),
            },
            cancel,
        )? {
            Response::F32 { shape, data } => Ok(NdArray {
                shape,
                data: data.0,
            }),
            _ => Err(Error::Other("unexpected reply".into())),
        }
    }

    fn read_display(
        &self,
        var: &str,
        slab: &Hyperslab,
        cancel: &CancelToken,
    ) -> Option<Result<NdArray<f32>>> {
        let r = self.call(
            |handle| Request::ReadDisplay {
                handle,
                var: var.to_string(),
                slab: slab.clone(),
            },
            cancel,
        );
        Some(match r {
            Ok(Response::F16 { shape, data }) => Ok(NdArray::new(shape, data.values())),
            Ok(_) => Err(Error::Other("unexpected reply".into())),
            Err(e) => Err(e),
        })
    }

    fn read_f64(&self, var: &str, slab: &Hyperslab, cancel: &CancelToken) -> Result<NdArray<f64>> {
        match self.call(
            |handle| Request::ReadF64 {
                handle,
                var: var.to_string(),
                slab: slab.clone(),
            },
            cancel,
        )? {
            Response::F64 { shape, data } => Ok(NdArray::new(shape, data)),
            _ => Err(Error::Other("unexpected reply".into())),
        }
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
                data: t.data.0,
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
