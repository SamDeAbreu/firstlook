<p align="center">
  <img src="crates/app/assets/icon.png" width="96" alt="">
</p>

<h1 align="center">FirstLook</h1>

<p align="center">
  <b>A fast, GPU-rendered viewer for NetCDF and HDF5 data.</b><br>
  Maps, globes, 3-D volumes and time series of climate, ocean and simulation output,<br>
  on your laptop, or on files that stay on a remote HPC cluster.
</p>

<p align="center">
  <a href="https://github.com/SamDeAbreu/nc-dataview/actions/workflows/ci.yml"><img src="https://github.com/SamDeAbreu/nc-dataview/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <img src="https://img.shields.io/badge/platforms-Windows%20%7C%20macOS%20%7C%20Linux%20%7C%20browser-4c8eda" alt="Platforms: Windows, macOS, Linux, browser">
  <img src="https://img.shields.io/badge/license-MIT%20%2F%20Apache--2.0-blue" alt="License: MIT or Apache-2.0">
</p>

<p align="center">
  <img src="docs/gallery/el-nino.webp" width="100%" alt="The 1997–98 El Niño in FirstLook: sea surface temperature anomaly on an Equal Earth map, the Niño 3.4 index with a moving time marker, and a section along the equator over time, all stepping through time together">
</p>

**The 1997–98 El Niño, month by month.** One NetCDF file of monthly sea surface temperature anomalies (NOAA ERSSTv5, 1970–2021) open in FirstLook. Three linked panes step through time together:

- The anomaly on an Equal Earth map.
- The **Niño 3.4 index**, which FirstLook computes as the area mean over 5°S–5°N, 170°–120°W in every month. The vertical marker shows the month on screen.
- A **section along the equator**, 120°E–80°W, which FirstLook samples from the map at every month. The warm water sweeping east is El Niño.

## Gallery

Every picture below is the FirstLook window or one of its exports. The text beside each says what FirstLook did.

<table>
  <tr>
    <td width="58%"><img src="docs/gallery/jet-stream-globe.webp" width="100%" alt="Two globes turning together in FirstLook: zonal wind at 200 hPa, and the relative vorticity FirstLook derived from it"></td>
    <td>
      <b>Jet streams and vorticity on the sphere</b><br><br>
      <b>Data:</b> ERA-Interim monthly winds, <code>u</code> and <code>v</code> on three pressure levels.<br><br>
      <b>In FirstLook:</b><br>
      • Left: <code>u</code> at 200 hPa in January, on an orthographic globe with coastlines.<br>
      • Right: relative vorticity ζ = ∂v/∂x − ∂u/∂y. FirstLook <b>derived</b> it from <code>u</code> and <code>v</code> with the sphere's metric terms (<i>Derive → Vorticity</i>, 4th order). It appears as <code>∂ vorticity</code> in the Data panel.
    </td>
  </tr>
  <tr>
    <td width="58%"><img src="docs/gallery/hurricane-volume.webp" width="100%" alt="A hurricane's radar reflectivity as a turning 3-D volume in FirstLook, beside a map at 2.6 km height and a vertical slice through the eye"></td>
    <td>
      <b>A 3-D field as a volume</b><br><br>
      <b>Data:</b> radar reflectivity of an idealized hurricane, 24 hours × 36 heights × 260 × 260 (synthetic).<br><br>
      <b>In FirstLook:</b><br>
      • The <b>volume pane</b> ray-marches the 3-D grid on the GPU, through an editable opacity curve. You see the eyewall and the spiral rainbands.<br>
      • Linked panes: a map at 2.6 km height, and a vertical slice through the eye.<br>
      • The turn was recorded with <i>File → View → Export view → Animation → Orbit the camera</i>.
    </td>
  </tr>
  <tr>
    <td width="58%"><img src="docs/gallery/mantle-convection.webp" width="100%" alt="A globe with one octant cut away, swinging back and forth in FirstLook: cold sheets mark the surface, and the cut faces show hot plumes rising from the core and cold slabs sinking through the mantle"></td>
    <td>
      <b>Inside a convecting planet</b><br><br>
      <b>Data:</b> temperature in a spherical shell like Earth's mantle, 96 depths × 240 × 480, with plumes rising from the core and cold sheets sinking from the surface (synthetic).<br><br>
      <b>In FirstLook:</b><br>
      • <b>Globe → All z levels (shell)</b> draws every depth as a layer of the globe, as thick as the real mantle (<i>Shell thickness</i> 45%).<br>
      • The <b>crop</b> cuts out an octant (90° of longitude, northern half), with solid cut faces showing the inside.<br>
      • The swing is part of an orbit recorded with <i>Export view → Animation → Orbit the camera</i>.
    </td>
  </tr>
  <tr>
    <td width="58%"><img src="docs/gallery/turbulence.webp" width="100%" alt="FirstLook stepping through a turbulence simulation: vorticity, and the vorticity gradient FirstLook computed"></td>
    <td>
      <b>Analysis while you step through time</b><br><br>
      <b>Data:</b> vorticity from a 384 × 384 simulation of decaying 2-D turbulence, 115 time steps (synthetic).<br><br>
      <b>In FirstLook:</b><br>
      • Left: the vorticity ζ.<br>
      • Right: |∇ζ|, which FirstLook <b>computed</b> (<i>Derive → Gradient magnitude</i>, 4th-order finite differences). It traces the thin filaments that vortices shed as they merge.<br>
      • Both panes are linked in time and play together. Each step is computed from the frame on screen, so nothing is precomputed or saved.
    </td>
  </tr>
  <tr>
    <td width="58%"><img src="docs/gallery/figure-el-nino.png" width="100%" alt="A publication figure exported by FirstLook: three lettered panels with an SST anomaly map and colorbar, a section along the equator and the Niño 3.4 index, in Computer Modern type"></td>
    <td>
      <b>A figure for a paper</b><br><br>
      <b>In FirstLook:</b><br>
      • Panes from the El Niño view, sent to <b>Figure mode</b> and laid out on a page at print size.<br>
      • Panel letters, titles and a colorbar, in matplotlib's look with Computer Modern type.<br>
      • Exported as PNG. It also exports PDF, SVG and TIFF, or a <b>matplotlib script</b> with its data that redraws the same figure.
    </td>
  </tr>
  <tr>
    <td width="58%"><img src="docs/screenshots/m7-mpas-vorticity.png" width="100%" alt="FirstLook showing vorticity derived on an MPAS Voronoi mesh beside the exact field, on globes"></td>
    <td>
      <b>Unstructured meshes</b><br><br>
      <b>Data:</b> wind on a 40,962-cell MPAS Voronoi mesh (cells with 5–7 sides, no regular grid), holding a Rossby–Haurwitz wave, a standard test with a known vorticity (synthetic).<br><br>
      <b>In FirstLook:</b><br>
      • The mesh is drawn cell by cell on globes.<br>
      • Right: vorticity <b>derived on the mesh itself</b> from <code>u</code> and <code>v</code>.<br>
      • Left: the exact field, for comparison. At this resolution the relative RMS error is about 0.15% (<a href="docs/DERIVATIVES.md">accuracy</a>).
    </td>
  </tr>
