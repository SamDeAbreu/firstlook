//! Multi-resolution tiles over a 2-D plane of an N-d variable.
//!
//! A *plane* is a variable with two plotted dimensions (x, y) and a fixed
//! index on every other dimension. Level `L` of a plane is the plane
//! averaged over `2^L × 2^L` cells; each level is cut into tiles of
//! [`TILE`] × [`TILE`] output cells. A viewer asks only for the tiles that
//! cover the screen, at the level whose cells are about one screen pixel.
//!
//! Tiles are built from *blocks*: chunk-aligned pieces of the variable,
//! decoded once and kept in a byte-bounded LRU [`BlockCache`]. Reading by
//! block means each storage chunk is decompressed once however many tiles
//! and levels need it, and a block that spans several time steps serves
//! them all (animation, neighbouring slices).

use crate::cache::{CacheStats, LoadingCache};
use crate::cf::Decoder;
use crate::diskcache::DiskCache;
use crate::error::{Error, Result};
use crate::model::Variable;
use crate::selection::{DimSlice, Hyperslab};
use crate::source::{CancelToken, DataSource};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Output cells per tile side.
pub const TILE: usize = 256;

/// Default block cache budget: 1 GiB (configurable at runtime).
pub const DEFAULT_CACHE_BYTES: usize = 1 << 30;

/// Elements a block grows to at least (along the last two dims) and at most.
const BLOCK_MIN_ELEMS: usize = 1 << 18;
const BLOCK_MAX_ELEMS: usize = 1 << 24;

/// Block shape for a variable: its storage chunks, merged along the last
/// two dimensions when tiny and split when huge. Contiguous variables get a
/// virtual grid with one index along leading dimensions.
pub fn block_shape(var: &Variable) -> Vec<usize> {
    let shape = var.shape();
    let n = shape.len();
    if n == 0 {
        return vec![];
    }
    let mut b: Vec<usize> = match &var.storage.chunks {
        Some(c) if c.len() == n => c
            .iter()
            .zip(&shape)
            .map(|(&c, &s)| c.clamp(1, s.max(1)))
            .collect(),
        _ => {
            let mut v = vec![1usize; n];
            for d in n.saturating_sub(2)..n {
                v[d] = shape[d].clamp(1, 1024);
            }
            if n == 1 {
                v[0] = shape[0].clamp(1, 1 << 20);
            }
            v
        }
    };
    let elems = |b: &[usize]| b.iter().product::<usize>();
    // Grow small blocks along the trailing (usually spatial) dims.
    let mut grew = true;
    while elems(&b) < BLOCK_MIN_ELEMS && grew {
        grew = false;
        for d in (n.saturating_sub(2)..n).rev() {
            if b[d] < shape[d] && elems(&b) < BLOCK_MIN_ELEMS {
                b[d] = (b[d] * 2).min(shape[d]);
                grew = true;
            }
        }
    }
    // Shrink huge blocks: leading dims first, then halve the largest.
    while elems(&b) > BLOCK_MAX_ELEMS {
        if let Some(d) = (0..n.saturating_sub(2)).find(|&d| b[d] > 1) {
            b[d] = b[d].div_ceil(2);
        } else if let Some(d) = (0..n).max_by_key(|&d| b[d]) {
            if b[d] <= 1 {
                break;
            }
            b[d] = b[d].div_ceil(2);
        }
    }
    b
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BlockKey {
    pub source: u64,
    pub var: Arc<str>,
    /// Block index along every dimension.
    pub index: Vec<usize>,
}

/// A decoded block: values in row-major order over `count`, starting at
/// `start` in the variable. Missing values are NaN.
#[derive(Debug)]
pub struct Block {
    pub start: Vec<usize>,
    pub count: Vec<usize>,
    /// Shared with the array the source returned when decoding needs no
    /// change, and decoded in place otherwise: blocks are never copied.
    pub data: Arc<[f32]>,
}

pub type BlockCache = LoadingCache<BlockKey, Arc<Block>>;

pub fn new_block_cache(bytes: usize) -> Arc<BlockCache> {
    Arc::new(LoadingCache::new(bytes))
}

/// Fetch one block through the cache.
pub fn get_block(
    src: &dyn DataSource,
    cache: &BlockCache,
    var: &Variable,
    bshape: &[usize],
    index: &[usize],
    cancel: &CancelToken,
) -> Result<Arc<Block>> {
    let key = BlockKey {
        source: src.uid(),
        var: Arc::from(var.path.as_str()),
        index: index.to_vec(),
    };
    cache.get_or_load(&key, || {
        cancel.check()?;
        let shape = var.shape();
        let start: Vec<usize> = index.iter().zip(bshape).map(|(i, b)| i * b).collect();
        let count: Vec<usize> = start
            .iter()
            .zip(bshape)
            .zip(&shape)
            .map(|((s, b), n)| (*b).min(n - s))
            .collect();
        let slab = Hyperslab(
            start
                .iter()
                .zip(&count)
                .map(|(&s, &c)| DimSlice {
                    start: s,
                    count: c,
                    stride: 1,
                })
                .collect(),
        );
        let mut data = src.read_f32(&var.path, &slab, cancel)?.data;
        let dec = Decoder::for_variable(var);
        if !dec.is_identity() {
            match Arc::get_mut(&mut data) {
                Some(d) => dec.apply_f32(d),
                None => {
                    // Shared with someone else (a source's own cache): copy.
                    let mut v = data.to_vec();
                    dec.apply_f32(&mut v);
                    data = v.into();
                }
            }
        }
        let bytes = data.len() * 4;
        Ok((Arc::new(Block { start, count, data }), bytes))
    })
}

/// A plane: plotted x/y dims and fixed indices for the rest.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PlaneKey {
    pub source: u64,
    pub var: String,
    pub x_dim: usize,
    pub y_dim: usize,
    /// Index per dimension; entries for x_dim and y_dim are ignored (0).
    pub fixed: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TileKey {
    pub plane: PlaneKey,
    pub level: u32,
    pub tx: usize,
    pub ty: usize,
}

/// Statistics of the full-resolution cells a tile covers.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TileStats {
    pub min: f32,
    pub max: f32,
    pub sum: f64,
    pub valid: u64,
    pub total: u64,
}

