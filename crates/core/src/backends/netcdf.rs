//! NetCDF (classic, 64-bit offset, CDF5, NetCDF-4) and HDF5 reader on
//! netCDF-C, built statically together with HDF5.
//!
//! netCDF-C is not thread-safe, so every call holds the library's global
//! (re-entrant) lock. Large reads are split into blocks so that cancellation
//! is checked between them and other files get a turn at the lock.

use super::h5chunks::{H5File, OutElem};
use crate::error::{Error, Result};
use crate::model::{
    AttrValue, Attribute, DType, DatasetMeta, Dimension, Group, Storage, Variable, join_path,
};
use crate::selection::{DimSlice, Hyperslab};
use crate::source::{CancelToken, DataSource, Location, NdArray};
use netcdf_sys as nc;
use parking_lot::{Mutex, RwLock};
use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_int};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

const BACKEND: &str = "netCDF";
/// Elements per block read; between blocks the reader checks cancellation.
const BLOCK_ELEMS: usize = 1 << 20;

/// Holds netCDF-C's global lock for the rest of the scope.
macro_rules! nc_lock {
    () => {
        nc::libnetcdf_lock.lock()
    };
}

fn check(code: c_int) -> Result<()> {
    if code == nc::NC_NOERR {
        return Ok(());
    }
    // SAFETY: nc_strerror returns a static string for any code.
    let msg = unsafe { CStr::from_ptr(nc::nc_strerror(code)) }
        .to_string_lossy()
        .into_owned();
    Err(Error::backend(BACKEND, msg))
}

/// Read data despite NC_ERANGE (out-of-range values during type conversion
/// are still written, as the nearest representable value).
fn check_read(code: c_int) -> Result<()> {
    if code == nc::NC_ERANGE {
        Ok(())
    } else {
        check(code)
    }
}

fn name_buf() -> Vec<u8> {
    vec![0u8; nc::NC_MAX_NAME as usize + 1]
}

fn buf_to_string(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

#[derive(Debug, Clone, Copy)]
struct VarHandle {
    ncid: c_int,
    varid: c_int,
    xtype: c_int,
}

/// What one opening of the file holds: netCDF-C's id, the metadata read
/// then, and per variable its ids and shape. Replaced as a whole when the
/// file is written to (see [`NetcdfSource::append`]).
struct Inner {
    /// -1 while the file is closed (it could not be opened again).
    ncid: c_int,
    meta: Arc<DatasetMeta>,
    handles: HashMap<String, VarHandle>,
    shapes: HashMap<String, Vec<usize>>,
    /// HDF5 handle for parallel chunk decoding (NetCDF-4/HDF5 files only).
    h5: Option<H5File>,
}

/// An open netCDF/HDF5 file.
pub struct NetcdfSource {
    location: Location,
    uid: u64,
    /// Reads hold it shared; writing into the file holds it exclusively,
    /// so reads wait while the file is closed and open for writing.
    inner: RwLock<Inner>,
    /// Reads served by parallel chunk decoding.
    fast_reads: std::sync::atomic::AtomicU64,
    /// Key in [`OPEN_FILES`].
    registered: PathBuf,
}

/// How many times each file is open in this process (by canonical path):
/// writing into a file open more than once would leave the other
/// openings reading a changed file through stale handles.
static OPEN_FILES: LazyLock<Mutex<HashMap<PathBuf, usize>>> = LazyLock::new(Default::default);

fn file_key(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

impl std::fmt::Debug for NetcdfSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NetcdfSource")
            .field("location", &self.location)
            .finish()
    }
}

impl Drop for NetcdfSource {
    fn drop(&mut self) {
        {
            let mut open = OPEN_FILES.lock();
            if let Some(n) = open.get_mut(&self.registered) {
                *n -= 1;
                if *n == 0 {
                    open.remove(&self.registered);
                }
            }
        }
        // `Inner` closes the file when it drops.
    }
}

impl Inner {
    /// Open `path` read-only and read its metadata.
    fn open(path: &Path, title: String) -> Result<Inner> {
        // Programs started meanwhile must not hold the file (and HDF5's
        // lock on it): see `fdlimit::opening`.
        crate::fdlimit::opening(|| Self::open_inner(path, title))
    }

    fn open_inner(path: &Path, title: String) -> Result<Inner> {
        let cpath = path_to_cstring(path)?;
        let mut ncid = 0;
        {
            let _g = nc_lock!();
            // Before opening: netCDF-C marks variables whose filters HDF5
            // lacks as unreadable when it opens the file.
            super::h5chunks::register_zstd();
            // SAFETY: valid C string and out-pointer.
            let code = unsafe { nc::nc_open(cpath.as_ptr(), nc::NC_NOWRITE, &mut ncid) };
            check(code).map_err(|e| Error::Open {
                path: path.display().to_string(),
                reason: e.to_string(),
            })?;
        }
        let mut inner = Inner {
            ncid,
            meta: Arc::new(DatasetMeta {
                title: String::new(),
                format: String::new(),
                root: Group::default(),
            }),
            handles: HashMap::new(),
            shapes: HashMap::new(),
            h5: None,
        };
        let _g = nc_lock!();
        let format = inner.format_name();
        if inner.is_hdf5_based() && std::env::var_os("FIRSTLOOK_NO_FAST_CHUNKS").is_none() {
            inner.h5 = H5File::open(path, &cpath);
        }
        // On failure `inner` drops, which closes the file.
        let root = inner.read_group(ncid, "/", "/", &HashMap::new())?;
        inner.meta = Arc::new(DatasetMeta {
            title,
            format,
            root,
        });
        Ok(inner)
    }

