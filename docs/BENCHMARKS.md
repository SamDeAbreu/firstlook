# Benchmarks

`firstlook-bench` measures FirstLook's reading path on synthetic chunked, deflate-compressed NetCDF-4 files. It uses the same tile and block-cache code as the app. "Cold" means the operating system's page cache for the file was dropped first (`posix_fadvise(DONTNEED)` on Linux; on other systems every run is warm).

```bash
cargo run --release -p firstlook-bench -- gen --dir bench-data          # ~6 GB uncompressed, ~2.3 GB on disk
cargo run --release -p firstlook-bench -- run --dir bench-data           # local
cargo run --release -p firstlook-bench -- run --dir bench-data --latency-ms 40 --mbps 100   # remote emulation
cargo build --release -p firstlook && \
  cargo run --release -p firstlook-bench -- run --dir bench-data --latency-ms 40 --mbps 100 --agent  # through the real agent
cargo run --release -p firstlook-bench -- gen --dir big --scale 8 --only huge   # one ~10.8 GB file
```

## Files

| File | Variable | Shape | Chunks | Uncompressed | On disk |
|---|---|---|---|---|---|
| `global_0p1deg.nc` | t2m | 48 × 1801 × 3600 | 1 × 601 × 1200 | 1.24 GB | 0.54 GB |
| `huge_plane.nc` | elevation | 4 × 10000 × 20000 (800 MB per step) | 1 × 1000 × 1000 | 3.20 GB | 1.35 GB |
| `ocean_3d.nc` | temp | 6 × 40 × 721 × 1440 | 1 × 1 × 361 × 720 | 1.00 GB | 0.44 GB |
| `huge_plane.nc`, `--scale 8` | elevation | 32 × 10000 × 20000 | 1 × 1000 × 1000 | 25.6 GB | 10.8 GB |

## Volume time steps

One volume step is a strided read of a whole 3-D field: each side is cut to at most 256 and the total to 12 million voxels. The test variable is 4 times × 100 levels × 1000 × 1000 (`float`, 400 MB per step), in five common layouts. Each read is cold, and the table gives the median of three runs on a 4-core cloud VM whose disk reads about 1.1 GB/s cold. To time a file of your own:

```bash
cargo run --release -p firstlook-core --example volread FILE VAR [STEP] [STEPS]
```

| Layout | One step | All 4 steps in one read | Per step, 4 at once |
|---|---|---|---|
| NetCDF-3 (64-bit offset) | 0.55 s | 2.48 s | 0.62 s |
| NetCDF-4 contiguous | 0.24 s | 0.94 s | 0.23 s |
| Chunks 1 × 1 × 1000 × 1000, deflate | 0.29 s | 1.17 s | 0.29 s |
| Chunks 1 × 25 × 250 × 250, deflate | 0.37 s | 1.37 s | 0.34 s |
| Chunks 4 × 10 × 250 × 250, deflate | 1.28 s | 1.34 s | 0.34 s |

Since then, decoding a step has itself become faster:

- Chunks are inflated with libdeflate, about 1.8× faster than zlib-rs on these chunks.
- Shuffled chunks are no longer unshuffled whole. Only the elements a read needs are gathered, and a volume needs a sixteenth of each chunk here.
- After the read, in-order data is used without a copy. The range and the GPU's half-float texels are computed in parallel off the UI thread.

For the 1 × 1 × 1000 × 1000 layout:

| | Before | After |
|---|---|---|
| Read, file in the page cache (decoding only) | 0.25 s | 0.15 s |
| Read, cold | 0.26 s | 0.19 s |
| Arranging, stats and texels after the read | 230 ms (50 ms on the UI thread) | 47 ms (none on the UI thread) |

The other layouts' decoding gains in proportion to their deflate share. NetCDF-3 and contiguous files have nothing to inflate and are unchanged.

What follows:

- **Chunks that span time steps** cost a whole chunk's decompression for each step. FirstLook reads the chunk's steps together, so here four steps cost what one did: about a quarter of the time per step.
- **Every other layout** costs about the bytes of one step, and nothing can make a cold read cheaper than reading the data. FirstLook hides that time by reading the next steps in the background while one is shown. Stepping forward then shows a step at once, and playback runs at the read speed instead of stopping at every step.
- **Remote volumes** are sent as half floats over their own range. The values of a typical volume step then take 1.9–2.7× fewer bytes on the wire than lossless floats: 2.2× for the idealized hurricane, 2.7× for ERA-Interim winds, 2.2× for ERSST, 1.9× for turbulence, and 2.0× for the noisy synthetic field above.

