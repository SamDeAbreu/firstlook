//! The `DataSource` seam: every format reader (and the remote protocol client)
//! implements this, and nothing above it knows which one it is talking to.

use crate::error::{Error, Result};
use crate::model::DatasetMeta;
use crate::selection::Hyperslab;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Shared cancellation flag. Readers check it between chunks/rows.
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    pub fn check(&self) -> Result<()> {
        if self.is_cancelled() {
            Err(Error::Cancelled)
        } else {
            Ok(())
        }
    }
}

/// A dense N-d array in row-major (C) order.
#[derive(Debug, Clone, PartialEq)]
pub struct NdArray<T> {
    pub shape: Vec<usize>,
    pub data: Arc<[T]>,
}

impl<T: Copy> NdArray<T> {
    pub fn new(shape: Vec<usize>, data: impl Into<Arc<[T]>>) -> Self {
        let data = data.into();
        debug_assert_eq!(shape.iter().product::<usize>(), data.len());
        NdArray { shape, data }
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Drop length-1 dimensions.
    pub fn squeezed(&self) -> NdArray<T> {
        NdArray {
            shape: self.shape.iter().copied().filter(|&n| n != 1).collect(),
            data: self.data.clone(),
        }
    }
}

/// Where a dataset lives.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Location {
    Local(std::path::PathBuf),
    /// `ssh://host/path` (milestone 3).
    Remote {
        host: String,
        path: String,
    },
}

impl Location {
    pub fn display(&self) -> String {
        match self {
            Location::Local(p) => p.display().to_string(),
            Location::Remote { host, path } => format!("ssh://{host}{path}"),
        }
    }

    pub fn file_name(&self) -> String {
        let s = match self {
            Location::Local(p) => {
                return p
                    .file_name()
                    .map(|f| f.to_string_lossy().into_owned())
                    .unwrap_or_else(|| p.display().to_string());
            }
            Location::Remote { path, .. } => path,
        };
        s.rsplit('/').next().unwrap_or(s).to_string()
    }
}

/// A readable dataset. Implementations must be cheap to share across threads;
/// they serialize access to non-thread-safe libraries internally.
///
/// Reads return *raw* stored values converted to the requested float type;
/// CF decoding (scale/offset, fill values) is applied above this layer by
/// [`crate::cf::Decoder`], so remote and local paths decode identically.
pub trait DataSource: Send + Sync {
    fn location(&self) -> &Location;

    /// Identity of this open dataset for cache keys (unique per process).
    fn uid(&self) -> u64;

    /// Metadata gathered at open time. Must be cheap to call.
    fn metadata(&self) -> Arc<DatasetMeta>;

    /// Read a hyperslab of a numeric variable as `f32`.
    fn read_f32(&self, var: &str, slab: &Hyperslab, cancel: &CancelToken) -> Result<NdArray<f32>>;

    /// Read a hyperslab of a numeric variable as `f64` (coordinates, time).
    fn read_f64(&self, var: &str, slab: &Hyperslab, cancel: &CancelToken) -> Result<NdArray<f64>>;

    /// Read a char/string variable as strings (one per element of the
    /// leading dimensions; char arrays join their last dimension).
    fn read_strings(&self, var: &str) -> Result<Vec<String>> {
        Err(Error::NotNumeric(var.to_string()))
    }

    /// Sources that compute tiles and series next to the data (the remote
    /// agent) return them here; local sources build them from blocks.
    fn server_ops(&self) -> Option<&dyn ServerOps> {
        None
    }

    /// Add a derived variable (see [`crate::analysis`]) and return its
    /// metadata; afterwards `metadata()` lists it.
    fn define(&self, spec: &crate::analysis::DerivedSpec) -> Result<crate::model::Variable> {
        let _ = spec;
        Err(Error::Other(
            "this source cannot compute derived variables".into(),
        ))
    }

    /// Remove a derived variable added with [`DataSource::define`].
    fn remove_derived(&self, path: &str) -> Result<()> {
        Err(Error::NoSuchVariable(path.to_string()))
    }