    /// Close the file (HDF5's handle first); reads fail until it is open
    /// again. The caller holds the netCDF lock.
    fn close(&mut self) {
        self.h5 = None;
        if self.ncid >= 0 {
            // SAFETY: ncid came from nc_open and is closed once.
            unsafe { nc::nc_close(self.ncid) };
            self.ncid = -1;
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        let _g = nc_lock!();
        self.close();
    }
}

impl NetcdfSource {
    pub fn open(path: &Path) -> Result<NetcdfSource> {
        let location = Location::Local(path.to_path_buf());
        let inner = Inner::open(path, location.file_name())?;
        let registered = file_key(path);
        *OPEN_FILES.lock().entry(registered.clone()).or_insert(0) += 1;
        Ok(NetcdfSource {
            location,
            uid: crate::source::next_uid(),
            inner: RwLock::new(inner),
            fast_reads: Default::default(),
            registered,
        })
    }

    /// Whether reads may use parallel chunk decoding.
    pub fn fast_chunks(&self) -> bool {
        self.inner.read_recursive().h5.is_some()
    }

    /// How many reads parallel chunk decoding has served.
    pub fn fast_reads(&self) -> u64 {
        self.fast_reads.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Read everything through netCDF-C (for tests and comparisons).
    #[doc(hidden)]
    pub fn disable_fast_chunks(&mut self) {
        self.inner.get_mut().h5 = None;
    }

    /// Read through [`super::h5chunks`] when the variable allows it. `None` means
    /// use netCDF-C.
    fn read_fast<T: OutElem + Default>(
        &self,
        inner: &Inner,
        var: &str,
        slab: &Hyperslab,
        cancel: &CancelToken,
    ) -> Option<Result<NdArray<T>>> {
        let h5 = inner.h5.as_ref()?;
        let (h, shape) = inner.handle(var).ok()?;
        if !map_type(h.xtype).is_numeric() || slab.validate(shape).is_err() {
            return None;
        }
        let ds = h5.dataset(var, shape)?;
        let total = slab.num_elements()?;
        // Read straight into the array's shared buffer: no second copy.
        let mut out: Arc<[T]> = std::iter::repeat_n(T::default(), total).collect();
        let buf = Arc::get_mut(&mut out).expect("a fresh buffer is unshared");
        match h5.read(&ds, slab, cancel, buf) {
            Ok(true) => {
                self.fast_reads
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Some(Ok(NdArray::new(slab.shape(), out)))
            }
            Ok(false) => None,
            Err(e) if e.is_cancelled() => Some(Err(e)),
            Err(e) => {
                log::warn!("fast chunk read of {var} failed, using netCDF-C: {e}");
                None
            }
        }
    }
}

impl Inner {
    fn is_hdf5_based(&self) -> bool {
        let (mut fmt, mut mode) = (0, 0);
        // SAFETY: out-pointers are valid.
        let code = unsafe { nc::nc_inq_format_extended(self.ncid, &mut fmt, &mut mode) };
        code == nc::NC_NOERR && (fmt == nc::NC_FORMATX_NC4 || fmt == nc::NC_FORMATX_NC_HDF5)
    }

    fn format_name(&self) -> String {
        let (mut fmt, mut mode) = (0, 0);
        // SAFETY: out-pointers are valid.
        if unsafe { nc::nc_inq_format_extended(self.ncid, &mut fmt, &mut mode) } != nc::NC_NOERR {
            return "netCDF".into();
        }
        match fmt {
            nc::NC_FORMATX_NC3 => {
                if mode & nc::NC_64BIT_DATA != 0 {
                    "NetCDF-3 CDF5 (64-bit data)".into()
                } else if mode & nc::NC_64BIT_OFFSET != 0 {
                    "NetCDF-3 64-bit offset".into()
                } else {
                    "NetCDF-3 classic".into()
                }
            }
            nc::NC_FORMATX_NC_HDF5 => {
                // Files written by netCDF-4 carry a hidden `_NCProperties`
                // attribute; plain HDF5 files do not.
                let name = c"_NCProperties";
                let (mut xtype, mut len) = (0, 0usize);
                // SAFETY: NUL-terminated name and valid out-pointers.
                let has_props = unsafe {
                    nc::nc_inq_att(
                        self.ncid,
                        nc::NC_GLOBAL,
                        name.as_ptr(),
                        &mut xtype,
                        &mut len,
                    )
                } == nc::NC_NOERR;
                if !has_props {
                    "HDF5".into()
                } else if mode & nc::NC_CLASSIC_MODEL != 0 {
                    "NetCDF-4 classic model (HDF5)".into()
                } else {
                    "NetCDF-4 / HDF5".into()
                }
            }
            nc::NC_FORMATX_NC_HDF4 => "HDF4".into(),
            _ => "netCDF".into(),
        }
    }

    /// Read a group and its sub-groups. `visible` maps the ids of the
    /// dimensions defined in the parent groups to their descriptions.
    ///
    /// Each dimension is described once, here, and looked up by id for every
    /// variable: asking netCDF-C for the length of an unlimited dimension
    /// scans every variable, so asking per variable made opening quadratic in
    /// the number of variables.
    fn read_group(
        &mut self,
        ncid: c_int,
        name: &str,
        path: &str,
        visible: &HashMap<c_int, Dimension>,
    ) -> Result<Group> {
        let mut group = Group {
            name: name.to_string(),
            path: path.to_string(),
            ..Default::default()
        };

        // Dimensions defined in this group.
        let mut ndims = 0;
        // SAFETY: first call queries the count.
        check(unsafe { nc::nc_inq_dimids(ncid, &mut ndims, std::ptr::null_mut(), 0) })?;
        let mut dimids = vec![0; ndims as usize];
        if ndims > 0 {
            check(unsafe { nc::nc_inq_dimids(ncid, &mut ndims, dimids.as_mut_ptr(), 0) })?;
        }
        let unlimited = unlimited_dims(ncid);
        let mut visible = visible.clone();
        for id in dimids {
            let (dname, len) = dim_info(ncid, id)?;
            let dim = Dimension {
                name: dname,
                len,
                unlimited: unlimited.contains(&id),
            };
            visible.insert(id, dim.clone());
            group.dims.push(dim);
        }

        group.attrs = read_attrs(ncid, nc::NC_GLOBAL)?;

        // Variables.
        let mut nvars = 0;
        check(unsafe { nc::nc_inq_varids(ncid, &mut nvars, std::ptr::null_mut()) })?;
        let mut varids = vec![0; nvars as usize];
        if nvars > 0 {
            check(unsafe { nc::nc_inq_varids(ncid, &mut nvars, varids.as_mut_ptr()) })?;
        }
        for varid in varids {
            match self.read_variable(ncid, varid, path, &visible) {
                Ok(v) => group.variables.push(v),
                Err(e) => log::warn!("skipping variable {varid} in {path}: {e}"),
            }
        }

        // Sub-groups (netCDF-4 only; classic files report none).
        let mut ngrps = 0;
        if unsafe { nc::nc_inq_grps(ncid, &mut ngrps, std::ptr::null_mut()) } == nc::NC_NOERR
            && ngrps > 0
        {
            let mut ids = vec![0; ngrps as usize];
            check(unsafe { nc::nc_inq_grps(ncid, &mut ngrps, ids.as_mut_ptr()) })?;
            for gid in ids {
                let mut buf = name_buf();
                check(unsafe { nc::nc_inq_grpname(gid, buf.as_mut_ptr().cast()) })?;
                let gname = buf_to_string(&buf);
                let gpath = join_path(path, &gname);
                group
                    .groups
                    .push(self.read_group(gid, &gname, &gpath, &visible)?);
            }
        }
        Ok(group)
    }

