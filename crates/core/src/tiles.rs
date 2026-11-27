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
    pub data: Vec<f32>,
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
        let arr = src.read_f32(&var.path, &slab, cancel)?;
        let mut data = arr.data.to_vec();
        Decoder::for_variable(var).apply_f32(&mut data);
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
}

impl Tile {
    pub fn bytes(&self) -> usize {
        self.data.len() * 4 + 128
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

/// Build a tile from blocks (reading those not cached).
pub fn get_tile(
    src: &dyn DataSource,
    cache: &BlockCache,
    var: &Variable,
    key: &TileKey,
    cancel: &CancelToken,
) -> Result<Tile> {
    let shape = var.shape();
    let p = &key.plane;
    let n = shape.len();
    if p.x_dim >= n || p.y_dim >= n || p.x_dim == p.y_dim || p.fixed.len() != n {
        return Err(Error::InvalidSelection(format!(
            "bad plane for {}",
            var.path
        )));
    }
    if !var.dtype.is_numeric() {
        return Err(Error::NotNumeric(var.path.clone()));
    }
    let (nx, ny) = (shape[p.x_dim], shape[p.y_dim]);
    let f = 1usize << key.level;
    let (x0, x1, y0, y1) = tile_region(nx, ny, key.level, key.tx, key.ty);
    if x0 >= x1 || y0 >= y1 {
        return Err(Error::InvalidSelection("tile outside the plane".into()));
    }
    let (w, h) = ((x1 - x0).div_ceil(f), (y1 - y0).div_ceil(f));
    let mut sum = vec![0f64; w * h];
    let mut cnt = vec![0u32; w * h];
    let mut st = TileStats::default();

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
            for y in by0..by1 {
                let row = base + (y - b.start[p.y_dim]) * sy;
                let orow = ((y - y0) / f) * w;
                for x in bx0..bx1 {
                    let v = b.data[row + (x - b.start[p.x_dim]) * sx];
                    st.total += 1;
                    if v.is_finite() {
                        let o = orow + (x - x0) / f;
                        sum[o] += v as f64;
                        cnt[o] += 1;
                        st.min = st.min.min(v);
                        st.max = st.max.max(v);
                        st.sum += v as f64;
                        st.valid += 1;
                    }
                }
            }
        }
    }
    let data: Vec<f32> = sum
        .iter()
        .zip(&cnt)
        .map(|(&s, &c)| {
            if c == 0 {
                f32::NAN
            } else {
                (s / c as f64) as f32
            }
        })
        .collect();
    Ok(Tile {
        key: key.clone(),
        x0,
        y0,
        w,
        h,
        factor: f,
        data: data.into(),
        stats: st,
    })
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
}
