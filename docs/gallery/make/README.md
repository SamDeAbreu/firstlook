# Re-making the gallery

Everything needed to re-create the images and animations in the main README
after the UI changes. The pictures in `docs/gallery/` come from the app itself.

| Gallery file | Data | Session | Made by |
|---|---|---|---|
| `el-nino.webp` | `ersst.nc` (real) | `enso.firstlook` | `capture.sh WORK el-nino` |
| `jet-stream-globe.webp` | `eraint_uvz.nc` (real) | `jets.firstlook` | `capture.sh WORK globe` |
| `hurricane-volume.webp` | `hurricane.nc` (synthetic) | `hurricane-orbit.firstlook` | `capture.sh WORK hurricane` (the app's orbit export) |
| `turbulence.webp` | `turbulence.nc` (synthetic) | `turb.firstlook` | `capture.sh WORK turbulence` |
| `el-nino-panes.webp`, `hurricane-panes.webp` | as above | `enso.firstlook`, `hurricane.firstlook` | `capture.sh WORK stills` |
| `figure-el-nino.png` | `ersst.nc` | `enso-figure.firstlook-figure` | `capture.sh WORK figure` (you click Export) |

The MPAS screenshot in the gallery is `docs/screenshots/m7-mpas-vorticity.png`
from milestone 7.

## Files

- `prepare_data.py WORK`: downloads the real data, builds the derived files
  and generates the synthetic ones into `WORK`. Then it writes the session
  and figure files there with `WORK` filled in.
  - Real data: NOAA ERSSTv5 and ERA-Interim samples from
    [pydata/xarray-data](https://github.com/pydata/xarray-data).
  - The one step done outside FirstLook: the SST anomaly from the 1981–2010
    monthly climatology. FirstLook can subtract a mean, but not a
    month-by-month climatology.
  - Everything else is derived in FirstLook from definitions in the session
    files: the Niño 3.4 index, the equatorial section, vorticity and the
    vorticity gradient.
- `hurricane.py`, `turbulence.py`: the synthetic data. The turbulence run
  takes about 10 minutes.
- `sessions/*.in`: the exact views. They are FirstLook session and figure
  files with `@DATA@` in place of the data folder. To change what an example
  shows:
  1. Open the session, adjust it in the app and save it (**File → Share
     session → Save session…**).
  2. Copy it back here with its data folder replaced by `@DATA@`.
- `capture.sh WORK [example…]`: drives the app on a virtual display and
  encodes the results into `docs/gallery/`.

## Steps (Linux)

1. Install the tools and build the app:

   ```bash
   sudo apt-get install -y xvfb xdotool imagemagick ffmpeg
   ```

   ```bash
   pip install numpy xarray netCDF4 pillow
   ```

   ```bash
   cargo build --release
   ```

2. Prepare the data:

   ```bash
   python3 docs/gallery/make/prepare_data.py ~/firstlook-gallery
   ```

3. Make all the examples, or only some:

   ```bash
   docs/gallery/make/capture.sh ~/firstlook-gallery
   ```

   ```bash
   docs/gallery/make/capture.sh ~/firstlook-gallery hurricane stills
   ```

## When the UI changes

- Most steps use keyboard shortcuts and the session files, so they keep
  working:
  - Ctrl+B and Ctrl+Alt+B hide the side panels.
  - Ctrl+M maximizes a pane.
  - The arrow keys step through time.
  - Scrolling zooms.
- The hurricane step clicks the File menu and the Export dialog at fixed
  positions, which are marked `UI position` in `capture.sh`. If those
  controls move, take a screenshot and update the coordinates:

  ```bash
  import -window root shot.png
  ```

  Or make the orbit by hand:
  1. Open `hurricane-orbit.firstlook` and choose **File → Export view… →
     Animation → Orbit the camera**.
  2. Set 120 frames, choose MP4 and save it.
  3. Run the `ffmpeg` and `webp` lines from `hurricane()` on the file.
- In the El Niño, globe and turbulence steps, each frame is captured after
  nudging the mouse, because egui redraws only on input. On a slow machine,
  raise the `settle` delays.
- Without a GPU, the volume renders slowly. The orbit export waits for each
  frame to finish, so it stays smooth, but 120 frames take several minutes.
