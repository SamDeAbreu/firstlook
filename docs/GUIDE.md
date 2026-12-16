# FirstLook user guide

Everything FirstLook does, and how. For installing it see [INSTALL.md](INSTALL.md); for working on Yale's Bouchet cluster see [BOUCHET.md](BOUCHET.md).

## Features

- **Files**: NetCDF-3 (classic, 64-bit offset, CDF5), NetCDF-4, and plain HDF5. Open them from the command line, with **File → View → Open local…** (Ctrl+O), by dragging them onto the window, by pasting a path into the top bar, or from **File → View → Recent**. You can have several files open at once.
- **Many files as one dataset**: a run split into pieces (one file per year, say) opens as one dataset. Type a pattern such as `/data/run/tas_*.nc` in the path bar (or on the command line), or use **File → View → Open folder as one dataset…** for every NetCDF/HDF5 file in a folder. The files are sorted by name and joined along their unlimited dimension, or their time dimension if none is unlimited; every other dimension must match. Times in different units (`days since 2000-01-01` in one file, `hours since 2000-01-08` in the next) are converted to the first file's units. Reads stay lazy: a map or time series touches only the files it needs. FirstLook raises its open-file limit at startup to what the system allows (on macOS up to 10240), since every file of such a dataset stays open. Patterns work remotely too, inside the folders the agent serves.
- **Data tree** (left panel): groups, data variables and coordinates, with a search box that also matches attributes. The details pane lists dimensions, shape, dtype, chunk shape, compression filters, uncompressed size, and every variable and global attribute.
- **CF conventions**: `scale_factor`/`add_offset`, `_FillValue`, `missing_value`, `valid_min`/`valid_max`/`valid_range`, `_Unsigned`, and netCDF's default fill. Time decoding supports every CF calendar (`standard`/`gregorian` with the 1582 switch, `proleptic_gregorian`, `julian`, `noleap`/`365_day`, `all_leap`/`366_day`, `360_day`, `none`), plus time zones and calendar months. Coordinates are found through dimension scoping in groups. Axes are detected from `axis`, `units`, `standard_name` and `positive`, with name heuristics as a fallback. FirstLook also follows `coordinates`, `bounds`, `grid_mapping` and UGRID `mesh` attributes.
- **Heatmap**: values are uploaded once as a float texture. Normalization and colormap lookup run on the GPU, so changing limits, colormaps or scales costs nothing. Linear, log and symmetric-log scales; discrete levels; bilinear smoothing that never blends missing cells; opacity; min–max, 2–98 % robust, or manual limits; centering on zero.
- **Sensible defaults**: the most interesting variable is plotted on open. Longitude/latitude become X/Y, geographic grids keep their aspect ratio, latitude points north whatever its storage order, and time is the dimension you step through.
- **Navigation**: scroll or pinch to zoom at the pointer, drag to pan, double-click or **R** for an animated reset. **Left/Right** step time and **Up/Down** step the next dimension (such as level).
- **Hover card**: the value with units and a color swatch, plus every coordinate (decoded dates, °N/°S, °E/°W, pressure levels with units). It works in 3-D views too: on a volume or shell it reads the point the pointer would pick (the first visible one, the brightest in maximum intensity, the surface in isosurface mode), on a surface the point under the pointer, and on a point cloud the nearest point.
- **Colorbar**: a floating colorbar with editable limits. Click the bar for the colormap picker.
- **270 colormaps** sampled from their original packages: matplotlib (with ColorBrewer, viridis and turbo), cmocean, Crameri's Scientific Colour Maps, CMasher and colorcet (CET). The picker has search, a source filter and sequential/diverging/cyclic/qualitative tabs. Any map can be reversed. Sources and licenses are in [crates/render/assets/COLORMAPS.md](../crates/render/assets/COLORMAPS.md) and the About dialog.
- **Map projections and globe** for longitude/latitude grids (**Map** section, or **Globe** under Plot type):

  ![Equal Earth projection](screenshots/m5-equal-earth.png)

  - **Projections:** Plate Carrée, Mercator, Equal Earth, Mollweide, Lambert azimuthal equal-area, north and south polar stereographic, and an orthographic globe.
  - **Drawing:** the GPU inverse-projects every pixel and looks up the data cell through the grid's own coordinates, so uneven grids (Gaussian latitudes) and any longitude convention (0–360 or −180–180) line up exactly.
  - **Overlays:** Natural Earth coastlines (public domain, 1:110m and 1:50m when zoomed in) and a graticule. Coastlines also show on unprojected lon/lat maps.
  - **Navigation:** drag to pan, or to turn the globe and azimuthal views; scroll to zoom; double-click to reset. You can also set the centre longitude and latitude directly.
  - **Interaction:** hover values, point picks, area means and markers all work through the projection.
  - **Z levels on the globe:** for a field with a third dimension (levels, depth), **Z levels** under Plot type picks **One z level** (the map painted on the globe, the level chosen under Dimensions) or **All z levels (shell)**. The shell draws every z level as a layer around the Earth, from the bottom (inside, on a grey core with coastlines: the surface for the atmosphere, the sea floor for the ocean) to the top (outside). Faint coastlines on the top of the shell show which way the Earth faces (the **Coastlines** box under View turns both off). **Shell thickness** sets how deep it is, as a share of the globe's radius. The **Crop** sliders then cut it open: longitude makes a wedge, latitude takes off polar caps, and the z level range peels layers off, with solid cut faces showing the inside. The volume controls (rendering mode, opacity curve, double-click to turn around a point) work as for a volume. Switching between the two keeps the z level, the colors and the side of the Earth in view. **Spacing** sets where the levels sit in the shell: **Even** (by index), **By value** (heights or depths in proportion), or **By log of value** (pressure levels as in the atmosphere, with the thin near-surface layers closer together). **Cut a wedge** takes a 90° wedge of longitude out of the side facing you, across the date line if need be. A grid without longitude and latitude (x and y in metres or indices) works too: the shell wraps x once around and y from pole to pole, as the flat globe does, the hover card and crop sliders use the grid's own x and y, and there are no coastlines.

    ![Air temperature as a shell around the globe, with a longitude wedge kept and its cut face showing the z levels](screenshots/globe-shell.png)
