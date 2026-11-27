//! Measurements, made the way the app reads data: tiles at the level that
//! fits a screen, built from chunk blocks through the block cache.

use firstlook_core::open::open_path;
use firstlook_core::series::{area_mean_series, point_series};
use firstlook_core::tiles::{
    BlockCache, PlaneKey, TILE, Tile, TileKey, get_tile, level_for, new_block_cache, tile_counts,
};
use firstlook_core::{CancelToken, DataSource, Variable};
use serde::Serialize;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy)]
pub struct Remote {
    pub latency: Duration,
    pub bytes_per_sec: f64,
}

#[derive(Debug, Clone)]
pub struct Opts {
    pub viewport: (usize, usize),
    pub workers: usize,
    pub cache_bytes: usize,
    pub remote: Option<Remote>,
}

#[derive(Debug, Default, Serialize)]
pub struct FileReport {
    pub file: String,
    pub size_gb: f64,
    pub variable: String,
    pub shape: Vec<usize>,
    pub chunks: Vec<usize>,
    pub open_cold_ms: f64,
    pub open_warm_ms: f64,
    pub overview_level: u32,
    pub overview_tiles: usize,
    pub overview_cold_ms: f64,
    pub overview_first_tile_ms: f64,
    pub remote_first_tile_ms: Option<f64>,
    pub step_cold_ms: f64,
    pub step_warm_ms: f64,
    pub zoom_tiles: usize,
    pub zoom_cold_ms: f64,
    pub zoom_cached_ms: f64,
    pub point_series_len: usize,
    pub point_series_ms: f64,
    pub area_series_ms: f64,
    pub remote_overview_ms: Option<f64>,
    pub remote_zoom_ms: Option<f64>,
    pub remote_step_ms: Option<f64>,
    pub frame: Option<crate::gpu::FrameStats>,
}

/// Ask the OS to forget a file's cached pages (no root needed), so "cold"
/// numbers include disk reads. Elsewhere this is a no-op (warm numbers).
pub fn drop_os_cache(path: &Path) -> bool {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::io::AsRawFd;
        if let Ok(f) = std::fs::File::open(path) {
            // SAFETY: valid fd; advice only.
            let r = unsafe { libc::posix_fadvise(f.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
            return r == 0;
        }
        false
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = path;
        false
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// Fetch tiles with `workers` threads; optional per-tile remote cost
/// (request latency + transfer of the tile) emulates the agent path.
pub fn fetch(
    src: &Arc<dyn DataSource>,
    cache: &Arc<BlockCache>,
    var: &Variable,
    keys: &[TileKey],
    workers: usize,
    remote: Option<Remote>,
) -> (f64, Vec<Arc<Tile>>) {
    let (total, _, tiles) = fetch_timed(src, cache, var, keys, workers, remote);
    (total, tiles)
}

/// Like [`fetch`], also returning when the first tile arrived (ms).
pub fn fetch_timed(
    src: &Arc<dyn DataSource>,
    cache: &Arc<BlockCache>,
    var: &Variable,
    keys: &[TileKey],
    workers: usize,
    remote: Option<Remote>,
) -> (f64, f64, Vec<Arc<Tile>>) {
    let next = AtomicUsize::new(0);
    let out = Mutex::new(Vec::with_capacity(keys.len()));
    let first = Mutex::new(f64::NAN);
    let t0 = Instant::now();
    std::thread::scope(|s| {
        for _ in 0..workers.max(1) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(k) = keys.get(i) else { break };
                    if let Some(r) = remote {
                        std::thread::sleep(r.latency / 2); // request
                    }
                    match get_tile(src.as_ref(), cache, var, k, &CancelToken::new()) {
                        Ok(t) => {
                            if let Some(r) = remote {
                                let bytes = t.data.len() * 4;
                                std::thread::sleep(
                                    r.latency / 2
                                        + Duration::from_secs_f64(bytes as f64 / r.bytes_per_sec),
                                );
                            }
                            out.lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .push(Arc::new(t));
                            let mut f = first.lock().unwrap_or_else(|p| p.into_inner());
                            if f.is_nan() {
                                *f = ms(t0.elapsed());
                            }
                        }
                        Err(e) => eprintln!("tile {:?}: {e}", (k.level, k.tx, k.ty)),
                    }
                }
            });
        }
    });
    let total = ms(t0.elapsed());
    (
        total,
        first.into_inner().unwrap_or(f64::NAN),
        out.into_inner().unwrap_or_else(|p| p.into_inner()),
    )
}

fn tiles(
    plane: &PlaneKey,
    level: u32,
    nx: usize,
    ny: usize,
    x: (usize, usize),
    y: (usize, usize),
) -> Vec<TileKey> {
    let span = TILE << level;
    let (ntx, nty) = tile_counts(nx, ny, level);
    let mut v = vec![];
    for ty in (y.0 / span)..(y.1.div_ceil(span)).min(nty) {
        for tx in (x.0 / span)..(x.1.div_ceil(span)).min(ntx) {
            v.push(TileKey {
                plane: plane.clone(),
                level,
                tx,
                ty,
            });
        }
    }
    v
}

