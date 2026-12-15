//! Parallel chunk decoding for NetCDF-4 and HDF5 files.
//!
//! netCDF-C and HDF5 are not thread-safe, so every library call holds one
//! global lock. For compressed data most of the time goes into inflating
//! chunks, and under the lock that work runs on one core. This module takes
//! the decompression out of the library:
//!
//! 1. under the lock, ask HDF5 where each needed chunk lives in the file
//!    (`H5Dget_chunk_info_by_coord`, which is cheap);
//! 2. without the lock, read those bytes with positioned reads and undo the
//!    filter pipeline (fletcher32, deflate, zstd, shuffle) on all cores;
//! 3. convert and scatter the selected elements into the output.
//!
//! Only plain integer and floating-point datasets with those filters take
//! this path. Anything else (other filters, compound types, a userblock,
//! a dataset HDF5 cannot find under its netCDF name) returns `None` from
//! [`H5File::dataset`] and the caller uses netCDF-C as before. The result is
//! identical to netCDF-C's: the same bytes, the same C conversions, and the
//! dataset's own fill value for chunks that were never written.
//!
//! [`register_zstd`] also gives HDF5 itself a zstd decoder, so that reads
//! netCDF-C serves (small selections, strings) work on zstd data too.

use crate::error::{Error, Result};
use crate::selection::Hyperslab;
use crate::source::CancelToken;
use h5::h5d::{H5D_layout_t, H5Dclose, H5Dget_create_plist, H5Dget_space, H5Dget_type, H5Dopen2};
use h5::h5f::{H5F_ACC_RDONLY, H5F_close_degree_t, H5Fclose, H5Fget_create_plist, H5Fopen};
use h5::h5i::hid_t;
use h5::h5p::{
    H5P_CLS_FILE_ACCESS, H5Pclose, H5Pcreate, H5Pget_chunk, H5Pget_fill_value, H5Pget_filter2,
    H5Pget_layout, H5Pget_nfilters, H5Pget_userblock, H5Pset_fclose_degree,
};
use h5::h5s::{H5Sclose, H5Sget_simple_extent_dims, H5Sget_simple_extent_ndims};
use h5::h5t::{
    H5T_NATIVE_DOUBLE, H5T_class_t, H5T_order_t, H5T_sign_t, H5Tclose, H5Tget_class, H5Tget_order,
    H5Tget_sign, H5Tget_size,
};
use hdf5_metno_sys as h5;
use std::collections::HashMap;
use std::ffi::{CString, c_uint};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

/// HDF5 filter ids this module can undo.
const FILTER_DEFLATE: i32 = 1;
const FILTER_SHUFFLE: i32 = 2;
const FILTER_FLETCHER32: i32 = 3;
/// Zstandard (netCDF-C ≥ 4.9 `compression='zstd'`, the HDF5 registered id).
pub(crate) const FILTER_ZSTD: i32 = 32015;

/// `HADDR_UNDEF`: the chunk was never written.
const ADDR_UNDEF: u64 = u64::MAX;

/// A selection inside one chunk takes this path only if it covers at least
/// this fraction of the chunk. Smaller ones (hover picks, single columns)
/// go through netCDF-C, whose chunk cache serves repeated small reads.
const MIN_SINGLE_CHUNK_FRACTION: usize = 8;

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    Int,
    UInt,
    Float,
}

/// How one element is stored.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Elem {
    kind: Kind,
    size: usize,
    big_endian: bool,
}

/// A chunked dataset whose chunks this module can decode.
#[derive(Debug)]
pub(crate) struct Dataset {
    id: hid_t,
    chunk: Vec<usize>,
    elem: Elem,
    /// Filter ids in pipeline (write) order.
    filters: Vec<i32>,
    fill: f64,
}

impl Drop for Dataset {
    fn drop(&mut self) {
        let _g = netcdf_sys::libnetcdf_lock.lock();
        // SAFETY: id came from H5Dopen2 and is closed once.
        unsafe { H5Dclose(self.id) };
    }
}

