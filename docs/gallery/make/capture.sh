#!/usr/bin/env bash
# Re-make the README gallery images and animations from the running app.
#
# Usage: capture.sh WORKDIR [example...]
#   WORKDIR   the folder prepare_data.py filled (data + session files)
#   example   el-nino | globe | hurricane | turbulence | figure | convection
#             (default: all of them)
#
# Runs on Linux with a virtual display: Xvfb, xdotool, ImageMagick (import),
# ffmpeg with libwebp, python3 with Pillow. Build the app first
# (cargo build --release). Set FIRSTLOOK to use another binary.
#
# The app is driven with the keyboard and mouse at fixed screen positions
# (the File menu, the Export dialog). If the UI moves, update the positions
# marked "UI position" below; take a screenshot (import -window root x.png)
# to find the new ones. Everything else comes from the session files.
set -euo pipefail

HERE=$(cd "$(dirname "$0")" && pwd)
REPO=$(cd "$HERE/../../.." && pwd)
WORK=$(cd "${1:?usage: capture.sh WORKDIR [example...]}" && pwd)
shift
EXAMPLES=${*:-el-nino globe hurricane turbulence figure convection}
APP=${FIRSTLOOK:-$REPO/target/release/firstlook}
GALLERY=$REPO/docs/gallery
FRAMES=$WORK/frames
OUT=$WORK/exports
export DISPLAY=${DISPLAY:-:99}
mkdir -p "$FRAMES" "$OUT"

pgrep -x Xvfb >/dev/null || { Xvfb "$DISPLAY" -screen 0 1920x1080x24 >/dev/null 2>&1 & sleep 2; }

# Start the app on FILE in a W×H window. The Data panel stays visible (it
# shows the derived variables); the plot controls on the right are hidden.
# FIRSTLOOK_SAVE_DIR makes Save dialogs write straight into $OUT.
start() {
  local file=$1 w=${2:-1920} h=${3:-1080}
  pkill -x firstlook 2>/dev/null || true
  sleep 0.5
  rm -f "$HOME/.local/share/firstlook/app.ron"   # no remembered layout or theme
  FIRSTLOOK_SAVE_DIR=$OUT "$APP" "$file" >"$WORK/app.log" 2>&1 &
  local win=""
  for _ in $(seq 1 40); do
    win=$(xdotool search --name FirstLook 2>/dev/null | head -1) && [ -n "$win" ] && break
    sleep 0.5
  done
  xdotool windowsize --sync "$win" "$w" "$h" windowmove "$win" 0 0
  sleep 3
  xdotool mousemove 150 600 click 1   # keyboard focus, on the Data panel
  xdotool key ctrl+alt+b              # hide the plot controls
  sleep 4
}

# egui draws only on input: nudge the mouse (over the Data panel, where it
# shows no tooltip) so the next frame is current.
settle() { xdotool mousemove 150 600; sleep "${1:-0.6}"; xdotool mousemove 152 602; sleep 0.6; }

# A click that also works while a slow frame (the volume) is drawing.
click() { xdotool mousemove "$1" "$2"; sleep 2; xdotool click 1; sleep 5; xdotool mousemove 800 "${3:-420}"; sleep 5; }

webp() {  # webp FRAMEDIR FPS FILTER QUALITY NAME
  ffmpeg -loglevel error -y -framerate "$2" -i "$1/f%03d.png" -vf "$3" \
    -c:v libwebp -lossless 0 -q:v "$4" -compression_level 6 -loop 0 "$GALLERY/$5"
  echo "wrote $GALLERY/$5"
}

fresh() { rm -rf "${FRAMES:?}/$1"; mkdir -p "$FRAMES/$1"; echo "$FRAMES/$1"; }

