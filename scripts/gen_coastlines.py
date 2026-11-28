#!/usr/bin/env python3
"""Convert Natural Earth coastlines (public domain, naturalearthdata.com) to
the compact files in crates/render/assets/: coast_110m.bin and coast_50m.bin.

Usage: gen_coastlines.py ne_110m_coastline.geojson ne_50m_coastline.geojson
(from https://github.com/nvkelso/natural-earth-vector, geojson/).

Format (little endian): b"FLCL" u32 lines; per line: u32 points, then
points as i16 pairs (lon, lat) in hundredths of a degree.
"""
import json
import os
import struct
import sys


def convert(src, dst):
    with open(src) as f:
        gj = json.load(f)
    lines = []
    for feat in gj["features"]:
        g = feat["geometry"]
        parts = [g["coordinates"]] if g["type"] == "LineString" else g["coordinates"]
        for part in parts:
            pts = [(round(lon * 100), round(lat * 100)) for lon, lat in part]
            if len(pts) > 1:
                lines.append(pts)
    buf = bytearray(b"FLCL") + struct.pack("<I", len(lines))
    for pts in lines:
        buf += struct.pack("<I", len(pts))
        for lon, lat in pts:
            buf += struct.pack("<hh", max(-18000, min(18000, lon)), max(-9000, min(9000, lat)))
    with open(dst, "wb") as f:
        f.write(buf)
    print(f"{dst}: {len(lines)} lines, {sum(map(len, lines))} points, {len(buf)} bytes")


if __name__ == "__main__":
    here = os.path.dirname(os.path.abspath(__file__))
    out = os.path.join(here, "..", "crates", "render", "assets")
    for src in sys.argv[1:]:
        res = "110m" if "110m" in src else "50m" if "50m" in src else "10m"
        convert(src, os.path.join(out, f"coast_{res}.bin"))
