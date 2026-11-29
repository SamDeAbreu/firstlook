#!/usr/bin/env bash
# Builds FirstLook.app from a compiled binary, on macOS.
#
# Usage: packaging/macos/make-app.sh BINARY VERSION OUT_DIR [LINUX_AGENT]
#
#   BINARY       target/release/firstlook (built on this Mac)
#   VERSION      e.g. 0.1.0
#   OUT_DIR      where FirstLook.app and the zip are written
#   LINUX_AGENT  optional firstlook-linux-x86_64; remote mode uploads it to
#                the cluster, so it goes next to the app's executable
#
# The app is signed ad hoc (no Apple Developer ID), which Apple Silicon
# requires to run at all. Gatekeeper still asks the first time it opens.
set -euo pipefail
bin="$1"; version="$2"; out="$3"; agent="${4:-}"
here="$(cd "$(dirname "$0")" && pwd)"
root="$here/../.."

app="$out/FirstLook.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$bin" "$app/Contents/MacOS/firstlook"
chmod +x "$app/Contents/MacOS/firstlook"
if [ -n "$agent" ]; then
  cp "$agent" "$app/Contents/MacOS/firstlook-linux-x86_64"
  chmod +x "$app/Contents/MacOS/firstlook-linux-x86_64"
fi
sed "s/@VERSION@/$version/g" "$here/Info.plist" > "$app/Contents/Info.plist"

# Icon: every size iconutil expects, from the 256 px app icon.
iconset="$(mktemp -d)/FirstLook.iconset"
mkdir -p "$iconset"
for s in 16 32 128 256 512; do
  sips -z $s $s "$root/crates/app/assets/icon.png" --out "$iconset/icon_${s}x${s}.png" >/dev/null
  d=$((s * 2))
  sips -z $d $d "$root/crates/app/assets/icon.png" --out "$iconset/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$iconset" -o "$app/Contents/Resources/FirstLook.icns"

codesign --force --deep --sign - "$app"
codesign --verify --deep --strict "$app"

# ditto keeps permissions and the signature intact, unlike a plain zip.
(cd "$out" && ditto -c -k --keepParent FirstLook.app "firstlook-macos-arm64.zip")
echo "wrote $app and $out/firstlook-macos-arm64.zip"
