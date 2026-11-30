#!/usr/bin/env bash
# Re-make the README gallery images and animations from the running app.
#
# Usage: capture.sh WORKDIR [example...]
#   WORKDIR   the folder prepare_data.py filled (data + session files)
#   example   el-nino | globe | hurricane | turbulence | stills | figure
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
EXAMPLES=${*:-el-nino globe hurricane turbulence stills figure}
APP=${FIRSTLOOK:-$REPO/target/release/firstlook}
GALLERY=$REPO/docs/gallery
FRAMES=$WORK/frames
OUT=$WORK/exports
export DISPLAY=${DISPLAY:-:99}
mkdir -p "$FRAMES" "$OUT"

pgrep -x Xvfb >/dev/null || { Xvfb "$DISPLAY" -screen 0 1920x1080x24 >/dev/null 2>&1 & sleep 2; }

# Start the app on FILE in a W×H window with both side panels hidden.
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
  xdotool windowsize --sync "$win" "$w" "$h" windowmove "$win" 0 0 windowfocus --sync "$win"
  sleep 3
  xdotool key ctrl+b; sleep 0.3; xdotool key ctrl+alt+b   # hide Data and Controls
  sleep 4
}

# egui draws only on input: nudge the mouse so the next frame is current.
settle() { xdotool mousemove 960 3; sleep "${1:-0.4}"; xdotool mousemove 960 1; sleep 0.4; }

# A click that also works while a slow frame (the volume) is drawing.
click() { xdotool mousemove "$1" "$2"; sleep 2; xdotool click 1; sleep 4; xdotool mousemove 640 "${3:-330}"; sleep 3; }

webp() {  # webp FRAMEDIR FPS FILTER QUALITY NAME
  ffmpeg -loglevel error -y -framerate "$2" -i "$1/f%03d.png" -vf "$3" \
    -c:v libwebp -lossless 0 -q:v "$4" -compression_level 6 -loop 0 "$GALLERY/$5"
  echo "wrote $GALLERY/$5"
}

fresh() { rm -rf "${FRAMES:?}/$1"; mkdir -p "$FRAMES/$1"; echo "$FRAMES/$1"; }

# The 1997-98 El Niño: step 30 months through the linked panes.
el_nino() {
  local d; d=$(fresh enso)
  start "$WORK/enso.firstlook"
  xdotool mousemove 640 340; for _ in 1 2 3 4; do xdotool click 4; sleep 0.15; done  # zoom the map in
  xdotool mousemove 960 1
  for _ in $(seq 1 11); do xdotool key Left; sleep 0.15; done   # start 11 months earlier
  sleep 2
  for i in $(seq 0 29); do
    settle 0.8
    import -window root "$(printf "$d/f%03d.png" "$i")"
    xdotool key Right
  done
  webp "$d" 4 "scale=1280:-1:flags=lanczos" 80 el-nino.webp
}

# The jet streams on a globe: drag the globe around in small steps.
globe() {
  local d; d=$(fresh globe)
  start "$WORK/jets.firstlook"
  xdotool key ctrl+m; sleep 1    # maximize the January globe
  xdotool mousemove 960 520; for _ in 1 2 3 4 5; do xdotool click 4; sleep 0.15; done
  sleep 1.5
  for i in $(seq 0 71); do
    xdotool mousemove 800 540 mousedown 1
    for s in 1 2 3 4; do xdotool mousemove $((800 + s * 10)) 540; sleep 0.03; done
    xdotool mouseup 1
    settle 0.45
    import -window root -crop 1000x1000+460+40 "$(printf "$d/f%03d.png" "$i")"
  done
  webp "$d" 14 "scale=640:-1:flags=lanczos" 75 jet-stream-globe.webp
}

# The hurricane volume: the app's own orbit export (File → Export view →
# Animation → Orbit the camera), which waits for every frame to be drawn.
hurricane() {
  rm -f "$OUT"/*.mp4
  start "$WORK/hurricane-orbit.firstlook" 1280 800
  xdotool mousemove 600 400 mousemove 605 405; sleep 3
  click 163 18 600       # UI position: File
  click 185 185          # UI position: File → Export view…
  click 535 112          # UI position: Export → Animation
  click 576 208          # UI position: Orbit the camera
  xdotool mousemove 473 236; sleep 2    # UI position: the frame count
  xdotool click --repeat 2 --delay 80 1; sleep 3
  xdotool key ctrl+a; xdotool type --delay 200 "120"; xdotool key Return; sleep 4
  click 465 286          # UI position: Save…
  echo "rendering the orbit (each frame waits until drawn; slow without a GPU)…"
  until grep -q "Exported\|Export failed" "$WORK/app.log"; do
    pgrep -x firstlook >/dev/null || { echo "the app exited"; exit 1; }
    sleep 10
  done
  sleep 3
  local d; d=$(fresh hur)
  ffmpeg -loglevel error -y -i "$(ls "$OUT"/*.mp4 | head -1)" "$d/f%03d.png"
  webp "$d" 24 "crop=iw*0.578:ih*0.704:iw*0.211:ih*0.211,scale=780:-1:flags=lanczos" 80 hurricane-volume.webp
}

# Decaying turbulence: zoom in, then step through time two steps a frame.
turbulence() {
  local d; d=$(fresh turb)
  start "$WORK/turb.firstlook"
  xdotool mousemove 960 560; for _ in $(seq 1 8); do xdotool click 4; sleep 0.2; done
  sleep 3
  for i in $(seq 0 56); do
    settle 0.3
    import -window root -crop 1600x900+160+70 "$(printf "$d/f%03d.png" "$i")"
    xdotool key Right; sleep 0.15; xdotool key Right
  done
  webp "$d" 10 "scale=720:-1:flags=lanczos" 72 turbulence.webp
}

# Still screenshots of the multi-pane sessions.
stills() {
  start "$WORK/enso.firstlook"; sleep 3; settle 1
  import -window root "$FRAMES/el-nino-panes.png"
  start "$WORK/hurricane.firstlook"; sleep 8; settle 2; sleep 6; settle 1
  import -window root "$FRAMES/hurricane-panes.png"
  for n in el-nino-panes hurricane-panes; do
    python3 -c "from PIL import Image; Image.open('$FRAMES/$n.png').convert('RGB').resize((1600,900), Image.LANCZOS).save('$GALLERY/$n.webp', quality=90, method=6)"
    echo "wrote $GALLERY/$n.webp"
  done
}

# The publication figure: open the figure file and export it as PNG.
figure() {
  rm -f "$OUT"/*.png
  start "$WORK/enso-figure.firstlook-figure"
  echo "In the app: File → Export figure…, PNG, Save (written to $OUT)."
  echo "Waiting for a PNG in $OUT…"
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
    stills) stills ;;
    figure) figure ;;
    *) echo "unknown example: $e"; exit 1 ;;
  esac
done
pkill -x firstlook 2>/dev/null || true
