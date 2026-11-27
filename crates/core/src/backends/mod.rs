//! Format readers. Each implements [`crate::DataSource`].

#[cfg(all(feature = "netcdf", not(target_arch = "wasm32")))]
mod h5chunks;
#[cfg(all(feature = "netcdf", not(target_arch = "wasm32")))]
pub mod netcdf;