    fn read_variable(
        &mut self,
        ncid: c_int,
        varid: c_int,
        group_path: &str,
        visible: &HashMap<c_int, Dimension>,
    ) -> Result<Variable> {
        let mut buf = name_buf();
        let (mut xtype, mut ndims, mut natts) = (0, 0, 0);
        // SAFETY: query ndims first, then the dimids.
        check(unsafe {
            nc::nc_inq_var(
                ncid,
                varid,
                buf.as_mut_ptr().cast(),
                &mut xtype,
                &mut ndims,
                std::ptr::null_mut(),
                &mut natts,
            )
        })?;
        let name = buf_to_string(&buf);
        let mut dimids = vec![0; ndims as usize];
        if ndims > 0 {
            check(unsafe {
                nc::nc_inq_var(
                    ncid,
                    varid,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    dimids.as_mut_ptr(),
                    std::ptr::null_mut(),
                )
            })?;
        }
        let mut dims = Vec::with_capacity(dimids.len());
        for id in &dimids {
            let dim = match visible.get(id) {
                Some(d) => d.clone(),
                // Not defined in this group or a parent (not expected).
                None => {
                    let (name, len) = dim_info(ncid, *id)?;
                    Dimension {
                        name,
                        len,
                        unlimited: unlimited_dims_all(ncid).contains(id),
                    }
                }
            };
            dims.push(dim);
        }
        let path = join_path(group_path, &name);
        let dtype = map_type(xtype);
        let storage = storage_info(ncid, varid, dims.len());
        self.handles
            .insert(path.clone(), VarHandle { ncid, varid, xtype });
        self.shapes
            .insert(path.clone(), dims.iter().map(|d| d.len).collect());
        Ok(Variable {
            name,
            path,
            dims,
            dtype,
            attrs: read_attrs(ncid, varid)?,
            storage,
        })
    }

    fn handle(&self, var: &str) -> Result<(VarHandle, &[usize])> {
        match (self.handles.get(var), self.shapes.get(var)) {
            (Some(h), Some(s)) => Ok((*h, s.as_slice())),
            _ => Err(Error::NoSuchVariable(var.to_string())),
        }
    }

    /// Read a hyperslab in blocks along the outermost selected dimension with
    /// more than one element. `read_block` performs one netCDF call.
    fn read_blocked<T: Copy + Default>(
        &self,
        var: &str,
        slab: &Hyperslab,
        cancel: &CancelToken,
        read_block: impl Fn(VarHandle, &[usize], &[usize], &[isize], &mut [T]) -> c_int,
    ) -> Result<NdArray<T>> {
        let (h, shape) = self.handle(var)?;
        let dtype = map_type(h.xtype);
        if !dtype.is_numeric() {
            return Err(Error::NotNumeric(var.to_string()));
        }
        slab.validate(shape)?;
        let out_shape = slab.shape();
        let total = slab
            .num_elements()
            .ok_or_else(|| Error::TooLarge(format!("{var}: selection overflows")))?;
        let mut out = vec![T::default(); total];
        if total == 0 {
            return Ok(NdArray::new(out_shape, out));
        }
        let check_read = |code: c_int| {
            if code == nc::NC_ENOFILTER {
                Err(filter_error(var, h))
            } else {
                check_read(code)
            }
        };
        if slab.0.is_empty() {
            // Scalar variable.
            let _g = nc_lock!();
            check_read(read_block(h, &[], &[], &[], &mut out))?;
            return Ok(NdArray::new(out_shape, out));
        }

        // Split along the first dimension with count > 1.
        let split = slab.0.iter().position(|d| d.count > 1).unwrap_or(0);
        let inner: usize = slab.0[split + 1..].iter().map(|d| d.count).product();
        let outer_before: usize = slab.0[..split].iter().map(|d| d.count).product();
        debug_assert_eq!(outer_before, 1);
        let rows_per_block = (BLOCK_ELEMS / inner.max(1)).max(1);
        let split_dim: DimSlice = slab.0[split];

        let stride: Vec<isize> = slab.0.iter().map(|d| d.stride as isize).collect();
        let mut row = 0;
        while row < split_dim.count {
            cancel.check()?;
            let n = rows_per_block.min(split_dim.count - row);
            let mut start: Vec<usize> = slab.0.iter().map(|d| d.start).collect();
            let mut count: Vec<usize> = slab.0.iter().map(|d| d.count).collect();
            start[split] = split_dim.source_index(row);
            count[split] = n;
            let dst = &mut out[row * inner..(row + n) * inner];
            {
                let _g = nc_lock!();
                check_read(read_block(h, &start, &count, &stride, dst))?;
            }
            row += n;
        }
        Ok(NdArray::new(out_shape, out))
    }
}

impl DataSource for NetcdfSource {
    fn location(&self) -> &Location {
        &self.location
    }

