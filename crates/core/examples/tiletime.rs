//! Time the overview of one plane, with the file in the OS page cache:
//! building it from blocks (decoding + reduction), re-tiling from cached
//! blocks on one thread (the reduction alone), and the next level coarser
//! from the cached tiles (the pyramid).
//! Usage: cargo run --release -p firstlook-core --example tiletime FILE VAR LEVEL [WORKERS]
use firstlook_core::tiles::{
    PlaneKey, Tile, TileKey, get_tile, get_tile_cached, new_block_cache, new_tile_cache,
    tile_counts,
};
use firstlook_core::{CancelToken, DataSource, Variable, open::open_path};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

fn keys(src: &dyn DataSource, var: &Variable, level: u32) -> Vec<TileKey> {
    let shape = var.shape();
    let n = shape.len();
    let (ntx, nty) = tile_counts(shape[n - 1], shape[n - 2], level);
    let plane = PlaneKey {
        source: src.uid(),
        var: var.path.clone(),
        x_dim: n - 1,
        y_dim: n - 2,
        fixed: vec![0; n],
    };
    (0..nty)
        .flat_map(|ty| (0..ntx).map(move |tx| (tx, ty)))
        .map(|(tx, ty)| TileKey {
            plane: plane.clone(),
            level,
            tx,
            ty,
        })
        .collect()
}

/// Run `f` over `keys` on `workers` threads; milliseconds.
fn par(keys: &[TileKey], workers: usize, f: &(dyn Fn(&TileKey) -> Tile + Sync)) -> f64 {
    let next = AtomicUsize::new(0);
    let t = Instant::now();
    std::thread::scope(|s| {
        for _ in 0..workers {
            s.spawn(|| {
                while let Some(k) = keys.get(next.fetch_add(1, Ordering::Relaxed)) {
                    f(k);
                }
            });
        }
    });
    t.elapsed().as_secs_f64() * 1e3
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let path = std::path::Path::new(&a[1]);
    // Warm the OS page cache.
    let _ = std::fs::read(path);
    let src = open_path(path).unwrap();
    let meta = src.metadata();
    let var = meta.variable(&format!("/{}", a[2])).unwrap().clone();
    let level: u32 = a[3].parse().unwrap();
    let workers: usize = a.get(4).map(|s| s.parse().unwrap()).unwrap_or(4);
    let shape = var.shape();
    let cells = (shape[shape.len() - 1] * shape[shape.len() - 2]) as f64;
    let ks = keys(src.as_ref(), &var, level);
    let cancel = CancelToken::new();
    let best = |v: Vec<f64>| v.into_iter().fold(f64::INFINITY, f64::min);

    let blocks = new_block_cache(2 << 30);
    let first = par(&ks, workers, &|k| {
        get_tile(src.as_ref(), &blocks, &var, k, &cancel).unwrap()
    });
    let cold = best(
        (0..3)
            .map(|_| {
                let b = new_block_cache(2 << 30);
                par(&ks, workers, &|k| {
                    get_tile(src.as_ref(), &b, &var, k, &cancel).unwrap()
                })
            })
            .collect(),
    );
    println!(
        "overview level {level}: {} tiles, {:.0} ms from blocks ({workers} workers; first run {first:.0} ms)",
        ks.len(),
        cold
    );
    let retile = best(
        (0..3)
            .map(|_| {
                par(&ks, 1, &|k| {
                    get_tile(src.as_ref(), &blocks, &var, k, &cancel).unwrap()
                })
            })
            .collect(),
    );
    println!(
        "re-tile from cached blocks, 1 thread: {retile:.1} ms ({:.2} ns per cell)",
        retile * 1e6 / cells
    );
    // Memory speed: read every cached value once.
    let t = Instant::now();
    let mut total = 0f32;
    let bs = firstlook_core::tiles::block_shape(&var);
    let n = shape.len();
    let mut index = vec![0usize; n];
    for by in 0..shape[n - 2].div_ceil(bs[n - 2]) {
        for bx in 0..shape[n - 1].div_ceil(bs[n - 1]) {
            index[n - 2] = by;
            index[n - 1] = bx;
            let b =
                firstlook_core::tiles::get_block(src.as_ref(), &blocks, &var, &bs, &index, &cancel)
                    .unwrap();
            let mut l = [0f32; 8];
            for c in b.data.as_chunks::<8>().0 {
                for k in 0..8 {
                    l[k] += c[k];
                }
            }
            total += l.iter().sum::<f32>();
        }
    }
    let ms = t.elapsed().as_secs_f64() * 1e3;
    println!(
        "reading the cached plane once: {ms:.1} ms ({:.2} ns per cell) [{total}]",
        ms * 1e6 / cells
    );
    // The pyramid: level + 1 from the cached level's tiles.
    let tiles = new_tile_cache(1 << 30);
    par(&ks, workers, &|k| {
        (*get_tile_cached(src.as_ref(), &blocks, &tiles, &var, k, &cancel).unwrap()).clone()
    });
    let up = keys(src.as_ref(), &var, level + 1);
    let merged = par(&up, 1, &|k| {
        (*get_tile_cached(src.as_ref(), &blocks, &tiles, &var, k, &cancel).unwrap()).clone()
    });
    let direct = par(&up, 1, &|k| {
        get_tile(src.as_ref(), &blocks, &var, k, &cancel).unwrap()
    });
    println!(
        "level {} ({} tiles), 1 thread: {merged:.1} ms from cached level-{level} tiles, {direct:.1} ms re-tiled from blocks",
        level + 1,
        up.len()
    );
}
