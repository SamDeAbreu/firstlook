//! Open a local file with the right backend, chosen by its magic bytes.

use crate::error::{Error, Result};
use crate::source::SharedSource;
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    NetCdf3,
    Hdf5,
    Hdf4,
    Unknown,
}

/// Identify a file by its signature. HDF5 superblocks may sit at offset 0,
/// 512, 1024, 2048... (user block).
pub fn sniff(path: &Path) -> Result<FileKind> {
    let mut f = std::fs::File::open(path)?;
    let mut head = vec![0u8; 8];
    let n = f.read(&mut head)?;
    head.truncate(n);
    if head.starts_with(b"CDF\x01") || head.starts_with(b"CDF\x02") || head.starts_with(b"CDF\x05")
    {
        return Ok(FileKind::NetCdf3);
    }
    if head.starts_with(&[0x0e, 0x03, 0x13, 0x01]) {
        return Ok(FileKind::Hdf4);
    }
    const HDF5_SIG: &[u8] = b"\x89HDF\r\n\x1a\n";
    use std::io::{Seek, SeekFrom};
    let len = f.metadata()?.len();
    let mut off = 0u64;
    while off + 8 <= len && off <= 1 << 20 {
        f.seek(SeekFrom::Start(off))?;
        let mut sig = [0u8; 8];
        if f.read_exact(&mut sig).is_ok() && sig == HDF5_SIG {
            return Ok(FileKind::Hdf5);
        }
        off = if off == 0 { 512 } else { off * 2 };
    }
    Ok(FileKind::Unknown)
}

/// File extensions offered in open dialogs.
pub const EXTENSIONS: &[&str] = &[
    "nc", "nc4", "netcdf", "cdf", "h5", "hdf5", "he5", "hdf", "nc3",
];

/// Open a local dataset.
pub fn open_path(path: &Path) -> Result<SharedSource> {
    if !path.exists() {
        return Err(Error::Open {
            path: path.display().to_string(),
            reason: "file not found".into(),
        });
    }
    if path.is_dir() {
        return Err(Error::Open {
            path: path.display().to_string(),
            reason: "is a directory (Zarr stores are not supported yet)".into(),
        });
    }
    let kind = sniff(path)?;
    match kind {
        FileKind::NetCdf3 | FileKind::Hdf5 => open_netcdf(path),
        FileKind::Hdf4 => Err(Error::UnsupportedFormat(format!(
            "{} is HDF4, which this build does not read",
            path.display()
        ))),
        FileKind::Unknown => Err(Error::UnsupportedFormat(format!(
            "{} is not a NetCDF or HDF5 file",
            path.display()
        ))),
    }
}

#[cfg(all(feature = "netcdf", not(target_arch = "wasm32")))]
fn open_netcdf(path: &Path) -> Result<SharedSource> {
    let src = crate::backends::netcdf::NetcdfSource::open(path)?;
    Ok(Arc::new(src))
}

#[cfg(not(all(feature = "netcdf", not(target_arch = "wasm32"))))]
fn open_netcdf(path: &Path) -> Result<SharedSource> {
    let _ = Arc::<()>::new(());
    Err(Error::UnsupportedFormat(format!(
        "{}: this build has no netCDF reader",
        path.display()
    )))
}

/// `path` without Windows' `\\?\` "verbatim" prefix (which
/// `std::fs::canonicalize` adds and netCDF-C cannot open): `\\?\C:\x`
/// becomes `C:\x` and `\\?\UNC\server\share` becomes `\\server\share`.
/// Other paths are returned unchanged.
pub fn simplify_path(path: &std::path::Path) -> std::path::PathBuf {
    let Some(s) = path.to_str() else {
        return path.to_path_buf();
    };
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}").into();
    }
    match s.strip_prefix(r"\\?\") {
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.into(),
        _ => path.to_path_buf(),
    }
}

#[cfg(test)]
mod simplify_tests {
    use super::simplify_path;
    use std::path::Path;

    #[test]
    fn strips_verbatim_prefixes() {
        assert_eq!(
            simplify_path(Path::new(r"\\?\D:\a\b.nc")),
            Path::new(r"D:\a\b.nc")
        );
        assert_eq!(
            simplify_path(Path::new(r"\\?\UNC\srv\share\x")),
            Path::new(r"\\srv\share\x")
        );
        assert_eq!(
            simplify_path(Path::new("/home/u/x.nc")),
            Path::new("/home/u/x.nc")
        );
        assert_eq!(
            simplify_path(Path::new(r"\\?\GLOBALROOT\x")),
            Path::new(r"\\?\GLOBALROOT\x")
        );
    }
}