## Opening files with many variables

NetCDF-4 files with thousands of variables on a shared unlimited `time` dimension (each 3 × 4 × 5, deflated), written by netCDF4-python. Opening reads every variable's dimensions, attributes and storage. netCDF-C finds an unlimited dimension's length by scanning every variable, and FirstLook used to ask for it once per variable; it now describes each group's dimensions once.

| Variables | Before | After | netCDF4-python (shapes and attributes) |
|---|---|---|---|
| 1500 | 2.14 s | 0.26 s | 2.15 s |
| 3000 | 9.15 s | 0.43 s | 8.51 s |

## Mesh geometry

`mesh::load` on 2 million hexagons (`scripts/gen_hex_mesh.py DIR 2000 1000`), and on a 4000 × 4000 curvilinear grid thinned to 1.8 million cells, on the 4-core VM with other builds running (best and worst of several runs). To time a file of your own:

```bash
cargo run --release -p firstlook-core --example mesh_load FILE VAR [MAX_CELLS]
```

| Grid | Before | After | Peak memory before | After |
|---|---|---|---|---|
| Cell bounds (6 corners per cell) | 6.4–8.0 s | 1.3–2.3 s | 1165 MB | 602 MB |
| UGRID (4 million nodes, connectivity) | 5.1–10.9 s | 0.9–1.5 s | 1104 MB | 490 MB |
| Curvilinear 4000 × 4000, thinned | 1.3–1.7 s | 0.4–0.7 s | 496 MB | 322 MB |

The geometry is the same as before (cell-bounds corners to single precision; neighbour order is now deterministic). Levels of detail add 0.15–0.25 s to the load, and 25 ms to each value read. On the GPU, the hexagons take 144 MB instead of a 384 MB vertex buffer, which was above wgpu's default 256 MiB buffer limit.

## Results (milestone 3)

Same machine and settings as below (4 cores, virtual disk, 1920×1080, 4 tile workers, 1 GiB block cache). Milestone 3 decodes compressed NetCDF-4/HDF5 chunks in parallel outside netCDF-C's lock (see [ARCHITECTURE.md](ARCHITECTURE.md#thread-safety)). The "netCDF-C" column is the same build with `FIRSTLOOK_NO_FAST_CHUNKS=1`, measured in the same session.

| | global 0.1° | | huge plane | | ocean 3-D | |
|---|---|---|---|---|---|---|
| | netCDF-C | **M3** | netCDF-C | **M3** | netCDF-C | **M3** |
| Overview at screen resolution (cold) | 170 ms | **121 ms** | 3.45 s | **1.16 s** | 22 ms | **21 ms** |
| …first tile on screen | 21 ms | **17 ms** | 0.40 s | **0.13 s** | 10 ms | **8 ms** |
| Next time step, cold | 161 ms | **117 ms** | 3.22 s | **1.07 s** | 22 ms | **13 ms** |
| Full-resolution window, cold (see below) | 29 ms | 79 ms | 140 ms | **96 ms** | 6.5 ms | 12 ms |
| Point time series (cold) | 501 ms | **120 ms** (48 steps) | 45 ms | **16 ms** (4 steps) | 16 ms | **7 ms** |
| 32×32 area-mean series (cold) | 505 ms | **92 ms** | 0.1 ms | 16 ms | 16 ms | **9 ms** |

The big plane shows about 3× faster on 4 cores, and series over many chunks 3–5× faster. On the 10.8 GB file (`--scale 8`), the overview drops from 3.28 s to 1.15 s, the 32-step point series from 430 to 121 ms, and the area mean from 413 to 86 ms. All of these scale with cores, so a 32-core Bouchet node does better again.

A few cells look worse, and they all have the same cause. The cold *full-resolution window* starts with an empty block cache, but netCDF-C's own decoded-chunk cache still holds the few chunks under the window from the overview, so the netCDF-C path gets them for free. The M3 path decodes them again. The huge-plane area mean is the same case: it reads the chunks the point series just decoded. In the app, the block cache already holds those blocks (3–5 ms either way).

### Derived variables (milestone 4)

`firstlook-bench run` also measures the cold overview of ∂/∂x of each benchmark variable (2nd order). It uses a fresh block cache and drops the OS cache first. Each block reads its input blocks plus the halo blocks beside it, then runs the finite-difference pass.

