# Benchmarks

`firstlook-bench` measures FirstLook's reading path on synthetic chunked, deflate-compressed NetCDF-4 files. It uses the same tile and block-cache code as the app. "Cold" means the operating system's page cache for the file was dropped first (`posix_fadvise(DONTNEED)` on Linux; on other systems every run is warm).

```bash
cargo run --release -p firstlook-bench -- gen --dir bench-data          # ~6 GB uncompressed, ~2.3 GB on disk
cargo run --release -p firstlook-bench -- run --dir bench-data           # local
cargo run --release -p firstlook-bench -- run --dir bench-data --latency-ms 40 --mbps 100   # remote emulation
cargo run --release -p firstlook-bench -- gen --dir big --scale 8 --only huge   # one ~10.8 GB file
```

## Files

| File | Variable | Shape | Chunks | Uncompressed | On disk |
|---|---|---|---|---|---|
| `global_0p1deg.nc` | t2m | 48 × 1801 × 3600 | 1 × 601 × 1200 | 1.24 GB | 0.54 GB |
| `huge_plane.nc` | elevation | 4 × 10000 × 20000 (800 MB per step) | 1 × 1000 × 1000 | 3.20 GB | 1.35 GB |
| `ocean_3d.nc` | temp | 6 × 40 × 721 × 1440 | 1 × 1 × 361 × 720 | 1.00 GB | 0.44 GB |
| `huge_plane.nc`, `--scale 8` | elevation | 32 × 10000 × 20000 | 1 × 1000 × 1000 | 25.6 GB | 10.8 GB |

## Results (milestone 2)

Machine: the 4-core cloud container FirstLook is developed in, with a virtual disk. It has no GPU, so the frame times below come from lavapipe, Mesa's CPU rasterizer. A 1920×1080 viewport, 4 tile workers, 1 GiB block cache.

| | global 0.1° | huge plane | ocean 3-D |
|---|---|---|---|
| Open, cold / warm | 7.4 / 3.2 ms | 4.4 / 1.1 ms | 4.9 / 1.1 ms |
| Overview at screen resolution (cold) | 148 ms (120 tiles) | 3.2 s (50 tiles, level 3) | 22 ms (18 tiles) |
| …first tile on screen | 20 ms | 0.39 s | 11 ms |
| Next time step: cold / from block cache | 146 / 10 ms | 3.1 s / 0.21 s | 21 / 1.4 ms |
| Full-resolution 1920×1080 window: cold / blocks cached | 26 / 5.5 ms | 136 / 4 ms | 6.5 / 1.4 ms |
| Point time series (cold) | 473 ms (48 steps) | 43 ms (4 steps) | 15 ms (6 steps) |
| 32×32 area-mean series (cold) | 485 ms | 0.1 ms | 14 ms |
| Remote emulation, 40 ms RTT, 100 Mbit/s: overview (first tile) | 1.84 s (76 ms) | 3.3 s (0.40 s) | 0.30 s (65 ms) |
| GPU pan frame, mean / p95 (lavapipe, CPU) | 82 / 90 ms | 81 / 88 ms | 38 / 42 ms |

The 10.8 GB file (32 steps of 800 MB) opens in **8.8 ms cold, 3.0 ms warm**, its first overview tile is on screen after 0.40 s, and a 32-step point time series reads in 0.46 s. Opening reads only metadata, whatever the file size.

## What the numbers say

- **Opening is metadata-only.** Files of any size open in a few milliseconds, well under the 1 s target.
- **A coarse picture appears at once.** The first overview tile arrives in 11–400 ms, and the rest stream in. The previous step stays on screen while a new one loads.
- **Zooming is cheap after the overview.** The overview decodes the chunks under the screen, and the block cache keeps them, so full-resolution tiles of the same area build in a few milliseconds.
- **The one slow case is decompressing a very large plane.** The 800 MB-per-step plane needs about 3 s for a complete overview, because every compressed chunk of that plane must be inflated. netCDF-C and HDF5 are not thread-safe, so they decompress on one core under a global lock. Milestone 3 removes this bottleneck for NetCDF-4/HDF5: FirstLook will read chunks raw (HDF5 direct chunk reads, under the lock, which is fast) and inflate and unshuffle them in parallel outside the lock. An optional on-disk overview cache, keyed by file size and modification time, is also planned so revisiting a huge file is instant.
- **The remote emulation is pessimistic.** It sends uncompressed tiles over 4 parallel requests. The real agent (milestone 3) compresses tiles, keeps more requests in flight, and picks a coarser first level on slow links. The milestone 3 benchmark measures it through the real agent with simulated latency.
- **Frame times here are CPU rasterization.** On any real GPU a frame of tile draws takes well under a millisecond; the per-frame CPU work (building the draw list and uniforms) is shown in the app's status bar ("UI x ms") and is typically 2–4 ms in a debug build.
