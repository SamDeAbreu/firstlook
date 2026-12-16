# FirstLook architecture

## Two rules

- **Read only what is on screen.** A map asks for 256×256 tiles of the plane it shows, at the level whose cells match the screen's pixels. Tiles are built from chunk-aligned blocks decoded once into a bounded LRU cache.
- **Color on the GPU.** Values are uploaded once per slice as an `R32Float` texture. Normalization (linear, log, symmetric log, levels) and the colormap lookup happen in `heatmap.wgsl`, so style changes never touch the data.

## Crates

| Crate | Role |
|---|---|
| `firstlook-core` | Format-neutral model (`DatasetMeta`, `Group`, `Variable`, `Attribute`), CF interpretation (`cf::VarCf`, `cf::Decoder`, `cf::CfTime`), hyperslab selections, statistics, and the `DataSource` trait. Feature `netcdf` adds the netCDF-C/HDF5 reader (native only). |
| `firstlook-protocol` | Versioned, transport-agnostic binary API between the app and the agent: postcard messages in length-prefixed frames, LZ4 for large frames whose arrays are not compressed already, float arrays byte-shuffled then LZ4-compressed. Tiles are zstd-compressed: exact at level 0, 16-bit codes over the tile's own range (row differences, byte-shuffled) above, with exact `TileStats`. A reply too large for a frame (256 MiB) is answered with an error and the connection carries on; the client reads slabs over 64 MB in pieces of whole rows, three in flight. Carries the core types, which are all `serde`-serializable. |
| `firstlook-render` | wgpu renderers that live in egui-wgpu's callback resources, the colormap registry (270 maps) and its GPU atlas, normalization, map projections and coastlines. |
| `firstlook-app` | The egui interface. It reaches data only through `DataSource`, so a local file, a remote agent and the browser look the same. |
| `firstlook-agent` | `firstlook agent --stdio`: serves the protocol next to the data, with a worker pool, per-request cancellation and its own block cache. Its `web` module is `firstlook serve`: HTTP for the browser bundle and the same agent over a WebSocket, restricted to the served paths. |
| `firstlook-remote` | The client side: `Session` (handshake, request ids, cancellation, ping), `RemoteSource` (a `DataSource` whose `ServerOps` ask the agent for tiles and series), the SSH client (russh) and the Slurm launcher. In the browser, `Session` is a WebSocket session instead (see below) and the SSH parts are left out. |
| `firstlook-web` | The browser entry point (WebAssembly): starts the app connected to the server the page came from. |
| `firstlook` (desktop) | The binary: GUI, `info`, `agent`, `serve`. |

## Data flow

```text
open (worker) ──▶ DataSource::metadata() ──▶ Data tree + default variable ──▶ map pane
                                                                              │
map pane, every frame (ui/map_view.rs)                                        ▼
  view ──▶ level L (≈1 cell per pixel) and overview level L0 (whole plane fits)
       ──▶ want: visible L tiles centre-out (0), L0 tiles near the view (1),
                 a ring of neighbours (2), next steps (4, 6, …), one step
                 back while paused (5); when zoomed in, the rest of L0 last
       ──▶ TileStore::want: skip cached/pending, mark pending as still wanted
app, end of frame: pump_tiles ── most urgent first, up to N in flight (1–2 kept for
                                 priority 0–1) ──▶ tile workers
                   end_frame  ── cancel pending tiles no pane wanted this frame
tile worker: tiles::get_tile ──▶ blocks covering the tile (chunk-aligned)
                                   └─ BlockCache (LRU, byte budget) ── miss ──▶ DataSource::read_f32
                                                                               + Decoder (fill→NaN, unpack)
            ──▶ mean-downsample 2^L × 2^L, full-resolution min/max/sum ──▶ Tile
map pane draws: previous step underneath until the visible tiles are in, then L0 → L
                ──▶ HeatmapPaint { tiles } ──▶ renderer: upload once per tile, ring-buffer
                    uniforms (dynamic offsets), draw coarse to fine, LRU-evict textures
```

The UI thread never blocks. Statistics and the automatic color range come from the overview tiles: full-resolution min/max, and a robust range from an even sample of the overview values (read in place, recomputed only when the tiles change). Until the first step is on screen, whatever has arrived (overview and visible tiles) sets the range. After that a new step keeps the last range until its overview is complete, which for a zoomed-in view comes after the step is already drawn; while playing, the range stays put. Hover values come from the finest tile loaded under the pointer.

## Blocks, tiles and caches