- **Any grid on a globe** (**Globe** under Plot type, from a flat map that is not on longitude/latitude). A grid with a CF `grid_mapping` is placed by it: polar stereographic, Lambert conformal conic, Mercator, transverse Mercator, Lambert azimuthal equal-area and Albers equal-area (on the mapping's ellipsoid), oblique stereographic and orthographic (spherical), and rotated-pole grids (whose rotated longitude/latitude are no longer mistaken for true ones). Each cell is then drawn like a curvilinear grid's, with coastlines, in any projection. A grid with no geography (an idealized box in km, or bare indices) is stretched over the sphere instead, x around and y pole to pole, with a notice that positions there mean nothing geographically. **Heatmap** goes back to the flat grid.
- **Curvilinear and unstructured grids**, plotted automatically when a variable lives on one:

  ![A ROMS ocean grid (curvilinear) with the hover card](screenshots/m7-roms-curvilinear.png)

  | Grid | Recognised by | Examples |
  |---|---|---|
  | Curvilinear | 2-D longitude/latitude in `coordinates` | ROMS, NEMO, WRF, RASM, rotated-pole and tripolar ocean grids |
  | Cubed sphere | six square tiles of longitude/latitude (`nf × Ydim × Xdim`) | FV3, GEOS |
  | UGRID | a `mesh` topology with face–node connectivity | FESOM, ADCIRC, SCHISM, xugrid output |
  | MPAS | `lonCell`, `verticesOnCell`, `nEdgesOnCell`, … | MPAS-Atmosphere, MPAS-Ocean |
  | Cell bounds | 1-D longitude/latitude with 2-D `bounds` | ICON, CF cell-bounds files |

  - **Drawing:** every cell is drawn as its own polygon on the GPU, through any projection or the globe. Missing cells are transparent, cells crossing the antimeridian or covering a pole are handled, and cubed-sphere tiles meet without seams.
  - **Large grids:** curvilinear grids above 2 million cells are thinned for display only. Zoomed out on a mesh of 200 000 cells or more, where cells are smaller than a pixel, the map shows their means over small longitude/latitude bins; zoom in and the cells come back. Hover, picks and the area and line tools always use the cells.
  - **Interaction:** hover shows the value, position and cell indices, and outlines the cell. With the **Point** tool (the pin in the pane's tool strip), a click plots the cell's time series. The **Box** and **Polygon** tools (or Shift-drag) plot the mean over the cells whose centres are inside, weighted by cell area. The **Line** tool takes the values in the cells along the great circle between its ends, against distance in km (planet radius setting): a vertical section when the field has levels, else a line plot. Stepping, linking and animation work as on regular maps.

  ![RASM's curvilinear Arctic grid on a north polar stereographic map](screenshots/m7-rasm-polar.png)

  ![A cubed-sphere field on the globe](screenshots/m7-cubed-sphere.png)
- **Link view** (in the controls: **View** for maps and globes, the **Map** section for mesh grids, the top of a line plot's controls): panes with it on pan and zoom together. Maps follow each other by coordinates, not grid cells, so a 2° and a 0.25° grid show the same region, a 0–360° and a −180–180° longitude grid line up, and a flat longitude/latitude heatmap, a projected map and a globe all show the same place (the globe turns to face it). Where coordinates don't match (different units, or none), linked maps show the same part of their grids instead. Line plots share their x range when their x axes are the same kind (dates, which line up across files and calendars, or numbers in the same units). A double-click (or **Reset view**) fits every linked pane. Changing projection or plot type leaves the other panes where they are. Turning Link view on takes the view of the panes already linked. Steps (time) link separately, with the link button in the tab bar. Figure panels never follow.
- **Overlays**: up to four more variables of the same grid drawn over a map or globe. Add them from the **Overlays** section or a variable's context menu. Each has its own colormap, opacity and limits. Missing values stay transparent, so a land-only or ice-only field shows the base layer around it. The hover card lists every layer's value.

  ![An overlay of eastward wind over temperature](screenshots/m6-overlay.png)
- **Vectors** (wind, currents): arrows or streamlines from an eastward/northward pair, drawn over a map or globe in every projection. The **Vectors** section suggests a pair, by CF `standard_name` (`eastward_wind`/`northward_wind`, `eastward_sea_water_velocity`…) or by name (`u`/`v`, `uas`/`vas`, `U`/`V`); the **East (u)** and **North (v)** boxes pick any other two variables of the grid. Arrows follow the projection (on a globe they bend with the parallels and meridians) and keep their speed as their length. **Spacing** sets the distance between arrows on screen (in page points on a figure panel, so the page and its export match) and **Length** scales them; a key in the lower left shows the reference speed (the 90th percentile of the field). **Style → Streamlines** draws lines along the flow instead, evenly spaced (**Spacing** apart, started from a grid and stopped at half that from another line, after Jobard and Lefer), with heads showing the direction and widths growing with the speed. They are traced on screen through the projection, so they follow it on globes too, and are traced again as you pan, zoom or step. Arrows are drawn on 2-D maps and globes, not on 3-D views.
- **Plot type** offers every type from any pane (Heatmap, Line, Globe, Volume, Surface, Points); a type the variable can't take is greyed out, and hovering it says why.
- **3-D views** (Plot type **Volume**, **Surface** or **Points**; drag to orbit, scroll to zoom). **Double-click a point** on the data to orbit and zoom around it: the first point the ray makes visible in volume rendering, the brightest (or darkest) one in intensity modes, the surface under the pointer, or the nearest point of a cloud. **View → Turn around** shows that point in data coordinates (longitude, latitude, level…) and takes typed values; **Centre** and **Reset camera** go back. **Fly through** the focused 3-D pane with W/S (forward and back along the view), A/D (sideways) and Q/E (down and up), Shift for three times faster. Right-drag (or Alt-drag) looks around from where you are, and a plain drag still orbits. **Link view** (View section of the controls) shares the camera between the 3-D panes that have it on: the same angle, zoom and the point turned around, matched in data coordinates. With two variables on the same grid, they then show exactly the same view, whether you orbit, zoom or fly. Steps (time) link as before, with the link button in the tab bar. Axes in the bottom-left corner turn with the camera and show which way is east, north and up, named after the data's dimensions, so several 3-D panes can be compared at a glance.
  - **Volume** for fields with a third dimension (depth, level). Modes:
    - direct volume rendering, with an opacity curve you drag (presets for high values, low values, both ends and more);
    - maximum, minimum and average intensity projections;
    - **Isosurface**: the surface where the field crosses a **Value** (typed or dragged), lit and shaded by the field's color at that value. Cut faces of a crop are capped where the field is above the value, so a solid shows as one.
    The vertical axis can be scaled, and depth and pressure axes are drawn pointing down. **Keep aspect ratio** sizes the box by the true extents of its axes (degrees as distances on the Earth, metres or km on the vertical); thin layers like the ocean then look as flat as they are, and the vertical scale goes up to 10000× to lift them.
  - **Surface**: the slice as a lit 3-D surface, with height and color from the value.
  - **Points**: values placed by longitude/latitude and depth (or time) variables of the same shape, such as Argo or other point data. Use the context menu → **Open as a point cloud**, or the Points plot type.
  - **Crop**: limit the box along each axis (shown in coordinate values). One-click buttons crop to the middle level or a middle section. **Keep inside** shows the box within the sliders; **Cut out** removes it instead, and **Cut a corner** (on a shell, **Cut a wedge**) cuts out the part nearest you to show the inside. The cut faces of a volume can be drawn as solid cross-sections. **Open as a heatmap** turns the cropped plane (a level, a north–south or an east–west section) into a map pane.
  - **Sizes**: data is read once per view and downsampled to fit the GPU (512² surfaces, up to 256³ volume voxels, 2 million points).
  - **Loading time steps**: a volume step is read whole (every chunk under it is decompressed), so each one takes a moment on large files. FirstLook keeps that wait out of the way, for volumes and for unstructured meshes (which also read a whole plane per step):
    - Once a step is shown, the next two time steps (and the one before) are read in the background. While playing, it reads ahead 8 steps (24 for remote data), within the 3-D memory in **Cache**.
    - When a file's chunks hold several time steps, one read keeps all of them, because decompressing the chunk once costs the same as for one step.
    - Stepping past a read cancels it.
    - Remote volumes arrive as 16-bit values over their own range, about half the bytes. That is the precision the GPU keeps anyway. Maps and meshes stay exact, because their hover readouts show the values.
    - Maps need none of this: they read the visible tiles from chunk-shaped blocks that stay in the block cache, read the next step's tiles ahead, and while playing read further ahead. Every plot type shares the faster chunk decoding.
    - Files chunked for time series (for example 365 × 1 × 10 × 10) make every volume step decompress far more than it shows. Rechunking them once speeds up maps and volumes alike, for example `nccopy -c time/1,lat/256,lon/256 in.nc out.nc`.
  - **Stepping**: 3-D views step and animate through the remaining dimensions like maps.

  ![Float observations as a point cloud](screenshots/m6-points.png)
- **Animation**: **Play** (or Space) in the bottom bar steps through time (or the next dimension) at a chosen speed, with optional looping. Linked panes follow. Playback is buffered:
  - Upcoming steps are prefetched: 8 for local files and 24 for remote files, limited to what fits in memory.
  - A step is shown only once it is fully loaded. Until then the bar says "buffering", so frames never appear half-drawn.
- **Map tools** (a strip in each map's corner):

  ![A polygon mean over North America and its time series](screenshots/fb-polygon-mean.png)

  - **Pan** (default): drag to move, scroll to zoom. Right or middle drag pans with every tool.
  - **Point** (the pin): click a point for its time series. Dragging still moves the map.
  - **Box** and **polygon means**: drag a box, or click the corners of a polygon and double-click. The area-weighted mean over time opens beside the map. Shift+drag draws a box with any tool.
  - **Line**: drag across the map for the values along it, sampled bilinearly against distance in km. For a field with levels you get a vertical section (distance × depth or pressure) that steps and animates like any map. Sections are derived variables, so they are computed on the cluster for remote files. Closing a section's pane takes its line off the map.

    ![A vertical temperature section along a drawn line](screenshots/fb-section.png)
  - **Pen**: draw annotations (circle, box, line, polygon, point, text).
  - **Right-click a point** to plot along any dimension through it: the time series, a vertical profile, or the row or column through it.
- **Annotations** are shapes in data coordinates (for example longitude and latitude), drawn on every map, globe, mesh and 3-D view, with an optional vertical position (depth, level) for 3-D views. Add them with the pen or from the **Annotations** section of the controls, then edit their numbers, color and width, hide or delete them.

  ![A circle annotation at the surface of a 3-D temperature volume](screenshots/fb-annotation-volume.png)
- **More room for plots**: hide the Data panel (Ctrl+B) or the controls (Ctrl+Alt+B) with the buttons at the top right, drag the panels narrower or wider, and maximize a pane with the button in its tab bar (Ctrl+M; Esc restores).
- **Several plots in one window**: panes tile freely. Split a pane right or below, drag a pane by its tab to move it beside, above or into another pane (as a tab), resize by dragging the gaps, and close it with its × button. Right-click a variable in the Data panel to open it in a new pane or add it to a line plot. A new pane opens at the time step the current pane shows (in a figure, the selected panel's).
- **Linked panes**: stepping time or level in one pane steps every linked pane. Panes match dimensions by name or kind and translate by coordinate value, so a daily file and an hourly file stay on the same date. The chain button in each pane's tab bar links or unlinks it. **Linked pointer**: while you hover one linked pane, every other pane linked to it (by the chain button or by **Link view**) marks the same place with a crosshair and shows its own value there. Maps, globes and mesh grids match by longitude and latitude (other grids by coordinate values, or the same part of the grid where units differ); line plots mark the same x (the same date on time axes) with each series' value. 3-D views mark it too: at the same level when it is known (hovering another 3-D view, or a map showing one level, such as depth 5 m), with the value there; otherwise a vertical line through the whole column. Hovering a 3-D view marks the other panes where the pointer meets the data. A place outside a pane's grid or on the far side of a globe is not marked.
- **Line plots**: any number of series on one axis, with time series from different files lined up by date. With the **Point** tool (the pin in the map's tool strip), click a map to plot the time series at that point; draw a box or polygon for an area mean (weighted by cos(latitude) on lon/lat grids). Markers on the map match the series colors. Hover shows every series' value at that date. On a linked time series a line marks the time the linked panes show; click the plot or drag that line to move them to another date. Scroll zooms, drag pans, double-click resets. **Swap axes** (in the plot's controls) puts the coordinate on the vertical axis, for vertical profiles; **Legend** there hides or shows the series names. On the map, **Show slice lines and markers** (under **View**) hides or shows where the series, area means and sections were taken. The **Axes** controls also take typed limits: numbers, or dates on a time axis (`2023-01-25 06:00`); a first value above the second flips the axis. Flat maps take typed longitude/latitude (or x/y) limits under **View**. Long series are drawn as a per-pixel min/max envelope. 1-D variables plot as profiles with sliders for their other dimensions.
- **Lazy, multi-resolution reading**: a map never reads a whole variable. It asks for 256×256 tiles of the plane it shows, at the level whose cells match the screen's pixels: a coarse overview first (instant), then finer tiles for what is on screen as you zoom, then the neighbours and the next time step (and the one before) in the background. Zoomed in, a step reads only what is on screen first, and the rest of the overview afterwards; the colors keep the previous step's range until it is in, and stay put while playing. Tiles are built from chunk-aligned blocks, decoded once into a bounded LRU cache (1 GB by default; **Cache** in the top bar, or `--cache-mb`; finished tiles get a third of that again, which sets how far playback reads ahead), so each compressed chunk is decompressed once however many tiles and zoom levels use it. While a new step loads, the previous one stays on screen. Overviews of local files are also kept on disk (lossless, at most 2 GB, in `~/.cache/firstlook` or the system's cache folder; `FIRSTLOOK_CACHE_DIR` moves it, `FIRSTLOOK_DISK_CACHE_MB` sets the limit, `FIRSTLOOK_NO_DISK_CACHE=1` turns it off), so reopening a huge file or going back to a step shows its overview at once. Derived variables' overviews are kept as well, under their definition: editing one, or changing the planet radius, computes it afresh. A file that changes is read again. A coarser overview (a smaller pane, the globe) is merged from finer tiles already loaded.
- **Parallel decompression**: for compressed NetCDF-4 and HDF5 files (deflate, zstd, shuffle, fletcher32), FirstLook asks HDF5 where each chunk is, then reads and inflates the chunks on all cores. netCDF-C and HDF5 are single-threaded behind a global lock, so this makes big compressed planes about 3× faster to show on a 4-core machine. Other filters fall back to netCDF-C, with identical results.
- **Remote mode** (the **Remote** button in the top bar):
  - Pick a host from `~/.ssh/config` (with `ProxyJump`, `IdentityFile`, `User`, `Port`) or type `user@host`. One SSH connection carries everything. It authenticates with your SSH agent (OpenSSH agent or Pageant on Windows), key files (OpenSSH or PuTTY `.ppk`, passphrases asked in the app), then keyboard-interactive (Duo, with a **Send Duo Push** button) or a password. Host keys are checked against `~/.ssh/known_hosts`, and new hosts are confirmed in the app.
  - The agent runs on a compute node: FirstLook starts a Slurm job (`srun`, partition, time, memory, CPUs, account), attaches to a job you already have (`srun --jobid=N --overlap`), or, for quick looks, runs on the login node. Queue position and the reason a job is waiting are shown while it starts.
  - If the cluster has no FirstLook, or an older version, the app offers to upload its Linux build to `~/.local/bin` (no root needed). Client and agent check each other's protocol version.
  - A remote file browser opens on your home directory. Remote files carry a host badge in the Data panel. Open `ssh://host/path/file.nc` from the path bar, or reopen from **File → View → Recent**.
  - Only tiles and series cross the network, compressed: zstd on byte-shuffled floats, and coarse overview tiles (means of several cells) as 16-bit values over each tile's own range, several times smaller. The hover readout there is labelled as a mean; zoom in to full resolution for exact values. The agent builds tiles with its own block cache next to the data, and the data is never copied to your machine.
  - The bottom bar shows what the connection is doing (logging in, waiting in the Slurm queue, installing, reconnecting, or why it failed), then the host and round-trip time once connected; the **Remote** menu shows the compute node and Slurm job. The app pings every 5 s and reconnects automatically (with backoff) after a dropped connection or a restarted job. Open files re-attach, and a job that hit its time limit or was preempted is reported as such.
- **Derived variables** (right-click a variable → **Derive from …**, or **+ Derive** at the top of the Data panel):

  ![The Derive dialog](screenshots/m4-derive-dialog.png)

  The dialog is one formula box, starting from the variable you derived from. What a formula can do:

  | Kind | Examples |
  |---|---|
  | Arithmetic and logic | `+ - * / % **`, comparisons, `and`/`or`/`not`, `where`, elementwise maths, variables from other open files |
  | Derivatives | `ddx(t)`, `ddy(t)`, `ddz`, `ddt`; nth-order and mixed partials: `d(t, lon, 2)`, `d(d(u, x), time)` |
  | Vector calculus | `gradmag(t)`, `laplacian(t)`, `div(u, v)`, `vort(u, v)`, any component of `curl(u, v, w, z)` |
  | Statistics | `mean(tas, time)`, over a base period `mean(tas, time, "1991", "2020")`; `anom(tas, time)` |
  | Comparisons | `tas - "run2.nc":tas` (another open file, another run) |
  | Unit conversions | `tas - 273.15` with **Units** `degC`, `psl / 100` with `hPa`, `pr * 86400` with `mm day-1` |

  - **Expressions.** Write one formula, or several lines where each `name = …` defines a value used further down and the last line is the result:

    ```
    adv = -(u * ddx(t) + v * ddy(t))   # temperature advection
    where(lat > 0, adv, -adv)
    ```

    Variables are written by name (`` `odd name` `` in backticks), variables of another open file as `"path/to/run2.nc":tas` (a relative path is relative to the folder of the file the variable is defined on, so `"run2.nc":tas` reads a file next to it). `**` is power (`^` is refused, so it is not mistaken for xor). A line continues inside brackets or after a trailing operator, and `#` starts a comment. The dialog checks the formula as you type and shows the result's dimensions and units, or points at the problem. **Insert a variable** and **Insert a function** put names at the cursor, and **Functions** lists them all:
    - elementwise: `sqrt abs exp log log10 log2 sign round floor ceil`, `sin cos tan asin acos atan sinh cosh tanh` (taken as degrees when the units say degrees), `atan2 hypot minimum maximum clip where fillnan isnan rad deg`;
    - calculus: `ddx ddy` (eastward/northward in metres on the sphere and on meshes), `ddz ddt`, `d(f, dim, n)`, `gradmag laplacian div vort curl`;
    - reductions: `mean sum std var median min max integrate` along a dimension, optionally over a coordinate range: `mean(tas, time, "1991", "2020")`. On longitude a range runs eastward from the first bound to the second and may cross the grid's seam: `mean(sst, lon, 350, 10)` is the 20° around 0°. Means and reductions read the reduced dimension in pieces of at most 64 MB, so a long hourly record fits in memory; a median needs every value of a point and is taken over parts of the map of up to 256 MB each. The reduced dimension is dropped and broadcast back, so `tas - mean(tas, time)` is the anomaly (also written `anom(tas, time)`).

    Dimensions are matched by name. When the inputs sit on different grids (another resolution, other times, another run's levels), the dialog says which dimensions differ and asks how to line each one up: interpolate linearly, take the nearest point, or match by index. Nothing is regridded until you tick **Line them up as chosen**. The result is on the grid of the first variable from this file with the most dimensions. Units are worked out from the inputs (and can be overridden under **Units**).
  - **Accuracy.** When the formula has a derivative (`ddx`, `ddy`, `ddz`, `ddt`, `d`, `gradmag`, `laplacian`, `div`, `vort`, `curl`), an **Accuracy** row appears: **2nd order** (the default) or **4th order** finite differences, for every derivative in the formula.
  - **Dimensions.** Next to it, four drop-downs say which dimension **x**, **y**, **z** and **t** are, for `ddx`, `ddy`, `ddz`, `ddt`, `d(f, x)` and the vector operators (`gradmag`, `laplacian`, `div`, `vort`, `curl`). **Auto** (the default, showing what it picked) guesses from the axis kind (longitude, latitude, `axis = "Z"`, time), then the dimension's name (`x`, `lon`, `nx`, `xc`, `lev`, `depth`, `time`, …), then the last and second-last dimensions, and never picks a dimension with one point. **None** leaves a direction out. A direction with no dimension, or one point, is left out of `gradmag`, `laplacian`, `div` and `vort`: on a (z, y, x) slab whose y has one point, `gradmag(f)` is |∂f/∂x|, `laplacian(f)` is ∂²f/∂x² and `div(u, w)` is ∂u/∂x, while `ddy(f)` says y has no dimension with more than one point. To work in the x–z plane instead, choose **z** for y: then `ddy` is ∂/∂z, `laplacian(f)` is ∂²f/∂x² + ∂²f/∂z² and `vort(u, w)` is ∂w/∂x − ∂u/∂z. The choice is kept with each derived variable (sessions, view links, the agent and Copy as Python use it), and the dialog starts from the file's latest choice. A chosen dimension wins over one named like the letter: with x set to `z`, `d(f, x)` is along `z`.
  - **Names.** **Name** can be left empty: a one-line formula names itself (`ddx(uas)` becomes `ddx_uas`, `tas - 273.15` becomes `tas_273_15`), and anything longer is `expr`. A name already in the file gets a number.
  - **On curvilinear and unstructured grids** the gradient, divergence and vorticity are least-squares fits over each cell's neighbours (second-order accurate, valid at the poles). Index "derivatives" along `nCells` or `xi_rho` are refused, because they have no meaning.
  - **Units and geometry.** Results are in physical units on the sphere: per metre with the spherical metric terms, and per day or per hour along time, counted in the file's calendar. Units are worked out from the inputs, so vorticity from winds in m s⁻¹ is in s⁻¹.
  - **Planet radius.** Along longitude and latitude, distances use a sphere of the Earth's radius (6371.229 km) by default. For another planet, or an idealized run on a smaller sphere, set **Planet radius** in the right panel of any globe pane of the file (it appears when Globe is selected; **Earth** goes back). It applies to all of that file's derived variables, in every pane, including flat maps of them: derivatives, divergence, vorticity, curl, integrals and section distances along longitude and latitude, and mesh operators. Panes showing them are read again, sessions keep the value, and Copy as Python uses it. Grids in x and y (metres or other units) do not use it.
  - **Method.** Finite differences use the true grid spacing and step around missing values and edges. See [docs/DERIVATIVES.md](DERIVATIVES.md).
  - **Vector components** are paired automatically from `standard_name` (`eastward_wind`/`northward_wind`, …) or names (`u`/`v`, `u10`/`v10`, `uo`/`vo`).
  - **Behaves like a stored variable.** A derived variable appears in the Data panel with a ∂ mark and can be mapped, picked, averaged, linked and derived again. It is computed block by block as you look, so it works on multi-GB files. For remote files it is computed on the cluster.
  - **Plots.** Signed results open in a new pane with a diverging colormap centred on zero.
  - **Editing.** Right-click a derived variable → **Edit …** (or **Edit…** next to its name in the details) opens the dialog on its definition. **Apply** recomputes it under the same name, and the variables defined after it are recomputed too, so those built from it follow the change. Panes showing any of them redraw with their settings (colormap, limits, projection, step) kept. A variable cannot use itself or one defined after it. If the new definition fails, or something built from it cannot follow, nothing changes and the dialog says why. Renaming works when nothing else uses the variable. Sections change by drawing their line again.
  - **Saving into the file.** Right-click a derived variable → **Save into file…** (or **Save into file…** in its details) computes all of it, every time step and level, and adds it to the file it comes from as an ordinary stored variable. The dialog asks for its name (the derived variable's own by default), shows the file and the size (32-bit floats), and warns that the original file is changed. **This modifies the file:** make a backup if it matters, and close other programs that have it open (another FirstLook, Python, ncview), which may fail or read wrong values while it is written. The values are computed in pieces of at most 64 MB into a temporary file next to the data (so the disk needs room for the variable, compressed, a second time while saving), then written in: the window shows progress and **Cancel**. Cancelling while computing leaves the file as it was; once writing has started, the file keeps the variable with a `firstlook_incomplete` attribute, and values not yet written are missing. Saving again under the same name writes all of it and removes the mark (NetCDF cannot delete a variable; `ncks -x -v NAME in.nc out.nc` copies the file without it). Editing the derived variable, one it reads, or the planet radius while it is computed stops the save before anything is written. The variable is stored as 32-bit floats with NaN as the fill value, its `units` and `long_name`, its `coordinates` and `grid_mapping` when it keeps the input's grid, and a `firstlook_derivation` attribute saying how it was computed. In NetCDF-4 files it is compressed (deflate level 1 with shuffle) in chunks like its input's; in NetCDF-3 files adding a variable can rewrite the whole file, which takes long for a big one. Dimensions the file lacks are added under their names: a section's distance (with its coordinate, in km) or a mean's length-1 `time_mean`; a name the file already uses for a dimension of another length is refused. Afterwards the variable is listed as a stored one and the derived definition stays: if the stored variable took its name, the derived one is renamed `NAME_derived`, and panes showing it follow. For files on a remote machine the agent computes and writes it there. Not available for datasets of several files, plain HDF5 files, files you may not write, files open twice in FirstLook (close the other, or a difference against it, first), folders shared with `firstlook serve`, or in the browser.
- **Non-blocking**: all I/O runs on background threads. Requests nobody needs any more (after a pan, zoom or step) are cancelled, and long series reads show progress and can be cancelled.
- **Export** (**File → View → Export view…**, Ctrl+E): the focused pane or the whole view, every pane as laid out.
  - **Images**: PNG, JPEG, WebP, and vector SVG and PDF. In SVG and PDF, axes, text, lines, coastlines, colorbars and annotations are vectors, and the data itself is embedded as an image. Exports are at screen resolution, so maximize the pane (Ctrl+M) or enlarge the window for more pixels.
  - **Animations**: MP4 (H.264) or looping GIF, stepping the focused pane's time (or other) dimension over a range you choose, every n steps, at a frame rate you choose. Each frame waits until every pane has drawn that step fully. **Color limits** sets how the colorbar follows the steps: **Over all frames** (the default) reads every frame once first and uses one colorbar wide enough that each frame keeps its own 2–98 % (or min–max, per the pane's limits mode) inside it, so colors mean the same in every frame; **Each frame** gives every frame its own range (the colorbar changes); **As shown now** keeps the colorbar of the step on screen, so other steps may run past its ends. Manual limits stay as set. For a 3-D pane, **Orbit the camera** instead records one full turn around the turn-around point, in as many frames as you choose; it loops seamlessly. Frames have the pane's size on screen (the dialog shows it): maximize the pane (Ctrl+M) or enlarge the window for more pixels. MP4 is encoded at high quality (about one bit per pixel per frame, with the quantizer capped) and keeps colors closest; GIF has 256 colors per frame.
  - **Data**: CSV or NetCDF. A map writes the plane it shows at full resolution with its coordinates and attributes, a line plot writes every series, and a mesh pane writes its cells with their centres. For cluster data, this is the only time data is copied to your computer.

  ![The Export dialog over a map](screenshots/m8-export.png)
- **Figures for papers** (**Figure** in the top bar): a second mode for composing a figure on a page at its printed size.

  ![Figure mode: three panels, a colorbar shared by two maps, panel letters](screenshots/m10-figure-editor.png)
  - **The page** is set in cm, with presets for one column (8.5 cm), 1.5 columns (11.4 cm), two columns (17.8 cm) and a 16:9 slide. A new figure is a single cell. Add rows and columns under **Grid** (sending a pane to a full figure adds a row). Lowering the row or column count deletes the panels in the rows or columns removed (Ctrl+Z brings them back). The grid has adjustable gaps and margin. Panels fill a cell or span several, and **insets** float on top, moved and resized on the page.
  - **Moving panels**: select a panel and drag the **drag to move** grip at the top of it. Dropped on another panel, the two swap places; dropped on an empty cell, it moves there.
  - **Filling it**: the page button in any pane's tab bar (View mode) sends a copy of that pane to the next free cell, with its colormap, limits, projection and zoom. Or click an empty cell and pick a variable in the Data panel. Each panel keeps its own controls (colormap, limits, projection, steps), and its zoom is kept exactly in the export.
  - **Several figures**: figures open in tabs above the toolbar. **+** (or **File → Figure → New figure**) starts one with the current style, a double-click renames a tab, and × closes it. Each tab has its own undo history. The page button in a pane's tab bar asks which figure to send the pane to, or starts a new one, and a saved figure opens in a new tab unless the current one is empty.
  - **Resizing**: hover the line between two columns or rows, or the page's right or bottom edge. It highlights with ↔ or ↕ and the panels it resizes, and dragging it resizes them. Map panels keep their extent when resized: the map keeps its shape, centred in the panel, and its extent changes only by zooming, panning or typed limits. **Fit panel to map** trims the panel's height (and the page's) so the map fills it at its width.
  - **Drawing in a figure**: select a map panel and its tool strip appears. A line gives a section, a box or polygon an area mean, and, once the panel is selected, the **Point** tool gives the time series at a point. Each lands as a new panel of the figure, with the line marked on the map.
  - **Deleting**: Delete (or Backspace) removes the selected panel, text or arrow. Switching between View and Figure clears the selection, so the Data panel never replaces a figure panel.
  - **Formatting**: each panel's title, x and y labels, colorbar label (automatic from the data until you type one), tick spacing, gridlines, colorbar (right or below, or one **shared** by several panels, which then use the same colors and limits) and legend position. Each line-plot series has its own color, legend label, width, dashes and markers, and the axes can have fixed limits. **Panel letters** are added in reading order: (a), a), a, A or (A), bold or not, outside or inside the frame. **Text and arrows** can go anywhere on the page. **Math** works in axis labels, titles, colorbar labels, legend entries and free text, between dollar signs as in matplotlib: `SST anomaly [$^\circ$C]`, `$\partial T/\partial x$ [K m$^{-1}$]`, `$\frac{\Delta T}{\Delta t}$`. Supported are sub- and superscripts, Greek letters, `\frac`, `\sqrt`, accents (`\bar`, `\hat`, `\vec`, `\dot`, `\tilde`), `\mathrm`/`\mathbf`/`\mathit`/`\text`, spacing and the common symbols (`\partial`, `\nabla`, `\cdot`, `\times`, `\pm`, `\leq`, `\approx`, `\infty`, arrows, …). FirstLook sets it itself, so no TeX installation is needed, and it stays vector in PDF and SVG.
  - **Figure style**: new figures look like matplotlib's defaults (**matplotlib default** preset): DejaVu Sans at 10 pt with 12 pt titles, 0.8 pt axes with 3.5 pt ticks pointing out, 1.5 pt lines, matplotlib's label padding and its rounded legends. **matplotlib + LaTeX** is the same in Computer Modern (CMU Serif), the look of `text.usetex`. The font can also be Sans (Liberation Sans, Arial's metrics) or Serif (Liberation Serif, Times New Roman's); every size, line width, tick length and direction, padding, colorbar width and the legend frame can be set. Other presets (paper sans or serif at 7/8 pt, compact, slides, poster) apply with one click, and your own can be saved under a name. Math in `$…$` is set in the matching math font (DejaVu, or Computer Modern for the LaTeX look).
  - **Export** (**File → Figure → Export figure…**) draws the page again at the chosen resolution, without screenshots. PDF and SVG keep text, axes, ticks, coastlines, line plots, legends, letters, text and arrows as vectors, with the fonts embedded. The gridded data, globes and 3-D views are embedded as images at the chosen dpi (600 by default). PNG and TIFF are written at that dpi and record it, so programs know their printed size. The page size is exact (17.8 cm is 17.8 cm).

    ![An exported PDF, rendered back](screenshots/m10-figure-pdf.png)
  - **Python export** (**File → Figure → Export figure…** → **Python (matplotlib)**) writes `NAME.py`, a commented matplotlib script that rebuilds the figure, and `NAME_data.nc` with exactly what each panel shows. That is map planes at full resolution over the visible extent (thinned to 2000 cells per side at most), line-plot series with their times, each panel's colormap as a 256-color table, and the coastlines. Every axes and colorbar sits where FirstLook put it, with the same fonts, sizes, padding, ticks, limits, labels (math included), legends, letters, text and arrows. With the LaTeX look the CMU Serif files (SIL Open Font License) are written to `NAME_fonts/` and registered by the script, with matplotlib's Computer Modern math (`mathtext.fontset = "cm"`), so no TeX installation is needed; a comment shows how to switch to real LaTeX (`text.usetex`). Projected maps and globes use cartopy, with the coastlines from the data file, so nothing is downloaded. Vector arrows and streamlines come along as the map's u and v (same cells as the plane): arrows as `quiver` with FirstLook's spacing, length scale and key, streamlines as `streamplot` with the same spacing and speed-dependent widths. A small `on_axes` helper samples u and v onto an even grid over the axes and, on cartopy maps, turns eastward/northward into the projection's directions (`transform_vectors`), so no scipy is needed. 3-D views and meshes are embedded as images rendered at the chosen dpi. Run it with `python NAME.py` (it needs numpy, matplotlib, xarray and netCDF4, plus cartopy and shapely for maps). It writes `NAME.pdf` and `NAME.png`, and runs anywhere, without the original files or the cluster. Zoom on projected maps is not carried over (they are shown whole).
  - **Figure files** (**File → Figure → Save figure…** / **Open figure…**): a `.firstlook-figure` file keeps the layout, every setting and the data by location, local paths or `ssh://` files on the cluster. Opening one opens the files again and rebuilds the figure, ready to change or to redo with new data. Like views, it never holds data.
- **Sessions and links** (**File → View → Share session**): save the whole session (open files, derived variables, panes and their layout, steps, colormaps, projections, annotations) as a `.firstlook` file (Ctrl+S), or copy it as a `firstlook://view/…` link to paste into a chat or a notebook. Opening either (double-click, the path bar, or `firstlook LINK`) reopens the same files, recomputes the derived variables and rebuilds the panes. Views hold file locations (local paths or `ssh://host/path`), never data, so whoever opens one needs access to the same files. FirstLook also keeps the session it had when it last closed: **Restore last session** on the start page (or in **File → View**) opens it again.
- **In a web browser** (`firstlook serve PATHS`): the same app, compiled to WebAssembly, served by FirstLook itself next to the data. Maps, globes, line plots, 3-D views and derived variables all work, computed where the files are. Only the files and directories given on the command line can be opened, the server listens on 127.0.0.1 unless told otherwise, and every request must carry the random access token in the address it prints. It needs WebGPU or WebGL 2 (any recent Chrome, Edge, Firefox or Safari). Export, views saved to files and local files are desktop-only.

  ![FirstLook in a browser, with a derived variable computed on the server](screenshots/m9-browser.png)
- **Copy as Python** (the **</>** button at the top right of a pane, beside split and link): copies a short script that reads what the focused pane shows with the netCDF4 package and plots it with matplotlib, to carry on in a notebook. It reads the same variable (in its group), the same steps of time and other dimensions, and for a flat map the part on screen. Line plots get each series: time series at a point, profiles, and box or polygon means with the same cos(latitude) weights FirstLook uses (a polygon's cells are written out). 3-D views read the whole volume. netCDF4 applies scale factors, offsets and fill values as FirstLook does, so the numbers match. Times in model calendars (noleap, 360_day, …) are plotted as decimal years unless nc-time-axis is installed. Files on a remote machine are read by their path there (run the script on that machine). Derived variables are computed in the script the way FirstLook computes them, with a small `FirstLook` class written into it. A map of a derived variable reads like this:

  ```python
  fl = FirstLook(ds, grid, time=0, acc=2)  # time = 2000-01-01: change the step here; ...
  vort_u_v = fl.at(compute_vort_u_v(fl), ("lat", "lon"))  # ...
  ```

  The object fixes the step (or steps) the pane shows, so only that slice is computed: change `time=0` to another index, give several steps as `time=(2, 3, 4, 5)` or `time=[0, 10, 20]` (gaps allowed), or a range as `time=range(10, 20)`; zoomed maps use `lon=range(a, b)` for the part on screen. `acc` is the accuracy of every derivative (2: second order; 4 or 6 use more points), and any one call can take its own, as in `fl.ddx(u, acc=4)`. `fl.read("u")` and the methods on it, `fl.ddx(u)`, `fl.ddy(u)`, `fl.ddt(u)`, `fl.d(u, "lev")`, `fl.d(u, "lev", 2)`, `fl.vort(u, v)`, `fl.div(u, v)`, `fl.laplacian(t)`, `fl.mean(t, "lon")`, and numpy arithmetic between them (lined up by dimension name), only note what to compute. `fl.at(value, dims)` (or `np.asarray(value)`, or plotting it) computes it, reading just what each step needs: a derivative's neighbours (also across nested derivatives, and around the end of a periodic longitude), every time step for a mean over time, and nothing more, so a derivative along a dimension fixed at one step needs no extra arguments. `at` returns the values at the steps set, with the dimensions in the order given; a dimension at one step is dropped and need not be listed (`fl.at(v, ("lat", "lon"))` at `time=3`), one with several steps must be. Derivatives are centred finite differences with weights for the actual grid spacing (Fornberg 1988), one-sided at the edges and next to missing values, and per metre along longitude and latitude. The metric terms on the sphere (and the radius set in FirstLook) appear only for data on longitude and latitude; scripts for x/y grids have none. Each derived variable is a short `compute_NAME(fl)` function with its formula, so writing another one means a few lines in the same style. Worked examples, on longitude/latitude and on x/y/z grids, are in [Copied Python: examples](#copied-python-examples). Line plots, which need every step, index `FirstLook(ds, grid).var(compute_NAME, dims)` like a netCDF variable, which computes just the steps indexed. The values match FirstLook's (tests check every operation). Derivatives on curvilinear or unstructured meshes and spectral derivatives are not covered yet.
- **File dialogs**: Open, Save and Export use the system's file dialog. On Linux that needs the desktop portal (`xdg-desktop-portal`) or `zenity`, which a cluster login node, a remote desktop or a minimal install may lack. FirstLook then opens its own file browser and says why at the top: type or paste a path, or go through the folders (double-click to open, **Up**, **Home**); it remembers the last folder, warns before replacing a file, and filters by the expected file types. Set `FIRSTLOOK_FILE_DIALOG=builtin` to always use it.
- Dark (default) and light themes, an About dialog with licenses and shortcuts, and `firstlook info FILE` for an `ncdump -h`-style listing.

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
| Open files | Ctrl+O, **File → View → Open local…**, drag and drop, or paste a path into the top bar and press Enter |
| Plot a variable | Click it in the Data panel |
| Zoom / pan | Scroll or pinch at the pointer / drag |
| Reset view | R or double-click (animated) |
| Step time / level | Left/Right, Home/End / Up/Down, or the bottom timeline and the sliders in **Dimensions** |
| Change colormap | Click the colorbar, or **Color → Colormap** |
| Fix color limits | Type or drag the numbers at the colorbar's ends |
| Time series at a point | **Point** tool (the pin in the map's tool strip), then click the map (a line pane opens beside it) |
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
| Every z level on the globe | **Globe**, then **Z levels → All z levels (shell)**; crop longitude, latitude or z level to cut it open; **Shell thickness** for depth |
| Fly through a 3-D view | Focus it, then W/S forward/back, A/D sideways, Q/E down/up (Shift: faster); right-drag or Alt-drag to look around |
| Pan and zoom panes together | **Link view** in each pane's controls (maps, globes, mesh grids, line plots and 3-D views) |
| Overlay another variable | Right-click it → **Add as an overlay on the focused map**, or **Overlays** in the controls |
| Play / pause an animation | Space, or the play button in the bottom bar |
| Derive a variable | Right-click it → **Derive from …**, or **+ Derive** in the Data panel for an expression such as `sqrt(u**2 + v**2)` |
| Edit a derived variable | Right-click it → **Edit …**, or **Edit…** in its details |
| Remove a derived variable | Right-click it → **Remove this derived variable** |
| Save a derived variable into its file | Right-click it → **Save into file…** (changes the file) |
| Export an image, animation or data | **File → View → Export view…** (Ctrl+E) |
| Undo / redo | Ctrl+Z / Ctrl+Shift+Z (⌘Z / ⇧⌘Z on macOS): pane layout (panes added, closed, moved, resized), plot settings and figure edits. View and Figure keep separate histories; pan, zoom, time steps and 3-D camera angles are not steps. |
| Save a session / copy a session link | **File → View → Share session → Save session…** (Ctrl+S) / **Copy session link** |
| Open a view | Double-click the `.firstlook` file, open it with Ctrl+O, or paste the link into the path bar |
| Make a figure for a paper | **Figure** in the top bar; send panes to it with the page button in their tab bars |
| Export a figure | **File → Figure → Export figure…** (PDF, SVG, PNG, TIFF at a chosen dpi, or a Python script) |
| New, open or save a figure | **File → Figure → New figure / Open figure… / Save figure…**; tabs above the figure toolbar |
| Delete a figure panel, text or arrow | Select it and press Delete (or Backspace) |
| Connect to a cluster | **Remote** in the top bar → **Connect to remote…** |
| Browse remote files | **Open remote** on the start page, **File → View → Open remote…**, or click the connection in the status bar → **Browse files** (opens by itself after connecting) |

## Copied Python: examples

A script from **Copy as Python** for a derived variable carries a small `FirstLook` class, a `grid` dict (each dimension's kind, positions and period, plus `"R"`, the planet radius, on longitude/latitude data) and a `compute_NAME(fl)` function per derived variable. The same class is there for anything else you want to compute. Three ideas cover it:

- `fl = FirstLook(ds, grid, time=3)` chooses the steps: an index (`time=3`, `time=-1` for the last), several (`time=(0, 8, 16)` or a list, gaps allowed, returned in order), or a range (`lon=range(0, 90)`). Dimensions not named are whole. `acc=4` sets the accuracy of every derivative (default 2, second order).
- `fl.read("u")` and the operations on it (`fl.ddx`, `fl.ddy`, `fl.ddz`, `fl.ddt`, `fl.d(f, "lev", order)`, `fl.vort`, `fl.div`, `fl.gradmag`, `fl.laplacian`, `fl.mean(f, "lon")`, `fl.reduce(f, "time", "max")`, numpy arithmetic and functions) only note what to compute. Values with different dimensions line up by name.
- `fl.at(value, ("lat", "lon"))` computes it, reading just what is needed (a derivative's neighbours, every step for a mean), and returns an array with the dimensions in that order. Dimensions at one step are dropped and need not be listed. Plotting the value, or `np.asarray(value)`, also computes it.

Derivatives are centred finite differences with weights for the actual spacing (Fornberg 1988), second order unless `acc` says otherwise, one-sided at the edges and next to missing values, and per metre along longitude, latitude, x, y and z (when the positions are in metres). The values match FirstLook's.

### On longitude and latitude

```python
lon, lat = ds["lon"][:], ds["lat"][:]

# 1. A map at one step: relative vorticity.
fl = FirstLook(ds, grid, time=10)
u, v = fl.read("u"), fl.read("v")
plt.pcolormesh(lon, lat, fl.at(fl.vort(u, v), ("lat", "lon")) * 1e5, cmap="RdBu_r")

# 2. Fourth order, plotted without at, with wind arrows.
fl = FirstLook(ds, grid, time=10, acc=4)
plt.pcolormesh(lon, lat, fl.gradmag(fl.read("T")) * 1e6)
s = (slice(None, None, 6), slice(None, None, 6))
plt.quiver(lon[s[1]], lat[s[0]], np.asarray(u)[s], np.asarray(v)[s])

# 3. Several steps at once: a (time, lat, lon) array.
fl = FirstLook(ds, grid, time=(0, 8, 16))
dTdt = fl.at(fl.ddt(fl.read("T")), ("time", "lat", "lon"))
for k, t in enumerate(fl.steps["time"]):
    plt.plot(lon, dTdt[k, 60] * 86400, label=f"time step {t}")

# 4. A time series at a point (lat index 60, lon index 45); ddx still gets its neighbours.
fl = FirstLook(ds, grid, lat=60, lon=45)
plt.plot(ds["time"][:], fl.at(fl.ddx(fl.read("T")), ("time",)))

# 5. Zonal means against latitude.
fl = FirstLook(ds, grid, time=10)
u = fl.read("u")
plt.plot(fl.at(fl.mean(u, "lon"), ("lat",)), lat)
plt.plot(fl.at(fl.mean(fl.ddy(u), "lon"), ("lat",)) * 1e6, lat)

# 6. A Hovmöller diagram: one latitude, every time, part of the longitudes.
fl = FirstLook(ds, grid, lat=60, lon=range(0, 90))
anom = fl.read("T") - fl.mean(fl.read("T"), "time")
plt.pcolormesh(lon[0:90], ds["time"][:], fl.at(anom, ("time", "lon")), cmap="RdBu_r")
```

![The six examples on a synthetic 1° file](screenshots/python-examples-sphere.png)

### On x, y and z

The script for an x/y/z grid has no planet radius and no cos(latitude) terms; `grid` lists the positions in metres (x is periodic here, with the domain length as its period):

```python
grid = {
    "time": ("t", ds["time"][:], None),
    "z": ("z", ds["z"][:], None),          # stretched levels are fine
    "y": ("y", ds["y"][:], None),
    "x": ("x", ds["x"][:], 6400.0),
}
x, y, z = ds["x"][:], ds["y"][:], ds["z"][:]

# 1. A horizontal slice: vertical vorticity at one height and time.
fl = FirstLook(ds, grid, time=5, z=20)
plt.pcolormesh(x, y, fl.at(fl.vort(fl.read("u"), fl.read("v")), ("y", "x")), cmap="RdBu_r")

# 2. A vertical section: N² = db/dz at one y.
fl = FirstLook(ds, grid, time=5, y=16)
plt.pcolormesh(x, z, fl.at(fl.ddz(fl.read("b")), ("z", "x")))

# 3. A horizontal-mean profile: the buoyancy flux <w b>.
fl = FirstLook(ds, grid, time=5)
wb = fl.mean(fl.mean(fl.read("w") * fl.read("b"), "x"), "y")
plt.plot(fl.at(wb, ("z",)), z)

# 4. Every time step: the largest |du/dx + dv/dy|, second and fourth order.
for acc in (2, 4):
    fl = FirstLook(ds, grid, z=range(5, 35), acc=acc)
    d = fl.at(fl.div(fl.read("u"), fl.read("v")), ("time", "z", "y", "x"))
    plt.semilogy(ds["time"][:], np.nanmax(np.abs(d), axis=(1, 2, 3)), label=f"acc={acc}")
```

![The four examples on a synthetic box](screenshots/python-examples-box.png)

More on the same box: slices with a derivative along the fixed dimension, column profiles, a vertical integral, a domain mean over time and a Hovmöller diagram.

```python
t = ds["time"][:]

# 5. Plan view: w at one height, with buoyancy contours.
fl = FirstLook(ds, grid, time=3, z=25)
plt.pcolormesh(x, y, fl.at(fl.read("w"), ("y", "x")), cmap="RdBu_r")
plt.contour(x, y, fl.at(fl.read("b"), ("y", "x")), colors="k")

# 6. An x-z section of dw/dy - dv/dz; y is fixed, and ddy still gets its neighbours.
fl = FirstLook(ds, grid, time=3, y=16)
plt.pcolormesh(x, z, fl.at(fl.ddy(fl.read("w")) - fl.ddz(fl.read("v")), ("z", "x")), cmap="PuOr_r")

# 7. N² profiles at one column, at three times.
fl = FirstLook(ds, grid, time=(0, 4, 8), y=40, x=10)
N2 = fl.at(fl.ddz(fl.read("b")), ("time", "z"))
for k, s in enumerate(fl.steps["time"]):
    plt.plot(N2[k], z, label=f"t = {t[s] / 60:.0f} min")

# 8. A column integral (trapezoids on the stretched z), as a map.
fl = FirstLook(ds, grid, time=3)
plt.pcolormesh(x, y, fl.at(fl.reduce(fl.read("w") * fl.read("b"), "z", "integral"), ("y", "x")))

# 9. Domain-mean kinetic energy at every step.
fl = FirstLook(ds, grid)
ke = 0.5 * (fl.read("u") ** 2 + fl.read("v") ** 2 + fl.read("w") ** 2)
for d in ("x", "y", "z"):
    ke = fl.mean(ke, d)
plt.plot(t / 60, fl.at(ke, ("time",)))

# 10. A Hovmöller diagram: w along x over time, at one y and height.
fl = FirstLook(ds, grid, y=16, z=20)
plt.pcolormesh(x, t / 60, fl.at(fl.read("w"), ("time", "x")), cmap="RdBu_r")
```

![Six more examples on the box](screenshots/python-examples-box-more.png)

### Good to know

- Steps are indices, not coordinate values: `lat=60` is the 61st latitude.
- `ddt` and `d` along a dimension are per unit of its positions in `grid` (convert time to seconds there for per-second rates).
- Each `fl.at`, plot or `np.asarray` computes the value again; compute once (`a = fl.at(v, ...)`) to use it twice. `np.sum`, `np.nanmax` and the like work on a value directly; indexing and `.shape` need the computed array.
- Plain arrays line up the numpy way (by the last dimensions). To use a coordinate in a formula, read it as a variable, `fl.read("y") * fl.read("b")`, and it lines up by name.
- A derivative needs the dimension it is along: a dimension averaged away (`fl.mean(u, "lon")`) has none, and `fl.ddx` of it is missing (NaN).
- Mistakes stop with a message saying what to do: a step name that is not a dimension (`levl=5`), an index out of range, a dimension missing from `grid`, a dimension with several steps left out of `at`, or `if value > 0:` on a whole field.
