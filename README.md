# FirstLook

A fast, GPU-rendered viewer for NetCDF and HDF5 data: climate and ocean model output, reanalyses, simulation volumes. FirstLook runs as a desktop app and, from milestone 3, browses files that stay on a remote HPC cluster over SSH.

FirstLook's features, layout and visual design are modeled on [Octant](https://github.com/ndvis/octant) (see [NOTICE](NOTICE)). It is written in Rust with [egui](https://github.com/emilk/egui) and [wgpu](https://wgpu.rs/), and statically links netCDF-C and HDF5, so the binaries need no separately installed libraries.

> **Status: milestone 2 of 9.** Local files open and browse instantly, large fields load progressively at screen resolution through a bounded cache, and several plots share one window: maps, time series picked from them, and area means. See the [roadmap](#roadmap).

![FirstLook: two linked maps, a picked point and an area mean, with their time series](docs/screenshots/m2-multipane.png)

## What works now

- **Files**: NetCDF-3 (classic, 64-bit offset, CDF5), NetCDF-4, and plain HDF5. Open them from the command line, with **Open** (Ctrl+O), by dragging them onto the window, by pasting a path into the top bar, or from **Recent**. You can have several files open at once.
- **Data tree** (left panel): groups, data variables and coordinates, with a search box that also matches attributes. The details pane lists dimensions, shape, dtype, chunk shape, compression filters, uncompressed size, and every variable and global attribute.
- **CF conventions**: `scale_factor`/`add_offset`, `_FillValue`, `missing_value`, `valid_min`/`valid_max`/`valid_range`, `_Unsigned`, and netCDF's default fill. Time decoding supports every CF calendar (`standard`/`gregorian` with the 1582 switch, `proleptic_gregorian`, `julian`, `noleap`/`365_day`, `all_leap`/`366_day`, `360_day`, `none`), plus time zones and calendar months. Coordinates are found through dimension scoping in groups. Axes are detected from `axis`, `units`, `standard_name` and `positive`, with name heuristics as a fallback. FirstLook also recognizes `coordinates`, `bounds` and `grid_mapping` (curvilinear rendering arrives in milestone 7).
- **Heatmap**: values are uploaded once as a float texture. Normalization and colormap lookup run on the GPU, so changing limits, colormaps or scales costs nothing. Linear, log and symmetric-log scales; discrete levels; bilinear smoothing that never blends missing cells; opacity; min–max, 2–98 % robust, or manual limits; centering on zero.
- **Sensible defaults**: the most interesting variable is plotted on open. Longitude/latitude become X/Y, geographic grids keep their aspect ratio, latitude points north whatever its storage order, and time is the dimension you step through.
- **Navigation**: scroll or pinch to zoom at the pointer, drag to pan, double-click or **R** for an animated reset. **Left/Right** step time and **Up/Down** step the next dimension (such as level).
- **Hover card**: the value with units and a color swatch, plus every coordinate (decoded dates, °N/°S, °E/°W, pressure levels with units).
- **Colorbar**: a floating colorbar with editable limits. Click the bar for the colormap picker (16 colormaps from matplotlib, cmocean and ColorBrewer for now; more than 200 arrive in milestone 5).
- **Several plots in one window**: panes tile freely. Split a pane right or below, drag a pane by its tab to move it beside, above or into another pane (as a tab), resize by dragging the gaps, and close it with its × button. Right-click a variable in the Data panel to open it in a new pane or add it to a line plot.
- **Linked panes**: stepping time or level in one pane steps every linked pane. Panes match dimensions by name or kind and translate by coordinate value, so a daily file and an hourly file stay on the same date. The chain button in each pane's tab bar links or unlinks it.
- **Line plots**: any number of series on one axis, with time series from different files lined up by date. Click a map to plot the time series at that point; Shift+drag to plot an area mean (weighted by cos(latitude) on lon/lat grids). Markers on the map match the series colors. Hover shows every series' value at that date, and a click on the line plot moves linked maps to that date. Scroll zooms, drag pans, double-click resets. Long series are drawn as a per-pixel min/max envelope. 1-D variables plot as profiles with sliders for their other dimensions.
- **Lazy, multi-resolution reading**: a map never reads a whole variable. It asks for 256×256 tiles of the plane it shows, at the level whose cells match the screen's pixels: a coarse overview first (instant), then finer tiles for what is on screen as you zoom, then the neighbours and the next time step in the background. Tiles are built from chunk-aligned blocks, decoded once into a bounded LRU cache (1 GB by default; **Cache** in the top bar, or `--cache-mb`), so each compressed chunk is decompressed once however many tiles and zoom levels use it. While a new step loads, the previous one stays on screen.
- **Non-blocking**: all I/O runs on background threads. Requests nobody needs any more (after a pan, zoom or step) are cancelled, and long series reads show progress and can be cancelled.
- Dark (default) and light themes, an About dialog with licenses and shortcuts, and `firstlook info FILE` for an `ncdump -h`-style listing.

## Install

Prebuilt binaries will be attached to GitHub releases (tags `v*`). Milestone 8 adds a Windows installer and a Linux build that runs on Bouchet without root.

### Build from source

You need [Rust](https://rustup.rs) (stable) and [CMake](https://cmake.org/download/), which builds the bundled netCDF-C and HDF5 libraries.

- **Windows**: install [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) with the *Desktop development with C++* workload, which includes CMake. Then, in a *Developer PowerShell*:

  ```powershell
  git clone https://github.com/SamDeAbreu/nc-dataview
  cd nc-dataview
  cargo build --release
  .\target\release\firstlook.exe
  ```

- **Linux** (Debian/Ubuntu): `sudo apt install cmake build-essential libxkbcommon-dev libwayland-dev`, then:

  ```bash
  cargo build --release
  ./target/release/firstlook path/to/file.nc
  ```

The first build compiles netCDF-C and HDF5 and takes a few minutes. Later builds are incremental.

## Usage

```bash
firstlook                         # start empty: Open, drop files, or pick from Recent
firstlook --cache-mb 4096 big.nc  # allow 4 GB of decoded data in memory
firstlook a.nc b.nc data.h5       # open several files
firstlook info file.nc            # print the structure (like ncdump -h) and exit
firstlook agent --stdio           # remote data agent (milestone 3)
```

| Action | How |
|---|---|
| Open files | Ctrl+O, **Open**, drag and drop, or paste a path into the top bar and press Enter |
| Plot a variable | Click it in the Data panel |
| Zoom / pan | Scroll or pinch at the pointer / drag |
| Reset view | R or double-click (animated) |
| Step time / level | Left/Right, Home/End / Up/Down, or the bottom timeline and the sliders in **Dimensions** |
| Change colormap | Click the colorbar, or **Color → Colormap** |
| Fix color limits | Type or drag the numbers at the colorbar's ends |
| Time series at a point | Click the map (a line pane opens beside it) |
| Area-mean time series | Shift+drag a box on the map |
| Jump maps to a date | Click that date on a line plot (linked panes) |
| New pane | The split buttons in a pane's tab bar, or right-click a variable → Open in a new pane |
| Rearrange panes | Drag a pane's tab; drag the gaps between panes to resize |

## Use FirstLook on Bouchet from Windows

Remote mode (milestone 3) will let the desktop app on your laptop connect to Yale's Bouchet cluster over SSH. You will be able to start the data agent on a compute node through Slurm, answer Duo prompts inside the app, and browse and plot files that never leave the cluster. The step-by-step guide will appear here with that milestone. Bouchet specifics (login host, partitions, modules) will be taken from YCRC's documentation or left as clearly marked settings for you to fill in.

## Development

```text
crates/
  core/      data model, CF decoding, DataSource trait, netCDF/HDF5 reader (netCDF-C, static),
             block cache, multi-resolution tiles, series reads
  protocol/  versioned binary data protocol (milestone 3)
  render/    wgpu renderers (heatmap), colormaps, normalization
  app/       egui UI shared by desktop and browser
  agent/     `firstlook agent --stdio` (milestone 3)
  desktop/   the `firstlook` binary
  bench/     `firstlook-bench`: synthetic multi-GB files and performance measurements
scripts/     fixture, colormap and sample-download scripts
tests/data/  small committed sample files (made by scripts/make_fixtures.py)
```

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for how data flows from a file to the screen.

```bash
cargo test --workspace                  # unit and integration tests
scripts/fetch_samples.sh                # optional: public samples (NCEP, RASM, ROMS) for extra tests
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
```

### Benchmarks

`firstlook-bench` writes synthetic chunked, compressed NetCDF-4 files (about 6 GB uncompressed; `--scale 2` doubles that) and measures them the way the app reads data. It reports open time (cold and warm OS cache), the time to a screen-sized overview, a time step, a full-resolution window, a point time series and an area mean, and the GPU frame time while panning. `--latency-ms`/`--mbps` emulate a remote link per tile request; milestone 3 adds the same run through the real agent.

```bash
cargo run --release -p firstlook-bench -- gen --dir bench-data
cargo run --release -p firstlook-bench -- run --dir bench-data
cargo run --release -p firstlook-bench -- run --dir bench-data --latency-ms 40 --mbps 100
```

See [docs/BENCHMARKS.md](docs/BENCHMARKS.md) for results.

CI (GitHub Actions) builds and tests on Linux and Windows, checks formatting and clippy, checks that the shared crates compile for `wasm32`, and attaches release binaries to `v*` tags.

## Roadmap

1. ✅ Workspace, NetCDF/HDF5 reading with CF decoding, variable browser, heatmap with hover readout
2. ✅ Lazy chunked I/O with a bounded LRU cache, multi-resolution downsampling, a benchmark suite with multi-GB synthetic files, line plots with point picking, and **multi-panel views**: several plots of different data in one window (for example a heatmap with line plots beside it), in freely tiled panels (split, resize and drag, like an IDE), with time/level steps linked by default and cursor, pan/zoom and color-limit links available per panel
3. Protocol crate, `firstlook agent`, and remote mode over SSH (connect dialog, Slurm launch, Duo/2FA, binary upload, remote file browser)
4. **Analysis**: anomaly, differences, unit conversion, and **nth-order spatial and temporal derivatives (including mixed partials), gradient, divergence, vertical vorticity and full 3-D curl, in physical units on the sphere** (finite differences by default, spectral where valid; see [docs/DERIVATIVES.md](docs/DERIVATIVES.md)), computed on the agent for remote data
5. Globe and map projections, coastlines, more than 200 colormaps, animation with remote prefetch
6. Volume rendering, surfaces, point clouds, overlays
7. Curvilinear and unstructured grids (UGRID, MPAS, ICON, cubed-sphere), including derivatives on them
8. Export (PNG/JPEG/WebP/SVG/PDF of single plots and whole multi-panel views, MP4/GIF, CSV/NetCDF), view links, Windows installer, Linux build for Bouchet
9. WASM front end and `firstlook serve` with token auth and a Bouchet tunnel script

## License

Dual-licensed under [Apache-2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your option. Bundled libraries and colormaps keep their own licenses, listed in [NOTICE](NOTICE) and in the app's About dialog.