/// A second, read-only HDF5 handle on a file netCDF-C already has open, plus
/// a plain file handle for positioned reads.
pub(crate) struct H5File {
    id: hid_t,
    path: PathBuf,
    /// Opened on the first chunk read, so that the files of a large
    /// multi-file dataset that are never read hold one descriptor, not two.
    file: OnceLock<Option<File>>,
    datasets: parking_lot::Mutex<HashMap<String, Option<Arc<Dataset>>>>,
}

impl std::fmt::Debug for H5File {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("H5File").field("id", &self.id).finish()
    }
}

impl Drop for H5File {
    fn drop(&mut self) {
        // Datasets first: they hold the file open.
        self.datasets.lock().clear();
        let _g = netcdf_sys::libnetcdf_lock.lock();
        // SAFETY: id came from H5Fopen and is closed once.
        unsafe { H5Fclose(self.id) };
    }
}

impl H5File {
    /// Open `path` through HDF5. The caller must hold the netCDF lock.
    ///
    /// HDF5 shares one open file between handles, but only when they agree
    /// on the file-close degree, so try the ones netCDF-C versions use.
    pub(crate) fn open(path: &Path, cpath: &CString) -> Option<H5File> {
        let degrees = [
            H5F_close_degree_t::H5F_CLOSE_WEAK,
            H5F_close_degree_t::H5F_CLOSE_SEMI,
            H5F_close_degree_t::H5F_CLOSE_DEFAULT,
            H5F_close_degree_t::H5F_CLOSE_STRONG,
        ];
        for degree in degrees {
            // SAFETY: plain HDF5 calls on ids we create and close here.
            let id = unsafe {
                let fapl = H5Pcreate(*H5P_CLS_FILE_ACCESS);
                if fapl < 0 {
                    return None;
                }
                H5Pset_fclose_degree(fapl, degree);
                let id = H5Fopen(cpath.as_ptr(), H5F_ACC_RDONLY, fapl);
                H5Pclose(fapl);
                id
            };
            if id < 0 {
                continue;
            }
            // Chunk addresses are relative to the base address, which a
            // userblock moves; such files are rare, so leave them to netCDF.
            let mut userblock = 0;
            // SAFETY: id is a valid file id.
            unsafe {
                let fcpl = H5Fget_create_plist(id);
                if fcpl >= 0 {
                    H5Pget_userblock(fcpl, &mut userblock);
                    H5Pclose(fcpl);
                }
            }
            if userblock != 0 {
                unsafe { H5Fclose(id) };
                return None;
            }
            return Some(H5File {
                id,
                path: path.to_path_buf(),
                file: OnceLock::new(),
                datasets: parking_lot::Mutex::new(HashMap::new()),
            });
        }
        None
    }

    /// The decodable dataset behind netCDF variable `path` with `shape`, if
    /// there is one. Takes the netCDF lock on first use of each variable.
    pub(crate) fn dataset(&self, path: &str, shape: &[usize]) -> Option<Arc<Dataset>> {
        let mut map = self.datasets.lock();
        if let Some(d) = map.get(path) {
            return d.clone();
        }
        let d = {
            let _g = netcdf_sys::libnetcdf_lock.lock();
            // netCDF-C renames variables that clash with a dimension name.
            let alt = match path.rsplit_once('/') {
                Some((dir, name)) => format!("{dir}/_nc4_non_coord_{name}"),
                None => format!("_nc4_non_coord_{path}"),
            };
            open_dataset(self.id, path, shape).or_else(|| open_dataset(self.id, &alt, shape))
        }
        .map(Arc::new);
        map.insert(path.to_string(), d.clone());
        d
    }