    fn cache_file(&self, _var: &str) -> Option<std::path::PathBuf> {
        match &self.location {
            Location::Local(p) => Some(p.clone()),
            Location::Remote { .. } => None,
        }
    }

    fn uid(&self) -> u64 {
        self.uid
    }

    fn metadata(&self) -> Arc<DatasetMeta> {
        self.inner.read_recursive().meta.clone()
    }

    fn read_f32(&self, var: &str, slab: &Hyperslab, cancel: &CancelToken) -> Result<NdArray<f32>> {
        let inner = self.inner.read_recursive();
        if let Some(r) = self.read_fast(&inner, var, slab, cancel) {
            return r;
        }
        inner.read_blocked(
            var,
            slab,
            cancel,
            |h, start, count, stride, dst: &mut [f32]| {
                // SAFETY: dst holds product(count) elements; slices have ndims entries.
                unsafe {
                    nc::nc_get_vars_float(
                        h.ncid,
                        h.varid,
                        start.as_ptr(),
                        count.as_ptr(),
                        stride.as_ptr(),
                        dst.as_mut_ptr(),
                    )
                }
            },
        )
    }

    fn read_f64(&self, var: &str, slab: &Hyperslab, cancel: &CancelToken) -> Result<NdArray<f64>> {
        let inner = self.inner.read_recursive();
        if let Some(r) = self.read_fast(&inner, var, slab, cancel) {
            return r;
        }
        inner.read_blocked(
            var,
            slab,
            cancel,
            |h, start, count, stride, dst: &mut [f64]| {
                // SAFETY: as above.
                unsafe {
                    nc::nc_get_vars_double(
                        h.ncid,
                        h.varid,
                        start.as_ptr(),
                        count.as_ptr(),
                        stride.as_ptr(),
                        dst.as_mut_ptr(),
                    )
                }
            },
        )
    }

    fn save_target(&self) -> std::result::Result<crate::save::SaveTarget, String> {
        let Location::Local(path) = &self.location else {
            return Err("only local files can be written here".into());
        };
        let format = self.metadata().format.clone();
        if !format.starts_with("NetCDF") {
            return Err(format!(
                "{} is {}, not NetCDF: FirstLook adds variables only to NetCDF files",
                self.location.file_name(),
                if format == "HDF5" {
                    "a plain HDF5 file"
                } else {
                    format.as_str()
                }
            ));
        }
        Ok(crate::save::SaveTarget {
            file: path.display().to_string(),
            classic: format.starts_with("NetCDF-3"),
        })
    }

    fn append_to_file(
        &self,
        plan: &crate::save::AppendPlan,
        data: &mut crate::save::PieceFn<'_>,
        cancel: &CancelToken,
        progress: &dyn Fn(f32),
    ) -> Result<()> {
        self.save_target().map_err(Error::Other)?;
        let Location::Local(path) = &self.location else {
            unreachable!("checked by save_target")
        };
        if OPEN_FILES
            .lock()
            .get(&self.registered)
            .copied()
            .unwrap_or(0)
            > 1
        {
            return Err(Error::Other(format!(
                "{} is open more than once in FirstLook (as another dataset, or for a difference against it): close the others first",
                self.location.file_name()
            )));
        }
        // Reads wait from here until the file is open again.
        let mut inner = self.inner.write();
        {
            let _g = nc_lock!();
            inner.close();
        }
        let written = write_into(path, plan, data, cancel, progress);
        match Inner::open(path, self.location.file_name()) {
            Ok(fresh) => *inner = fresh,
            Err(e) => {
                return Err(Error::Other(match written {
                    Ok(()) => format!(
                        "the variable was saved, but the file could not be opened again: {e}"
                    ),
                    Err(w) => format!("{w}; and the file could not be opened again: {e}"),
                }));
            }
        }
        written
    }