| Cache | Holds | Budget |
|---|---|---|
| `tiles::BlockCache` (core) | decoded chunk-aligned blocks (f32, NaN for missing) | 1 GiB default, `--cache-mb`, **Cache** menu; persisted |
| `TileStore` (app) | finished tiles at every level | a third of the **Cache** setting, at least 384 MiB |
| `tiles::TileCache` (agent) | tiles the agent built, for merging coarser ones | 256 MiB |
| `diskcache::DiskCache` (native) | overview tiles (level ≥ 1) of local files, across runs | 2 GB, `FIRSTLOOK_DISK_CACHE_MB` |
| `HeatmapRenderer` (render) | GPU textures of tiles drawn recently | 512 MiB |

`tiles::block_shape` starts from the storage chunks, merges tiny chunks along the trailing dimensions, and splits huge ones, leading dimensions first. A block that spans several time steps serves all of them, which makes stepping and animation cheap. The block cache deduplicates concurrent loads: two tiles needing the same block wait for one read. The agent uses the same `get_tile`, so remote and local reads share the code. Only tiles cross the network.

Blocks share the buffer the reader decoded into (no copies). A tile adds whole block rows element-wise (sums, valid counts, min/max lanes, branch-free so it vectorizes) and folds them into output cells once per output row.

**Pyramid.** A tile at level L+1 is the NaN-weighted mean of four level-L tiles, so coarser tiles are merged from finer ones when those are cached instead of read again (a smaller pane, the globe, a second pane). Tiles with missing values carry per-cell valid counts (`tiles::Counts`, u16 up to level 7); a tile without any (every cell valid) needs none, since its counts follow from the geometry. `tiles::finer_cover` finds cached tiles covering a tile, up to three levels down, and `tiles::merge_finer` merges them with exact statistics. The app merges from its `TileStore` before starting a read (local or remote), and the agent from its own `TileCache` (`tiles::get_tile_cached`; dropped for a dataset when its derived variables or radius change), which also covers remote data with missing values, whose tiles reach the app without counts.

**On-disk overview cache** (`core::diskcache`, native only). `tiles::build_tile` looks for a level ≥ 1 tile on disk, or merges it from finer tiles there, before building it from blocks, and writes what it builds. Keys: canonical path, size and modification time of the file, plus anything else the values depend on (`DataSource::cache_identity`; remote and aggregated variables have none and are not cached), the variable and a hash of its metadata, the plane, level and tile. A derived variable's identity is its base file plus the definitions of every derived variable up to and including it (a redefinition re-defines all later ones, so nothing else can feed it), the planet radius, and the size and modification time of any other file those definitions read; editing it or changing the radius starts a fresh set of entries. Entries are lossless (byte-shuffled LZ4 floats and counts, checksummed), written to a temporary file and renamed, deleted when broken, and pruned least recently used first (modification time, refreshed on use). The directory is `FIRSTLOOK_CACHE_DIR`, else the user's cache directory (`~/.cache/firstlook`, `~/Library/Caches/firstlook`, `%LOCALAPPDATA%\firstlook`); `FIRSTLOOK_NO_DISK_CACHE=1` turns it off. The app and the agent both use it.

## Panes

The center of the window is an `egui_tiles` tree of panes (`panes.rs`, `ui/layout.rs`). Every pane gets a tab bar, which is its header: drag the tab to move the pane, and use the buttons for link, split and close.

