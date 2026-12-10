//! Tiles, block cache and series on the analytic fixture
//! (sst(t, j, i) = t + j/10 + i/100, sst[0,0,0] missing).
#![cfg(feature = "netcdf")]

use firstlook_core::open::open_path;
use firstlook_core::series::{area_mean_series, cells_mean_series, point_series};
use firstlook_core::source::LatencySource;
use firstlook_core::tiles::{PlaneKey, TileKey, get_tile, new_block_cache};
use firstlook_core::{CancelToken, DataSource};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn fixture() -> firstlook_core::SharedSource {
    open_path(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/data/cf_basic.nc"))
        .unwrap()
}

fn expected(t: usize, j: usize, i: usize) -> f32 {
    t as f32 + j as f32 / 10.0 + i as f32 / 100.0
}

fn key(src: &dyn DataSource, t: usize, level: u32) -> TileKey {
    TileKey {
        plane: PlaneKey {
            source: src.uid(),
            var: "/sst".into(),
            x_dim: 2,
            y_dim: 1,
            fixed: vec![t, 0, 0],
        },
        level,
        tx: 0,
        ty: 0,
    }
}

#[test]
fn full_resolution_tile_matches_values() {
    let src = fixture();
    let meta = src.metadata();
    let var = meta.variable("/sst").unwrap();
    let cache = new_block_cache(64 << 20);
    let tile = get_tile(
        src.as_ref(),
        &cache,
        var,
        &key(src.as_ref(), 2, 0),
        &CancelToken::new(),
    )
    .unwrap();
    assert_eq!((tile.w, tile.h, tile.factor), (36, 18, 1));
    for j in 0..18 {
        for i in 0..36 {
            assert!((tile.data[j * 36 + i] - expected(2, j, i)).abs() < 1e-3);
        }
    }
    assert_eq!(tile.stats.valid, 18 * 36);
    assert!((tile.stats.min - 2.0).abs() < 1e-3);
    assert!((tile.stats.max - expected(2, 17, 35)).abs() < 1e-3);
    assert_eq!(tile.value_at_source(7, 5), Some(tile.data[5 * 36 + 7]));
}

#[test]
fn coarse_tile_averages_and_skips_missing() {
    let src = fixture();
    let meta = src.metadata();
    let var = meta.variable("/sst").unwrap();
    let cache = new_block_cache(64 << 20);
    let tile = get_tile(
        src.as_ref(),
        &cache,
        var,
        &key(src.as_ref(), 0, 1),
        &CancelToken::new(),
    )
    .unwrap();
    assert_eq!((tile.w, tile.h, tile.factor), (18, 9, 2));
    // Cell (0,0) averages three valid values (sst[0,0,0] is missing).
    let want0 = (expected(0, 0, 1) + expected(0, 1, 0) + expected(0, 1, 1)) / 3.0;
    assert!((tile.data[0] - want0).abs() < 1e-3);
    let want =
        (expected(0, 4, 6) + expected(0, 4, 7) + expected(0, 5, 6) + expected(0, 5, 7)) / 4.0;
    assert!((tile.data[2 * 18 + 3] - want).abs() < 1e-3);
    // Stats describe full-resolution cells.
    assert_eq!(tile.stats.valid, 18 * 36 - 1);
    assert_eq!(tile.stats.total, 18 * 36);
}

#[test]
fn blocks_are_read_once_and_reused() {
    let src = fixture();
    let meta = src.metadata();
    let var = meta.variable("/sst").unwrap();
    let cache = new_block_cache(64 << 20);
    for level in [0, 1, 2, 0] {
        get_tile(
            src.as_ref(),
            &cache,
            var,
            &key(src.as_ref(), 1, level),
            &CancelToken::new(),
        )
        .unwrap();
    }
    let st = cache.stats();
    assert!(st.misses >= 1);
    assert!(st.hits >= 3 * st.misses, "{st:?}");
}

#[test]
fn point_and_area_series() {
    let src = fixture();
    let meta = src.metadata();
    let var = meta.variable("/sst").unwrap();
    let progress = std::sync::Mutex::new(0f32);
    let s = point_series(
        src.as_ref(),
        var,
        0,
        &[0, 3, 4],
        &CancelToken::new(),
        &|p| *progress.lock().unwrap() = p,
    )
    .unwrap();
    assert_eq!(s.len(), 4);
    for (t, v) in s.iter().enumerate() {
        assert!((v - expected(t, 3, 4)).abs() < 1e-3);
    }
    assert_eq!(*progress.lock().unwrap(), 1.0);
    // Unweighted mean over j in 2..4, i in 10..14 equals the centre value.
    let m = area_mean_series(
        src.as_ref(),
        var,
        0,
        (2, 10, 14),
        (1, 2, 4),
        &[0, 0, 0],
        None,
        &CancelToken::new(),
        &|_| {},
    )
    .unwrap();
    for (t, v) in m.iter().enumerate() {
        let want = t as f32 + 0.25 + 0.115;
        assert!((v - want).abs() < 1e-3, "{t}: {v} vs {want}");
    }
    // Weights shift the mean toward the heavier row.
    let w = [1.0, 3.0];
    let m = area_mean_series(
        src.as_ref(),
        var,
        0,
        (2, 10, 11),
        (1, 2, 4),
        &[0, 0, 0],
        Some(&w),
        &CancelToken::new(),
        &|_| {},
    )
    .unwrap();
    assert!((m[0] - (0.2 * 0.25 + 0.3 * 0.75 + 0.1)).abs() < 1e-3);
    // One weight per cell (a polygon mask): only cell (y 3, x 12) counts.
    let mut cells = vec![0.0; 4 * 2];
    cells[4 + 2] = 1.0;
    let m = area_mean_series(
        src.as_ref(),
        var,
        0,
        (2, 10, 14),
        (1, 2, 4),
        &[0, 0, 0],
        Some(&cells),
        &CancelToken::new(),
        &|_| {},
    )
    .unwrap();
    for (t, v) in m.iter().enumerate() {
        assert!((v - expected(t, 3, 12)).abs() < 1e-3, "{t}: {v}");
    }
}

#[test]
fn latency_wrapper_delays_and_cancels() {
    let src: firstlook_core::SharedSource = Arc::new(LatencySource {
        inner: fixture(),
        latency: Duration::from_millis(40),
        bytes_per_sec: 0.0,
    });
    let meta = src.metadata();
    let var = meta.variable("/sst").unwrap();
    let cache = new_block_cache(64 << 20);
    let t0 = Instant::now();
    get_tile(
        src.as_ref(),
        &cache,
        var,
        &key(src.as_ref(), 3, 0),
        &CancelToken::new(),
    )
    .unwrap();
    assert!(t0.elapsed() >= Duration::from_millis(40));
    let cancel = CancelToken::new();
    cancel.cancel();
    assert!(
        get_tile(
            src.as_ref(),
            &new_block_cache(1 << 20),
            var,
            &key(src.as_ref(), 3, 0),
            &cancel
        )
        .unwrap_err()
        .is_cancelled()
    );
}

#[test]
fn cell_means_weigh_each_listed_cell() {
    let src = fixture();
    let var = src.metadata().variable("/sst").unwrap().clone();
    // Cells (j, i): (2, 10) weight 1 and (5, 30) weight 3; (0, 0) at t = 0
    // is missing and left out.
    let cells = vec![(vec![2, 10], 1.0), (vec![5, 30], 3.0), (vec![0, 0], 1.0)];
    let m = cells_mean_series(
        src.as_ref(),
        &var,
        0,
        &[1, 2],
        &cells,
        &[0, 0, 0],
        &CancelToken::new(),
        &|_| {},
    )
    .unwrap();
    for (t, v) in m.iter().enumerate() {
        let (a, b, c) = (expected(t, 2, 10), expected(t, 5, 30), expected(t, 0, 0));
        let want = if t == 0 {
            (a + 3.0 * b) / 4.0
        } else {
            (a + 3.0 * b + c) / 5.0
        };
        assert!((v - want).abs() < 1e-3, "{t}: {v} vs {want}");
    }
    // Cells outside the grid, or along the series' own dimension, are refused.
    let bad = [(vec![2, 99], 1.0)];
    assert!(
        cells_mean_series(
            src.as_ref(),
            &var,
            0,
            &[1, 2],
            &bad,
            &[0, 0, 0],
            &CancelToken::new(),
            &|_| {}
        )
        .is_err()
    );
    assert!(
        cells_mean_series(
            src.as_ref(),
            &var,
            0,
            &[0, 2],
            &cells,
            &[0, 0, 0],
            &CancelToken::new(),
            &|_| {}
        )
        .is_err()
    );
}