    /// Change the definition of a derived variable in place (see
    /// [`crate::analysis::DerivedSource::redefine`]): its metadata, and the
    /// paths whose values may have changed.
    fn redefine(
        &self,
        path: &str,
        spec: &crate::analysis::DerivedSpec,
    ) -> Result<(crate::model::Variable, Vec<String>)> {
        let _ = spec;
        Err(Error::NoSuchVariable(path.to_string()))
    }

    /// The specs of the derived variables defined here, in the order they
    /// were defined (so replaying them recreates the same variables).
    fn derived_specs(&self) -> Vec<crate::analysis::DerivedSpec> {
        vec![]
    }

    /// Radius of the planet (m) that derived variables use on longitude/
    /// latitude grids; `None` for sources without derived variables.
    fn radius(&self) -> Option<f64> {
        None
    }

    /// Change the planet radius (m) used by derived variables; their values
    /// are computed again.
    fn set_radius(&self, radius: f64) -> Result<()> {
        let _ = radius;
        Err(Error::Other(
            "this source cannot compute derived variables".into(),
        ))
    }

    /// Python (netCDF4 + numpy) computing derived variable `path` the way
    /// it is computed here, from the dataset open as `ds`; the names it
    /// defines start with `prefix`.
    fn python_code(
        &self,
        path: &str,
        ds: &str,
        prefix: &str,
    ) -> Result<crate::analysis::PythonCode> {
        let _ = (path, ds, prefix);
        Err(Error::Other(
            "this source cannot write Python for derived variables".into(),
        ))
    }

    /// CF-decoded values of `var` over `slab` for display only, where a
    /// source can send them more compactly than exact floats (a remote
    /// source sends half floats over the values' own range). `None`: read
    /// exactly instead (see [`crate::coords::read_display_f32`]).
    fn read_display(
        &self,
        _var: &str,
        _slab: &Hyperslab,
        _cancel: &CancelToken,
    ) -> Option<Result<NdArray<f32>>> {
        None
    }

    /// The local file `var`'s stored values come from, for caches that
    /// outlive the process ([`crate::diskcache`]). `None` (the default)
    /// when that is not one file: derived, remote, in-memory or
    /// aggregated data.
    fn cache_file(&self, var: &str) -> Option<std::path::PathBuf> {
        let _ = var;
        None
    }

    /// What a persistent cache keys `var`'s values on: a local file whose
    /// size and modification time are checked, plus text describing
    /// anything else the values depend on (a derived variable's
    /// definition). `None` means the values must not be cached.
    fn cache_identity(&self, var: &str) -> Option<(std::path::PathBuf, String)> {
        self.cache_file(var).map(|f| (f, String::new()))
    }

    /// The file derived variables of this dataset can be saved into, or
    /// why there is none (several files, memory, not NetCDF). Cheap: does
    /// not check permissions (saving does).
    fn save_target(&self) -> std::result::Result<crate::save::SaveTarget, String> {
        Err("only a dataset read from one NetCDF file can take new variables".into())
    }

    /// Compute all of derived variable `var` and add it to the file this
    /// dataset reads, as `name` in the same group (see [`crate::save`]).
    /// Afterwards `metadata()` lists it as a stored variable.
    fn save_derived(
        &self,
        var: &str,
        name: &str,
        cancel: &CancelToken,
        progress: &dyn Fn(f32),
    ) -> Result<crate::save::SavedVar> {
        let _ = (var, name, cancel, progress);
        Err(Error::Other(
            "this dataset cannot save derived variables into its file".into(),
        ))
    }

    /// Add the variables of `plan` to the file, with values from `data`;
    /// the file's metadata is read again afterwards. Only sources reading
    /// one local NetCDF file can.
    fn append_to_file(
        &self,
        plan: &crate::save::AppendPlan,
        data: &mut crate::save::PieceFn<'_>,
        cancel: &CancelToken,
        progress: &dyn Fn(f32),
    ) -> Result<()> {
        let _ = (plan, data, cancel, progress);
        Err(Error::Other("this dataset cannot be written to".into()))
    }