- A **map pane** shows a plane of one variable.
- A **line pane** holds series: a profile (follows the pane's sliders), a point picked on a map, or an area mean (`core::series`). Time axes are placed in seconds since 1970 of each series' own calendar, so files with different time units line up by date.

Panes report what they want as `Action`s, and the app applies them after drawing. Linked panes step together through `set_index`: the matching dimension is found by name or kind (time, vertical), and the index is translated by coordinate value (`panes::translate_index`).

## Projections and the globe

A map pane of a longitude/latitude plane can be drawn through a projection (`render::projection`). It still uses the same tiles; only the mapping from screen to source cells changes.

```text
screen pixel ──GeoView──▶ map-plane point ──inverse projection──▶ (lon, lat)
             ──CoordLut (4096×2 lookup texture)──▶ fractional source cell ──▶ tile cell ──▶ value
```

- **Drawing.** The fragment shader runs the inverse projection for every pixel (the same formulas as the Rust code, which the tests check round-trip), then looks up the cell in a texture built from the grid's own 1-D coordinates. That makes uneven grids and both longitude conventions exact. Each loaded tile is drawn as a quad over the part of the pane it can reach (`projection::tile_box`: the tile sampled every 2° or so and projected forward, grown by the longest step between samples, the whole width across a world map's seam, nothing when it is all behind the globe's horizon), and the shader discards pixels outside the tile. The shader snaps uv to the pixel centre, so neighbouring quads agree on every pixel and seams are exact.
- **Which tiles.** The pane samples a 25×25 grid of screen points through the inverse projection. The source cells under them give the visible tiles (with a margin, wrapping in longitude) and the cells-per-pixel density that picks the level.
- **Overlays.** Coastlines, graticule, markers and area outlines are projected on the CPU with the forward projection. `ProjParams::project_line` splits lines where they leave the visible hemisphere or jump across the antimeridian.
- **Interaction.** Hover, picks and area selections go through the same screen → (lon, lat) → cell path.
- **Unprojected grids.** These keep the index-space view (axes in coordinate values). Coastlines are mapped into it through the same lookup.

## Curvilinear and unstructured grids

`core::mesh::detect` recognises a variable whose horizontal cells are not a longitude × latitude product:

| Kind | Recognised by |
|---|---|
| Curvilinear | 2-D (or tiled 3-D) longitude/latitude in `coordinates`; six square tiles are reported as a cubed sphere |
| UGRID | a `mesh` attribute naming a topology with `face_node_connectivity`; face values |
| MPAS | `nCells` with `lonCell`, `latCell`, `verticesOnCell`, `nEdgesOnCell`, `lonVertex`, `latVertex` |
| Cell bounds (ICON, FESOM, CF) | 1-D longitude/latitude in `coordinates` with 2-D `bounds` |

`core::mesh::load` turns the grid into a `MeshGeometry`:
- **Cell centres.**
- **One polygon per cell in longitude/latitude**, unwrapped around the centre. A corner at a pole is split in two, and a cell around a pole is closed along it, so every polygon covers its cell on a plate carrée.
- **Neighbours**, from shared corners.
- **Bins** for point lookup.

Curvilinear grids without bounds get corners by averaging the four surrounding centres as 3-D unit vectors, which stays valid over the poles. On cubed spheres, corners along tile edges are snapped together, so tiles meet without cracks and cells become neighbours across tile edges. Grids above 2 million cells are thinned for display only; derivatives always use the full grid. A thinned grid reads only the points it keeps (a strided read, in single precision); projected grids invert the projection only there.

Everything is kept in flat arrays (corner offsets and corners, neighbour offsets and neighbours, bins as offsets and cells) and built on all cores without per-cell allocations. Unstructured meshes read node coordinates and centres exactly, cell bounds in single precision, and connectivity in blocks of rows (single precision while that holds every index). Cells sharing a corner are found through a node → cells index; cell-bounds corners get node ids by hashing their rounded coordinates.

A mesh pane (`mesh_pane.rs`, `ui/mesh_view.rs`) reads one whole plane of values per step (thinned the same way) and draws it with `render::mesh::MeshRenderer`:
- **Triangulation.** Each polygon is a triangle fan, but nothing is expanded: the vertex shader pulls corner `k` of fan triangle `t` from textures (the corners as the core made them, shared with `MeshGeometry`; per cell its offset and first triangle; per triangle its cell). A hexagon costs 72 bytes on the GPU. There is no vertex buffer, so `max_buffer_size` never limits a mesh, and these arrays and the values are 2-D array textures of square layers (4096 wide, or the device's limit), so `max_texture_dimension_2d` does not either.
- **Projection.** The vertex shader projects each corner forward with the shared WGSL projection code (`shaders/projection.wgsl`, the same formulas the heatmap shader inverts).
- **Values.** One float per cell in an array texture. Normalisation and colormap work as in the heatmap.
- **Wrap-around.** On cylindrical and pseudo-cylindrical projections, cells crossing the antimeridian are completed by copies of the mesh shifted by ±360°. A copy is drawn only when its seam band (the widest cell, or all longitudes where polar caps reach) is in the window (`MeshTriangles::copies`). The fragment shader discards anything outside the map.
- **Level of detail.** Meshes of 200 000 cells or more get coarser stand-ins (`MeshGeometry::lod`): longitude/latitude bins about twice the median cell, then doubling down to 4°, kept where the mesh has cells. A bin shows the mean of the cells centred in it, or the cell under its centre when none is (bins smaller than cells). Each value read fills the levels on the read job. While cells are under a pixel, the pane draws the finest level whose bins are at least 1.5 pixels; hover, picks, boxes, polygons and lines always use the cells.

Hover and picks invert the projection on the CPU and find the cell with `MeshGeometry::cell_at`. A click with the point tool plots that cell's time series; the hover card outlines the cell and lists its indices. Boxes and polygons are tested in the projection plane: the cells whose projected centres are inside become a `SeriesKind::Cells` series (`series::cells_mean_series`, weighted by `MeshGeometry::cell_area`, reading the index box around them once per piece of time). A line samples its great circle about twice per cell, keeps each cell crossed once, and defines `Op::CellPath` (those cells' indices, with distances in km from the planet radius), plus a `CellPathDistance` coordinate.

## 3-D views

A volume, surface or point-cloud pane (`scene.rs`, `ui/scene_view.rs`) reads its data once per view on a background job. It reads a downsampled hyperslab through `read_display_f32` (exact for local files, half floats from the agent), so derived variables and remote files work unchanged. After the read, `scene::arrange` reorders to (z, y, x) without copying when the file already holds that order, or copies whole rows in parallel when only flips are needed. The finite range and the half-float texels (`Volume3D::with_range`) are computed in parallel on the job, so the UI thread only uploads. Steps go into a shared LRU (`SceneCache`, half the cache limit, at most 1 GB) keyed by dataset, variable, axes and indices. `App::pump_scenes` installs the wanted step from it, else starts a read and cancels that pane's reads for other steps. Once the step is shown, it reads ahead one step at a time along time: 2 ahead and 1 behind, or 8 ahead (24 remote) while playing. When the variable is chunked along time, a read covers the chunk-aligned block of steps (`read_around`, up to 512 MB), because decoding the chunk once gives them all. Mesh panes use the same machinery for their value planes (`mesh_steps`, a quarter of that memory; `pump_meshes`, `mesh_read_ahead`), without read-around or half floats, since their hover readout shows the values. The data is then reordered to east, north and up: depth and pressure axes are flipped, as are descending coordinates. `render::scene::SceneRenderer` draws each pane in `prepare` into its own offscreen color and depth texture, then blits that image into egui's pass, so 3-D content gets depth testing without a depth buffer in egui's render pass. A frame whose uniforms, data version and size are those of the image already in the texture is not drawn again (egui repaints for many reasons), so an idle volume costs only the blit.

| View | GPU data | Drawing |
|---|---|---|
| Surface | `R32Float` height texture | One triangle pair per cell, placed by the vertex shader; normals from neighbours; missing cells discarded |
| Volume | `R16Float` 3-D texture (filterable) of `(v − offset) / half` over the volume's own range, restored in the shader (`vol_xform`), so magnitudes above 65504 or near 1e-9 keep their precision | Full-pane pass: each pixel's ray is clipped to the box and sampled; front-to-back compositing with the opacity curve (per box length, so it does not depend on the step count), or max/min/mean |
| Points | Vertex buffer of (x, y, z, value) | Instanced billboards a fixed number of pixels wide |

The colormap atlas and normalisation are shared with the heatmap shader, so colormaps, log scales and limits behave the same.

## Overlays

A map's overlays are planes of other variables on the same x/y grid. Their other dimensions follow the base variable's indices, matched by dimension name. Each overlay goes through the same tile requests, statistics and `HeatmapPaint` as the base, drawn after it with its own style, and its missing values stay transparent.

## Map tools, sections and annotations

`ui/tools.rs` holds the tool strip and its gestures. Gestures run in source index space through two closures, screen → index and index polyline → screen polylines, so flat maps and projected maps share them.

| Tool | Result |
|---|---|
| Box, polygon | `Action::Area` / `AreaPolygon`: an area-mean series. The weights are cos φ per row for boxes, and per cell for polygons (zero outside), passed to `area_mean_series` and the agent unchanged |
| Line | `Action::Transect`: defines an `Op::Section`, which replaces the two map dimensions with points along the line (bilinear, missing cells left out of the weights). Its distance coordinate is defined with it, as `Op::SectionDistance`, in km on lon/lat or length axes. With levels, the section opens as a map (distance × level); otherwise it opens as a line |
| Pen | `Action::AddAnnotation` |

Because sections are derived variables, they work remotely. Protocol v3 makes `Define` return the companion variables, and `Undefine` list everything it removed, so the client's metadata keeps the distance coordinate.

Vector overlays (`ui/vectors.rs`) read the u and v tiles at the heatmap's level and draw through two closures from the view: `locate` (screen point → source cell) and `basis` (the screen directions of east and north there), so the same code serves flat maps and every projection. Arrows sit on a screen grid. Streamlines (`vectors::trace`) are evenly spaced after Jobard and Lefer: seeds on a half-spacing grid start a line only `spacing` from finished ones, and each line is integrated both ways in screen space (midpoint steps of 2 points, the flow bilinear between cells, each cell read once per frame) until it leaves the data, meets another line at half the spacing, or meets itself. Points are bucketed by spacing, so the checks look at 3 × 3 buckets. They are traced again every frame, so panning, zooming and stepping need nothing kept.

Annotations (`annotations.rs`) are one list on the app, in data coordinates. Each view maps them to the screen:
- **Flat maps:** coordinate → index (`Coord::index_of`, longitudes tried ±360°).
- **Projected and mesh views:** forward projection (`ProjParams::project_line`).
- **3-D views:** coordinate → box fraction → world → `OrbitCamera::project`, drawn over the scene.

3-D crops are uniforms (`clip_lo`/`clip_hi` in world space) honoured by every scene shader. The volume ray is clipped to the crop box. When the ray enters through a face the crop moved inward, its value there can be drawn opaque, so a one-plane crop is a slice.

## Animation

`FirstLookApp::playback_tick` advances the played pane's stepping dimension at the chosen rate, and linked panes follow through `set_index`. While playing, panes prefetch the next steps: `PREFETCH_LOCAL` or `PREFETCH_REMOTE` of them, capped at a third of the tile cache (from the sizes of the current step's tiles). Only the tiles the view draws count: a zoomed-in pane reads ahead its visible window, not the whole overview. Requests are prioritised by distance. Each map pane records `ready_ahead`, how many consecutive next steps have all their visible tiles. The tick only advances when every visible pane that follows has the next step ready, so frames are never half drawn.