impl Default for TileStats {
    fn default() -> Self {
        TileStats {
            min: f32::INFINITY,
            max: f32::NEG_INFINITY,
            sum: 0.0,
            valid: 0,
            total: 0,
        }
    }
}

impl TileStats {
    pub fn merge(&mut self, o: &TileStats) {
        self.min = self.min.min(o.min);
        self.max = self.max.max(o.max);
        self.sum += o.sum;
        self.valid += o.valid;
        self.total += o.total;
    }

    pub fn mean(&self) -> f64 {
        if self.valid == 0 {
            f64::NAN
        } else {
            self.sum / self.valid as f64
        }
    }
}

/// One tile: `w × h` output cells, each the mean of a `factor × factor`
/// box of source cells starting at (`x0`, `y0`).
#[derive(Debug, Clone)]
pub struct Tile {
    pub key: TileKey,
    pub x0: usize,
    pub y0: usize,
    pub w: usize,
    pub h: usize,
    pub factor: usize,
    pub data: Arc<[f32]>,
    pub stats: TileStats,
    /// Valid source cells per output cell, when some are missing; `None`
    /// when every source cell is valid (`stats.valid == stats.total`), or
    /// unknown (a tile from an agent that does not send counts).
    pub counts: Option<Counts>,
}

impl Tile {
    pub fn bytes(&self) -> usize {
        self.data.len() * 4 + self.counts.as_ref().map_or(0, Counts::bytes) + 128
    }

    /// Whether the valid count of every cell is known, so the tile can be
    /// merged into coarser ones.
    pub fn counts_known(&self) -> bool {
        self.counts.is_some() || self.stats.valid == self.stats.total
    }

    /// Value at a source cell, if inside this tile.
    pub fn value_at_source(&self, ix: usize, iy: usize) -> Option<f32> {
        if ix < self.x0 || iy < self.y0 {
            return None;
        }
        let (c, r) = ((ix - self.x0) / self.factor, (iy - self.y0) / self.factor);
        (c < self.w && r < self.h).then(|| self.data[r * self.w + c])
    }
}

/// Number of tiles per axis at `level` for a plane of `nx × ny` cells.
pub fn tile_counts(nx: usize, ny: usize, level: u32) -> (usize, usize) {
    let span = TILE << level;
    (nx.div_ceil(span).max(1), ny.div_ceil(span).max(1))
}

/// Source region `[x0, x1) × [y0, y1)` of a tile.
pub fn tile_region(
    nx: usize,
    ny: usize,
    level: u32,
    tx: usize,
    ty: usize,
) -> (usize, usize, usize, usize) {
    let span = TILE << level;
    let x0 = (tx * span).min(nx);
    let y0 = (ty * span).min(ny);
    (x0, (x0 + span).min(nx), y0, (y0 + span).min(ny))
}

