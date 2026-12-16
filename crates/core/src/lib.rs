//! FirstLook core: the data model shared by every front end and transport.
//!
//! - [`model`]: datasets, groups, variables, attributes.
//! - [`cf`]: CF-convention decoding (packing, fill values, time, axes).
//! - [`source`]: the [`DataSource`] trait that format readers and the
//!   remote client implement.
//! - [`backends`]: format readers (netCDF-C/HDF5 on native targets).

pub mod analysis;
pub mod backends;
pub mod cache;
pub mod cf;
pub mod coords;
pub mod diskcache;
pub mod error;
pub mod fdlimit;
pub mod mesh;
pub mod model;
pub mod multi;
pub mod open;
pub mod resume;
pub mod save;
pub mod selection;
pub mod series;
pub mod source;
pub mod stats;
pub mod tiles;

pub use error::{Error, Result};
pub use model::{AttrValue, Attribute, DType, DatasetMeta, Dimension, Group, Storage, Variable};
pub use selection::{DimSlice, Hyperslab};
pub use source::{CancelToken, DataSource, Location, NdArray, ServerOps, SharedSource};
pub use stats::Stats;

/// Version string shared by client and agent (checked on connect).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