## Views and export

**Views** (`view.rs`) are a `ViewState`: the open files by location (`location_key`: an absolute local path or `ssh://host/path`), each file's derived variables (`DataSource::derived_specs`, in definition order), the panes with their settings, and the `egui_tiles` layout. It is JSON, saved as a `.firstlook` file, or deflated and base64url-encoded into a `firstlook://view/…` link. Opening one records a `PendingView`, opens the files, defines the derived variables in a background job, then `finish_view` rebuilds the panes and the layout once everything is ready (`Msg::ViewReady`). A view never holds data.

**Images** (`export/mod.rs`): an export sets `exporting`, which hides tool strips, hover cards, focus borders, tab buttons and notices for one frame. Each pane records where it drew (`Rects`), and the next frame is captured with `ViewportCommand::Screenshot`. Raster formats crop the screenshot. SVG (`export/svg.rs`) converts the egui shapes painted in that rectangle: text with per-glyph positions, clip rectangles as clip paths, meshes as triangles. Only what the GPU drew itself (tiles, globes, 3-D scenes) is embedded as a raster crop of the screenshot. PDF is that SVG through `svg2pdf`, with egui's fonts loaded so text stays text.

**Animations** (`AnimCapture`, `export/anim.rs`): the app steps the focused pane, waits until `export_ready` (every pane has its tiles for that step, or the 3-D data), captures a clean frame and sends it to an encoder thread. Color limits are frozen for the duration. GIF goes through `image`; MP4 is H.264 from OpenH264 (built from source by the `openh264` crate) muxed by `mp4`, converting the encoder's Annex B output to length-prefixed samples with the SPS and PPS in the `avcC` box.