    /// Read `slab` of `ds` into `out` (row-major over the slab's counts),
    /// decoding chunks in parallel. Returns `Ok(false)` when the selection
    /// touches too few chunks to be worth it; the caller then reads it
    /// through netCDF-C.
    pub(crate) fn read<T: OutElem>(
        &self,
        ds: &Dataset,
        slab: &Hyperslab,
        cancel: &CancelToken,
        out: &mut [T],
    ) -> Result<bool> {
        let rank = ds.chunk.len();
        if slab.0.len() != rank || rank == 0 {
            return Ok(false);
        }
        // Per dimension: the chunks holding selected indices, with the range
        // of selected positions (k) that fall in each.
        let per_dim: Vec<Vec<(usize, usize, usize)>> = slab
            .0
            .iter()
            .zip(&ds.chunk)
            .map(|(d, &c)| {
                let mut v: Vec<(usize, usize, usize)> = Vec::new();
                for k in 0..d.count {
                    let ci = d.source_index(k) / c;
                    match v.last_mut() {
                        Some(last) if last.0 == ci => last.2 = k + 1,
                        _ => v.push((ci, k, k + 1)),
                    }
                }
                v
            })
            .collect();
        let nchunks: usize = per_dim.iter().map(Vec::len).product();
        if nchunks == 0 {
            return Ok(false);
        }
        let chunk_elems: usize = ds.chunk.iter().product();
        if nchunks == 1
            && slab.num_elements().unwrap_or(0) * MIN_SINGLE_CHUNK_FRACTION < chunk_elems
        {
            return Ok(false);
        }

        // Locate every chunk under the lock, in one go.
        let mut jobs = Vec::with_capacity(nchunks);
        {
            let _g = netcdf_sys::libnetcdf_lock.lock();
            let mut idx = vec![0usize; rank];
            let mut offset = vec![0u64; rank];
            loop {
                for d in 0..rank {
                    offset[d] = (per_dim[d][idx[d]].0 * ds.chunk[d]) as u64;
                }
                let (mut mask, mut addr, mut size): (c_uint, u64, u64) = (0, 0, 0);
                // SAFETY: offset has rank entries; out-pointers are valid.
                let code = unsafe {
                    h5::h5d::H5Dget_chunk_info_by_coord(
                        ds.id,
                        offset.as_ptr(),
                        &mut mask,
                        &mut addr,
                        &mut size,
                    )
                };
                if code < 0 {
                    return Err(Error::backend("HDF5", "chunk lookup failed"));
                }
                jobs.push(Job {
                    idx: idx.clone(),
                    mask,
                    addr,
                    size,
                });
                if !next_index(&mut idx, &per_dim) {
                    break;
                }
            }
        }

        let out_strides = row_major_strides(&slab.shape());
        let chunk_strides = row_major_strides(&ds.chunk);
        let chunk_bytes = chunk_elems * ds.elem.size;
        let fill = T::from_f64(ds.fill);
        let ptr = OutPtr(out.as_mut_ptr());
        let next = AtomicUsize::new(0);
        let failure = parking_lot::Mutex::new(None::<Error>);
        let threads = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .min(jobs.len())
            .max(1);

        let work = || {
            let ptr = &ptr;
            let mut raw = Vec::new();
            let mut buf = Vec::new();
            let mut tmp = Vec::new();
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                if i >= jobs.len() || failure.lock().is_some() {
                    break;
                }
                let job = &jobs[i];
                let res = cancel.check().and_then(|()| {
                    let data = if job.addr == ADDR_UNDEF {
                        None
                    } else {
                        let shuffled =
                            self.decode(ds, job, chunk_bytes, &mut raw, &mut buf, &mut tmp)?;
                        Some(Bytes {
                            bytes: &buf[..],
                            shuffled: shuffled.then_some(buf.len() / ds.elem.size),
                        })
                    };
                    scatter(
                        ds,
                        slab,
                        &per_dim,
                        job,
                        data,
                        fill,
                        &out_strides,
                        &chunk_strides,
                        ptr,
                    );
                    Ok(())
                });
                if let Err(e) = res {
                    failure.lock().get_or_insert(e);
                    break;
                }
            }
        };
        // Callers already run several reads at once (tile workers), so one
        // chunk is decoded on the calling thread.
        if threads == 1 {
            work();
        } else {
            std::thread::scope(|s| {
                for _ in 0..threads {
                    s.spawn(work);
                }
            });
        }
        match failure.into_inner() {
            Some(e) => Err(e),
            None => Ok(true),
        }
    }

    /// Read and unfilter one chunk into `buf`. Returns whether `buf` is left
    /// byte-shuffled: when shuffle is the last filter to undo, the selected
    /// elements are gathered from the shuffled bytes instead (a read usually
    /// takes a fraction of a chunk, so unshuffling all of it is wasted).
    fn decode(
        &self,
        ds: &Dataset,
        job: &Job,
        chunk_bytes: usize,
        raw: &mut Vec<u8>,
        buf: &mut Vec<u8>,
        tmp: &mut Vec<u8>,
    ) -> Result<bool> {
        raw.resize(job.size as usize, 0);
        let file = self
            .file
            .get_or_init(|| File::open(&self.path).ok())
            .as_ref()
            .ok_or_else(|| {
                Error::backend("HDF5", format!("cannot reopen {}", self.path.display()))
            })?;
        read_at(file, raw, job.addr)?;
        // Undo filters in reverse pipeline order; `cur` holds the bytes.
        std::mem::swap(raw, buf);
        for (i, &f) in ds.filters.iter().enumerate().rev() {
            if job.mask & (1 << i) != 0 {
                continue; // filter skipped for this chunk
            }
            match f {
                FILTER_FLETCHER32 => {
                    let n = buf.len().saturating_sub(4);
                    buf.truncate(n);
                }
                FILTER_DEFLATE => {
                    // Chunks inflate to a known size: one call of libdeflate.
                    tmp.clear();
                    tmp.resize(chunk_bytes, 0);
                    if let Ok(n) = libdeflater::Decompressor::new().zlib_decompress(buf, tmp)
                        && n == chunk_bytes
                    {
                        std::mem::swap(buf, tmp);
                        continue;
                    }
                    // Otherwise (an unusual pipeline), stream it.
                    tmp.clear();
                    tmp.reserve(chunk_bytes);
                    let mut z = flate2::Decompress::new(true);
                    loop {
                        let before = z.total_in() as usize;
                        let status = z
                            .decompress_vec(&buf[before..], tmp, flate2::FlushDecompress::Finish)
                            .map_err(|e| Error::backend("zlib", e.to_string()))?;
                        match status {
                            flate2::Status::StreamEnd => break,
                            _ if tmp.len() == tmp.capacity() => tmp.reserve(chunk_bytes),
                            _ if z.total_in() as usize == before => {
                                return Err(Error::backend("zlib", "truncated chunk"));
                            }
                            _ => {}
                        }
                    }
                    std::mem::swap(buf, tmp);
                }
                FILTER_ZSTD => {
                    zstd_decompress(buf, tmp, chunk_bytes)?;
                    std::mem::swap(buf, tmp);
                }
                FILTER_SHUFFLE => {
                    if i == 0 && ds.elem.size > 1 && buf.len().is_multiple_of(ds.elem.size) {
                        if buf.len() < chunk_bytes {
                            return Err(Error::backend("HDF5", "chunk shorter than expected"));
                        }
                        return Ok(true);
                    }
                    unshuffle(buf, tmp, ds.elem.size);
                    std::mem::swap(buf, tmp);
                }
                _ => unreachable!("unsupported filters are rejected at open"),
            }
        }
        if buf.len() < chunk_bytes {
            return Err(Error::backend("HDF5", "chunk shorter than expected"));
        }
        Ok(false)
    }
}