    /// Whether the data lives on another machine (for UI badges).
    fn is_remote(&self) -> bool {
        matches!(self.location(), Location::Remote { .. })
    }
}

/// Operations a data server performs itself, so only results cross the wire.
pub trait ServerOps: Send + Sync {
    fn tile(
        &self,
        var: &crate::model::Variable,
        key: &crate::tiles::TileKey,
        cancel: &CancelToken,
    ) -> Result<crate::tiles::Tile>;

    fn point_series(
        &self,
        var: &crate::model::Variable,
        along: usize,
        fixed: &[usize],
        cancel: &CancelToken,
        progress: &dyn Fn(f32),
    ) -> Result<Vec<f32>>;

    #[allow(clippy::too_many_arguments)]
    fn area_series(
        &self,
        var: &crate::model::Variable,
        along: usize,
        x: (usize, usize, usize),
        y: (usize, usize, usize),
        fixed: &[usize],
        weights: Option<&[f64]>,
        cancel: &CancelToken,
        progress: &dyn Fn(f32),
    ) -> Result<Vec<f32>>;

    /// Requests the server can work on at once (its CPUs), if known.
    fn parallelism(&self) -> Option<usize> {
        None
    }
}

pub type SharedSource = Arc<dyn DataSource>;

static NEXT_UID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// A fresh process-unique id for a newly opened source.
pub fn next_uid() -> u64 {
    NEXT_UID.fetch_add(1, Ordering::Relaxed)
}

/// Wraps a source and delays every read, to test and benchmark remote-like
/// conditions without a network: `latency` per call plus transfer time at
/// `bytes_per_sec` for the returned data.
pub struct LatencySource {
    pub inner: SharedSource,
    pub latency: std::time::Duration,
    pub bytes_per_sec: f64,
}

impl LatencySource {
    fn wait(&self, bytes: usize, cancel: &CancelToken) -> Result<()> {
        let transfer = if self.bytes_per_sec > 0.0 {
            bytes as f64 / self.bytes_per_sec
        } else {
            0.0
        };
        let total = self.latency + std::time::Duration::from_secs_f64(transfer);
        // Sleep in small steps so cancellation stays responsive.
        let end = std::time::Instant::now() + total;
        while std::time::Instant::now() < end {
            cancel.check()?;
            std::thread::sleep(
                (end - std::time::Instant::now()).min(std::time::Duration::from_millis(5)),
            );
        }
        Ok(())
    }
}

impl DataSource for LatencySource {
    fn location(&self) -> &Location {
        self.inner.location()
    }
    fn uid(&self) -> u64 {
        self.inner.uid()
    }
    fn metadata(&self) -> Arc<DatasetMeta> {
        self.inner.metadata()
    }
    fn read_f32(&self, var: &str, slab: &Hyperslab, cancel: &CancelToken) -> Result<NdArray<f32>> {
        let out = self.inner.read_f32(var, slab, cancel)?;
        self.wait(out.len() * 4, cancel)?;
        Ok(out)
    }
    fn read_display(
        &self,
        var: &str,
        slab: &Hyperslab,
        cancel: &CancelToken,
    ) -> Option<Result<NdArray<f32>>> {
        let out = self.inner.read_display(var, slab, cancel)?;
        Some(out.and_then(|o| {
            self.wait(o.len() * 2, cancel)?;
            Ok(o)
        }))
    }
    fn read_f64(&self, var: &str, slab: &Hyperslab, cancel: &CancelToken) -> Result<NdArray<f64>> {
        let out = self.inner.read_f64(var, slab, cancel)?;
        self.wait(out.len() * 8, cancel)?;
        Ok(out)
    }
    fn read_strings(&self, var: &str) -> Result<Vec<String>> {
        self.wait(0, &CancelToken::new())?;
        self.inner.read_strings(var)
    }
    fn server_ops(&self) -> Option<&dyn ServerOps> {
        self.inner.server_ops()
    }
}

