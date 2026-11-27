#!/usr/bin/env python3
"""Sample colormaps from their original packages into crates/render/assets/colormaps.bin.

Each map is sampled at 256 points as 8-bit sRGB. Format (little endian):
  b"GSCM" u16 version=1 u16 count
  per map: u8 len, name; u8 len, family; u8 len, license; u8 kind; 256*3 bytes RGB
kind: 0 sequential, 1 diverging, 2 cyclic, 3 qualitative, 4 misc

Requires: pip install matplotlib cmocean
Milestone 4 extends the list (ColorBrewer, Crameri, colorcet, CARTOColors, ...).
"""
import os
import struct

import cmocean
import matplotlib
import numpy as np

SEQ, DIV, CYC, QUAL, MISC = range(5)

MPL = "matplotlib (CC0 for viridis family; Matplotlib license otherwise)"
MAPS = [
    # name, family, license, kind, getter
    ("viridis", "matplotlib", "CC0-1.0", SEQ, lambda: matplotlib.colormaps["viridis"]),
    ("magma", "matplotlib", "CC0-1.0", SEQ, lambda: matplotlib.colormaps["magma"]),
    ("inferno", "matplotlib", "CC0-1.0", SEQ, lambda: matplotlib.colormaps["inferno"]),
    ("plasma", "matplotlib", "CC0-1.0", SEQ, lambda: matplotlib.colormaps["plasma"]),
    ("cividis", "matplotlib", "CC0-1.0", SEQ, lambda: matplotlib.colormaps["cividis"]),
    ("turbo", "Google (via matplotlib)", "Apache-2.0", MISC, lambda: matplotlib.colormaps["turbo"]),
    ("gray", "matplotlib", "Matplotlib license (PSF-based)", SEQ, lambda: matplotlib.colormaps["gray"]),
    ("RdBu", "ColorBrewer (via matplotlib)", "Apache-2.0 (ColorBrewer)", DIV, lambda: matplotlib.colormaps["RdBu"]),
    ("coolwarm", "Moreland (via matplotlib)", "Matplotlib license (PSF-based)", DIV, lambda: matplotlib.colormaps["coolwarm"]),
    ("twilight", "matplotlib", "Matplotlib license (PSF-based)", CYC, lambda: matplotlib.colormaps["twilight"]),
    ("thermal", "cmocean", "MIT", SEQ, lambda: cmocean.cm.thermal),
    ("haline", "cmocean", "MIT", SEQ, lambda: cmocean.cm.haline),
    ("deep", "cmocean", "MIT", SEQ, lambda: cmocean.cm.deep),
    ("balance", "cmocean", "MIT", DIV, lambda: cmocean.cm.balance),
    ("curl", "cmocean", "MIT", DIV, lambda: cmocean.cm.curl),
    ("phase", "cmocean", "MIT", CYC, lambda: cmocean.cm.phase),
]


def main():
    here = os.path.dirname(os.path.abspath(__file__))
    out = os.path.join(here, "..", "crates", "render", "assets", "colormaps.bin")
    buf = bytearray(b"GSCM")
    buf += struct.pack("<HH", 1, len(MAPS))
    for name, family, lic, kind, get in MAPS:
        cmap = get()
        rgba = cmap(np.linspace(0.0, 1.0, 256))
        rgb = np.clip(np.round(rgba[:, :3] * 255.0), 0, 255).astype(np.uint8)
        for s in (name, family, lic):
            b = s.encode()
            buf += struct.pack("<B", len(b)) + b
        buf += struct.pack("<B", kind)
        buf += rgb.tobytes()
    with open(out, "wb") as f:
        f.write(buf)
    print(f"wrote {len(MAPS)} colormaps, {len(buf)} bytes -> {out}")


if __name__ == "__main__":
    main()