/// A decoded chunk, possibly still byte-shuffled.
struct Bytes<'a> {
    bytes: &'a [u8],
    /// `Some(n)`: shuffled, byte `k` of element `i` at `k * n + i`.
    shuffled: Option<usize>,
}

impl Bytes<'_> {
    #[inline]
    fn element<T: OutElem>(&self, i: usize, el: Elem) -> T {
        match self.shuffled {
            None => T::decode(self.bytes, i * el.size, el),
            Some(n) => {
                let mut b = [0u8; 8];
                for (k, v) in b.iter_mut().enumerate().take(el.size) {
                    *v = self.bytes[k * n + i];
                }
                T::decode(&b, 0, el)
            }
        }
    }
}

impl Bytes<'_> {
    /// Elements `i0 .. i0 + dst.len()` into `dst`, with the element type
    /// and layout decided once for the run.
    fn run<T: OutElem>(&self, i0: usize, dst: &mut [T], el: Elem) {
        let n = dst.len();
        macro_rules! go {
            ($t:ty, $w:literal, $from:ident, $as:ty) => {{
                let conv = |b: [u8; $w]| -> T {
                    let v = if el.big_endian {
                        <$t>::from_be_bytes(b)
                    } else {
                        <$t>::from_le_bytes(b)
                    };
                    T::$from(v as $as)
                };
                match self.shuffled {
                    None => {
                        let src = &self.bytes[i0 * $w..(i0 + n) * $w];
                        for (d, c) in dst.iter_mut().zip(src.chunks_exact($w)) {
                            *d = conv(c.try_into().unwrap());
                        }
                    }
                    Some(stride) => {
                        let planes: [&[u8]; $w] = std::array::from_fn(|k| {
                            &self.bytes[k * stride + i0..k * stride + i0 + n]
                        });
                        for (j, d) in dst.iter_mut().enumerate() {
                            *d = conv(std::array::from_fn(|k| planes[k][j]));
                        }
                    }
                }
            }};
        }
        match (el.kind, el.size) {
            (Kind::Float, 4) => go!(f32, 4, from_f32, f32),
            (Kind::Float, _) => go!(f64, 8, from_f64, f64),
            (Kind::Int, 1) => go!(i8, 1, from_i64, i64),
            (Kind::Int, 2) => go!(i16, 2, from_i64, i64),
            (Kind::Int, 4) => go!(i32, 4, from_i64, i64),
            (Kind::Int, _) => go!(i64, 8, from_i64, i64),
            (Kind::UInt, 1) => go!(u8, 1, from_u64, u64),
            (Kind::UInt, 2) => go!(u16, 2, from_u64, u64),
            (Kind::UInt, 4) => go!(u32, 4, from_u64, u64),
            (Kind::UInt, _) => go!(u64, 8, from_u64, u64),
        }
    }
}