pub fn bench_file(
    path: &Path,
    opts: &Opts,
    gpu: Option<&mut crate::gpu::Gpu>,
) -> Result<FileReport, String> {
    let mut r = FileReport {
        file: path
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_default(),
        ..Default::default()
    };
    r.size_gb = std::fs::metadata(path)
        .map(|m| m.len() as f64 / 1e9)
        .unwrap_or(0.0);

    // Open: cold (OS cache dropped) and warm (median of 5).
    drop_os_cache(path);
    let t0 = Instant::now();
    let src = open_path(path).map_err(|e| e.to_string())?;
    r.open_cold_ms = ms(t0.elapsed());
    let mut warm: Vec<f64> = (0..5)
        .map(|_| {
            let t = Instant::now();
            let _ = open_path(path);
            ms(t.elapsed())
        })
        .collect();
    warm.sort_by(f64::total_cmp);
    r.open_warm_ms = warm[2];

    let meta = src.metadata();
    let var = meta
        .all_variables()
        .filter(|v| v.ndim() >= 3)
        .max_by_key(|v| v.num_elements().unwrap_or(0))
        .ok_or("no 3-D variable")?
        .clone();
    r.variable = var.name.clone();
    r.shape = var.shape();
    r.chunks = var.storage.chunks.clone().unwrap_or_default();
    let n = var.ndim();
    let (nx, ny) = (r.shape[n - 1], r.shape[n - 2]);
    let plane = |t: usize| PlaneKey {
        source: src.uid(),
        var: var.path.clone(),
        x_dim: n - 1,
        y_dim: n - 2,
        fixed: {
            let mut f = vec![0; n];
            f[0] = t;
            f
        },
    };
    let (vw, vh) = opts.viewport;
    let overview = level_for((nx as f64 / vw as f64).max(ny as f64 / vh as f64));
    r.overview_level = overview;

    // Overview of the first step, from cold.
    let ov0 = tiles(&plane(0), overview, nx, ny, (0, nx), (0, ny));
    r.overview_tiles = ov0.len();
    drop_os_cache(path);
    let cache = new_block_cache(opts.cache_bytes);
    let (total, first, _) = fetch_timed(&src, &cache, &var, &ov0, opts.workers, None);
    r.overview_cold_ms = total;
    r.overview_first_tile_ms = first;
    // Full-resolution window of the viewport's size at the centre, right
    // after the overview (its blocks are cached if they fit the budget).
    let (cx, cy) = (nx / 2, ny / 2);
    let win_x = (cx.saturating_sub(vw / 2), (cx + vw / 2).min(nx));
    let win_y = (cy.saturating_sub(vh / 2), (cy + vh / 2).min(ny));
    let zoom = tiles(&plane(0), 0, nx, ny, win_x, win_y);
    r.zoom_tiles = zoom.len();
    r.zoom_cached_ms = fetch(&src, &cache, &var, &zoom, opts.workers, None).0;
    // Next time step, cold OS cache (blocks of step 0 do not help step 1
    // when chunks hold one step).
    drop_os_cache(path);
    let ov1 = tiles(&plane(1), overview, nx, ny, (0, nx), (0, ny));
    r.step_cold_ms = fetch(&src, &cache, &var, &ov1, opts.workers, None).0;
    // Same step again from the block cache (re-tiling only).
    let fresh_tiles = ov1.clone();
    r.step_warm_ms = fetch(&src, &cache, &var, &fresh_tiles, opts.workers, None).0;

    drop_os_cache(path);
    let cold_cache = new_block_cache(opts.cache_bytes);
    let (zoom_cold, zoom_tiles) = fetch(&src, &cold_cache, &var, &zoom, opts.workers, None);
    r.zoom_cold_ms = zoom_cold;

    // Time series at the centre and a 32×32 area mean.
    let mut fixed = vec![0; n];
    fixed[n - 1] = cx;
    fixed[n - 2] = cy;
    drop_os_cache(path);
    let t = Instant::now();
    let s = point_series(src.as_ref(), &var, 0, &fixed, &CancelToken::new(), &|_| {})
        .map_err(|e| e.to_string())?;
    r.point_series_ms = ms(t.elapsed());
    r.point_series_len = s.len();
    drop_os_cache(path);
    let t = Instant::now();
    area_mean_series(
        src.as_ref(),
        &var,
        0,
        (n - 1, cx, (cx + 32).min(nx)),
        (n - 2, cy, (cy + 32).min(ny)),
        &fixed,
        None,
        &CancelToken::new(),
        &|_| {},
    )
    .map_err(|e| e.to_string())?;
    r.area_series_ms = ms(t.elapsed());

    // Remote emulation: same requests with per-tile latency and bandwidth.
    if let Some(rem) = opts.remote {
        let c = new_block_cache(opts.cache_bytes);
        drop_os_cache(path);
        let (total, first, _) = fetch_timed(&src, &c, &var, &ov0, opts.workers, Some(rem));
        r.remote_overview_ms = Some(total);
        r.remote_first_tile_ms = Some(first);
        r.remote_zoom_ms = Some(fetch(&src, &c, &var, &zoom, opts.workers, Some(rem)).0);
        drop_os_cache(path);
        r.remote_step_ms = Some(fetch(&src, &c, &var, &ov1, opts.workers, Some(rem)).0);
    }

    if let Some(g) = gpu {
        r.frame = Some(g.pan_frames(&zoom_tiles, (win_x, win_y), opts.viewport, 240));
    }
    Ok(r)
}