**Data** (`export/data.rs`) reads the shown plane at full resolution through `read_decoded_f32` (so derived variables and remote files work), and writes CSV or NetCDF-4 through `firstlook_core::backends::netcdf::write_netcdf`, keeping coordinates and CF attributes.

## Figure mode

`figure/` holds a `Figure`: the page in cm, a grid (relative row and column sizes, gaps, margin), panels, shared colorbars, text, arrows and a `FigStyle`. Every panel owns a pane that is in `app.panes` but not in the viewing layout. "Send to figure" copies a pane through the same `pane_state` → `instantiate_pane` path that view links use.

- **One drawing for screen and paper.** `figure::ui::draw_page` lays the page out in typographic points through a `PageMap` (origin and zoom). On screen the zoom fits the window. For export it is 1, in a separate egui context with `dpi / 72` pixels per point. Each panel's data rectangle is the panel minus margins computed from the style (tick labels, axis labels, title, colorbar, letters). The pane's own view (`map_view`, `line_view`, `geo_view`, `mesh_view`, `scene_view`) draws only the data there: `PaneCtx::print` drops its screen axes, pills, floating colorbar and badges, and `PaneCtx::line_scale` makes its line widths page points. The figure then draws print axes around the frame. For maps the frame is the visible data extent, and ticks come from the same coordinate ticking as on screen. For line plots it uses the ranges the view recorded (`LinePane::drawn`). Colorbars, legends, letters, text and arrows follow, all in the figure's fonts (`fig-sans`, `fig-serif` and their bold forms, registered by `theme::fonts`).
- **Zoom that survives export.** A panel stores its pan and zoom per page point (`PanelView`). `restore` converts it to the current zoom before drawing, and `capture` reads it back after the user pans or zooms. So the export at another resolution shows exactly the same extent.
- **Shared colorbars.** A `SharedBar` lists panels by index. Before drawing, the others take the first panel's color settings, with manual limits at its range. Panels on the group's right (or bottom) edge keep the colorbar's room, and one bar is drawn along the union of their frames.
- **Export** (`figure/render.rs`). Each frame, the page is laid out again in the export context, which asks for tiles at the export resolution, until every panel's pane is ready (`pane_ready`). Then it is rendered with the app's own `egui_wgpu::Renderer` into an offscreen texture of the target format and read back. The export context's textures (its font atlas) are uploaded under `TextureId::User` ids of their own, and GPU callbacks reuse the tiles, globes and scenes already in the renderer. The page must fit the GPU's largest texture: the dpi is lowered (with a notice) if it would not. PNG gets a `pHYs` chunk and TIFF resolution tags. For PDF and SVG only the callbacks (the data) are rasterized; the page's shapes go through `export/svg.rs` as vectors with the raster crops behind them. svg2pdf is told usvg's 96 px per inch so page sizes come out exact.
- **Math** (`figure/math.rs`). Figure text is split into plain runs and `$…$` math in matplotlib's mathtext dialect, parsed to a small tree and laid out as boxes (width, ascent, descent) of glyph runs, rules and dots around a baseline, using egui's text layout for metrics: letters in the italic face, scripts at 70 %, fractions on the math axis, radicals and accents as lines. Drawing emits ordinary text and line shapes (rotated for y labels), so the screen, the PNG and the vector PDF/SVG all come from the same shapes. Symbols Liberation lacks come from DejaVu Sans, which is also loaded first into usvg's font database so the PDF embeds it.
- **Python export** (`figure/python.rs`). It runs as a figure export: once the page has been laid out at the export resolution and its data loaded, `plan` walks the panels in reading order using that pass's `PageOut` (each panel's frame and data rectangle in page points), and writes matplotlib code that places axes and colorbars at the same figure fractions (`bar_rect` is shared with the drawing code). Line-plot series, coordinates, colormap tables (sampled from the registry) and coastlines are collected on the UI thread. Map planes become `PlaneRead`s (a strided hyperslab of the visible extent, through `read_decoded_f32`, so remote and derived data work) that a background job reads before writing the NetCDF file with `write_netcdf`. 3-D and mesh panels are cut out of the export's raster (the GPU-drawn data only) as PNGs. Strings go through `py_str` as raw Python literals, so mathtext reaches matplotlib unchanged.
- **Files.** A `FigureFile` is a `ViewState` (files by location, derived variables, one pane per panel) plus the `Figure`. Opening one goes through `apply_view`. `PendingView::figure` routes the rebuilt panes into the figure instead of the viewing layout.