/// One chunk to decode.
struct Job {
    /// Index into each dimension's chunk list.
    idx: Vec<usize>,
    mask: c_uint,
    addr: u64,
    size: u64,
}

/// Raw output pointer shared by the workers. Each chunk covers a disjoint
/// set of output elements, so writes never overlap.
struct OutPtr<T>(*mut T);
// SAFETY: see above; the slice outlives the scoped threads.
unsafe impl<T: Send> Sync for OutPtr<T> {}
unsafe impl<T: Send> Send for OutPtr<T> {}

/// Copy the selected elements of one chunk (or its fill value) into `out`.
#[allow(clippy::too_many_arguments)]
fn scatter<T: OutElem>(
    ds: &Dataset,
    slab: &Hyperslab,
    per_dim: &[Vec<(usize, usize, usize)>],
    job: &Job,
    data: Option<Bytes>,
    fill: T,
    out_strides: &[usize],
    chunk_strides: &[usize],
    out: &OutPtr<T>,
) {
    let rank = per_dim.len();
    let ranges: Vec<(usize, usize, usize)> = (0..rank).map(|d| per_dim[d][job.idx[d]]).collect();
    // Odometer over all dimensions but the last.
    let mut k: Vec<usize> = ranges.iter().map(|r| r.1).collect();
    let last = rank - 1;
    let (ci_l, k0_l, k1_l) = ranges[last];
    let dl = slab.0[last];
    let base_l = ci_l * ds.chunk[last];
    let el = ds.elem;
    loop {
        let mut o = 0;
        let mut c = 0;
        for d in 0..last {
            o += k[d] * out_strides[d];
            let local = slab.0[d].source_index(k[d]) - ranges[d].0 * ds.chunk[d];
            c += local * chunk_strides[d];
        }
        if dl.stride == 1 {
            // A contiguous run in both the chunk and the output.
            let l0 = dl.source_index(k0_l) - base_l;
            // SAFETY: as below; the run [k0_l, k1_l) is within the slab and
            // the last dimension's output stride is 1.
            let dst = unsafe { std::slice::from_raw_parts_mut(out.0.add(o + k0_l), k1_l - k0_l) };
            match &data {
                Some(b) => b.run(c + l0, dst, el),
                None => dst.fill(fill),
            }
        } else {
            for kl in k0_l..k1_l {
                let local = dl.source_index(kl) - base_l;
                let v = match &data {
                    Some(b) => b.element(c + local, el),
                    None => fill,
                };
                // SAFETY: (o + kl) < out.len(): k is within the slab's counts.
                unsafe { *out.0.add(o + kl * out_strides[last]) = v };
            }
        }
        // Advance the odometer over dims 0..last.
        let mut d = last;
        loop {
            if d == 0 {
                return;
            }
            d -= 1;
            k[d] += 1;
            if k[d] < ranges[d].2 {
                break;
            }
            k[d] = ranges[d].1;
        }
    }
}

