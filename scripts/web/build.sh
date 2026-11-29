#!/usr/bin/env bash
# Build the browser front end that `firstlook serve` sends:
#   dist/web/{index.html, firstlook_web.js, firstlook_web_bg.wasm, icon.png}
#
# Needs the wasm32 target and wasm-bindgen-cli of the same version as the
# wasm-bindgen crate in Cargo.lock:
#   rustup target add wasm32-unknown-unknown
#   cargo install wasm-bindgen-cli --version VERSION --locked
# wasm-opt (from binaryen), if installed, makes the .wasm smaller.
#
# Then either point `firstlook serve --web-dir dist/web` at it, or build the
# app with it compiled in:
#   FIRSTLOOK_WEB_DIST=$PWD/dist/web cargo build --release -p firstlook
set -euo pipefail
cd "$(dirname "$0")/../.."
out=${1:-dist/web}
profile=${PROFILE:-release}

want=$(awk '/^name = "wasm-bindgen"$/ {getline; gsub(/version = |"/, ""); print; exit}' Cargo.lock)
have=$(wasm-bindgen --version 2>/dev/null | awk '{print $2}' || true)
if [[ "$have" != "$want" ]]; then
    echo "wasm-bindgen-cli $want is needed (found: ${have:-none}):" >&2
    echo "  cargo install wasm-bindgen-cli --version $want --locked" >&2
    exit 1
fi

flag=--release
[[ $profile == dev ]] && flag=
cargo build -p firstlook-web --target wasm32-unknown-unknown $flag
dir=$([[ $profile == dev ]] && echo debug || echo release)
rm -rf "$out"
mkdir -p "$out"
wasm-bindgen --target web --no-typescript --out-dir "$out" \
    "target/wasm32-unknown-unknown/$dir/firstlook_web.wasm"
if command -v wasm-opt >/dev/null && [[ $profile != dev ]]; then
    wasm-opt -O2 --enable-bulk-memory --enable-nontrapping-float-to-int \
        "$out/firstlook_web_bg.wasm" -o "$out/firstlook_web_bg.wasm"
fi
cp crates/web/index.html "$out/"
cp crates/app/assets/icon.png "$out/"
ls -l "$out"