## Packaging

The Windows installer is an Inno Setup script (`packaging/windows/firstlook.iss`) run in CI: a per-user install, `firstlook://` and `.firstlook` registered to the app, and *Open with* entries for data files. `crates/desktop/build.rs` embeds the icon and version information. Release builds use the Windows GUI subsystem and attach to the parent console, if any, for `--help` and `info`. The Linux build is made in a manylinux 2.28 container; `scripts/bouchet/install.sh` installs it with a launcher that defaults to the OpenGL backend for remote desktops without a GPU.

## Coordinates and orientation

The canvas works in *source index space*: cell `i` spans `[i, i+1)`. A `Mapping` converts between screen points and indices with per-axis signs, so that coordinates always grow rightward and upward whatever their storage order. Tick labels are computed in coordinate space (calendar-aware for time, degree-friendly for lon/lat) and placed through `Coord::index_of`.

## Derived variables

```text
FirstLookApp ── Derive dialog ── DerivedSpec (serde) ── DataSource::define(spec) ──▶ Variable
   local file:  DerivedSource(NetcdfSource)  ── evaluates here
   remote file: RemoteSource ── Request::Define ──▶ agent: DerivedSource(NetcdfSource) ── evaluates there
```

`analysis::DerivedSource` wraps any source. Its metadata lists the stored variables plus the derived ones, placed in the group of their input with the same dimensions and chunk shape. To the rest of the app (tiles, series, the block cache, the agent) a derived variable is just another variable.

`read_f32` on a derived variable evaluates its operator for exactly the requested region:
1. Each operator asks its inputs for the region it needs. A derivative along a dimension extends the region by its stencil halo, wrapping around periodic longitude and clipped at other edges.
2. Inputs, stored or derived, are gathered from the shared `BlockCache`. A derivative block re-uses its neighbours' decoded blocks, and derived blocks are cached like stored ones.
3. Finite differences (`fd.rs`) or FFTs (`spectral.rs`) run on the region in f64, then metric factors are applied (`1/(a cos φ)`, `1/a`) and the result is cropped to the request.

Evaluating per block gives the same values as evaluating the whole field.

The hot paths work on whole rows. Inputs are gathered as runs per block. A leaf on the result's own grid is used as read. Expressions apply arithmetic and one-argument functions to whole arrays, in place, and consume leaves used once. Centred finite-difference stencils run as one pass per weight over each row: a missing input makes that sum NaN, so only non-finite results and the edges take the per-point path that slides the stencil. The metric factors, means and anomaly subtraction also run row by row. Each of these gives the same numbers as the per-element form (`fd::tests::fast_paths_match_the_per_element_form`). The coordinates behind each dimension (`geometry.rs`) are read once per variable: radians on the sphere, metres, pascals, or calendar-aware time.