</table>

<sub>Where the data come from, and the scripts and sessions that re-make every picture, are in <a href="docs/gallery/make/README.md">docs/gallery/make</a>. The El Niño anomalies (from a 1981–2010 monthly climatology) were prepared with xarray before opening; everything else above was computed in FirstLook.</sub>

## Highlights

- **Instant on big files.** Opens multi-GB NetCDF-4 and HDF5 files at once and streams only what is on screen, at screen resolution.
- **Remote data, local speed.** Connects to a cluster over SSH (Duo/2FA, Slurm), runs a small agent next to the data, and sends back only what you look at. Files never leave the cluster.
- **Maps, globes and 3-D.** Eight projections and a globe, 270 colormaps, coastlines, overlays; volumes, surfaces and point clouds; curvilinear grids and unstructured meshes (UGRID, MPAS, ICON, cubed sphere); projected and rotated-pole grids placed by their grid mapping.
- **Linked panes.** Maps, time series, profiles, sections and area means side by side, stepping through time together. Pick a point on a map for its time series; drag the time marker to move every pane.
- **Analysis on the fly.** Derivatives of any order, gradient, divergence, vorticity and curl on the sphere, anomalies, differences and unit conversions, computed where the data is.
- **Animation.** Buffered playback through time, exported as GIF or MP4.
- **Publication figures.** A page editor with panel letters, shared colorbars and LaTeX-style math, in matplotlib's look. Exports vector PDF/SVG, high-dpi PNG/TIFF, or a matplotlib script with its data.
- **Everywhere.** Native apps for Windows, macOS and Linux, and the same app in a browser through `firstlook serve`.

## Get FirstLook

| Platform | Download |
|---|---|
| Windows | `FirstLook-Setup-…-x86_64.exe`, an installer that needs no administrator rights |
| macOS (Apple Silicon) | `firstlook-macos-arm64.zip` with `FirstLook.app` |
| Linux | `firstlook-linux-x86_64.tar.gz`, glibc 2.28 or newer (RHEL/Rocky 8+) |

Get them from the [releases](https://github.com/SamDeAbreu/nc-dataview/releases), or from the **Artifacts** of the latest successful [CI run](https://github.com/SamDeAbreu/nc-dataview/actions/workflows/ci.yml). First-launch warnings, building from source and more are in [docs/INSTALL.md](docs/INSTALL.md).

## Quick start

1. **Open a file:** **File → View → Open local…**, drag it onto the window, or `firstlook path/to/file.nc`.
2. **Click a variable** to map it. Pick the **Point** tool (the pin in the map's corner) and click the map for a time series; the arrow keys step through time, Space plays.
3. **Explore:** pick **Globe**, **Volume** or a projection under *Plot type*, split panes from their tab bars, and **File → View → Share session** to save or send the whole view.
4. **On a cluster:** **File → View → Open remote…**, choose your host, and browse the files where they are. For Yale's Bouchet, follow [docs/BOUCHET.md](docs/BOUCHET.md).

## Documentation

| | |
|---|---|
| [User guide](docs/GUIDE.md) | Every feature, the controls and keyboard shortcuts |
| [Install](docs/INSTALL.md) | Downloads, first launch, building from source |
| [Bouchet](docs/BOUCHET.md) | Remote mode, the desktop app and the browser on Yale's cluster |
| [Derivatives](docs/DERIVATIVES.md) | How derived variables are computed, and their accuracy |
| [Architecture](docs/ARCHITECTURE.md) · [Development](docs/DEVELOPMENT.md) · [Benchmarks](docs/BENCHMARKS.md) | How it works, building and testing, performance |

## License

Dual-licensed under [Apache-2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT), at your option. FirstLook's features and design are modeled on [Octant](https://github.com/ndvis/octant). Bundled libraries, fonts and colormaps keep their own licenses, listed in [NOTICE](NOTICE) and in the app's About dialog.