    fn read_strings(&self, var: &str) -> Result<Vec<String>> {
        let inner = self.inner.read_recursive();
        let (h, shape) = inner.handle(var)?;
        let _g = nc_lock!();
        let n: usize = shape.iter().product();
        let start = vec![0usize; shape.len()];
        let stride = vec![1isize; shape.len()];
        match map_type(h.xtype) {
            DType::Char => {
                let mut buf = vec![0u8; n];
                // SAFETY: buf holds every element.
                check(unsafe {
                    nc::nc_get_vars_text(
                        h.ncid,
                        h.varid,
                        start.as_ptr(),
                        shape.as_ptr(),
                        stride.as_ptr(),
                        buf.as_mut_ptr().cast(),
                    )
                })?;
                let width = shape.last().copied().unwrap_or(1).max(1);
                Ok(buf
                    .chunks(width)
                    .map(|c| buf_to_string(c).trim_end().to_string())
                    .collect())
            }
            DType::String => {
                let mut ptrs: Vec<*mut c_char> = vec![std::ptr::null_mut(); n];
                // SAFETY: ptrs holds every element; freed with nc_free_string.
                check(unsafe {
                    nc::nc_get_vars_string(
                        h.ncid,
                        h.varid,
                        start.as_ptr(),
                        shape.as_ptr(),
                        stride.as_ptr(),
                        ptrs.as_mut_ptr(),
                    )
                })?;
                let out = ptrs
                    .iter()
                    .map(|&p| {
                        if p.is_null() {
                            String::new()
                        } else {
                            unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
                        }
                    })
                    .collect();
                unsafe { nc::nc_free_string(n, ptrs.as_mut_ptr()) };
                Ok(out)
            }
            _ => Err(Error::NotNumeric(var.to_string())),
        }
    }
}

fn path_to_cstring(path: &Path) -> Result<CString> {
    // netCDF-C expects UTF-8 paths on every platform (it converts to wide
    // strings on Windows itself). It cannot open `\\?\` verbatim paths.
    let path = &crate::open::simplify_path(path);
    let s = path.to_str().ok_or_else(|| Error::Open {
        path: path.display().to_string(),
        reason: "path is not valid UTF-8".into(),
    })?;
    CString::new(s).map_err(|_| Error::Open {
        path: s.to_string(),
        reason: "path contains a NUL byte".into(),
    })
}

fn dim_info(ncid: c_int, dimid: c_int) -> Result<(String, usize)> {
    let mut buf = name_buf();
    let mut len = 0usize;
    // SAFETY: buffer sized NC_MAX_NAME+1.
    check(unsafe { nc::nc_inq_dim(ncid, dimid, buf.as_mut_ptr().cast(), &mut len) })?;
    Ok((buf_to_string(&buf), len))
}

fn unlimited_dims(ncid: c_int) -> Vec<c_int> {
    let mut n = 0;
    // SAFETY: count query, then fill.
    if unsafe { nc::nc_inq_unlimdims(ncid, &mut n, std::ptr::null_mut()) } != nc::NC_NOERR || n <= 0
    {
        return vec![];
    }
    let mut ids = vec![0; n as usize];
    if unsafe { nc::nc_inq_unlimdims(ncid, &mut n, ids.as_mut_ptr()) } != nc::NC_NOERR {
        return vec![];
    }
    ids
}

/// Unlimited dims visible from a group (its own and its parents').
fn unlimited_dims_all(ncid: c_int) -> Vec<c_int> {
    let mut out = unlimited_dims(ncid);
    let mut cur = ncid;
    loop {
        let mut parent = 0;
        // SAFETY: out-pointer valid; fails at the root.
        if unsafe { nc::nc_inq_grp_parent(cur, &mut parent) } != nc::NC_NOERR {
            break;
        }
        out.extend(unlimited_dims(parent));
        cur = parent;
    }
    out
}

fn map_type(xtype: c_int) -> DType {
    match xtype {
        nc::NC_BYTE => DType::I8,
        nc::NC_UBYTE => DType::U8,
        nc::NC_SHORT => DType::I16,
        nc::NC_USHORT => DType::U16,
        nc::NC_INT => DType::I32,
        nc::NC_UINT => DType::U32,
        nc::NC_INT64 => DType::I64,
        nc::NC_UINT64 => DType::U64,
        nc::NC_FLOAT => DType::F32,
        nc::NC_DOUBLE => DType::F64,
        nc::NC_CHAR => DType::Char,
        nc::NC_STRING => DType::String,
        _ => DType::Other,
    }
}

fn storage_info(ncid: c_int, varid: c_int, ndims: usize) -> Storage {
    let mut storage = Storage::default();
    if ndims > 0 {
        let mut kind = 0;
        let mut chunks = vec![0usize; ndims];
        // SAFETY: chunks has ndims entries. Fails (harmlessly) on classic files.
        let ok = unsafe { nc::nc_inq_var_chunking(ncid, varid, &mut kind, chunks.as_mut_ptr()) };
        if ok == nc::NC_NOERR && kind == nc::NC_CHUNKED {
            storage.chunks = Some(chunks);
        }
    }
    let mut nfilters = 0usize;
    // SAFETY: count query, then fill.
    if unsafe { nc::nc_inq_var_filter_ids(ncid, varid, &mut nfilters, std::ptr::null_mut()) }
        == nc::NC_NOERR
        && nfilters > 0
    {
        let mut ids = vec![0u32; nfilters];
        if unsafe { nc::nc_inq_var_filter_ids(ncid, varid, &mut nfilters, ids.as_mut_ptr()) }
            == nc::NC_NOERR
        {
            for id in ids {
                storage.filters.push(filter_name(ncid, varid, id));
            }
        }
    }
    // Shuffle is not reported as a filter id by every netCDF-C version.
    let (mut shuffle, mut deflate, mut level) = (0, 0, 0);
    if unsafe { nc::nc_inq_var_deflate(ncid, varid, &mut shuffle, &mut deflate, &mut level) }
        == nc::NC_NOERR
        && shuffle != 0
        && !storage.filters.iter().any(|f| f == "shuffle")
    {
        storage.filters.insert(0, "shuffle".into());
    }
    storage
}

/// The error for a variable whose compression HDF5 cannot undo. The caller
/// holds the lock.
fn filter_error(var: &str, h: VarHandle) -> Error {
    let mut n = 0usize;
    let mut ids = vec![];
    // SAFETY: count query, then fill.
    if unsafe { nc::nc_inq_var_filter_ids(h.ncid, h.varid, &mut n, std::ptr::null_mut()) }
        == nc::NC_NOERR
        && n > 0
    {
        ids = vec![0u32; n];
        if unsafe { nc::nc_inq_var_filter_ids(h.ncid, h.varid, &mut n, ids.as_mut_ptr()) }
            != nc::NC_NOERR
        {
            ids.clear();
        }
    }
    let missing: Vec<String> = ids
        .iter()
        // SAFETY: a plain query.
        .filter(|&&id| unsafe { hdf5_metno_sys::h5z::H5Zfilter_avail(id as _) } <= 0)
        .map(|&id| match filter_name(h.ncid, h.varid, id) {
            name if name.starts_with("HDF5 filter") => format!("filter {id}"),
            name => format!("filter {id} ({name})"),
        })
        .collect();
    let what = if missing.is_empty() {
        "a filter".to_string()
    } else {
        missing.join(" and ")
    };
    Error::Other(format!(
        "{var} is compressed with {what}, which FirstLook can't decode"
    ))
}

fn filter_name(ncid: c_int, varid: c_int, id: u32) -> String {
    match id {
        1 => {
            let (mut s, mut d, mut level) = (0, 0, 0);
            // SAFETY: out-pointers valid.
            unsafe { nc::nc_inq_var_deflate(ncid, varid, &mut s, &mut d, &mut level) };
            format!("deflate (zlib, level {level})")
        }
        2 => "shuffle".into(),
        3 => "fletcher32 checksum".into(),
        4 => "szip".into(),
        5 => "nbit".into(),
        6 => "scale-offset".into(),
        307 => "bzip2".into(),
        32001 => "blosc".into(),
        32004 => "lz4".into(),
        32008 => "bitshuffle".into(),
        32013 => "zfp".into(),
        32015 => "zstd".into(),
        32017 => "sz".into(),
        other => format!("HDF5 filter {other}"),
    }
}

fn read_attrs(ncid: c_int, varid: c_int) -> Result<Vec<Attribute>> {
    let mut natts = 0;
    // SAFETY: valid ids and out-pointers.
    if varid == nc::NC_GLOBAL {
        check(unsafe { nc::nc_inq_natts(ncid, &mut natts) })?;
    } else {
        check(unsafe { nc::nc_inq_varnatts(ncid, varid, &mut natts) })?;
    }
    let mut out = Vec::with_capacity(natts as usize);
    for i in 0..natts {
        let mut buf = name_buf();
        check(unsafe { nc::nc_inq_attname(ncid, varid, i, buf.as_mut_ptr().cast()) })?;
        let name = buf_to_string(&buf);
        match read_attr(ncid, varid, &buf) {
            Ok(value) => out.push(Attribute { name, value }),
            Err(e) => log::debug!("attribute {name}: {e}"),
        }
    }
    Ok(out)
}

fn read_attr(ncid: c_int, varid: c_int, cname: &[u8]) -> Result<AttrValue> {
    let name = cname.as_ptr().cast::<c_char>();
    let (mut xtype, mut len) = (0, 0usize);
    // SAFETY: name is NUL-terminated; buffers sized from len.
    check(unsafe { nc::nc_inq_att(ncid, varid, name, &mut xtype, &mut len) })?;
    Ok(match xtype {
        nc::NC_CHAR => {
            let mut buf = vec![0u8; len];
            if len > 0 {
                check(unsafe { nc::nc_get_att_text(ncid, varid, name, buf.as_mut_ptr().cast()) })?;
            }
            AttrValue::Str(buf_to_string(&buf))
        }
        nc::NC_STRING => {
            let mut ptrs: Vec<*mut c_char> = vec![std::ptr::null_mut(); len];
            check(unsafe { nc::nc_get_att_string(ncid, varid, name, ptrs.as_mut_ptr()) })?;
            let strs: Vec<String> = ptrs
                .iter()
                .map(|&p| {
                    if p.is_null() {
                        String::new()
                    } else {
                        unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
                    }
                })
                .collect();
            unsafe { nc::nc_free_string(len, ptrs.as_mut_ptr()) };
            if strs.len() == 1 {
                AttrValue::Str(strs.into_iter().next().unwrap_or_default())
            } else {
                AttrValue::Strs(strs)
            }
        }
        nc::NC_FLOAT | nc::NC_DOUBLE => {
            let mut v = vec![0f64; len];
            check(unsafe { nc::nc_get_att_double(ncid, varid, name, v.as_mut_ptr()) })?;
            if xtype == nc::NC_FLOAT {
                // Keep the f32's shortest decimal form (0.1f -> 0.1).
                for x in &mut v {
                    *x = (*x as f32).to_string().parse().unwrap_or(*x);
                }
            }
            AttrValue::Floats(v)
        }
        nc::NC_UBYTE | nc::NC_USHORT | nc::NC_UINT | nc::NC_UINT64 => {
            let mut v = vec![0u64; len];
            check(unsafe { nc::nc_get_att_ulonglong(ncid, varid, name, v.as_mut_ptr()) })?;
            AttrValue::UInts(v)
        }
        nc::NC_BYTE | nc::NC_SHORT | nc::NC_INT | nc::NC_INT64 => {
            let mut v = vec![0i64; len];
            check(unsafe { nc::nc_get_att_longlong(ncid, varid, name, v.as_mut_ptr()) })?;
            AttrValue::Ints(v)
        }
        _ => AttrValue::Str("<user-defined type>".into()),
    })
}

/// netCDF-C and HDF5 library versions, for the About dialog.
pub fn library_version() -> String {
    // SAFETY: returns a static string.
    unsafe { CStr::from_ptr(nc::nc_inq_libvers()) }
        .to_string_lossy()
        .into_owned()
}

// ---- adding variables to an existing file ----

/// Open `path` for writing and add `plan`'s dimensions and variables, with
/// values from `data`. The last variable carries
/// [`crate::save::INCOMPLETE_ATTR`] until complete, so a save stopped
/// part-way leaves a variable that says so (renaming it at the end instead
/// would leave dimension scales newer HDF5 versions refuse to open).
fn write_into(
    path: &Path,
    plan: &crate::save::AppendPlan,
    data: &mut crate::save::PieceFn<'_>,
    cancel: &CancelToken,
    progress: &dyn Fn(f32),
) -> Result<()> {
    let file = path
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_default();
    let cstr = |s: &str| CString::new(s).map_err(|_| Error::Other(format!("bad name {s:?}")));
    let cpath = path_to_cstring(path)?;
    let mut ncid = 0;
    {
        let _g = nc_lock!();
        // SAFETY: valid C string and out-pointer.
        crate::fdlimit::opening(|| {
            check(unsafe { nc::nc_open(cpath.as_ptr(), nc::NC_WRITE, &mut ncid) })
        })
        .map_err(|e| {
            Error::Other(format!(
                "{file} could not be opened for writing ({e}); another program may have it open"
            ))
        })?;
    }
    let last = plan.vars.len().saturating_sub(1);
    let incomplete = [crate::model::Attribute {
        name: crate::save::INCOMPLETE_ATTR.into(),
        value: crate::model::AttrValue::Str(
            "values still being written by FirstLook, or never all written".into(),
        ),
    }];
    // Define, under the lock; on failure nothing is added.
    let defined = (|| -> Result<(c_int, Vec<c_int>)> {
        let _g = nc_lock!();
        // SAFETY: plain netCDF-C calls with valid pointers, under the lock.
        unsafe {
            let mut gid = ncid;
            if plan.group != "/" {
                let g = cstr(&plan.group)?;
                check(nc::nc_inq_grp_full_ncid(ncid, g.as_ptr(), &mut gid))?;
            }
            let mut fmt = 0;
            check(nc::nc_inq_format(ncid, &mut fmt))?;
            let nc4 = fmt == nc::NC_FORMAT_NETCDF4 || fmt == nc::NC_FORMAT_NETCDF4_CLASSIC;
            let code = nc::nc_redef(ncid);
            if code != nc::NC_EINDEFINE {
                check(code)?;
            }
            for (name, len) in &plan.new_dims {
                let mut id = 0;
                check(nc::nc_def_dim(gid, cstr(name)?.as_ptr(), *len, &mut id))?;
            }
            let mut ids = vec![];
            for (i, v) in plan.vars.iter().enumerate() {
                let name = &v.name;
                if i == last && plan.reuse {
                    // Left incomplete by an earlier save: write it again.
                    let mut id = 0;
                    check(nc::nc_inq_varid(gid, cstr(name)?.as_ptr(), &mut id))?;
                    // Its NaN fill value is set already (and cannot change).
                    put_attrs(gid, id, &v.attrs, None)?;
                    put_attrs(gid, id, &incomplete, None)?;
                    ids.push(id);
                    continue;
                }
                let dims = v
                    .dims
                    .iter()
                    .map(|d| {
                        let mut id = 0;
                        check(nc::nc_inq_dimid(gid, cstr(d)?.as_ptr(), &mut id))
                            .map_err(|_| Error::Other(format!("no dimension {d} in the file")))?;
                        Ok(id)
                    })
                    .collect::<Result<Vec<c_int>>>()?;
                let mut id = 0;
                check(nc::nc_def_var(
                    gid,
                    cstr(name)?.as_ptr(),
                    nc::NC_FLOAT,
                    dims.len() as c_int,
                    dims.as_ptr(),
                    &mut id,
                ))?;
                if nc4 && !dims.is_empty() {
                    if let Some(ch) = &v.chunks
                        && ch.len() == dims.len()
                    {
                        let ch: Vec<usize> = ch
                            .iter()
                            .zip(&v.shape)
                            .map(|(&c, &n)| c.clamp(1, n.max(1)))
                            .collect();
                        check(nc::nc_def_var_chunking(
                            gid,
                            id,
                            nc::NC_CHUNKED,
                            ch.as_ptr(),
                        ))?;
                    }
                    check(nc::nc_def_var_deflate(gid, id, 1, 1, 1))?;
                }
                put_attrs(gid, id, &v.attrs, Some(nc::NC_FLOAT))?;
                if i == last {
                    put_attrs(gid, id, &incomplete, None)?;
                }
                ids.push(id);
            }
            // NetCDF-3 files may be rewritten here, to make room.
            check(nc::nc_enddef(ncid))?;
            Ok((gid, ids))
        }
    })();
    let (gid, ids) = match defined {
        Ok(x) => x,
        Err(e) => {
            let _g = nc_lock!();
            // SAFETY: ncid is open; nc_abort undoes the definitions of
            // NetCDF-3 files and closes it.
            unsafe { nc::nc_abort(ncid) };
            return Err(Error::Other(format!(
                "could not add the variable to {file}: {e}"
            )));
        }
    };
    // Write piece by piece, taking the lock for each.
    let total: usize = plan.vars.iter().map(|v| v.pieces).sum::<usize>().max(1);
    let mut done = 0;
    let written = (|| -> Result<()> {
        for (i, v) in plan.vars.iter().enumerate() {
            for p in 0..v.pieces {
                if i == last {
                    cancel.check()?;
                }
                let (slab, vals) = data(i, p)?;
                if slab.num_elements() != Some(vals.len()) || slab.0.len() != v.dims.len() {
                    return Err(Error::Other("a piece does not fit its variable".into()));
                }
                let start: Vec<usize> = slab.0.iter().map(|d| d.start).collect();
                let count: Vec<usize> = slab.0.iter().map(|d| d.count).collect();
                let _g = nc_lock!();
                // SAFETY: vals holds product(count) values; start and count
                // have one entry per dimension.
                check(unsafe {
                    if count.is_empty() {
                        nc::nc_put_var_float(gid, ids[i], vals.as_ptr())
                    } else {
                        nc::nc_put_vara_float(
                            gid,
                            ids[i],
                            start.as_ptr(),
                            count.as_ptr(),
                            vals.as_ptr(),
                        )
                    }
                })?;
                done += 1;
                progress(done as f32 / total as f32);
            }
        }
        cancel.check()?;
        let att = cstr(crate::save::INCOMPLETE_ATTR)?;
        let _g = nc_lock!();
        // SAFETY: valid ids and name. Deleting an attribute needs define
        // mode in NetCDF-3 and classic-model files; it only shrinks the
        // header, so no data moves.
        unsafe {
            let code = nc::nc_redef(ncid);
            if code != nc::NC_EINDEFINE {
                check(code)?;
            }
            check(nc::nc_del_att(gid, ids[last], att.as_ptr()))?;
            check(nc::nc_enddef(ncid))
        }
    })();
    let closed = {
        let _g = nc_lock!();
        // SAFETY: ncid is open and closed once.
        check(unsafe { nc::nc_close(ncid) })
    };
    match (written, closed) {
        (Ok(()), Ok(())) => Ok(()),
        (Ok(()), Err(e)) => Err(Error::Other(format!(
            "{file} could not be closed after writing: {e}"
        ))),
        (Err(e), _) => {
            let why = if e.is_cancelled() {
                "Saving was cancelled".to_string()
            } else {
                format!("Saving failed ({e})")
            };
            let name = &plan.vars[last].name;
            Err(Error::Other(format!(
                "{why}: {file} now holds {name}, partly written and marked {} (values not written are missing). Saving it again under that name completes it; NetCDF cannot delete a variable, but `ncks -x -v {name} in.nc out.nc` copies the file without it",
                crate::save::INCOMPLETE_ATTR
            )))
        }
    }
}

// ---- writing (exports) ----

/// Values of a variable to write.
pub enum OutData {
    F32(Vec<f32>),
    F64(Vec<f64>),
}

/// A variable to write: its dimensions (by name), data (row-major) and
/// attributes.
pub struct OutVar {
    pub name: String,
    pub dims: Vec<String>,
    pub data: OutData,
    pub attrs: Vec<crate::model::Attribute>,
}

/// Write a NetCDF-4 file (compressed): `dims` as (name, length), then
/// `vars`, with global attributes. Float variables get a NaN `_FillValue`.
pub fn write_netcdf(
    path: &Path,
    dims: &[(String, usize)],
    vars: &[OutVar],
    global: &[crate::model::Attribute],
) -> Result<()> {
    let cpath = CString::new(path.to_string_lossy().as_bytes())
        .map_err(|_| Error::Other("bad path".into()))?;
    let _g = nc_lock!();
    let mut ncid: c_int = 0;
    // SAFETY: plain netCDF-C calls with valid pointers, under the lock.
    unsafe {
        check(nc::nc_create(
            cpath.as_ptr(),
            nc::NC_NETCDF4 | nc::NC_CLOBBER,
            &mut ncid,
        ))?;
        let result = (|| -> Result<()> {
            let mut dim_ids = HashMap::new();
            for (name, len) in dims {
                let cn =
                    CString::new(name.as_str()).map_err(|_| Error::Other("bad name".into()))?;
                let mut id = 0;
                check(nc::nc_def_dim(ncid, cn.as_ptr(), *len, &mut id))?;
                dim_ids.insert(name.clone(), id);
            }
            put_attrs(ncid, nc::NC_GLOBAL, global, None)?;
            let mut var_ids = Vec::new();
            for v in vars {
                let cn =
                    CString::new(v.name.as_str()).map_err(|_| Error::Other("bad name".into()))?;
                let ids: Vec<c_int> = v
                    .dims
                    .iter()
                    .map(|d| {
                        dim_ids
                            .get(d)
                            .copied()
                            .ok_or_else(|| Error::Other(format!("no dimension {d}")))
                    })
                    .collect::<Result<_>>()?;
                let xtype = match v.data {
                    OutData::F32(_) => nc::NC_FLOAT,
                    OutData::F64(_) => nc::NC_DOUBLE,
                };
                let mut id = 0;
                check(nc::nc_def_var(
                    ncid,
                    cn.as_ptr(),
                    xtype,
                    ids.len() as c_int,
                    ids.as_ptr(),
                    &mut id,
                ))?;
                if !ids.is_empty() {
                    check(nc::nc_def_var_deflate(ncid, id, 1, 1, 4))?;
                }
                put_attrs(ncid, id, &v.attrs, Some(xtype))?;
                var_ids.push(id);
            }
            check(nc::nc_enddef(ncid))?;
            for (v, id) in vars.iter().zip(var_ids) {
                match &v.data {
                    OutData::F32(d) => check(nc::nc_put_var_float(ncid, id, d.as_ptr()))?,
                    OutData::F64(d) => check(nc::nc_put_var_double(ncid, id, d.as_ptr()))?,
                }
            }
            Ok(())
        })();
        let closed = check(nc::nc_close(ncid));
        result.and(closed)
    }
}

/// Write attributes; on float variables `_FillValue` is written as NaN of
/// the variable's type (and copied fill values are skipped).
unsafe fn put_attrs(
    ncid: c_int,
    varid: c_int,
    attrs: &[crate::model::Attribute],
    xtype: Option<nc::nc_type>,
) -> Result<()> {
    use crate::model::AttrValue;
    for a in attrs {
        if a.name == "_FillValue"
            || a.name == "missing_value"
            || a.name == "scale_factor"
            || a.name == "add_offset"
        {
            continue;
        }
        let cn =
            CString::new(a.name.as_str()).map_err(|_| Error::Other("bad attribute name".into()))?;
        // SAFETY: valid ids and buffers, under the caller's lock.
        unsafe {
            match &a.value {
                AttrValue::Str(s) => check(nc::nc_put_att_text(
                    ncid,
                    varid,
                    cn.as_ptr(),
                    s.len(),
                    s.as_ptr() as *const c_char,
                ))?,
                AttrValue::Strs(v) => {
                    let s = v.join(", ");
                    check(nc::nc_put_att_text(
                        ncid,
                        varid,
                        cn.as_ptr(),
                        s.len(),
                        s.as_ptr() as *const c_char,
                    ))?
                }
                AttrValue::Floats(v) => check(nc::nc_put_att_double(
                    ncid,
                    varid,
                    cn.as_ptr(),
                    nc::NC_DOUBLE,
                    v.len(),
                    v.as_ptr(),
                ))?,
                AttrValue::Ints(v) => check(nc::nc_put_att_longlong(
                    ncid,
                    varid,
                    cn.as_ptr(),
                    nc::NC_INT64,
                    v.len(),
                    v.as_ptr(),
                ))?,
                AttrValue::UInts(v) => check(nc::nc_put_att_ulonglong(
                    ncid,
                    varid,
                    cn.as_ptr(),
                    nc::NC_UINT64,
                    v.len(),
                    v.as_ptr(),
                ))?,
            }
        }
    }
    if let Some(t) = xtype {
        let cn = c"_FillValue";
        // SAFETY: as above.
        unsafe {
            if t == nc::NC_FLOAT {
                let f = f32::NAN;
                check(nc::nc_put_att_float(
                    ncid,
                    varid,
                    cn.as_ptr(),
                    nc::NC_FLOAT,
                    1,
                    &f,
                ))?;
            } else if t == nc::NC_DOUBLE {
                let f = f64::NAN;
                check(nc::nc_put_att_double(
                    ncid,
                    varid,
                    cn.as_ptr(),
                    nc::NC_DOUBLE,
                    1,
                    &f,
                ))?;
            }
        }
    }
    Ok(())
}