fn next_index(idx: &mut [usize], per_dim: &[Vec<(usize, usize, usize)>]) -> bool {
    for d in (0..idx.len()).rev() {
        idx[d] += 1;
        if idx[d] < per_dim[d].len() {
            return true;
        }
        idx[d] = 0;
    }
    false
}

fn row_major_strides(shape: &[usize]) -> Vec<usize> {
    let mut s = vec![1; shape.len()];
    for d in (0..shape.len().saturating_sub(1)).rev() {
        s[d] = s[d + 1] * shape[d + 1];
    }
    s
}

/// HDF5's shuffle filter stores byte 0 of every element, then byte 1, and
/// so on; trailing bytes that do not fill an element are left in place.
fn unshuffle(src: &[u8], dst: &mut Vec<u8>, size: usize) {
    dst.clear();
    dst.resize(src.len(), 0);
    if size <= 1 {
        dst.copy_from_slice(src);
        return;
    }
    let n = src.len() / size;
    for b in 0..size {
        let plane = &src[b * n..(b + 1) * n];
        for (i, &v) in plane.iter().enumerate() {
            dst[i * size + b] = v;
        }
    }
    let tail = n * size;
    dst[tail..].copy_from_slice(&src[tail..]);
}

#[cfg(unix)]
fn read_at(file: &File, buf: &mut [u8], offset: u64) -> Result<()> {
    use std::os::unix::fs::FileExt;
    file.read_exact_at(buf, offset).map_err(Error::Io)
}

#[cfg(windows)]
fn read_at(file: &File, mut buf: &mut [u8], mut offset: u64) -> Result<()> {
    use std::os::windows::fs::FileExt;
    while !buf.is_empty() {
        let n = file.seek_read(buf, offset).map_err(Error::Io)?;
        if n == 0 {
            return Err(Error::Io(std::io::ErrorKind::UnexpectedEof.into()));
        }
        buf = &mut buf[n..];
        offset += n as u64;
    }
    Ok(())
}

/// Open dataset `name` if it is chunked, has the expected shape, a plain
/// numeric type and only filters we can undo. Caller holds the lock.
fn open_dataset(file: hid_t, name: &str, shape: &[usize]) -> Option<Dataset> {
    let cname = CString::new(name).ok()?;
    // SAFETY: HDF5 calls on ids opened and closed here; errors are reported
    // through return codes (netCDF-C turns HDF5's error printing off).
    unsafe {
        let id = H5Dopen2(file, cname.as_ptr(), 0);
        if id < 0 {
            return None;
        }
        let ds = inspect(id, shape);
        if ds.is_none() {
            H5Dclose(id);
        }
        ds
    }
}