`RemoteSource::define` sends the spec to the agent, adds the returned `Variable` to its metadata, and records the spec. After a reconnect it defines everything again on the new agent before the next read. Differences between files open the second file through a `Resolver`: `open_path` on the machine holding the data.

**Saving to a new file** (`core::save`, `DataSource::save_derived`). The data file is never opened for writing: an in-place write that is interrupted (killed, power loss, disk full) can leave an HDF5 or NetCDF-3 file unreadable as a whole. `save::plan` lists what goes in the new file: the derived variable's dimensions as they are, the 1-D numeric coordinate variable of each, its `bounds` variable (adding its vertex dimension), the auxiliary coordinates the variable names in `coordinates` whose dimensions all fit, and a scalar `grid_mapping` variable; attributes naming variables left out are trimmed, and companions are written decoded, as 64-bit floats, without packing, fill and valid-range attributes. The data file's global attributes are copied with a line put in front of `history`. `backends::netcdf::create_netcdf` creates a NetCDF-4 file (`NC_NOCLOBBER`) under a hidden name next to the destination (`.<name>.firstlook-part-<pid>-<n>`, the same file system), defines everything, then asks for each variable in pieces of at most 64 MB (whole chunks where they fit), which `save` reads through the `DerivedSource` as tiles and exports do, so the values are written as they are computed; the saved variable is 32-bit floats, NaN fill, chunked like the data, deflate level 1 with shuffle. The derived definitions and radius are compared before the file is named, so an edit during the computation stops the save. Only a complete file takes its name: with a hard link, which fails if the name is taken meanwhile, or a rename when replacing was asked for (the old file stays until then). A process-wide count of open NetCDF files (`netcdf::is_open`) refuses any destination open in FirstLook, replacing or not, checked before and again at naming. The hidden file is deleted on cancel or failure. Remotely, `Request::SaveDerived` (protocol 16) carries the destination, a path on the agent's machine, and runs the same there; the agent sends `Progress` replies before `Saved`; `firstlook serve` refuses it.

Derivatives on curvilinear and unstructured grids are least-squares fits over each cell's neighbours (`analysis/mesh_ops.rs`). The stencils are built once per grid and shared. A request reads the requested cells and their neighbours, so a point series stays cheap. See [DERIVATIVES.md](DERIVATIVES.md).

## Remote mode

```text
app (laptop)                                  login node                 compute node
RemoteConn ── russh: one SSH connection ──▶ sshd ── exec: bash -lc 'srun … firstlook agent --stdio'
  │  auth: agent → keys → keyboard-interactive (Duo) → password          │
  │  prompts (host key, passphrase, Duo) go to the UI through UiPrompter │
  ▼                                                                       ▼
Session ◀══════ frames over the exec channel's stdin/stdout ═══════▶ agent::serve
  RemoteHost (one per connection) ─ RemoteSource (one per open file)      worker pool
    DataSource::metadata / read_f32 → Open / ReadF32 requests             NetcdfSource
    ServerOps::tile / point_series / area_series → Tile / …Series         BlockCache + get_tile
```

- **Startup.** `launch::probe` runs `uname` and `~/.local/bin/firstlook --version` over the connection. If the agent is missing or older, the app offers to upload its Linux build (`cat > path.part && chmod && mv`). `launch::start` then runs the agent through `srun` (or `srun --jobid=N --overlap`, or directly) and watches Slurm's stderr for queue and allocation messages. The agent writes a marker line before the first frame, so login-shell noise on stdout is skipped.
- **What crosses the network.** For a remote file the app's tile workers call `ServerOps::tile`, so the agent reads chunks, decodes them into its block cache and builds the 256×256 tile there. Only finished tiles (compressed) and series come back. 3-D views call `read_display` (`ReadDisplay`): the agent CF-decodes the volume and sends half floats of the values centred and scaled to their own range (`protocol::Halves`), within 1/2048 of that range, which is the precision the GPU keeps anyway. That takes about half the bytes of exact floats. Raw `read_f32` is used for coordinates and small variables. File paths are opened on the agent. Nothing is cached on the laptop's disk.
- **Failure.** Each request can be cancelled (`Cancel{id}`), which the agent passes to the read through `CancelToken`. The app pings every 5 s. When the session dies, `RemoteConn` explains why from Slurm's last messages (time limit, cancellation, preemption, node failure) and reconnects with backoff. `RemoteHost::set_session` bumps a generation counter, and each `RemoteSource` reopens its file on the new session the next time it is used.
- **No SFTP fallback.** netCDF-C cannot read through SFTP without copying the file, which would break the rule that data stays on the cluster. A fallback would need a pure-Rust HDF5/netCDF reader working over ranged reads, which is not built.

