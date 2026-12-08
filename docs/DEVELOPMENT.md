# Developing FirstLook


```text
crates/
  core/      data model, CF decoding, DataSource trait, netCDF/HDF5 reader (netCDF-C, static),
             block cache, multi-resolution tiles, series reads, curvilinear/unstructured meshes,
             analysis (derived variables)
  protocol/  versioned binary protocol between the app and the agent: framing, LZ4, float shuffling
  render/    wgpu renderers (heatmap, meshes, 3-D scenes), projections, coastlines, colormaps
  app/       egui UI shared by desktop and browser
  agent/     `firstlook agent --stdio`: serves files, tiles and series next to the data;
             `firstlook serve`: the same over a WebSocket, plus the browser bundle, for the served paths only
  remote/    SSH client (russh: config, keys, agents, Duo), Slurm launcher, remote DataSource,
             and the browser's WebSocket session
  web/       the browser entry point (WebAssembly) and index.html
  desktop/   the `firstlook` binary
  bench/     `firstlook-bench`: synthetic multi-GB files and performance measurements
scripts/     fixture, colormap, coastline, mesh (gen_meshes.py) and sample-download scripts;
             bouchet/ (agent-job.sh, install.sh, serve.sh); web/ (build.sh, smoke.js);
             dev/local-sshd.sh (a cluster-like sshd with a fake Slurm, for testing remote mode)
tests/data/  small committed sample files (made by scripts/make_fixtures.py; meshes/ by scripts/gen_meshes.py)
```

See [docs/ARCHITECTURE.md](ARCHITECTURE.md) for how data flows from a file to the screen.

```bash
cargo test --workspace                  # unit and integration tests
scripts/fetch_samples.sh                # optional: public samples (NCEP, RASM, ROMS) for extra tests
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
```

`crates/app/tests/gui.rs` runs the real app headlessly with [egui_kittest](https://crates.io/crates/egui_kittest): no display or GPU, so it runs in CI on Linux, macOS and Windows. Tests find widgets the way a person does, by their text or hover text (through the accessibility tree), then click, type and check what changed. They cover regressions a unit test would miss: a long file name widening the Data panel, the Derive dialog's accuracy row and creation, saving without a system file dialog, and the shell on a non-geographic grid. Add one for each GUI bug fixed.

## The browser front end

`crates/web` is the browser entry point: the same app crate, compiled to `wasm32-unknown-unknown`. [`scripts/web/build.sh`](../scripts/web/build.sh) builds the bundle into `dist/web`. It needs `rustup target add wasm32-unknown-unknown` and `wasm-bindgen-cli` of the version in `Cargo.lock`; the script prints the install command. `firstlook serve --web-dir dist/web` serves it from there. Release builds compile it in (`FIRSTLOOK_WEB_DIST=$PWD/dist/web cargo build --release -p firstlook`), and without either, `firstlook serve` says how to get it. [`scripts/web/smoke.js`](../scripts/web/smoke.js) loads a served page in headless Chromium and checks that the app connects and opens the served file; CI runs it against the portable Linux build.

## Benchmarks

`firstlook-bench` writes synthetic chunked, compressed NetCDF-4 files (about 6 GB uncompressed; `--scale 2` doubles that) and measures them the way the app reads data. It reports open time (cold and warm OS cache), the time to a screen-sized overview, a time step, a full-resolution window, a point time series and an area mean, and the GPU frame time while panning. `--latency-ms`/`--mbps` emulate a remote link per tile request, and `--agent` adds the same requests through the real agent over a simulated link of that latency and bandwidth.

```bash
cargo run --release -p firstlook-bench -- gen --dir bench-data
cargo run --release -p firstlook-bench -- run --dir bench-data
cargo build --release -p firstlook   # the agent for --agent
cargo run --release -p firstlook-bench -- run --dir bench-data --latency-ms 40 --mbps 100 --agent
```

To try remote mode without a cluster, run `sudo scripts/dev/local-sshd.sh /tmp/firstlook-sshd` in a disposable Linux container or VM (it creates a user). It starts an sshd on 127.0.0.1:2222 that asks for a key and a Duo-style second factor, has a fake `srun`, and writes an SSH config with the host `testcluster` to the given directory. `cargo test -p firstlook --test ssh` uses it when `FIRSTLOOK_SSH_TEST=1`.

See [docs/BENCHMARKS.md](BENCHMARKS.md) for results.

CI (GitHub Actions) builds and tests on Linux and Windows, runs remote mode end to end over real SSH against the local sshd, checks formatting and clippy (also for `wasm32`), builds the browser bundle and the portable Linux binary with it inside, loads that binary's `firstlook serve` page in headless Chrome, builds the Windows installer, and attaches release binaries to `v*` tags.

## Roadmap

1. ✅ Workspace, NetCDF/HDF5 reading with CF decoding, variable browser, heatmap with hover readout
2. ✅ Lazy chunked I/O with a bounded LRU cache, multi-resolution downsampling, a benchmark suite with multi-GB synthetic files, line plots with point picking, and **multi-panel views**: several plots of different data in one window (for example a heatmap with line plots beside it), in freely tiled panels (split, resize and drag, like an IDE), with time/level steps linked by default and cursor, pan/zoom and color-limit links available per panel
3. ✅ Protocol crate, `firstlook agent`, and remote mode over SSH (connect dialog, Slurm launch, Duo/2FA, binary upload, remote file browser, automatic reconnect), and parallel chunk decompression
4. ✅ **Analysis**: anomaly, differences, unit conversion, and **nth-order spatial and temporal derivatives (including mixed partials), gradient, divergence, vertical vorticity and full 3-D curl, in physical units on the sphere** (finite differences by default, spectral where valid; see [docs/DERIVATIVES.md](DERIVATIVES.md)), computed on the agent for remote data
5. ✅ Globe and map projections, coastlines, more than 200 colormaps, animation with remote prefetch
6. ✅ Volume rendering, surfaces, point clouds, overlays
7. ✅ Curvilinear and unstructured grids (UGRID, MPAS, ICON, cubed-sphere), including derivatives on them
8. ✅ Export (PNG/JPEG/WebP/SVG/PDF of single plots and whole multi-panel views, MP4/GIF, CSV/NetCDF), view links, Windows installer, Linux build for Bouchet
9. ✅ WASM front end and `firstlook serve` with token auth and a Bouchet tunnel script
10. ✅ Figure mode: panels on a page at print size (grid and insets), formatting, shared colorbars, panel letters, text and arrows, style presets, figure files, and vector PDF/SVG or high-dpi PNG/TIFF export
11. ✅ Python export of figures: a commented matplotlib (and cartopy) script that rebuilds the figure, with a NetCDF file of exactly the data each panel shows next to it (3-D panels embedded as high-resolution images)