/// An in-memory dataset: for tests, examples and generated fields.
pub struct MemSource {
    location: Location,
    uid: u64,
    meta: Arc<DatasetMeta>,
    data: std::collections::HashMap<String, Arc<[f64]>>,
}

impl MemSource {
    /// A dataset with root-group variables (`name`, dims as `(dim, len)`,
    /// attributes, row-major values).
    #[allow(clippy::type_complexity)]
    pub fn new(
        title: &str,
        vars: Vec<(
            &str,
            Vec<(&str, usize)>,
            Vec<(&str, crate::model::AttrValue)>,
            Vec<f64>,
        )>,
    ) -> MemSource {
        use crate::model::{Attribute, Dimension, Group, Variable};
        let mut root = Group {
            name: "/".into(),
            path: "/".into(),
            ..Default::default()
        };
        let mut data = std::collections::HashMap::new();
        for (name, dims, attrs, values) in vars {
            let dims: Vec<Dimension> = dims
                .into_iter()
                .map(|(n, len)| Dimension {
                    name: n.into(),
                    len,
                    unlimited: false,
                })
                .collect();
            for d in &dims {
                if !root.dims.iter().any(|x| x.name == d.name) {
                    root.dims.push(d.clone());
                }
            }
            let n: usize = dims.iter().map(|d| d.len).product();
            assert_eq!(
                values.len(),
                n,
                "{name}: {} values for {n} elements",
                values.len()
            );
            let path = format!("/{name}");
            root.variables.push(Variable {
                name: name.into(),
                path: path.clone(),
                dims,
                dtype: crate::model::DType::F64,
                attrs: attrs
                    .into_iter()
                    .map(|(n, v)| Attribute {
                        name: n.into(),
                        value: v,
                    })
                    .collect(),
                storage: Default::default(),
            });
            data.insert(path, Arc::from(values));
        }
        MemSource {
            location: Location::Local(std::path::PathBuf::from(title)),
            uid: next_uid(),
            meta: Arc::new(DatasetMeta {
                title: title.into(),
                format: "memory".into(),
                root,
            }),
            data,
        }
    }

    fn read(&self, var: &str, slab: &Hyperslab) -> Result<(Vec<usize>, Vec<f64>)> {
        let v = self
            .meta
            .variable(var)
            .ok_or_else(|| Error::NoSuchVariable(var.to_string()))?;
        let shape = v.shape();
        slab.validate(&shape)?;
        let data = &self.data[var];
        let rank = shape.len();
        let mut strides = vec![1usize; rank];
        for d in (0..rank.saturating_sub(1)).rev() {
            strides[d] = strides[d + 1] * shape[d + 1];
        }
        let out_shape = slab.shape();
        let total: usize = out_shape.iter().product();
        let mut out = Vec::with_capacity(total);
        let mut k = vec![0usize; rank];
        for _ in 0..total {
            let off: usize = (0..rank)
                .map(|d| slab.0[d].source_index(k[d]) * strides[d])
                .sum();
            out.push(data[off]);
            for d in (0..rank).rev() {
                k[d] += 1;
                if k[d] < out_shape[d] {
                    break;
                }
                k[d] = 0;
            }
        }
        Ok((out_shape, out))
    }
}

impl DataSource for MemSource {
    fn location(&self) -> &Location {
        &self.location
    }
    fn uid(&self) -> u64 {
        self.uid
    }
    fn metadata(&self) -> Arc<DatasetMeta> {
        self.meta.clone()
    }
    fn read_f32(&self, var: &str, slab: &Hyperslab, _: &CancelToken) -> Result<NdArray<f32>> {
        let (s, v) = self.read(var, slab)?;
        Ok(NdArray::new(
            s,
            v.into_iter().map(|x| x as f32).collect::<Vec<_>>(),
        ))
    }
    fn read_f64(&self, var: &str, slab: &Hyperslab, _: &CancelToken) -> Result<NdArray<f64>> {
        let (s, v) = self.read(var, slab)?;
        Ok(NdArray::new(s, v))
    }
}