## The browser front end and `firstlook serve`

```text
browser (laptop)                                  ssh -L tunnel      compute node
index.html + firstlook_web.js + .wasm ◀── GET /TOKEN/… ─────────────── firstlook serve (HTTP)
FirstLookApp (same crate as the desktop)                               │
  RemoteHost ─ RemoteSource ─ web Session ◀═ WebSocket /TOKEN/ws ═════▶ agent::serve(roots = served paths)
```

- **Server.** `agent::web::Server` is a small threaded HTTP/1.1 server (httparse for requests, tungstenite for the WebSocket frames). Every path starts with the token (32 random bytes, hex), compared in constant time, so the static files, the bundle and the WebSocket all need it. No cookies are set, so other servers on localhost never see it. The WebSocket also requires an `Origin` that matches `Host`, which shuts out other sites' pages. It binds 127.0.0.1 unless `--bind` says otherwise. Each WebSocket runs `agent::serve` with `Config::roots` set. `Roots` canonicalizes the served paths, and every `ListDir`, `Open` and derived-variable file lookup is canonicalized (resolving symlinks) and must equal a served file or lie inside a served directory. The block cache is shared by the connections. The bundle is compiled in by `crates/agent/build.rs` when `FIRSTLOOK_WEB_DIST` is set, and `.js`/`.wasm` are gzipped once at startup.
- **No blocking in the browser.** The app's background jobs call `DataSource` synchronously, which the browser cannot do: there are no threads, and nothing may wait for the network. So jobs are resumable (`core::resume`, `app::jobs` on wasm). The web `Session::call` sends the request, marks the running job pending and returns `Error::Pending`; the runner drops that attempt's result and parks the job. When the answer arrives, the WebSocket handler stores it under the job's key (the request's hash and how many identical requests came before it in the attempt) and wakes the job. The job then runs again from the start: calls already answered return at once, so each attempt gets further, even if it now skips a call. The answers are dropped when the job finishes. Jobs are therefore `FnMut` on wasm (captured values are cloned into results), run within a 12 ms budget per frame, and get globally unique ids so two job runners can share the wake-up queue. Cancelled requests are cancelled on the server from `Session::tick`, once per frame.
- **Rendering.** The same wgpu renderers run on WebGPU where the browser has it, else WebGL 2. Float textures are sampled unfiltered, and 3-D textures exist in WebGL 2, so maps, globes, meshes and volumes all work.
- **Protocol 5** added `ReadDisplay` / `F16` (half-float values for 3-D views) at the end of the enums.
- **Protocol 4** added `Roots` (the served paths, or the home directory for an SSH agent) at the end of the request and response enums.

## Thread safety

netCDF-C is not thread-safe. Every call holds its global re-entrant lock (`netcdf_sys::libnetcdf_lock`, shared with HDF5), and reads are split into blocks of about a million elements, so other work and cancellation get a turn between blocks.

Decompression would serialize behind that lock, so `backends/h5chunks.rs` takes it out. NetCDF-4 and HDF5 files get a second, read-only HDF5 handle. For a read, the module finds the chunks under the selection. Under the lock it asks HDF5 for each chunk's file address and filter mask (`H5Dget_chunk_info_by_coord`, cheap). Without the lock it reads the bytes with positioned reads, undoes fletcher32, deflate (libdeflate, in one call, since a chunk's inflated size is known; zlib-rs streams the rare exceptions) and zstd (ruzstd), converts with C casts, and scatters the selected elements into the output. When shuffle is the last filter to undo, it is not undone: the selected elements are gathered byte by byte from the shuffled planes. A volume read takes a sixteenth of each chunk, so unshuffling all of it would be wasted. A read of several chunks uses all cores. Concurrent reads (tile workers, the agent's pool) each decode on their own thread. Chunks that were never written return the dataset's fill value. Datasets with other filters or types, files with a userblock, and small reads inside one chunk (which netCDF-C's chunk cache serves well) stay on netCDF-C. The static netCDF-C has no filter plugins, so the same zstd decoder is also registered with HDF5 (filter 32015, decode only) before the first file opens, and netCDF-C reads zstd data too. A variable with a filter neither can undo fails with "compressed with filter N, which FirstLook can't decode". `tests/fast_chunks.rs` checks that both paths return identical bits on every layout in `tests/data/chunks.nc` and on `tests/data/zstd.nc`. Set `FIRSTLOOK_NO_FAST_CHUNKS=1` to turn it off.
