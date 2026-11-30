# FirstLook

A fast, GPU-rendered viewer for NetCDF and HDF5 data: climate and ocean model output, reanalyses, simulation volumes. FirstLook runs as a desktop app and browses files that stay on a remote HPC cluster over SSH.

FirstLook's features, layout and visual design are modeled on [Octant](https://github.com/ndvis/octant) (see [NOTICE](NOTICE)). It is written in Rust with [egui](https://github.com/emilk/egui) and [wgpu](https://wgpu.rs/), and statically links netCDF-C and HDF5, so the binaries need no separately installed libraries.

> **Status: all 11 milestones done.** Local files open and browse instantly, large fields load progressively at screen resolution through a bounded cache, and several plots share one window: maps, time series picked from them, and area means. **Remote mode** connects to a cluster over SSH, starts a data agent on a compute node through Slurm, and plots files that never leave the cluster. **Analysis** derives new variables on the fly: derivatives of any order along any axis, mixed partials, gradient, divergence, vorticity and 3-D curl on the sphere, means, anomalies, differences between runs, and unit conversions. **Maps** use eight projections or a globe with coastlines, 270 colormaps, overlays, and buffered animation. **3-D views** show volumes, surfaces and point clouds. **Curvilinear and unstructured grids** (ROMS/NEMO-style ocean grids, cubed spheres, UGRID, MPAS, ICON) are drawn cell by cell on any projection, with derivatives computed on the cells. **Figure mode** lays out publication figures at print size and exports vector PDF/SVG, high-dpi PNG/TIFF, or a matplotlib script with its data. **`firstlook serve`** opens the same app in a browser through an SSH tunnel. See the [roadmap](#roadmap).

![FirstLook: two linked maps, a picked point and an area mean, with their time series](docs/screenshots/m2-multipane.png)

![Remote mode: a file on the cluster, with the connection status in the bottom bar](docs/screenshots/m3-remote.png)

![Relative vorticity derived from u and v, beside v](docs/screenshots/m4-vorticity.png)

![A temperature field on the globe, with coastlines and graticule](docs/screenshots/m5-globe.png)

![A 3-D ocean temperature field rendered as a volume, with the opacity curve editor](docs/screenshots/m6-volume.png)

![Vorticity derived on an MPAS mesh (right) beside the exact field (left), on the globe](docs/screenshots/m7-mpas-vorticity.png)

## What works now

- **Files**: NetCDF-3 (classic, 64-bit offset, CDF5), NetCDF-4, and plain HDF5. Open them from the command line, with **File → Open local…** (Ctrl+O), by dragging them onto the window, by pasting a path into the top bar, or from **File → Recent**. You can have several files open at once.
- **Data tree** (left panel): groups, data variables and coordinates, with a search box that also matches attributes. The details pane lists dimensions, shape, dtype, chunk shape, compression filters, uncompressed size, and every variable and global attribute.
- **CF conventions**: `scale_factor`/`add_offset`, `_FillValue`, `missing_value`, `valid_min`/`valid_max`/`valid_range`, `_Unsigned`, and netCDF's default fill. Time decoding supports every CF calendar (`standard`/`gregorian` with the 1582 switch, `proleptic_gregorian`, `julian`, `noleap`/`365_day`, `all_leap`/`366_day`, `360_day`, `none`), plus time zones and calendar months. Coordinates are found through dimension scoping in groups. Axes are detected from `axis`, `units`, `standard_name` and `positive`, with name heuristics as a fallback. FirstLook also follows `coordinates`, `bounds`, `grid_mapping` and UGRID `mesh` attributes.
- **Heatmap**: values are uploaded once as a float texture. Normalization and colormap lookup run on the GPU, so changing limits, colormaps or scales costs nothing. Linear, log and symmetric-log scales; discrete levels; bilinear smoothing that never blends missing cells; opacity; min–max, 2–98 % robust, or manual limits; centering on zero.
- **Sensible defaults**: the most interesting variable is plotted on open. Longitude/latitude become X/Y, geographic grids keep their aspect ratio, latitude points north whatever its storage order, and time is the dimension you step through.
- **Navigation**: scroll or pinch to zoom at the pointer, drag to pan, double-click or **R** for an animated reset. **Left/Right** step time and **Up/Down** step the next dimension (such as level).
- **Hover card**: the value with units and a color swatch, plus every coordinate (decoded dates, °N/°S, °E/°W, pressure levels with units).
- **Colorbar**: a floating colorbar with editable limits. Click the bar for the colormap picker.
- **270 colormaps** sampled from their original packages: matplotlib (with ColorBrewer, viridis and turbo), cmocean, Crameri's Scientific Colour Maps, CMasher and colorcet (CET). The picker has search, a source filter and sequential/diverging/cyclic/qualitative tabs. Any map can be reversed. Sources and licenses are in [crates/render/assets/COLORMAPS.md](crates/render/assets/COLORMAPS.md) and the About dialog.
- **Map projections and globe** for longitude/latitude grids (**Map** section, or **Globe** under Plot type):

  ![Equal Earth projection](docs/screenshots/m5-equal-earth.png)

  - **Projections:** Plate Carrée, Mercator, Equal Earth, Mollweide, Lambert azimuthal equal-area, north and south polar stereographic, and an orthographic globe.
  - **Drawing:** the GPU inverse-projects every pixel and looks up the data cell through the grid's own coordinates, so uneven grids (Gaussian latitudes) and any longitude convention (0–360 or −180–180) line up exactly.
  - **Overlays:** Natural Earth coastlines (public domain, 1:110m and 1:50m when zoomed in) and a graticule. Coastlines also show on unprojected lon/lat maps.
  - **Navigation:** drag to pan, or to turn the globe and azimuthal views; scroll to zoom; double-click to reset. You can also set the centre longitude and latitude directly.
  - **Interaction:** hover values, point picks, area means and markers all work through the projection.
- **Any grid on a globe** (**Globe** under Plot type, from a flat map that is not on longitude/latitude). A grid with a CF `grid_mapping` is placed by it: polar stereographic, Lambert conformal conic, Mercator, transverse Mercator, Lambert azimuthal equal-area and Albers equal-area (on the mapping's ellipsoid), oblique stereographic and orthographic (spherical), and rotated-pole grids (whose rotated longitude/latitude are no longer mistaken for true ones). Each cell is then drawn like a curvilinear grid's, with coastlines, in any projection. A grid with no geography (an idealized box in km, or bare indices) is stretched over the sphere instead, x around and y pole to pole, with a notice that positions there mean nothing geographically. **Heatmap** goes back to the flat grid.
- **Curvilinear and unstructured grids**, plotted automatically when a variable lives on one:

  ![A ROMS ocean grid (curvilinear) with the hover card](docs/screenshots/m7-roms-curvilinear.png)

  | Grid | Recognised by | Examples |
  |---|---|---|
  | Curvilinear | 2-D longitude/latitude in `coordinates` | ROMS, NEMO, WRF, RASM, rotated-pole and tripolar ocean grids |
  | Cubed sphere | six square tiles of longitude/latitude (`nf × Ydim × Xdim`) | FV3, GEOS |
  | UGRID | a `mesh` topology with face–node connectivity | FESOM, ADCIRC, SCHISM, xugrid output |
  | MPAS | `lonCell`, `verticesOnCell`, `nEdgesOnCell`, … | MPAS-Atmosphere, MPAS-Ocean |
  | Cell bounds | 1-D longitude/latitude with 2-D `bounds` | ICON, CF cell-bounds files |

  - **Drawing:** every cell is drawn as its own polygon on the GPU, through any projection or the globe. Missing cells are transparent, cells crossing the antimeridian or covering a pole are handled, and cubed-sphere tiles meet without seams.
  - **Large grids:** curvilinear grids above 2 million cells are thinned for display only.
  - **Interaction:** hover shows the value, position and cell indices, and outlines the cell. A click plots the cell's time series. Stepping, linking and animation work as on regular maps.

  ![RASM's curvilinear Arctic grid on a north polar stereographic map](docs/screenshots/m7-rasm-polar.png)

  ![A cubed-sphere field on the globe](docs/screenshots/m7-cubed-sphere.png)
- **Overlays**: up to four more variables of the same grid drawn over a map or globe. Add them from the **Overlays** section or a variable's context menu. Each has its own colormap, opacity and limits. Missing values stay transparent, so a land-only or ice-only field shows the base layer around it. The hover card lists every layer's value.

  ![An overlay of eastward wind over temperature](docs/screenshots/m6-overlay.png)
- **3-D views** (Plot type **Volume**, **Surface** or **Points**; drag to orbit, scroll to zoom). **Double-click a point** on the data to orbit and zoom around it: the first point the ray makes visible in volume rendering, the brightest (or darkest) one in intensity modes, the surface under the pointer, or the nearest point of a cloud. **View → Turn around** shows that point in data coordinates (longitude, latitude, level…) and takes typed values; **Centre** and **Reset camera** go back.
  - **Volume** for fields with a third dimension (depth, level). Modes:
    - direct volume rendering, with an opacity curve you drag (presets for high values, low values, both ends and more);
    - maximum, minimum and average intensity projections.
    The vertical axis can be scaled, and depth and pressure axes are drawn pointing down.
  - **Surface**: the slice as a lit 3-D surface, with height and color from the value.
  - **Points**: values placed by longitude/latitude and depth (or time) variables of the same shape, such as Argo or other point data. Use the context menu → **Open as a point cloud**, or the Points plot type.
  - **Crop**: limit the box along each axis (shown in coordinate values). One-click buttons crop to the middle level or a middle section, and the cut faces of a volume can be drawn as solid cross-sections. **Open as a heatmap** turns the cropped plane (a level, a north–south or an east–west section) into a map pane.
  - **Sizes**: data is read once per view and downsampled to fit the GPU (512² surfaces, up to 256³ volume voxels, 2 million points).
  - **Stepping**: 3-D views step and animate through the remaining dimensions like maps.

  ![Float observations as a point cloud](docs/screenshots/m6-points.png)
- **Animation**: **Play** (or Space) in the bottom bar steps through time (or the next dimension) at a chosen speed, with optional looping. Linked panes follow. Playback is buffered:
  - Upcoming steps are prefetched: 8 for local files and 24 for remote files, limited to what fits in memory.
  - A step is shown only once it is fully loaded. Until then the bar says "buffering", so frames never appear half-drawn.
- **Map tools** (a strip in each map's corner):

  ![A polygon mean over North America and its time series](docs/screenshots/fb-polygon-mean.png)

  - **Pan and pick** (default): drag to move, click a point for its time series. Right or middle drag pans with every tool.
  - **Box** and **polygon means**: drag a box, or click the corners of a polygon and double-click. The area-weighted mean over time opens beside the map. Shift+drag draws a box with any tool.
  - **Line**: drag across the map for the values along it, sampled bilinearly against distance in km. For a field with levels you get a vertical section (distance × depth or pressure) that steps and animates like any map. Sections are derived variables, so they are computed on the cluster for remote files. Closing a section's pane takes its line off the map.

    ![A vertical temperature section along a drawn line](docs/screenshots/fb-section.png)
  - **Pen**: draw annotations (circle, box, line, polygon, point, text).
  - **Right-click a point** to plot along any dimension through it: the time series, a vertical profile, or the row or column through it.
- **Annotations** are shapes in data coordinates (for example longitude and latitude), drawn on every map, globe, mesh and 3-D view, with an optional vertical position (depth, level) for 3-D views. Add them with the pen or from the **Annotations** section of the controls, then edit their numbers, color and width, hide or delete them.

  ![A circle annotation at the surface of a 3-D temperature volume](docs/screenshots/fb-annotation-volume.png)
- **More room for plots**: hide the Data panel (Ctrl+B) or the controls (Ctrl+Alt+B) with the buttons at the top right, drag the panels narrower or wider, and maximize a pane with the button in its tab bar (Ctrl+M; Esc restores).
- **Several plots in one window**: panes tile freely. Split a pane right or below, drag a pane by its tab to move it beside, above or into another pane (as a tab), resize by dragging the gaps, and close it with its × button. Right-click a variable in the Data panel to open it in a new pane or add it to a line plot.
- **Linked panes**: stepping time or level in one pane steps every linked pane. Panes match dimensions by name or kind and translate by coordinate value, so a daily file and an hourly file stay on the same date. The chain button in each pane's tab bar links or unlinks it.
- **Line plots**: any number of series on one axis, with time series from different files lined up by date. Click a map to plot the time series at that point; draw a box or polygon for an area mean (weighted by cos(latitude) on lon/lat grids). Markers on the map match the series colors. Hover shows every series' value at that date. On a linked time series a line marks the time the linked panes show; click the plot or drag that line to move them to another date. Scroll zooms, drag pans, double-click resets. **Swap axes** (in the plot's controls) puts the coordinate on the vertical axis, for vertical profiles. The **Axes** controls also take typed limits: numbers, or dates on a time axis (`2023-01-25 06:00`); a first value above the second flips the axis. Flat maps take typed longitude/latitude (or x/y) limits under **View**. Long series are drawn as a per-pixel min/max envelope. 1-D variables plot as profiles with sliders for their other dimensions.
- **Lazy, multi-resolution reading**: a map never reads a whole variable. It asks for 256×256 tiles of the plane it shows, at the level whose cells match the screen's pixels: a coarse overview first (instant), then finer tiles for what is on screen as you zoom, then the neighbours and the next time step in the background. Tiles are built from chunk-aligned blocks, decoded once into a bounded LRU cache (1 GB by default; **Cache** in the top bar, or `--cache-mb`), so each compressed chunk is decompressed once however many tiles and zoom levels use it. While a new step loads, the previous one stays on screen.
- **Parallel decompression**: for compressed NetCDF-4 and HDF5 files (deflate, shuffle, fletcher32), FirstLook asks HDF5 where each chunk is, then reads and inflates the chunks on all cores. netCDF-C and HDF5 are single-threaded behind a global lock, so this makes big compressed planes about 3× faster to show on a 4-core machine. Other filters fall back to netCDF-C, with identical results.
- **Remote mode** (the **Remote** button in the top bar):
  - Pick a host from `~/.ssh/config` (with `ProxyJump`, `IdentityFile`, `User`, `Port`) or type `user@host`. One SSH connection carries everything. It authenticates with your SSH agent (OpenSSH agent or Pageant on Windows), key files (OpenSSH or PuTTY `.ppk`, passphrases asked in the app), then keyboard-interactive (Duo, with a **Send Duo Push** button) or a password. Host keys are checked against `~/.ssh/known_hosts`, and new hosts are confirmed in the app.
  - The agent runs on a compute node: FirstLook starts a Slurm job (`srun`, partition, time, memory, CPUs, account), attaches to a job you already have (`srun --jobid=N --overlap`), or, for quick looks, runs on the login node. Queue position and the reason a job is waiting are shown while it starts.
  - If the cluster has no FirstLook, or an older version, the app offers to upload its Linux build to `~/.local/bin` (no root needed). Client and agent check each other's protocol version.
  - A remote file browser opens on your home directory. Remote files carry a host badge in the Data panel. Open `ssh://host/path/file.nc` from the path bar, or reopen from **File → Recent**.
  - Only tiles and series cross the network, compressed (LZ4 with float byte-shuffling, typically half the raw size). The agent builds tiles with its own block cache next to the data, and the data is never copied to your machine.
  - The bottom bar shows the host and round-trip time; the **Remote** menu shows the compute node and Slurm job. The app pings every 5 s and reconnects automatically (with backoff) after a dropped connection or a restarted job. Open files re-attach, and a job that hit its time limit or was preempted is reported as such.
- **Derived variables** (right-click a variable → **Derive from …**, or **+ Derive** at the top of the Data panel):

  ![The Derive dialog](docs/screenshots/m4-derive-dialog.png)

  | Operation | Details |
  |---|---|
  | Derivatives | nth-order ∂ⁿ/∂xⁿ along any dimension (longitude, latitude, time, level, …), and mixed partials such as ∂²/∂x∂t |
  | Vector calculus | gradient components and magnitude, divergence, vertical vorticity, and any component of the 3-D curl |
  | Statistics | mean along a dimension, optionally over a range (a base period, a band of levels); anomaly from that mean |
  | Comparisons | difference between two variables, also from another open file (another run) |
  | Units | conversions with presets (K → °C, Pa → hPa, kg m⁻² s⁻¹ → mm day⁻¹, m s⁻¹ → knot, …) |

  - **On curvilinear and unstructured grids** the gradient, divergence and vorticity are least-squares fits over each cell's neighbours (second-order accurate, valid at the poles). Index "derivatives" along `nCells` or `xi_rho` are refused, because they have no meaning.
  - **Units and geometry.** Results are in physical units on the sphere: per metre with the spherical metric terms, and per day or per hour along time, counted in the file's calendar. Units are worked out from the inputs, so vorticity from winds in m s⁻¹ is in s⁻¹.
  - **Method.** Finite differences use the true grid spacing (2nd, 4th or 6th order) and step around missing values and edges. Spectral (FFT) derivatives are offered only along periodic, uniform axes. See [docs/DERIVATIVES.md](docs/DERIVATIVES.md).
  - **Vector components** are paired automatically from `standard_name` (`eastward_wind`/`northward_wind`, …) or names (`u`/`v`, `u10`/`v10`, `uo`/`vo`).
  - **Behaves like a stored variable.** A derived variable appears in the Data panel with a ∂ mark and can be mapped, picked, averaged, linked and derived again. It is computed block by block as you look, so it works on multi-GB files. For remote files it is computed on the cluster.
  - **Plots.** Signed results open in a new pane with a diverging colormap centred on zero.
- **Non-blocking**: all I/O runs on background threads. Requests nobody needs any more (after a pan, zoom or step) are cancelled, and long series reads show progress and can be cancelled.
- **Export** (**File → Export view…**, Ctrl+E): the focused pane or the whole view, every pane as laid out.
  - **Images**: PNG, JPEG, WebP, and vector SVG and PDF. In SVG and PDF, axes, text, lines, coastlines, colorbars and annotations are vectors, and the data itself is embedded as an image. Exports are at screen resolution, so maximize the pane (Ctrl+M) or enlarge the window for more pixels.
  - **Animations**: MP4 (H.264) or looping GIF, stepping the focused pane's time (or other) dimension over a range you choose, every n steps, at a frame rate you choose. Each frame waits until every pane has drawn that step fully, and color limits are frozen so colors mean the same in every frame.
  - **Data**: CSV or NetCDF. A map writes the plane it shows at full resolution with its coordinates and attributes, a line plot writes every series, and a mesh pane writes its cells with their centres. For cluster data, this is the only time data is copied to your computer.

  ![The Export dialog over a map](docs/screenshots/m8-export.png)
- **Figures for papers** (**Figure** in the top bar): a second mode for composing a figure on a page at its printed size.

  ![Figure mode: three panels, a colorbar shared by two maps, panel letters](docs/screenshots/m10-figure-editor.png)
  - **The page** is set in cm, with presets for one column (8.5 cm), 1.5 columns (11.4 cm), two columns (17.8 cm) and a 16:9 slide. A grid of rows and columns has adjustable gaps and margin. Panels fill a cell or span several, and **insets** float on top, moved and resized on the page.
  - **Filling it**: the page button in any pane's tab bar (View mode) sends a copy of that pane to the next free cell, with its colormap, limits, projection and zoom. Or click an empty cell and pick a variable in the Data panel. Each panel keeps its own controls (colormap, limits, projection, steps), and its zoom is kept exactly in the export.
  - **Formatting**: each panel's title, x and y labels, colorbar label (automatic from the data until you type one), tick spacing, gridlines, colorbar (right or below, or one **shared** by several panels, which then use the same colors and limits) and legend position. Each line-plot series has its own color, legend label, width, dashes and markers, and the axes can have fixed limits. **Panel letters** are added in reading order: (a), a), a, A or (A), bold or not, outside or inside the frame. **Text and arrows** can go anywhere on the page. **Math** works in axis labels, titles, colorbar labels, legend entries and free text, between dollar signs as in matplotlib: `SST anomaly [$^\circ$C]`, `$\partial T/\partial x$ [K m$^{-1}$]`, `$\frac{\Delta T}{\Delta t}$`. Supported are sub- and superscripts, Greek letters, `\frac`, `\sqrt`, accents (`\bar`, `\hat`, `\vec`, `\dot`, `\tilde`), `\mathrm`/`\mathbf`/`\mathit`/`\text`, spacing and the common symbols (`\partial`, `\nabla`, `\cdot`, `\times`, `\pm`, `\leq`, `\approx`, `\infty`, arrows, …). FirstLook sets it itself, so no TeX installation is needed, and it stays vector in PDF and SVG.
  - **Figure style**: new figures look like matplotlib's defaults (**matplotlib default** preset): DejaVu Sans at 10 pt with 12 pt titles, 0.8 pt axes with 3.5 pt ticks pointing out, 1.5 pt lines, matplotlib's label padding and its rounded legends. **matplotlib + LaTeX** is the same in Computer Modern (CMU Serif), the look of `text.usetex`. The font can also be Sans (Liberation Sans, Arial's metrics) or Serif (Liberation Serif, Times New Roman's); every size, line width, tick length and direction, padding, colorbar width and the legend frame can be set. Other presets (paper sans or serif at 7/8 pt, compact, slides, poster) apply with one click, and your own can be saved under a name. Math in `$…$` is set in the matching math font (DejaVu, or Computer Modern for the LaTeX look).
  - **Export** (**File → Export figure…**) draws the page again at the chosen resolution, without screenshots. PDF and SVG keep text, axes, ticks, coastlines, line plots, legends, letters, text and arrows as vectors, with the fonts embedded. The gridded data, globes and 3-D views are embedded as images at the chosen dpi (600 by default). PNG and TIFF are written at that dpi and record it, so programs know their printed size. The page size is exact (17.8 cm is 17.8 cm).

    ![An exported PDF, rendered back](docs/screenshots/m10-figure-pdf.png)
  - **Python export** (**File → Export figure…** → **Python (matplotlib)**) writes `NAME.py`, a commented matplotlib script that rebuilds the figure, and `NAME_data.nc` with exactly what each panel shows. That is map planes at full resolution over the visible extent (thinned to 2000 cells per side at most), line-plot series with their times, each panel's colormap as a 256-color table, and the coastlines. Every axes and colorbar sits where FirstLook put it, with the same fonts, sizes, padding, ticks, limits, labels (math included), legends, letters, text and arrows. With the LaTeX look the CMU Serif files (SIL Open Font License) are written to `NAME_fonts/` and registered by the script, with matplotlib's Computer Modern math (`mathtext.fontset = "cm"`), so no TeX installation is needed; a comment shows how to switch to real LaTeX (`text.usetex`). Projected maps and globes use cartopy, with the coastlines from the data file, so nothing is downloaded. 3-D views and meshes are embedded as images rendered at the chosen dpi. Run it with `python NAME.py` (it needs numpy, matplotlib, xarray and netCDF4, plus cartopy and shapely for maps). It writes `NAME.pdf` and `NAME.png`, and runs anywhere, without the original files or the cluster. Zoom on projected maps is not carried over (they are shown whole).
  - **Figure files** (**Save…** / **Open…**): a `.firstlook-figure` file keeps the layout, every setting and the data by location, local paths or `ssh://` files on the cluster. Opening one opens the files again and rebuilds the figure, ready to change or to redo with new data. Like views, it never holds data.
- **Sessions and links** (**File → Share session**): save the whole session (open files, derived variables, panes and their layout, steps, colormaps, projections, annotations) as a `.firstlook` file (Ctrl+S), or copy it as a `firstlook://view/…` link to paste into a chat or a notebook. Opening either (double-click, the path bar, or `firstlook LINK`) reopens the same files, recomputes the derived variables and rebuilds the panes. Views hold file locations (local paths or `ssh://host/path`), never data, so whoever opens one needs access to the same files.
- **In a web browser** (`firstlook serve PATHS`): the same app, compiled to WebAssembly, served by FirstLook itself next to the data. Maps, globes, line plots, 3-D views and derived variables all work, computed where the files are. Only the files and directories given on the command line can be opened, the server listens on 127.0.0.1 unless told otherwise, and every request must carry the random access token in the address it prints. It needs WebGPU or WebGL 2 (any recent Chrome, Edge, Firefox or Safari). Export, views saved to files and local files are desktop-only.

  ![FirstLook in a browser, with a derived variable computed on the server](docs/screenshots/m9-browser.png)
- Dark (default) and light themes, an About dialog with licenses and shortcuts, and `firstlook info FILE` for an `ncdump -h`-style listing.

## Install

Prebuilt binaries are attached to GitHub releases (tags `v*`):

- **Windows**: `FirstLook-Setup-VERSION-x86_64.exe`, an installer that needs no administrator rights. It installs for your user only (under `%LOCALAPPDATA%\Programs\FirstLook`), adds a Start menu entry, optionally a desktop icon and **Open with** entries for `.nc`, `.nc4`, `.cdf`, `.h5`, `.hdf5` and `.he5`, and registers `.firstlook` views and `firstlook://` links so they open in FirstLook. Uninstall from Windows Settings → Apps. `firstlook-windows-x86_64.zip` holds the same files for running without installing. Both include the Linux build that FirstLook installs on clusters.
- **macOS** (Apple Silicon, macOS 11 or later): `firstlook-macos-arm64.zip`, holding `FirstLook.app`. Unzip it and drag it to Applications. It includes the Linux build that FirstLook installs on clusters. File associations and `firstlook://` links are not registered on macOS yet: open files with **File → Open local…** or drag them onto the window. On Intel Macs, [build from source](#build-from-source).
- **Linux**: `firstlook-linux-x86_64.tar.gz`. It is built against glibc 2.28, so it runs on RHEL/Rocky 8 and later without root. [`scripts/bouchet/install.sh`](scripts/bouchet/install.sh) installs it in your home directory (see [the desktop app on Bouchet](#the-desktop-app-on-bouchet)).

Between releases, every CI run on this branch attaches the same files as the artifacts `firstlook-windows-installer`, `firstlook-windows-x86_64`, `firstlook-macos-arm64` and `firstlook-linux-x86_64` (signed in to GitHub: open the run, then **Artifacts**; GitHub wraps each in a zip).

The Windows build is not code-signed yet, so SmartScreen may warn the first time: **More info → Run anyway**. The macOS app is signed ad hoc but not by an Apple Developer ID, so macOS refuses to open it the first time. Either try to open it once, then click **Open Anyway** in System Settings → Privacy & Security, or remove the download quarantine in Terminal: `xattr -dr com.apple.quarantine /Applications/FirstLook.app`.

### Build from source

You need [Rust](https://rustup.rs) (stable) and [CMake](https://cmake.org/download/), which builds the bundled netCDF-C and HDF5 libraries.

- **Windows**: install [Visual Studio Build Tools](https://visualstudio.microsoft.com/visual-cpp-build-tools/) with the *Desktop development with C++* workload, which includes CMake. Then, in a *Developer PowerShell*:

  ```powershell
  git clone https://github.com/SamDeAbreu/nc-dataview
  cd nc-dataview
  cargo build --release
  .\target\release\firstlook.exe
  ```

- **macOS**: `xcode-select --install` (Apple's compilers), then CMake (`brew install cmake`, or the installer from cmake.org), then:

  ```bash
  cargo build --release
  ./target/release/firstlook path/to/file.nc
  ```

  [`packaging/macos/make-app.sh`](packaging/macos/make-app.sh) wraps the binary in `FirstLook.app`.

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
firstlook agent --stdio           # data agent (started for you by remote mode)
firstlook ssh://bouchet/~/data/run1.nc   # open a remote file (connects first)
firstlook serve ~/data/run1 ~/data/obs.nc # show these in a web browser (prints the address)
```

| Action | How |
|---|---|
| Open files | Ctrl+O, **File → Open local…**, drag and drop, or paste a path into the top bar and press Enter |
| Plot a variable | Click it in the Data panel |
| Zoom / pan | Scroll or pinch at the pointer / drag |
| Reset view | R or double-click (animated) |
| Step time / level | Left/Right, Home/End / Up/Down, or the bottom timeline and the sliders in **Dimensions** |
| Change colormap | Click the colorbar, or **Color → Colormap** |
| Fix color limits | Type or drag the numbers at the colorbar's ends |
| Time series at a point | Click the map (a line pane opens beside it) |
| Area-mean time series | The box or polygon tool in the map's corner (or Shift+drag a box) |
| Profile through a point | Right-click the map → **Plot along** depth, time, x or y |
| Section along a line | The line tool: drag across the map |
| Annotations | The pen tool in the map's corner, or **Annotations** in the controls |
| More room | Hide the Data panel (Ctrl+B) or the controls (Ctrl+Alt+B); maximize a pane (Ctrl+M, Esc restores) |
| Jump maps to a date | Click that date on a line plot, or drag its time marker (linked panes) |
| New pane | The split buttons in a pane's tab bar, or right-click a variable → Open in a new pane |
| Rearrange panes | Drag a pane's tab; drag the gaps between panes to resize |
| Globe / projections | **Globe** under Plot type, or **Map → Projection**; drag turns the globe |
| Volume / surface / points | **Plot type** buttons in the controls; drag to orbit, scroll to zoom, double-click a point to turn around it |
| Overlay another variable | Right-click it → **Add as an overlay on the focused map**, or **Overlays** in the controls |
| Play / pause an animation | Space, or the play button in the bottom bar |
| Derive a variable | Right-click it → **Derive from …**, or **+ Derive** in the Data panel |
| Remove a derived variable | Right-click it → **Remove this derived variable** |
| Export an image, animation or data | **File → Export view…** (Ctrl+E) |
| Undo / redo | Ctrl+Z / Ctrl+Shift+Z (⌘Z / ⇧⌘Z on macOS): pane layout (panes added, closed, moved, resized), plot settings and figure edits. View and Figure keep separate histories; pan, zoom, time steps and 3-D camera angles are not steps. |
| Save a session / copy a session link | **File → Share session → Save session…** (Ctrl+S) / **Copy session link** |
| Open a view | Double-click the `.firstlook` file, open it with Ctrl+O, or paste the link into the path bar |
| Make a figure for a paper | **Figure** in the top bar; send panes to it with the page button in their tab bars |
| Export a figure | **File → Export figure…** (PDF, SVG, PNG, TIFF at a chosen dpi, or a Python script) |
| Connect to a cluster | **Remote** in the top bar → **Connect to remote…** |
| Browse remote files | **File → Open remote…**, or click the connection in the status bar → **Browse files** (opens by itself after connecting) |

## Use FirstLook on Bouchet from Windows

The steps are the same from a Mac, with two differences: your SSH key and config live in `~/.ssh/` (make the key with the same `ssh-keygen` command in Terminal, and run `ssh-add --apple-use-keychain ~/.ssh/id_ed25519` to keep its passphrase in the keychain), and you install `FirstLook.app` instead of the Windows installer (see [Install](#install)).

FirstLook runs on your laptop and the data stays on Bouchet. The app opens one SSH connection to the login node and starts `firstlook agent` on a compute node through Slurm. The agent reads the files next to the data and sends back only the tiles and series you look at. Nothing is copied to your laptop unless you export it (**File → Export view… → Data**).

Bouchet facts below come from YCRC's documentation ([Bouchet](https://docs.ycrc.yale.edu/clusters/bouchet/), [SSH](https://docs.ycrc.yale.edu/clusters-at-yale/access/ssh/), [MFA](https://docs.ycrc.yale.edu/clusters-at-yale/access/mfa/), [VPN](https://docs.ycrc.yale.edu/clusters-at-yale/access/vpn/)). Check those pages if something has changed. Values in `CAPITALS` are yours to fill in.

### Once

1. **Get a Bouchet account** through YCRC (see [Accounts](https://docs.ycrc.yale.edu/clusters-at-yale/access/accounts/)).
2. **Make an SSH key** on Windows. In PowerShell (Windows 10 and 11 include OpenSSH):

   ```powershell
   ssh-keygen -t ed25519
   ```

   Press Enter to accept `C:\Users\YOU\.ssh\id_ed25519`, and choose a passphrase. A key you already use with PuTTY or MobaXterm (`.ppk`) also works.
3. **Upload the public key** (`id_ed25519.pub`) at [sshkeys.ycrc.yale.edu](https://sshkeys.ycrc.yale.edu/). YCRC says it can take a few minutes to reach the cluster.
4. **Add Bouchet to your SSH config.** Create or edit `C:\Users\YOU\.ssh\config` (no file extension):

   ```text
   Host bouchet
       HostName bouchet.ycrc.yale.edu
       User YOUR_NETID
       IdentityFile ~/.ssh/id_ed25519
   ```

   FirstLook reads this file, so `bouchet` appears in its host list, and plain `ssh bouchet` works in PowerShell too.
5. **Optional: avoid typing the key passphrase.** Start the OpenSSH agent once (as administrator: `Get-Service ssh-agent | Set-Service -StartupType Automatic; Start-Service ssh-agent`), then run `ssh-add`. FirstLook uses the agent, or Pageant if you use PuTTY.
6. **Get FirstLook.** Download `FirstLook-Setup-VERSION-x86_64.exe` from the [releases](https://github.com/SamDeAbreu/nc-dataview/releases), or, between releases, from the latest successful [CI run](https://github.com/SamDeAbreu/nc-dataview/actions/workflows/ci.yml) (signed in to GitHub: open the run, then **Artifacts → firstlook-windows-installer**; GitHub wraps it in a zip). Run it (no administrator rights needed) and start FirstLook from the Start menu. The installer also holds `firstlook-linux-x86_64`, the build FirstLook installs on Bouchet for you. If you prefer not to install, the zip `firstlook-windows-x86_64` has the same files; keep them in the same folder.

### Each session

1. **Off campus, connect to the Yale VPN** first (Cisco AnyConnect/Secure Client to `access.yale.edu`). Without it the connection times out, and FirstLook says so.
2. **Start FirstLook** and click **File → Open remote…**. The connection's state shows in the bottom-right corner of the status bar; click it to browse, reconnect or disconnect.
3. **Host**: choose `bouchet` from the list.
4. **Where should the agent run?** Keep *On a compute node: start a Slurm job now*. YCRC allows interactive jobs only in the `devel` partition, which is FirstLook's default. Its limits are 6 hours, 4 CPUs, 60 GB of memory and 2 jobs per user. The defaults (4 hours, 4 CPUs, 16G) fit these. Fill in **Account** only if your group asks you to.
5. Click **Connect** and answer the prompts in the app:
   - the first time, confirm Bouchet's host key (FirstLook saves it to `~/.ssh/known_hosts`);
   - your key passphrase, unless the agent has your key;
   - **Duo**: click **Send Duo Push** and approve on your phone, or type a passcode.
6. **The first time**, FirstLook offers to install itself on Bouchet. Click **Upload and continue**: it uploads the Linux build to `~/.local/bin/firstlook` in your home directory (about 30 MB, no root needed). Later connections check the version and only offer to update when the app is newer.
7. The status reads *Slurm job N is waiting for resources* while `devel` is busy, then *Connected to NODE (job N)*. The file browser opens on your home directory. Go to your data (for example `~/project_pi_PI_NETID/` or `~/scratch_pi_PI_NETID/`, YCRC's shortcuts to your group's storage) and double-click a file.

Remote files work like local ones: maps, time steps, picked series and area means. The agent builds tiles on the compute node with its own cache (4 GB by default, under **Advanced**). The bottom bar shows the round-trip time. If the connection drops (Wi-Fi, VPN, sleep), FirstLook reconnects by itself and your open files come back. When the Slurm job ends, FirstLook says why (time limit, cancelled, preempted). **Reconnect** in the Remote menu starts a new job. **Disconnect** ends the job.

### Longer sessions

`devel` jobs last at most 6 hours. For longer work, submit a batch job that holds an allocation, then attach FirstLook to it:

1. Copy [`scripts/bouchet/agent-job.sh`](scripts/bouchet/agent-job.sh) to Bouchet. Edit the time, CPUs, memory and, if needed, `--account`. It uses the `day` partition: 1 day maximum, or `week` for up to 7 days.
2. On the login node: `sbatch agent-job.sh`. Note the job id (or find it with `squeue --me`).
3. In FirstLook's connect dialog, choose *Inside a Slurm job I already have running* and enter the job id. The agent runs as an extra step inside that job (`srun --jobid=N --overlap`, as YCRC documents for attaching to a running job). You can disconnect and reconnect as often as you like while the job runs.
4. `scancel JOBID` when you are done. The job also ends at its time limit.

### If something goes wrong

| Message | What to do |
|---|---|
| *timed out connecting … Yale VPN* | Connect to the VPN, or check `ssh bouchet` in PowerShell. |
| *Permission denied (publickey)* | Upload the key at sshkeys.ycrc.yale.edu, wait a few minutes, check `IdentityFile`. |
| *host key changed* | FirstLook refuses to connect. Check YCRC's announcements before removing the old line from `~/.ssh/known_hosts`. |
| Job waits for a long time | `devel` is busy, or you already have 2 jobs there (`squeue --me`). Wait, cancel a job, or use a batch job as above. |
| `GLIBC_2.xx not found`, or the install offer keeps coming back | The Linux build needs glibc 2.28 or newer (RHEL/Rocky 8 and later). YCRC does not document Bouchet's OS version; please report the message. |
| Anything else | The error shows the last lines the agent or Slurm printed. On Bouchet, `~/.local/bin/firstlook info FILE` prints what the agent sees in a file. |

Running the agent on a login node (*On the login node*) is meant only for quick looks at small files: YCRC asks users not to run heavy work there.

### The desktop app on Bouchet

You can also run the whole app on Bouchet, for example in a remote desktop from YCRC's Open OnDemand web portal, when you are away from your laptop. The laptop route above is faster to draw, because the app then uses your laptop's GPU.

1. Install it once. Get `firstlook-linux-x86_64.tar.gz` from the [releases](https://github.com/SamDeAbreu/nc-dataview/releases) or a CI run's `firstlook-linux-x86_64` artifact, copy it to Bouchet (for example `scp firstlook-linux-x86_64.tar.gz bouchet:`), then on Bouchet:

   ```bash
   tar xzf firstlook-linux-x86_64.tar.gz
   bash firstlook/install.sh
   ```

   This puts `firstlook` and a launcher, `firstlook-gui`, in `~/.local/bin`, and adds FirstLook to the desktop's application menu. Set `PREFIX` to install elsewhere. Once there is a release, `bash install.sh --download` on a login node fetches it directly (compute nodes may have no internet access).
2. Start a remote desktop session from Open OnDemand. YCRC's Open OnDemand documentation gives the portal's address and the name of its desktop app.
3. In the desktop's terminal: `~/.local/bin/firstlook-gui ~/project_pi_PI_NETID/run1.nc` (or pick FirstLook from the menu).

`firstlook-gui` draws with OpenGL, which works without a GPU through Mesa's software renderer: 3-D volumes are slower than on a laptop, but maps and line plots are fine. On a GPU node, `WGPU_BACKEND=vulkan firstlook-gui` uses the GPU instead. If the window does not open, run `firstlook-gui` from a terminal and report the last lines it prints.

### In a web browser

The desktop app above is the fastest way to work. When you cannot install it, FirstLook can also run in your laptop's web browser while the data stays on Bouchet. You need FirstLook on Bouchet (step 1 of [the desktop app on Bouchet](#the-desktop-app-on-bouchet)) and a browser with WebGPU or WebGL 2.

1. On a Bouchet login node, start a server for the files or directories you want to look at. Nothing else can be opened through it.

   ```bash
   bash ~/firstlook/serve.sh ~/project_pi_PI_NETID/run1
   ```

   `serve.sh` (in the Linux tarball, or [`scripts/bouchet/serve.sh`](scripts/bouchet/serve.sh)) submits a Slurm job on `devel` (2 hours, 4 CPUs, 16 GB by default; see `--help` for `--time`, `--cpus`, `--mem`, `--partition` and `--account`). It waits for the job to start, then prints two things.
2. On your laptop, run the `ssh -N -L 8765:… -J bouchet …` command it printed, in PowerShell or a terminal, and leave it running. It forwards a port on your laptop to the server on the compute node. Duo asks as usual.
3. Open the `http://127.0.0.1:8765/…/` address it printed. The long part is the access token: don't share it. The files you served appear under **Files on the server** in the Data panel.
4. When you are done: `scancel JOBID` (it also ends at its time limit), and Ctrl+C the ssh command.

The server listens only on 127.0.0.1 of the compute node, so the tunnel has to end on that node (`ssh -J`). That needs Bouchet to accept SSH into a node while your job runs there, which many Slurm clusters allow but which has not been confirmed for Bouchet. If the command is refused, use `serve.sh --node-port`. The server then listens on the node's cluster address, and the tunnel goes through the login node. Other cluster users could reach that port, but without the token they get nothing. `serve.sh --login` serves from the login node for quick looks at small files.

On any machine, `firstlook serve PATHS` does the same by hand. It prints the address, and `ssh -N -L PORT:127.0.0.1:PORT HOST` makes it reachable from elsewhere. `--bind ADDRESS` listens on another address (it warns that the token is then the only protection), `--port` picks the port, and `--info-file` writes the address to a file only you can read.

## Development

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

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for how data flows from a file to the screen.

```bash
cargo test --workspace                  # unit and integration tests
scripts/fetch_samples.sh                # optional: public samples (NCEP, RASM, ROMS) for extra tests
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all
```

### The browser front end

`crates/web` is the browser entry point: the same app crate, compiled to `wasm32-unknown-unknown`. [`scripts/web/build.sh`](scripts/web/build.sh) builds the bundle into `dist/web`. It needs `rustup target add wasm32-unknown-unknown` and `wasm-bindgen-cli` of the version in `Cargo.lock`; the script prints the install command. `firstlook serve --web-dir dist/web` serves it from there. Release builds compile it in (`FIRSTLOOK_WEB_DIST=$PWD/dist/web cargo build --release -p firstlook`), and without either, `firstlook serve` says how to get it. [`scripts/web/smoke.js`](scripts/web/smoke.js) loads a served page in headless Chromium and checks that the app connects and opens the served file; CI runs it against the portable Linux build.

### Benchmarks

`firstlook-bench` writes synthetic chunked, compressed NetCDF-4 files (about 6 GB uncompressed; `--scale 2` doubles that) and measures them the way the app reads data. It reports open time (cold and warm OS cache), the time to a screen-sized overview, a time step, a full-resolution window, a point time series and an area mean, and the GPU frame time while panning. `--latency-ms`/`--mbps` emulate a remote link per tile request, and `--agent` adds the same requests through the real agent over a simulated link of that latency and bandwidth.

```bash
cargo run --release -p firstlook-bench -- gen --dir bench-data
cargo run --release -p firstlook-bench -- run --dir bench-data
cargo build --release -p firstlook   # the agent for --agent
cargo run --release -p firstlook-bench -- run --dir bench-data --latency-ms 40 --mbps 100 --agent
```

To try remote mode without a cluster, run `sudo scripts/dev/local-sshd.sh /tmp/firstlook-sshd` in a disposable Linux container or VM (it creates a user). It starts an sshd on 127.0.0.1:2222 that asks for a key and a Duo-style second factor, has a fake `srun`, and writes an SSH config with the host `testcluster` to the given directory. `cargo test -p firstlook --test ssh` uses it when `FIRSTLOOK_SSH_TEST=1`.

See [docs/BENCHMARKS.md](docs/BENCHMARKS.md) for results.

CI (GitHub Actions) builds and tests on Linux and Windows, runs remote mode end to end over real SSH against the local sshd, checks formatting and clippy (also for `wasm32`), builds the browser bundle and the portable Linux binary with it inside, loads that binary's `firstlook serve` page in headless Chrome, builds the Windows installer, and attaches release binaries to `v*` tags.

## Roadmap

1. ✅ Workspace, NetCDF/HDF5 reading with CF decoding, variable browser, heatmap with hover readout
2. ✅ Lazy chunked I/O with a bounded LRU cache, multi-resolution downsampling, a benchmark suite with multi-GB synthetic files, line plots with point picking, and **multi-panel views**: several plots of different data in one window (for example a heatmap with line plots beside it), in freely tiled panels (split, resize and drag, like an IDE), with time/level steps linked by default and cursor, pan/zoom and color-limit links available per panel
3. ✅ Protocol crate, `firstlook agent`, and remote mode over SSH (connect dialog, Slurm launch, Duo/2FA, binary upload, remote file browser, automatic reconnect), and parallel chunk decompression
4. ✅ **Analysis**: anomaly, differences, unit conversion, and **nth-order spatial and temporal derivatives (including mixed partials), gradient, divergence, vertical vorticity and full 3-D curl, in physical units on the sphere** (finite differences by default, spectral where valid; see [docs/DERIVATIVES.md](docs/DERIVATIVES.md)), computed on the agent for remote data
5. ✅ Globe and map projections, coastlines, more than 200 colormaps, animation with remote prefetch
6. ✅ Volume rendering, surfaces, point clouds, overlays
7. ✅ Curvilinear and unstructured grids (UGRID, MPAS, ICON, cubed-sphere), including derivatives on them
8. ✅ Export (PNG/JPEG/WebP/SVG/PDF of single plots and whole multi-panel views, MP4/GIF, CSV/NetCDF), view links, Windows installer, Linux build for Bouchet
9. ✅ WASM front end and `firstlook serve` with token auth and a Bouchet tunnel script
10. ✅ Figure mode: panels on a page at print size (grid and insets), formatting, shared colorbars, panel letters, text and arrows, style presets, figure files, and vector PDF/SVG or high-dpi PNG/TIFF export
11. ✅ Python export of figures: a commented matplotlib (and cartopy) script that rebuilds the figure, with a NetCDF file of exactly the data each panel shows next to it (3-D panels embedded as high-resolution images)

## License

Dual-licensed under [Apache-2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your option. Bundled libraries and colormaps keep their own licenses, listed in [NOTICE](NOTICE) and in the app's About dialog.
