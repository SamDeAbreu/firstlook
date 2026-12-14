//! Client-side tile bookkeeping: decoded tiles (LRU), requests in flight,
//! and which requests panes still want. A request that no pane asked for
//! in the current frame is cancelled, so panning or stepping never queues
//! stale work.

use firstlook_core::CancelToken;
use firstlook_core::cache::ByteLru;
use firstlook_core::tiles::{
    BlockCache, PYRAMID_DEPTH, Tile, TileKey, finer_cover, new_block_cache,
};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use web_time::Instant;

/// Decoded tiles kept on the client (in addition to the block cache), at
/// least: the app sizes it from the Cache setting (`set_tile_budget`).
pub const TILE_CACHE_BYTES: usize = 384 << 20;

pub struct PendingTile {
    /// Which request this is: a result is kept only for the request still
    /// pending (not one dropped, say because its variable was redefined).
    pub id: u64,
    pub cancel: CancelToken,
    pub wanted: u64,
    pub started: Instant,
    /// Built on this machine (not by a remote agent).
    pub local: bool,
}

/// A tile some pane wants, in priority order (lower first).
pub struct TileRequest {
    pub key: TileKey,
    pub dataset: u64,
    pub priority: u32,
}

pub struct TileStore {
    pub blocks: Arc<BlockCache>,
    /// Overview tiles of local files kept on disk across runs (native).
    pub disk: Option<Arc<firstlook_core::diskcache::DiskCache>>,
    tiles: ByteLru<TileKey, Arc<Tile>>,
    pub pending: HashMap<TileKey, PendingTile>,
    frame: u64,
    /// Concurrent tile reads. netCDF-C serializes I/O, so a few workers
    /// keep the pipeline full while leaving cancellation responsive.
    pub max_in_flight: usize,
    pub tiles_loaded: u64,
    pub tile_ms_total: f64,
    next_id: u64,
    /// Requests dropped because their variable changed: their results are
    /// out of date.
    stale: std::collections::HashSet<u64>,
}

impl TileStore {
    pub fn new(block_budget: usize) -> Self {
        TileStore {
            blocks: new_block_cache(block_budget),
            disk: firstlook_core::diskcache::DiskCache::from_env(),
            tiles: ByteLru::new(TILE_CACHE_BYTES),
            pending: HashMap::new(),
            frame: 0,
            max_in_flight: 4,
            tiles_loaded: 0,
            tile_ms_total: 0.0,
            next_id: 0,
            stale: Default::default(),
        }
    }

    pub fn begin_frame(&mut self) {
        self.frame += 1;
    }

    pub fn get(&mut self, k: &TileKey) -> Option<Arc<Tile>> {
        self.tiles.get(k)
    }

    /// Cached finer tiles that cover `k` (of a plane `nx × ny`), so it can
    /// be merged from them instead of read: a coarser overview after a
    /// pane shrinks, the globe after the map, a second pane.
    pub fn finer_cover(&mut self, k: &TileKey, nx: usize, ny: usize) -> Option<Vec<Arc<Tile>>> {
        let tiles = &mut self.tiles;
        finer_cover(k, nx, ny, PYRAMID_DEPTH, &mut |c| tiles.get(c))
    }

    pub fn has(&self, k: &TileKey) -> bool {
        self.tiles.contains(k)
    }

    /// Whether request `id` was dropped because its variable changed (and
    /// forget it: each result arrives once).
    pub fn take_stale(&mut self, id: u64) -> bool {
        self.stale.remove(&id)
    }

    /// Keep the tile request `id` read.
    pub fn insert(&mut self, tile: Tile, ms: f64, id: u64) {
        if self.pending.get(&tile.key).is_some_and(|p| p.id == id) {
            self.pending.remove(&tile.key);
        }
        self.tiles_loaded += 1;
        self.tile_ms_total += ms;
        let bytes = tile.bytes();
        self.tiles.insert(tile.key.clone(), Arc::new(tile), bytes);
    }

    /// Request `id` failed.
    pub fn failed(&mut self, k: &TileKey, id: u64) {
        if self.pending.get(k).is_some_and(|p| p.id == id) {
            self.pending.remove(k);
        }
    }

    /// Mark a pending tile as still wanted. Returns true when the tile is
    /// neither cached nor in flight (so the caller may start it).
    pub fn want(&mut self, k: &TileKey) -> bool {
        if self.tiles.contains(k) {
            return false;
        }
        if let Some(p) = self.pending.get_mut(k) {
            p.wanted = self.frame;
            return false;
        }
        true
    }

    /// Start a request: its cancel token and id.
    pub fn start(&mut self, k: TileKey, local: bool) -> (CancelToken, u64) {
        let cancel = CancelToken::new();
        self.next_id += 1;
        let id = self.next_id;
        self.pending.insert(
            k,
            PendingTile {
                id,
                cancel: cancel.clone(),
                wanted: self.frame,
                started: Instant::now(),
                local,
            },
        );
        (cancel, id)
    }