unsafe fn inspect(id: hid_t, shape: &[usize]) -> Option<Dataset> {
    unsafe {
        // Shape.
        let space = H5Dget_space(id);
        if space < 0 {
            return None;
        }
        let rank = H5Sget_simple_extent_ndims(space);
        let mut dims = vec![0u64; rank.max(0) as usize];
        if rank > 0 {
            H5Sget_simple_extent_dims(space, dims.as_mut_ptr(), std::ptr::null_mut());
        }
        H5Sclose(space);
        if rank <= 0 || dims.iter().map(|&d| d as usize).ne(shape.iter().copied()) {
            return None;
        }

        // Type.
        let t = H5Dget_type(id);
        if t < 0 {
            return None;
        }
        let class = H5Tget_class(t);
        let size = H5Tget_size(t);
        let order = H5Tget_order(t);
        let sign = H5Tget_sign(t);
        H5Tclose(t);
        let kind = match class {
            H5T_class_t::H5T_FLOAT if size == 4 || size == 8 => Kind::Float,
            H5T_class_t::H5T_INTEGER if matches!(size, 1 | 2 | 4 | 8) => {
                if sign == H5T_sign_t::H5T_SGN_NONE {
                    Kind::UInt
                } else {
                    Kind::Int
                }
            }
            _ => return None,
        };
        let big_endian = match order {
            H5T_order_t::H5T_ORDER_LE => false,
            H5T_order_t::H5T_ORDER_BE => true,
            _ if size == 1 => false,
            _ => return None,
        };
        let elem = Elem {
            kind,
            size,
            big_endian,
        };

        // Layout, chunking, filters, fill value.
        let dcpl = H5Dget_create_plist(id);
        if dcpl < 0 {
            return None;
        }
        let result = (|| {
            if H5Pget_layout(dcpl) != H5D_layout_t::H5D_CHUNKED {
                return None;
            }
            let mut chunk = vec![0u64; rank as usize];
            if H5Pget_chunk(dcpl, rank, chunk.as_mut_ptr()) != rank {
                return None;
            }
            let nf = H5Pget_nfilters(dcpl);
            let mut filters = Vec::new();
            for i in 0..nf.max(0) {
                let (mut flags, mut nelem) = (0, 0usize);
                let f = H5Pget_filter2(
                    dcpl,
                    i as c_uint,
                    &mut flags,
                    &mut nelem,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                if !matches!(
                    f,
                    FILTER_DEFLATE | FILTER_SHUFFLE | FILTER_FLETCHER32 | FILTER_ZSTD
                ) {
                    return None;
                }
                filters.push(f);
            }
            let mut fill = 0f64;
            if H5Pget_fill_value(dcpl, *H5T_NATIVE_DOUBLE, (&mut fill as *mut f64).cast()) < 0 {
                return None;
            }
            Some(Dataset {
                id,
                chunk: chunk.iter().map(|&c| c as usize).collect(),
                elem,
                filters,
                fill,
            })
        })();
        H5Pclose(dcpl);
        result
    }
}

/// Decompress the zstd frames in `input` into `out` (replacing its
/// contents); `hint` is the expected size.
pub(crate) fn zstd_decompress(mut input: &[u8], out: &mut Vec<u8>, hint: usize) -> Result<()> {
    use ruzstd::decoding::{BlockDecodingStrategy, FrameDecoder};
    let err = |e: &dyn std::fmt::Display| Error::backend("zstd", e.to_string());
    out.clear();
    out.reserve(hint);
    let mut dec = FrameDecoder::new();
    while !input.is_empty() {
        dec.init(&mut input).map_err(|e| err(&e))?;
        dec.decode_blocks(&mut input, BlockDecodingStrategy::All)
            .map_err(|e| err(&e))?;
        if !dec.is_finished() {
            return Err(err(&"truncated frame"));
        }
        dec.collect_to_writer(&mut *out).map_err(|e| err(&e))?;
    }
    Ok(())
}

/// Register a zstd decoder with HDF5 (id 32015), unless one is there
/// already, so that netCDF-C can read zstd-compressed variables: the
/// statically built library has no filter plugins. It decodes only; writing
/// zstd still fails. The caller holds the netCDF lock.
pub(crate) fn register_zstd() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        use h5::h5z::{H5Z_CLASS_T_VERS, H5Z_class2_t, H5Zfilter_avail, H5Zregister};
        // SAFETY: H5Zregister copies the class; the name is static.
        unsafe {
            if H5Zfilter_avail(FILTER_ZSTD) > 0 {
                return;
            }
            let class = H5Z_class2_t {
                version: H5Z_CLASS_T_VERS as _,
                id: FILTER_ZSTD,
                encoder_present: 0,
                decoder_present: 1,
                name: c"zstd (FirstLook, decode only)".as_ptr(),
                can_apply: None,
                set_local: None,
                filter: Some(zstd_filter),
            };
            if H5Zregister((&class as *const H5Z_class2_t).cast()) < 0 {
                log::warn!("could not register the zstd filter with HDF5");
            }
        }
    });
}