| | global 0.1° | huge plane | ocean 3-D |
|---|---|---|---|
| Overview of the variable (cold) | 277 ms | 1.23 s | 19 ms |
| Overview of ∂/∂x (cold) | 335 ms | 2.79 s | 44 ms |
| …first tile on screen | 64 ms | 0.28 s | 25 ms |

A derivative costs one to two overviews: decoding plus the stencil arithmetic, spread over the tile workers. Panning and zooming afterwards reuse cached derived blocks like any other variable.

### Through the agent

`--latency-ms 40 --mbps 100 --agent` starts the real `firstlook agent --stdio` as a child process. It sits behind a simulated link with 20 ms each way and a 100 Mbit/s bandwidth cap, and the requests are the app's (`ServerOps::tile` and the series calls), 8 tile requests in flight. The agent's caches start empty and the file's OS page cache is dropped first.

| | global 0.1° | huge plane | ocean 3-D |
|---|---|---|---|
| Connect (handshake) / open file | 41 / 50 ms | 41 / 48 ms | 41 / 48 ms |
| Overview (first tile) | 1.29 s (69 ms) | 1.12 s (178 ms) | 0.24 s (63 ms) |
| Bytes sent for the overview | 14.4 MB for 31.5 MB of tiles | 6.8 MB for 13.1 MB | 2.4 MB for 4.7 MB |
| Next time step | 1.28 s | 1.21 s | 0.24 s |
| Full-resolution window (40 tiles) | 0.50 s | 0.50 s | 0.23 s |
| Point time series / area mean | 171 / 118 ms | 63 / 59 ms | 48 / 46 ms |
| *Milestone 2 emulation (uncompressed, 4 in flight): overview* | *1.83 s* | *1.87 s* | *0.30 s* |

The first tile arrives one round trip after the agent has it. A full overview is now bound by bandwidth: 14.4 MB at 100 Mbit/s takes 1.15 s of the 1.29 s. Tile compression (LZ4 after byte-shuffling the floats) halves the bytes. The 10.8 GB file through the agent gives the same overview (1.11 s, first tile 183 ms) and a 32-step point series in 170 ms. A series costs about one round trip plus the agent's read, since only the values travel. With remote files open the app keeps max(its tile workers, the agent's CPUs) + 6 tile requests in flight (at most 48), and the agent runs CPUs + 4 workers (4–48), so those requests run at once there.

#### Smaller tiles (protocol 14)

Tiles are zstd-compressed (level 1, native zstd on the agent; the client decodes with pure-Rust `ruzstd`, also in the browser). Level 0 stays lossless (byte-shuffled `f32`). Coarser levels, means for display, go as 16-bit codes over each tile's own range, row-wise differences, byte-shuffled; values come back within 1/131068 of the tile's range and `TileStats` stay exact. Frames whose arrays are compressed already are not LZ4-compressed again, and the agent's workers encode the replies, not its single writer thread. Measured on 24 tiles per level of the synthetic files (`--scale 0.1`), bytes relative to raw `f32`:

| | shuffle + LZ4 (before) | shuffle + zstd-1 | 16-bit + zstd-1 | f16 + zstd-1 | 16-bit, pure-Rust zstd |
|---|---|---|---|---|---|
| global 0.1°, level 0 / 1 / 3 | 1.77× / 1.78× / 1.66× | 2.18× / 2.10× / 1.92× | – / 2.85× / 3.16× | – / 3.18× / 3.23× | – / 2.59× / 2.76× |
| huge plane, level 0 / 2 / 4 | 1.76× / 1.84× / 1.76× | 2.27× / 2.14× / 1.90× | – / 2.67× / 3.45× | – / 3.09× / 3.37× | – / 2.50× / 2.74× |
| encode speed (one core) | ~1.5 GB/s | ~0.8 GB/s | ~0.4 GB/s | ~0.5 GB/s | ~0.1 GB/s |

f16 is a little smaller but keeps only 1/2048 of the range; the pure-Rust encoder is 4× slower and 15–20 % larger, so the agent uses native zstd. The synthetic fields carry noise in every cell, so real, smoother fields gain more. Through the agent (40 ms RTT, 100 Mbit/s, 8 in flight; same busy 4-core machine, before → after):

| | global 0.1° (level 0) | huge plane (level 3) | ocean 3-D (level 0) |
|---|---|---|---|
| Bytes for the overview | 14.4 → 11.9 MB | 6.8 → 3.9 MB | 2.4 → 2.0 MB |
| Overview | 1.39 → 1.12 s | 1.96 → 2.04 s (agent CPU bound here) | 0.25 → 0.21 s |