    /// Bytes of finished tiles kept (read-ahead is sized from this).
    pub fn tile_budget(&self) -> usize {
        self.tiles.budget()
    }

    pub fn set_tile_budget(&mut self, bytes: usize) {
        self.tiles.set_budget(bytes);
    }

    /// Tiles being built on this machine.
    pub fn local_in_flight(&self) -> usize {
        self.pending.values().filter(|p| p.local).count()
    }

    pub fn free_slots(&self) -> usize {
        self.max_in_flight.saturating_sub(self.pending.len())
    }

    /// Cancel requests no pane wanted this frame.
    pub fn end_frame(&mut self) {
        let frame = self.frame;
        self.pending.retain(|_, p| {
            if p.wanted < frame {
                p.cancel.cancel();
                false
            } else {
                true
            }
        });
    }

    /// Forget everything about a closed dataset.
    pub fn drop_source(&mut self, uid: u64) {
        self.tiles.retain(|k| k.plane.source != uid);
        self.blocks.retain(|k| k.source != uid);
    }

    /// Forget the tiles and blocks of some variables of a dataset (their
    /// definitions changed).
    pub fn drop_vars(&mut self, uid: u64, paths: &[String]) {
        self.tiles
            .retain(|k| !(k.plane.source == uid && paths.iter().any(|p| *p == *k.plane.var)));
        self.blocks
            .retain(|k| !(k.source == uid && paths.iter().any(|p| *p == *k.var)));
        GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        // Tiles on their way hold old values.
        self.pending.retain(|k, p| {
            let stale = k.plane.source == uid && paths.iter().any(|x| *x == *k.plane.var);
            if stale {
                p.cancel.cancel();
                self.stale.insert(p.id);
            }
            !stale
        });
    }

    pub fn clear(&mut self) {
        self.tiles.clear();
        self.blocks.clear();
    }

    pub fn tile_bytes(&self) -> (usize, usize) {
        (self.tiles.used(), self.tiles.len())
    }

    pub fn mean_tile_ms(&self) -> f64 {
        if self.tiles_loaded == 0 {
            0.0
        } else {
            self.tile_ms_total / self.tiles_loaded as f64
        }
    }
}

/// Stable GPU texture id for a tile.
/// Bumped when variables get new values under the same path (a derived
/// variable redefined), so textures of their old tiles are not reused.
static GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Changes whenever variables get new values under the same path.
pub fn generation() -> u64 {
    GENERATION.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn gpu_id(k: &TileKey) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    k.hash(&mut h);
    GENERATION
        .load(std::sync::atomic::Ordering::Relaxed)
        .hash(&mut h);
    h.finish() | 1
}

#[cfg(test)]
mod tests {
    use super::*;
    use firstlook_core::DataSource;
    use firstlook_core::source::MemSource;
    use firstlook_core::tiles::{PlaneKey, get_tile, merge_finer};

    #[test]
    fn a_coarser_tile_is_merged_from_finer_tiles_here() {
        let (nx, ny) = (300, 200);
        let v: Vec<f64> = (0..nx * ny).map(|i| (i % 7) as f64).collect();
        let src = MemSource::new("m", vec![("v", vec![("y", ny), ("x", nx)], vec![], v)]);
        let meta = src.metadata();
        let var = meta.variable("/v").unwrap();
        let key = |level, tx| TileKey {
            plane: PlaneKey {
                source: src.uid(),
                var: "/v".into(),
                x_dim: 1,
                y_dim: 0,
                fixed: vec![0, 0],
            },
            level,
            tx,
            ty: 0,
        };
        let mut store = TileStore::new(16 << 20);
        let cancel = CancelToken::new();
        let blocks = store.blocks.clone();
        let build = |k: &TileKey| get_tile(&src, &blocks, var, k, &cancel).unwrap();
        let first = build(&key(0, 0));
        store.insert(first, 0.0, 0);
        // One of the two level-0 tiles is missing: nothing to merge yet.
        assert!(store.finer_cover(&key(1, 0), nx, ny).is_none());
        let second = build(&key(0, 1));
        store.insert(second, 0.0, 0);
        let parts = store.finer_cover(&key(1, 0), nx, ny).expect("covered");
        let merged = merge_finer(&key(1, 0), nx, ny, &parts);
        let direct = build(&key(1, 0));
        assert_eq!(merged.data.len(), direct.data.len());
        assert!(
            merged
                .data
                .iter()
                .zip(direct.data.iter())
                .all(|(a, b)| (a - b).abs() < 1e-6)
        );
        assert_eq!(merged.stats, direct.stats);
    }
}