/// HDF5 filter callback: replaces `*buf` (`nbytes` of zstd frames) with the
/// decompressed bytes. Returns their length, or 0 on failure.
unsafe extern "C" fn zstd_filter(
    flags: c_uint,
    _cd_nelmts: usize,
    _cd_values: *const c_uint,
    nbytes: usize,
    buf_size: *mut usize,
    buf: *mut *mut std::ffi::c_void,
) -> usize {
    if flags & h5::h5z::H5Z_FLAG_REVERSE == 0 {
        return 0; // encoding is not supported
    }
    std::panic::catch_unwind(|| {
        // SAFETY: HDF5 passes a buffer of at least nbytes, allocated with
        // its allocator, which we replace with one from the same allocator.
        unsafe {
            let input = std::slice::from_raw_parts((*buf).cast::<u8>(), nbytes);
            let mut out = Vec::new();
            if let Err(e) = zstd_decompress(input, &mut out, *buf_size) {
                log::warn!("{e}");
                return 0;
            }
            if out.is_empty() {
                return 0;
            }
            let p = h5::h5::H5allocate_memory(out.len(), 0);
            if p.is_null() {
                return 0;
            }
            std::ptr::copy_nonoverlapping(out.as_ptr(), p.cast::<u8>(), out.len());
            h5::h5::H5free_memory(*buf);
            *buf = p;
            *buf_size = out.len();
            out.len()
        }
    })
    .unwrap_or(0)
}

/// An output element type: conversions follow C casts, as netCDF-C's do.
pub(crate) trait OutElem: Copy + Send + Sync {
    fn from_f64(v: f64) -> Self;
    fn from_f32(v: f32) -> Self;
    fn from_i64(v: i64) -> Self;
    fn from_u64(v: u64) -> Self;

    #[inline]
    fn decode(bytes: &[u8], at: usize, el: Elem) -> Self {
        macro_rules! get {
            ($t:ty, $n:literal) => {{
                let b: [u8; $n] = bytes[at..at + $n].try_into().unwrap();
                if el.big_endian {
                    <$t>::from_be_bytes(b)
                } else {
                    <$t>::from_le_bytes(b)
                }
            }};
        }
        match (el.kind, el.size) {
            (Kind::Float, 4) => Self::from_f32(get!(f32, 4)),
            (Kind::Float, _) => Self::from_f64(get!(f64, 8)),
            (Kind::Int, 1) => Self::from_i64(bytes[at] as i8 as i64),
            (Kind::Int, 2) => Self::from_i64(get!(i16, 2) as i64),
            (Kind::Int, 4) => Self::from_i64(get!(i32, 4) as i64),
            (Kind::Int, _) => Self::from_i64(get!(i64, 8)),
            (Kind::UInt, 1) => Self::from_u64(bytes[at] as u64),
            (Kind::UInt, 2) => Self::from_u64(get!(u16, 2) as u64),
            (Kind::UInt, 4) => Self::from_u64(get!(u32, 4) as u64),
            (Kind::UInt, _) => Self::from_u64(get!(u64, 8)),
        }
    }
}

impl OutElem for f32 {
    fn from_f64(v: f64) -> Self {
        v as f32
    }
    fn from_f32(v: f32) -> Self {
        v
    }
    fn from_i64(v: i64) -> Self {
        v as f32
    }
    fn from_u64(v: u64) -> Self {
        v as f32
    }
}

impl OutElem for f64 {
    fn from_f64(v: f64) -> Self {
        v
    }
    fn from_f32(v: f32) -> Self {
        v as f64
    }
    fn from_i64(v: i64) -> Self {
        v as f64
    }
    fn from_u64(v: u64) -> Self {
        v as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unshuffle_roundtrip() {
        let data: Vec<u8> = (0..23).collect(); // 5 elements of 4 bytes + 3 tail
        let n = 5;
        let mut shuffled = vec![0u8; data.len()];
        for i in 0..n {
            for b in 0..4 {
                shuffled[b * n + i] = data[i * 4 + b];
            }
        }
        shuffled[20..].copy_from_slice(&data[20..]);
        let mut out = Vec::new();
        unshuffle(&shuffled, &mut out, 4);
        assert_eq!(out, data);
    }

    #[test]
    fn strides() {
        assert_eq!(row_major_strides(&[2, 3, 4]), vec![12, 4, 1]);
        assert_eq!(row_major_strides(&[7]), vec![1]);
    }
}