The SSH client now asks for a 32 MiB channel window (russh's default 2 MiB capped a 100 ms link at about 170 Mbit/s), 128 KiB packets and `TCP_NODELAY`. Replies larger than a frame (256 MiB, e.g. a full-resolution 10000 × 20000 read) used to stop the agent's writer and hang the session; now such a reply is an error for that request only, and the client reads anything over 64 MB in pieces of whole rows, 3 in flight. Remote volume steps are read 3 pieces at a time, so the agent decodes one while another travels.

On a slower link, overview time grows with the bytes. Animation hides latency by prefetching up to 24 steps ahead for remote files (milestone 5). Sending coarser or 16-bit tiles first would help links below about 50 Mbit/s further.

## Tile pyramid and overview cache

`cargo run --release -p firstlook-core --example tiletime FILE VAR LEVEL` times one plane with the file in the OS page cache. On `huge_plane.nc` (one 10000 × 20000 step, level-3 overview of 50 tiles; 4-core VM shared with other builds, so ±30%):

| | Before | After |
|---|---|---|
| Re-tiling from cached blocks, 1 thread | 2.6–2.7 ns per cell (0.53 s) | 1.3–1.7 ns per cell (0.26–0.35 s) |
| Level-4 overview after level 3 | re-tiled from blocks, 0.3–0.5 s (or decoded again, 1.1–1.5 s) | 7–10 ms, merged from the level-3 tiles |
| Overview when the file is opened again | decoded again, 1.1–1.6 s | 13 ms from the disk cache (level 4: 20 ms merged from disk) |
| Disk used for the overview | – | 6.9 MB for 12.5 MB of tiles (lossless) |

Decoding a block also lost two copies of its data (into the shared array, then back into the block). Writing the overview to disk costs a few milliseconds per tile, within the noise of building it.

## Derived variables and decoding

`cargo run --release -p firstlook-core --example derivtime FILE VAR LEVEL` times the overview of a variable and of several derived variables from it. The file is in the OS page cache, and each run starts with a fresh block cache (best of 3, 4 workers). The file is a global 0.1° field (3600 × 1801, 600 × 600 chunks, deflate level 1), on the 4-core container (±10%):

| Level 0 (full resolution, 120 tiles) | Before | After |
|---|---|---|
| The variable | 50.7 ms | 21.6–26.4 ms |
| ∂/∂x (operator) | 157 ms | 62–69 ms |
| `ddx(sst)` (expression) | 210 ms | 80 ms |
| `sst * 2 + 1` (expression) | 157 ms | 39–41 ms |
| Anomaly over time (reads both steps) | 235 ms | 114–123 ms |

| Level 2 (30 tiles) | Before | After |
|---|---|---|
| The variable | 22.5 ms | 8.3–9.1 ms |
| ∂/∂x (operator) | 64.7 ms | 23–24 ms |
| `ddx(sst)` (expression) | 92.6 ms | 34–35 ms |
| `sst * 2 + 1` (expression) | 70.5 ms | 16–18 ms |
| Anomaly over time | 115 ms | 57–60 ms |

A profile (callgrind) showed where the time went:
- Two loops every read passes through cost about 60 instructions per value each. Copying values out of a decoded chunk now copies whole runs, with the element type decided once per run. Masking missing values now runs as one vectorized pass when there is no scaling. Plain variables get faster too.
- On the derived side, the costs were the finite-difference loop (about 280 instructions per value along x), the expression interpreter (one element at a time, with copies of every input), per-element copies in `select_along`, and divisions in `scale_along`. All of these now work on whole rows (see ARCHITECTURE.md, Derived variables).

A derivative now costs about three plain overviews. Derived overviews also go to the on-disk overview cache now, keyed by their definition, so revisiting one is as fast as revisiting a stored variable.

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
- **The one slow case was decompressing a very large plane.** In milestone 2 the 800 MB-per-step plane needed about 3 s for a complete overview: netCDF-C and HDF5 decompress on one core under a global lock. Milestone 3 decodes in parallel outside the lock (1.2 s on 4 cores; see above). Revisiting it is now instant: see "Tile pyramid and overview cache" below.
- **The remote emulation was pessimistic.** It sent uncompressed tiles over 4 parallel requests. The real agent compresses tiles and the app keeps more requests in flight; see "Through the agent" above.
- **Frame times here are CPU rasterization.** On any real GPU a frame of tile draws takes well under a millisecond; the per-frame CPU work (building the draw list and uniforms) is shown in the app's status bar ("UI x ms") and is typically 2–4 ms in a debug build.