# The 1997-98 El Niño: 30 months, January 1997 on, through the linked panes.
el_nino() {
  local d; d=$(fresh enso)
  start "$WORK/enso.firstlook"
  xdotool mousemove 850 370; for _ in 1 2 3; do xdotool click 4; sleep 0.3; done  # zoom the map in
  sleep 2; xdotool mousemove 150 600 click 1
  for _ in $(seq 1 11); do xdotool key Left; sleep 0.2; done   # December 1997 → January 1997
  sleep 4
  for i in $(seq 0 29); do
    settle 0.8
    import -window root -crop 1920x1080+0+0 "$(printf "$d/f%03d.png" "$i")"
    xdotool key Right
  done
  webp "$d" 4 "scale=1280:-1:flags=lanczos" 80 el-nino.webp
}

# The globes: one session per frame, each turned 5° further east, so both
# globes are at exactly the same angle in every frame. Each is opened from
# the path bar; the wait outlasts the "View opened" notice (6 s).
globe() {
  local d; d=$(fresh globe)
  python3 - "$WORK" <<'PY'
import json, sys
work = sys.argv[1]
v = json.load(open(f"{work}/jets.firstlook"))
for i in range(72):
    for p in v["panes"]:
        p["Map"]["projection"]["lon0"] = -100 + 5 * i
    json.dump(v, open(f"{work}/globe_{i:03d}.firstlook", "w"))
PY
  start "$WORK/globe_000.firstlook" 1720 1060
  for i in $(seq -f %03g 0 71); do
    xdotool mousemove 1100 17 click 1; sleep 0.2      # UI position: the path bar
    xdotool key ctrl+a; xdotool type --delay 2 "$WORK/globe_$i.firstlook"; xdotool key Return
    xdotool mousemove 150 450; sleep 6.3; xdotool mousemove 152 452; sleep 0.8
    import -window root -crop 1720x1060+0+0 "$d/f$i.png"
  done
  rm -f "$WORK"/globe_*.firstlook
  webp "$d" 12 "scale=960:-1:flags=lanczos" 70 jet-stream-globe.webp
}

