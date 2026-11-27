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
}

pub type SharedSource = Arc<dyn DataSource>;