/// Coarsest level that still needs more than one tile... or rather, the
/// level at which the whole plane fits in about `pixels` cells per axis.
pub fn level_for(cells_per_pixel: f64) -> u32 {
    if !cells_per_pixel.is_finite() || cells_per_pixel <= 1.0 {
        0
    } else {
        (cells_per_pixel.log2().floor() as u32).min(30)
    }
}

/// Size (nx, ny) of the plane a tile key names, after checking the key
/// against the variable.
pub fn plane_size(var: &Variable, key: &TileKey) -> Result<(usize, usize)> {
    let shape = var.shape();
    let p = &key.plane;
    let n = shape.len();
    if p.x_dim >= n || p.y_dim >= n || p.x_dim == p.y_dim || p.fixed.len() != n {
        return Err(Error::InvalidSelection(format!(
            "bad plane for {}",
            var.path
        )));
    }
    Ok((shape[p.x_dim], shape[p.y_dim]))
}

/// Sums and valid counts per output cell of a tile being built, and the
/// statistics of the source cells added so far.
struct Acc {
    w: usize,
    sum: Vec<f64>,
    cnt: Vec<u32>,
    st: TileStats,
}

/// Source rows summed in `f32` before the sums go into `f64` per output
/// cell: few enough that the `f32` rounding stays far below the precision
/// of the values themselves.
const ROWS_F32: usize = 16;

/// Element-wise sums over a few source rows of one block, before they are
/// folded into output cells: adding whole rows element by element is
/// branch-free and vectorizes, so the per-output work happens once per
/// group of rows instead of once per value.
/// Lanes for the minimum and maximum (vectorized).
const LANES: usize = 8;

#[derive(Default)]
struct Rows {
    sum: Vec<f32>,
    cnt: Vec<u32>,
    lo: [f32; LANES],
    hi: [f32; LANES],
    rows: usize,
}

impl Rows {
    fn reset(&mut self, len: usize) {
        self.sum.clear();
        self.sum.resize(len, 0.0);
        self.cnt.clear();
        self.cnt.resize(len, 0);
        self.lo = [f32::INFINITY; LANES];
        self.hi = [f32::NEG_INFINITY; LANES];
        self.rows = 0;
    }

    #[inline]
    fn add(&mut self, v: &[f32]) {
        let n = v.len();
        let (s, c) = (&mut self.sum[..n], &mut self.cnt[..n]);
        for i in 0..n {
            // All ones for a finite value, else zero: no branches.
            let m = ((v[i].abs() < f32::INFINITY) as u32).wrapping_neg();
            s[i] += f32::from_bits(v[i].to_bits() & m);
            c[i] += m & 1;
        }
        let (lo, hi) = (&mut self.lo, &mut self.hi);
        let (whole, rest) = v.as_chunks::<LANES>();
        for x in whole {
            for k in 0..LANES {
                let fin = x[k].abs() < f32::INFINITY;
                lo[k] = lo[k].min(if fin { x[k] } else { f32::INFINITY });
                hi[k] = hi[k].max(if fin { x[k] } else { f32::NEG_INFINITY });
            }
        }
        for &x in rest {
            if x.is_finite() {
                lo[0] = lo[0].min(x);
                hi[0] = hi[0].max(x);
            }
        }
        self.rows += 1;
    }
}

impl Acc {
    /// Fold the summed rows into output row `orow`: element `i` lies `rel + i`
    /// source columns right of the tile's first one.
    fn flush(&mut self, rows: &mut Rows, rel: usize, orow: usize, f: usize) {
        if rows.rows == 0 {
            return;
        }
        let len = rows.sum.len();
        let base = orow * self.w;
        let st = &mut self.st;
        st.total += (len * rows.rows) as u64;
        let (mut o, mut i) = (base + rel / f, 0usize);
        let mut run = f - rel % f;
        let (mut ts, mut tc) = (0f64, 0u64);
        while i < len {
            let end = (i + run).min(len);
            let s: f64 = rows.sum[i..end].iter().map(|&x| x as f64).sum();
            let c: u32 = rows.cnt[i..end].iter().sum();
            self.sum[o] += s;
            self.cnt[o] += c;
            ts += s;
            tc += c as u64;
            i = end;
            o += 1;
            run = f;
        }
        st.sum += ts;
        st.valid += tc;
        let lo = rows.lo.iter().fold(f32::INFINITY, |a, &b| a.min(b));
        let hi = rows.hi.iter().fold(f32::NEG_INFINITY, |a, &b| a.max(b));
        st.min = st.min.min(lo);
        st.max = st.max.max(hi);
        rows.reset(len);
    }