# The hurricane: the app's own orbit export of the whole view (File →
# Export view → Animation → The whole view → Orbit the camera), which waits
# for every frame to be drawn.
hurricane() {
  rm -f "$OUT"/*.mp4
  start "$WORK/hurricane.firstlook" 1600 900
  sleep 10; settle 6; sleep 6
  click 163 18 700       # UI position: File
  click 185 185          # UI position: File → Export view…
  click 695 112          # UI position: Export → Animation
  click 732 152          # UI position: The whole view
  click 738 208          # UI position: Orbit the camera
  xdotool mousemove 628 236; sleep 2    # UI position: the frame count
  xdotool click --repeat 2 --delay 80 1; sleep 5
  xdotool key ctrl+a; xdotool type --delay 300 "120"; xdotool key Return; sleep 6
  click 624 285 700      # UI position: Save…
  xdotool mousemove 150 600   # off the volume, so its tooltip stays out of the frames
  echo "rendering the orbit (each frame waits until drawn; slow without a GPU)…"
  until grep -q "Exported\|Export failed" "$WORK/app.log"; do
    pgrep -x firstlook >/dev/null || { echo "the app exited"; exit 1; }
    sleep 10
  done
  sleep 3
  local d; d=$(fresh hur)
  ffmpeg -loglevel error -y -i "$(ls "$OUT"/*.mp4 | head -1)" "$d/f%03d.png"
  webp "$d" 20 "scale=960:-1:flags=lanczos" 72 hurricane-volume.webp
}

# Convection in a spherical shell: the app's orbit export of the cutaway
# globe (the focused pane), 288 frames of 1.25°, cut to a swing. About an
# hour without a GPU.
convection() {
  rm -f "$OUT"/*.mp4
  start "$WORK/convection.firstlook" 1600 900
  sleep 10; settle 6; sleep 6
  click 163 18 870       # UI position: File
  click 200 49 870       # UI position: File → View ▸
  click 400 201 870      # UI position: File → View → Export view…
  click 694 112 870      # UI position: Export → Animation
  click 740 234 870      # UI position: Orbit the camera
  xdotool mousemove 630 261; sleep 2    # UI position: the frame count
  xdotool click --repeat 2 --delay 80 1; sleep 5
  # One key at a time: slow frames make a held key repeat.
  xdotool key ctrl+a; sleep 4; xdotool key BackSpace; sleep 4
  for k in 2 8 8; do xdotool key "$k"; sleep 4; done
  click 625 312 870      # UI position: Save…
  xdotool mousemove 150 600
  echo "rendering the orbit (each frame waits until drawn; slow without a GPU)…"
  until grep -q "Exported\|Export failed" "$WORK/app.log"; do
    pgrep -x firstlook >/dev/null || { echo "the app exited"; exit 1; }
    sleep 10
  done
  sleep 3
  local all d; all=$(fresh conv-all); d=$(fresh conv)
  ffmpeg -loglevel error -y -i "$(ls "$OUT"/*.mp4 | head -1)" "$all/f%03d.png"
  # Only the swing where the cut faces you (frames 253-288 and 1-45, -45°
  # to +55°), forward then back, so it loops without a jump.
  local frames=($(seq -f %03g 253 288) $(seq -f %03g 1 45)) i=0 k
  for ((k = ${#frames[@]} - 2; k >= 1; k--)); do frames+=("${frames[$k]}"); done
  for k in "${frames[@]}"; do cp "$all/f$k.png" "$(printf "$d/f%03d.png" $i)"; i=$((i + 1)); done
  # The globe 720 wide on a 960 × 608 canvas, as wide as the others.
  webp "$d" 24 "scale=720:-1:flags=lanczos,pad=960:608:120:(608-ih)/2:color=0x0c1013" 75 mantle-convection.webp
}

# Turbulence: vorticity and the vorticity gradient FirstLook derives, two
# time steps a frame.
turbulence() {
  local d; d=$(fresh turb)
  start "$WORK/turb.firstlook" 1720 900
  sleep 3
  for i in $(seq 0 56); do
    settle 0.5
    import -window root -crop 1720x900+0+0 "$(printf "$d/f%03d.png" "$i")"
    xdotool key Right; sleep 0.1; xdotool key Right
  done
  webp "$d" 4 "select='not(mod(n\,2))',scale=960:-1:flags=lanczos" 50 turbulence.webp
}

# The publication figure: open the figure file and export it as PNG.
figure() {
  rm -f "$OUT"/*.png
  start "$WORK/enso-figure.firstlook-figure"
  sleep 3
  xdotool mousemove 163 18 click 1; sleep 2         # UI position: File
  xdotool mousemove 190 214; sleep 1; xdotool click 1; sleep 3   # UI position: Export figure…
  xdotool mousemove 950 112 click 1; sleep 1        # UI position: PNG
  xdotool mousemove 775 198 click 1                 # UI position: Save…
  echo "Waiting for the PNG in $OUT (or click File → Export figure… → PNG → Save yourself)…"
  until ls "$OUT"/*.png >/dev/null 2>&1; do sleep 2; done
  sleep 2
  python3 -c "
from PIL import Image
im = Image.open(next(__import__('glob').iglob('$OUT/*.png'))).convert('RGB')
im.resize((1600, round(im.height * 1600 / im.width)), Image.LANCZOS).save('$GALLERY/figure-el-nino.png', optimize=True)"
  echo "wrote $GALLERY/figure-el-nino.png"
}

for e in $EXAMPLES; do
  case $e in
    el-nino) el_nino ;;
    globe) globe ;;
    hurricane) hurricane ;;
    turbulence) turbulence ;;
    figure) figure ;;
    convection) convection ;;
    *) echo "unknown example: $e"; exit 1 ;;
  esac
done
pkill -x firstlook 2>/dev/null || true
