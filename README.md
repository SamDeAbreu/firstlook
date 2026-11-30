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
  <img src="docs/gallery/el-nino.webp" width="100%" alt="The 1997–98 El Niño in FirstLook: sea surface temperature anomaly on an Equal Earth map, the Niño 3.4 index with a moving time marker, and a Hovmöller diagram along the equator, all stepping through time together">
  <br><sub><b>The 1997–98 El Niño</b>, month by month: SST anomaly, the Niño 3.4 index and the equatorial Hovmöller, linked in time (NOAA ERSSTv5).</sub>
</p>

## Gallery

<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/gallery/jet-stream-globe.webp" width="100%" alt="200 hPa wind speed in January on a turning globe, showing the subtropical jet streams">
      <br><sub><b>Jet streams on a globe.</b> 200 hPa wind speed in January (ERA-Interim), with coastlines.</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/gallery/hurricane-volume.webp" width="100%" alt="Radar reflectivity of an idealized hurricane rendered as a 3-D volume, orbiting">
      <br><sub><b>Volume rendering.</b> Radar reflectivity of an idealized hurricane: eyewall and spiral rainbands.</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/gallery/turbulence.webp" width="100%" alt="Vorticity of decaying two-dimensional turbulence, animated">
      <br><sub><b>Animation.</b> Vorticity in a 384² simulation of decaying 2-D turbulence: vortices merge as it evolves.</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/gallery/hurricane-panes.webp" width="100%" alt="Three linked panes: the hurricane volume, a map at 2 km height and a vertical section through the eye">
      <br><sub><b>Linked panes.</b> The same storm as a volume, a map at 2 km and a section through the eye.</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/gallery/figure-el-nino.png" width="100%" alt="A publication figure with three lettered panels: an SST anomaly map with a colorbar, the Niño 3.4 index and a Hovmöller diagram, in Computer Modern type">
      <br><sub><b>Publication figures.</b> Figure mode lays panels out at print size and exports PDF, SVG, PNG or a matplotlib script.</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/screenshots/m7-mpas-vorticity.png" width="100%" alt="Vorticity derived on an MPAS mesh beside the exact field, on globes">
      <br><sub><b>Unstructured meshes.</b> Vorticity derived on an MPAS Voronoi mesh, beside the exact field.</sub>
    </td>
  </tr>
</table>

<sub>The hurricane and the turbulence are synthetic fields made for these examples; the El Niño and jet-stream data are real.</sub>

## Highlights

- **Instant on big files.** Opens multi-GB NetCDF-4 and HDF5 files at once and streams only what is on screen, at screen resolution.
- **Remote data, local speed.** Connects to a cluster over SSH (Duo/2FA, Slurm), runs a small agent next to the data, and sends back only what you look at. Files never leave the cluster.
- **Maps, globes and 3-D.** Eight projections and a globe, 270 colormaps, coastlines, overlays; volumes, surfaces and point clouds; curvilinear grids and unstructured meshes (UGRID, MPAS, ICON, cubed sphere); projected and rotated-pole grids placed by their grid mapping.
- **Linked panes.** Maps, time series, profiles, sections and area means side by side, stepping through time together. Click a map for its time series; drag the time marker to move every pane.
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

1. **Open a file:** **File → Open local…**, drag it onto the window, or `firstlook path/to/file.nc`.
2. **Click a variable** to map it. Click the map for a time series; the arrow keys step through time, Space plays.
3. **Explore:** pick **Globe**, **Volume** or a projection under *Plot type*, split panes from their tab bars, and **File → Share session** to save or send the whole view.
4. **On a cluster:** **File → Open remote…**, choose your host, and browse the files where they are. For Yale's Bouchet, follow [docs/BOUCHET.md](docs/BOUCHET.md).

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