    fn finish(self, key: &TileKey, x0: usize, y0: usize, h: usize, f: usize) -> Tile {
        let data: Vec<f32> = self
            .sum
            .iter()
            .zip(&self.cnt)
            .map(|(&s, &c)| {
                if c == 0 {
                    f32::NAN
                } else {
                    (s / c as f64) as f32
                }
            })
            .collect();
        let counts = (self.st.valid != self.st.total).then(|| Counts::new(key.level, &self.cnt));
        Tile {
            key: key.clone(),
            x0,
            y0,
            w: self.w,
            h,
            factor: f,
            data: data.into(),
            stats: self.st,
            counts,
        }
    }
}

/// Build a tile from blocks (reading those not cached).
pub fn get_tile(
    src: &dyn DataSource,
    cache: &BlockCache,
    var: &Variable,
    key: &TileKey,
    cancel: &CancelToken,
) -> Result<Tile> {
    let (nx, ny) = plane_size(var, key)?;
    if !var.dtype.is_numeric() {
        return Err(Error::NotNumeric(var.path.clone()));
    }
    let shape = var.shape();
    let p = &key.plane;
    let n = shape.len();
    let f = 1usize << key.level;
    let (x0, x1, y0, y1) = tile_region(nx, ny, key.level, key.tx, key.ty);
    if x0 >= x1 || y0 >= y1 {
        return Err(Error::InvalidSelection("tile outside the plane".into()));
    }
    let (w, h) = ((x1 - x0).div_ceil(f), (y1 - y0).div_ceil(f));
    let mut acc = Acc {
        w,
        sum: vec![0f64; w * h],
        cnt: vec![0u32; w * h],
        st: TileStats::default(),
    };
    let mut scratch: Vec<f32> = vec![];
    let mut rows = Rows::default();

    let bs = block_shape(var);
    let mut index: Vec<usize> = (0..n)
        .map(|d| {
            if d == p.x_dim || d == p.y_dim {
                0
            } else {
                p.fixed[d].min(shape[d].saturating_sub(1)) / bs[d]
            }
        })
        .collect();
    for by in y0 / bs[p.y_dim]..=(y1 - 1) / bs[p.y_dim] {
        for bx in x0 / bs[p.x_dim]..=(x1 - 1) / bs[p.x_dim] {
            cancel.check()?;
            index[p.x_dim] = bx;
            index[p.y_dim] = by;
            let b = get_block(src, cache, var, &bs, &index, cancel)?;
            // Row-major strides of the block.
            let mut strides = vec![1usize; n];
            for d in (0..n.saturating_sub(1)).rev() {
                strides[d] = strides[d + 1] * b.count[d + 1];
            }
            let mut base = 0usize;
            for d in 0..n {
                if d != p.x_dim && d != p.y_dim {
                    base += (p.fixed[d].min(shape[d] - 1) - b.start[d]) * strides[d];
                }
            }
            let (sx, sy) = (strides[p.x_dim], strides[p.y_dim]);
            let bx0 = x0.max(b.start[p.x_dim]);
            let bx1 = x1.min(b.start[p.x_dim] + b.count[p.x_dim]);
            let by0 = y0.max(b.start[p.y_dim]);
            let by1 = y1.min(b.start[p.y_dim] + b.count[p.y_dim]);
            let len = bx1 - bx0;
            rows.reset(len);
            for y in by0..by1 {
                let row = base + (y - b.start[p.y_dim]) * sy + (bx0 - b.start[p.x_dim]) * sx;
                if sx == 1 {
                    rows.add(&b.data[row..row + len]);
                } else {
                    // x is not the fastest dimension: gather the row.
                    scratch.clear();
                    scratch.extend((0..len).map(|i| b.data[row + i * sx]));
                    rows.add(&scratch);
                }
                // Fold at the end of each output row, and every few rows.
                let orow = (y - y0) / f;
                if y + 1 == by1 || (y + 1 - y0) % f == 0 || rows.rows == ROWS_F32 {
                    acc.flush(&mut rows, bx0 - x0, orow, f);
                }
            }
        }
    }
    Ok(acc.finish(key, x0, y0, h, f))
}

