#!/usr/bin/env bash
# Download public sample NetCDF files used by the optional integration tests
# (crates/core/tests/public_samples.rs). They are not committed (7-17 MB each).
#
# Source: https://github.com/pydata/xarray-data (Apache-2.0 repository;
# NCEP/NCAR reanalysis air temperature, a RASM run and a ROMS example).
#
# Usage: scripts/fetch_samples.sh [dir]   (default: tests/samples)
set -euo pipefail
dir="${1:-$(dirname "$0")/../tests/samples}"
mkdir -p "$dir"
base="https://raw.githubusercontent.com/pydata/xarray-data/master"
for f in air_temperature.nc rasm.nc ROMS_example.nc; do
  if [ ! -s "$dir/$f" ]; then
    echo "fetching $f"
    curl -fsSL -o "$dir/$f" "$base/$f"
  fi
done
ls -la "$dir"