/// Valid source cells behind each output cell of a tile that has missing
/// values (so means can be merged into coarser tiles exactly). `u16` while
/// a cell covers at most 128 × 128 source cells.
#[derive(Debug, Clone)]
pub enum Counts {
    U16(Arc<[u16]>),
    U32(Arc<[u32]>),
}

impl Counts {
    pub fn new(level: u32, cnt: &[u32]) -> Counts {
        if level <= 7 {
            Counts::U16(cnt.iter().map(|&c| c as u16).collect())
        } else {
            Counts::U32(cnt.into())
        }
    }

    #[inline]
    pub fn get(&self, i: usize) -> u32 {
        match self {
            Counts::U16(c) => c[i] as u32,
            Counts::U32(c) => c[i],
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Counts::U16(c) => c.len(),
            Counts::U32(c) => c.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn bytes(&self) -> usize {
        match self {
            Counts::U16(c) => c.len() * 2,
            Counts::U32(c) => c.len() * 4,
        }
    }
}

/// How many finer levels [`finer_cover`] looks down: a tile can be merged
/// from up to 4^3 = 64 cached tiles.
pub const PYRAMID_DEPTH: u32 = 3;

/// Cached tiles that together cover `key`'s region exactly at finer
/// levels: its four children where cached, else their children, down
/// `depth` levels. `None` when some part is missing (or a tile there has
/// missing values but no counts, as tiles from an older agent may).
pub fn finer_cover(
    key: &TileKey,
    nx: usize,
    ny: usize,
    depth: u32,
    get: &mut dyn FnMut(&TileKey) -> Option<Arc<Tile>>,
) -> Option<Vec<Arc<Tile>>> {
    if key.level == 0 || depth == 0 {
        return None;
    }
    let level = key.level - 1;
    let mut out = Vec::with_capacity(4);
    for dy in 0..2 {
        for dx in 0..2 {
            let (tx, ty) = (key.tx * 2 + dx, key.ty * 2 + dy);
            let (x0, x1, y0, y1) = tile_region(nx, ny, level, tx, ty);
            if x0 >= x1 || y0 >= y1 {
                continue;
            }
            let child = TileKey {
                plane: key.plane.clone(),
                level,
                tx,
                ty,
            };
            match get(&child) {
                Some(t) if t.counts_known() && t.factor == 1 << level => out.push(t),
                _ => out.extend(finer_cover(&child, nx, ny, depth - 1, get)?),
            }
        }
    }
    Some(out)
}

/// Build `key` from finer tiles that cover it exactly ([`finer_cover`]):
/// NaN-weighted means (each finer cell counts with its valid cells) and
/// statistics merged, as if built from the source cells.
pub fn merge_finer(key: &TileKey, nx: usize, ny: usize, parts: &[Arc<Tile>]) -> Tile {
    let f = 1usize << key.level;
    let (x0, x1, y0, y1) = tile_region(nx, ny, key.level, key.tx, key.ty);
    let (w, h) = ((x1 - x0).div_ceil(f), (y1 - y0).div_ceil(f));
    let mut acc = Acc {
        w,
        sum: vec![0f64; w * h],
        cnt: vec![0u32; w * h],
        st: TileStats::default(),
    };
    let mut cols: Vec<usize> = vec![];
    let mut widths: Vec<u32> = vec![];
    for t in parts {
        acc.st.merge(&t.stats);
        let fc = t.factor;
        let r = f / fc;
        // Output column and (for tiles without counts) source width of
        // each of the part's columns.
        cols.clear();
        cols.extend((0..t.w).map(|i| (t.x0 / fc + i) / r - x0 / f));
        widths.clear();
        widths.extend((0..t.w).map(|i| fc.min(nx - (t.x0 + i * fc)) as u32));
        for j in 0..t.h {
            let orow = ((t.y0 / fc + j) / r - y0 / f) * w;
            let height = fc.min(ny - (t.y0 + j * fc)) as u32;
            let row = &t.data[j * t.w..(j + 1) * t.w];
            match &t.counts {
                Some(c) => {
                    for (i, (&m, &o)) in row.iter().zip(&cols).enumerate() {
                        let n = c.get(j * t.w + i);
                        if n > 0 {
                            acc.sum[orow + o] += m as f64 * n as f64;
                            acc.cnt[orow + o] += n;
                        }
                    }
                }
                None => {
                    // Every source cell valid: counts follow from the size.
                    for ((&m, &o), &wd) in row.iter().zip(&cols).zip(&widths) {
                        let n = wd * height;
                        acc.sum[orow + o] += m as f64 * n as f64;
                        acc.cnt[orow + o] += n;
                    }
                }
            }
        }
    }
    acc.finish(key, x0, y0, h, f)
}

/// Decoded tiles kept next to the data (the agent): coarser levels are
/// merged from cached finer tiles instead of read again.
pub type TileCache = LoadingCache<TileKey, Arc<Tile>>;

pub fn new_tile_cache(bytes: usize) -> Arc<TileCache> {
    Arc::new(LoadingCache::new(bytes))
}

/// A tile through a [`TileCache`]: cached, else merged from cached finer
/// tiles, else [`build_tile`].
pub fn get_tile_cached(
    src: &dyn DataSource,
    blocks: &BlockCache,
    tiles: &TileCache,
    var: &Variable,
    key: &TileKey,
    cancel: &CancelToken,
    disk: Option<&DiskCache>,
) -> Result<Arc<Tile>> {
    let (nx, ny) = plane_size(var, key)?;
    tiles.get_or_load(key, || {
        let t = match finer_cover(key, nx, ny, PYRAMID_DEPTH, &mut |k| tiles.get(k)) {
            Some(parts) => merge_finer(key, nx, ny, &parts),
            None => build_tile(src, blocks, var, key, cancel, disk)?,
        };
        let bytes = t.bytes();
        Ok((Arc::new(t), bytes))
    })
}

/// Finer levels looked for in the on-disk cache when a tile is not there.
const DISK_PYRAMID_DEPTH: u32 = 2;

/// A tile from the on-disk overview cache (itself, or merged from finer
/// tiles there), else built from blocks ([`get_tile`]) and kept there.
/// Full-resolution tiles never go to disk.
pub fn build_tile(
    src: &dyn DataSource,
    blocks: &BlockCache,
    var: &Variable,
    key: &TileKey,
    cancel: &CancelToken,
    disk: Option<&DiskCache>,
) -> Result<Tile> {
    let disk = disk.filter(|_| key.level > 0);
    let id = disk.and_then(|d| Some((d, d.identity(src, var)?)));
    if let Some((d, id)) = &id {
        if let Some(t) = d.load(id, key) {
            return Ok(t);
        }
        let (nx, ny) = plane_size(var, key)?;
        let mut get = |k: &TileKey| d.load(id, k).map(Arc::new);
        if let Some(parts) = finer_cover(key, nx, ny, DISK_PYRAMID_DEPTH, &mut get) {
            let t = merge_finer(key, nx, ny, &parts);
            d.store(id, &t);
            return Ok(t);
        }
    }
    let t = get_tile(src, blocks, var, key, cancel)?;
    if let Some((d, id)) = &id {
        d.store(id, &t);
    }
    Ok(t)
}

/// Cache statistics in a form the UI shows.
pub fn describe(stats: &CacheStats) -> String {
    let mb = |b: usize| b as f64 / (1024.0 * 1024.0);
    let hit = if stats.hits + stats.misses > 0 {
        100.0 * stats.hits as f64 / (stats.hits + stats.misses) as f64
    } else {
        0.0
    };
    format!(
        "{:.0} / {:.0} MB in {} blocks, {hit:.0}% hits",
        mb(stats.used),
        mb(stats.budget),
        stats.entries
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{DType, Dimension, Storage};

    fn var(shape: &[usize], chunks: Option<Vec<usize>>) -> Variable {
        Variable {
            name: "v".into(),
            path: "/v".into(),
            dims: shape
                .iter()
                .enumerate()
                .map(|(i, &n)| Dimension {
                    name: format!("d{i}"),
                    len: n,
                    unlimited: false,
                })
                .collect(),
            dtype: DType::F32,
            attrs: vec![],
            storage: Storage {
                chunks,
                filters: vec![],
            },
        }
    }

    #[test]
    fn block_shapes() {
        // Tiny chunks grow along the trailing dims only.
        let b = block_shape(&var(&[100, 1000, 2000], Some(vec![1, 10, 10])));
        assert_eq!(b[0], 1);
        assert!(b[1] * b[2] >= BLOCK_MIN_ELEMS);
        // Huge chunks shrink, leading dims first.
        let b = block_shape(&var(&[1000, 4000, 8000], Some(vec![100, 4000, 8000])));
        assert!(b.iter().product::<usize>() <= BLOCK_MAX_ELEMS);
        assert_eq!(b[0], 1);
        // Contiguous: one index along leading dims.
        let b = block_shape(&var(&[10, 300, 600], None));
        assert_eq!(b, vec![1, 300, 600]);
    }

    #[test]
    fn tiling_math() {
        assert_eq!(tile_counts(1000, 300, 0), (4, 2));
        assert_eq!(tile_counts(1000, 300, 2), (1, 1));
        assert_eq!(tile_region(1000, 300, 0, 3, 1), (768, 1000, 256, 300));
        assert_eq!(level_for(1.0), 0);
        assert_eq!(level_for(3.9), 1);
        assert_eq!(level_for(4.0), 2);
    }

    /// A 2 × 700 × 1300 field with missing and infinite values, its values,
    /// and the source (blocks of 700 × 1024: tiles cross block edges).
    pub(crate) fn field() -> (crate::source::MemSource, Vec<f64>) {
        let (nt, ny, nx) = (2usize, 700usize, 1300usize);
        let mut v = Vec::with_capacity(nt * ny * nx);
        for t in 0..nt {
            for j in 0..ny {
                for i in 0..nx {
                    let x = (t * 7 + j * 13 + i * 31) % 97;
                    v.push(if x == 5 || (j > 300 && j < 340 && i < 200) {
                        f64::NAN
                    } else if x == 11 {
                        f64::INFINITY
                    } else {
                        (j as f64).sin() * 300.0 + i as f64 * 0.01 + t as f64
                    });
                }
            }
        }
        let src = crate::source::MemSource::new(
            "field",
            vec![(
                "v",
                vec![("t", nt), ("y", ny), ("x", nx)],
                vec![],
                v.clone(),
            )],
        );
        (src, v)
    }

    /// The tile computed the slow, obvious way.
    fn reference(v: &[f64], (ny, nx): (usize, usize), key: &TileKey) -> (Vec<f32>, TileStats) {
        let t = key.plane.fixed[0];
        let at = |x: usize, y: usize| {
            let (i, j) = if key.plane.x_dim == 2 { (x, y) } else { (y, x) };
            v[t * 700 * 1300 + j * 1300 + i] as f32
        };
        let f = 1usize << key.level;
        let (x0, x1, y0, y1) = tile_region(nx, ny, key.level, key.tx, key.ty);
        let (w, h) = ((x1 - x0).div_ceil(f), (y1 - y0).div_ceil(f));
        let mut out = vec![f32::NAN; w * h];
        let mut st = TileStats::default();
        for r in 0..h {
            for c in 0..w {
                let (mut s, mut n) = (0f64, 0u32);
                for y in y0 + r * f..(y0 + (r + 1) * f).min(y1) {
                    for x in x0 + c * f..(x0 + (c + 1) * f).min(x1) {
                        let a = at(x, y);
                        st.total += 1;
                        if a.is_finite() {
                            s += a as f64;
                            n += 1;
                            st.min = st.min.min(a);
                            st.max = st.max.max(a);
                            st.sum += a as f64;
                            st.valid += 1;
                        }
                    }
                }
                if n > 0 {
                    out[r * w + c] = (s / n as f64) as f32;
                }
            }
        }
        (out, st)
    }

    pub(crate) fn key(
        src: &dyn DataSource,
        t: usize,
        swap: bool,
        level: u32,
        tx: usize,
        ty: usize,
    ) -> TileKey {
        TileKey {
            plane: PlaneKey {
                source: src.uid(),
                var: "/v".into(),
                x_dim: if swap { 1 } else { 2 },
                y_dim: if swap { 2 } else { 1 },
                fixed: vec![t, 0, 0],
            },
            level,
            tx,
            ty,
        }
    }

    /// Equal to well within the `f32` precision of the field's values
    /// (about ±313), which is what partial sums in `f32` and merged `f32`
    /// means can change.
    fn close(a: f32, b: f32) -> bool {
        (a.is_nan() && b.is_nan()) || (a - b).abs() <= 2e-7 * 313.0
    }

    #[test]
    fn tiles_match_the_obvious_computation() {
        let (src, v) = field();
        let meta = src.metadata();
        let var = meta.variable("/v").unwrap();
        let cache = new_block_cache(64 << 20);
        for swap in [false, true] {
            let (nx, ny) = if swap { (700, 1300) } else { (1300, 700) };
            for level in 0..5 {
                let (ntx, nty) = tile_counts(nx, ny, level);
                for ty in 0..nty {
                    for tx in 0..ntx {
                        let k = key(&src, 1, swap, level, tx, ty);
                        let t = get_tile(&src, &cache, var, &k, &CancelToken::new()).unwrap();
                        let (want, st) = reference(&v, (ny, nx), &k);
                        assert_eq!(t.data.len(), want.len());
                        for (i, (&a, &b)) in t.data.iter().zip(&want).enumerate() {
                            assert!(close(a, b), "{k:?} cell {i}: {a} vs {b}");
                        }
                        assert_eq!((t.stats.valid, t.stats.total), (st.valid, st.total));
                        assert_eq!((t.stats.min, t.stats.max), (st.min, st.max));
                        assert!((t.stats.sum - st.sum).abs() <= 1e-6 * st.sum.abs().max(1.0));
                    }
                }
            }
        }
    }

    #[test]
    fn coarse_tiles_merge_from_finer_ones() {
        let (src, _) = field();
        let meta = src.metadata();
        let var = meta.variable("/v").unwrap();
        let blocks = new_block_cache(64 << 20);
        let cancel = CancelToken::new();
        let (nx, ny) = (1300, 700);
        // Level 1 cached everywhere, level 2 only in places: level 3 and 4
        // are merged from a mix of both, and match tiles built from blocks.
        let tiles = new_tile_cache(256 << 20);
        let (ntx, nty) = tile_counts(nx, ny, 1);
        for ty in 0..nty {
            for tx in 0..ntx {
                let k = key(&src, 0, false, 1, tx, ty);
                get_tile_cached(&src, &blocks, &tiles, var, &k, &cancel, None).unwrap();
            }
        }
        get_tile_cached(
            &src,
            &blocks,
            &tiles,
            var,
            &key(&src, 0, false, 2, 1, 0),
            &cancel,
            None,
        )
        .unwrap();
        let reads = blocks.stats().misses + blocks.stats().hits;
        for (level, tx, ty) in [(3, 0, 0), (2, 0, 0), (4, 0, 0), (2, 1, 0)] {
            let k = key(&src, 0, false, level, tx, ty);
            let mut get = |k: &TileKey| tiles.get(k);
            let parts = finer_cover(&k, nx, ny, PYRAMID_DEPTH, &mut get).expect("covered");
            assert!(parts.iter().all(|p| p.key.level < level));
            let merged = merge_finer(&k, nx, ny, &parts);
            let direct = get_tile(&src, &blocks, var, &k, &cancel).unwrap();
            assert_eq!(
                (merged.w, merged.h, merged.x0, merged.y0),
                (direct.w, direct.h, direct.x0, direct.y0)
            );
            for (i, (&a, &b)) in merged.data.iter().zip(direct.data.iter()).enumerate() {
                assert!(close(a, b), "{k:?} cell {i}: {a} vs {b}");
            }
            let (a, b) = (merged.stats, direct.stats);
            assert_eq!(
                (a.min, a.max, a.valid, a.total),
                (b.min, b.max, b.valid, b.total)
            );
            assert!((a.sum - b.sum).abs() <= 1e-7 * 313.0 * b.total as f64);
            assert_eq!(merged.counts.is_some(), direct.counts.is_some());
            if let (Some(x), Some(y)) = (&merged.counts, &direct.counts) {
                assert!((0..x.len()).all(|i| x.get(i) == y.get(i)));
            }
        }
        // Merging read no blocks; the cache returns merged tiles.
        let before = blocks.stats().misses + blocks.stats().hits;
        let k = key(&src, 0, false, 3, 0, 0);
        get_tile_cached(&src, &blocks, &tiles, var, &k, &cancel, None).unwrap();
        assert_eq!(blocks.stats().misses + blocks.stats().hits, before);
        let _ = reads;
        // A part with missing values and no counts cannot be merged.
        let mut get = |k: &TileKey| {
            tiles.get(k).map(|t| {
                let mut t = (*t).clone();
                t.counts = None;
                Arc::new(t)
            })
        };
        assert!(finer_cover(&key(&src, 0, false, 2, 0, 0), nx, ny, 1, &mut get).is_none());
    }

    #[test]
    fn counts_fit_their_type() {
        let c = Counts::new(7, &[16384, 0, 3]);
        assert!(matches!(c, Counts::U16(_)));
        assert_eq!((c.get(0), c.get(1), c.get(2), c.bytes()), (16384, 0, 3, 6));
        let c = Counts::new(8, &[65536]);
        assert_eq!((c.get(0), c.bytes()), (65536, 4));
    }
}
