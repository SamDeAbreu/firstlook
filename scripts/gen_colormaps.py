#!/usr/bin/env python3
"""Sample colormaps from their original packages into crates/render/assets/colormaps.bin
and write crates/render/assets/COLORMAPS.md (sources and licenses).

Each map is sampled at 256 points as 8-bit sRGB. Format (little endian):
  b"GSCM" u16 version=1 u16 count
  per map: u8 len, name; u8 len, family; u8 len, license; u8 kind; 256*3 bytes RGB
kind: 0 sequential, 1 diverging, 2 cyclic, 3 qualitative, 4 misc

Reversed variants are not stored (the app reverses any map).

Requires: pip install matplotlib cmocean colorcet cmcrameri cmasher
"""
import os
import struct
import warnings

import matplotlib
import numpy as np

warnings.filterwarnings("ignore")

import cmasher  # noqa: E402  (registers cmr.* maps)
import cmcrameri.cm as crameri  # noqa: E402
import cmocean  # noqa: E402
import colorcet  # noqa: E402

SEQ, DIV, CYC, QUAL, MISC = range(5)

LIC_MPL = "Matplotlib license (PSF-based)"
LIC_BREWER = "Apache-2.0 (ColorBrewer, Cynthia Brewer)"
LIC_CC0 = "CC0-1.0"

MPL_KINDS = {
    SEQ: "viridis plasma inferno magma cividis Greys Purples Blues Greens Oranges Reds YlOrBr YlOrRd "
    "OrRd PuRd RdPu BuPu GnBu PuBu YlGnBu PuBuGn BuGn YlGn binary gist_yarg gist_gray gray bone pink "
    "spring summer autumn winter cool Wistia hot afmhot gist_heat copper",
    DIV: "PiYG PRGn BrBG PuOr RdGy RdBu RdYlBu RdYlGn Spectral coolwarm bwr seismic",
    CYC: "twilight twilight_shifted hsv",
    QUAL: "Pastel1 Pastel2 Paired Accent Dark2 Set1 Set2 Set3 tab10 tab20 tab20b tab20c okabe_ito",
    MISC: "flag prism ocean gist_earth terrain gist_stern gnuplot gnuplot2 CMRmap cubehelix brg "
    "gist_rainbow rainbow jet turbo nipy_spectral gist_ncar",
}
BREWER = set(
    "Greys Purples Blues Greens Oranges Reds YlOrBr YlOrRd OrRd PuRd RdPu BuPu GnBu PuBu YlGnBu "
    "PuBuGn BuGn YlGn PiYG PRGn BrBG PuOr RdGy RdBu RdYlBu RdYlGn Spectral Pastel1 Pastel2 Paired "
    "Accent Dark2 Set1 Set2 Set3".split()
)

CMOCEAN_DIV = {"balance", "curl", "delta", "diff", "tarn", "topo"}
CRAMERI_DIV = {"bam", "berlin", "broc", "cork", "lisbon", "managua", "roma", "tofino", "vanimo", "vik"}
CRAMERI_MISC = {"bukavu", "fes", "oleron"}


def mpl_maps():
    out = []
    for kind, names in MPL_KINDS.items():
        for n in names.split():
            if n in ("viridis", "plasma", "inferno", "magma", "cividis"):
                fam, lic = "matplotlib (van der Walt, Smith, Firing)", LIC_CC0
            elif n in BREWER:
                fam, lic = "ColorBrewer (via matplotlib)", LIC_BREWER
            elif n == "turbo":
                fam, lic = "Google (via matplotlib)", "Apache-2.0"
            elif n == "okabe_ito":
                fam, lic = "Okabe & Ito (via matplotlib)", LIC_MPL
            else:
                fam, lic = "matplotlib", LIC_MPL
            out.append((n, fam, lic, kind, matplotlib.colormaps[n]))
    return out


def cmocean_maps():
    out = []
    for n in sorted(cmocean.cm.cmapnames):
        if n == "gray":
            continue
        kind = CYC if n == "phase" else DIV if n in CMOCEAN_DIV else SEQ
        out.append((n, "cmocean (Thyng et al.)", "MIT", kind, cmocean.cm.cmap_d[n]))
    return out


def crameri_maps():
    out = []
    for n in sorted(crameri.cmaps):
        if n.endswith("_r") or (n.endswith("S") and not n.endswith("OS")):
            continue  # reversed and categorical variants
        if n.endswith("S"):
            continue
        kind = CYC if n.endswith("O") else DIV if n in CRAMERI_DIV else MISC if n in CRAMERI_MISC else SEQ
        out.append((n, "Scientific Colour Maps (Crameri)", "MIT", kind, crameri.cmaps[n]))
    return out


def cmasher_maps():
    out = []
    kinds = {"sequential": SEQ, "diverging": DIV, "cyclic": CYC, "qualitative": QUAL, "misc": MISC}
    for n in cmasher.get_cmap_list():
        if n.endswith("_r"):
            continue
        kind = kinds.get(cmasher.get_cmap_type("cmr." + n), MISC)
        out.append((n, "CMasher (van der Velden)", "BSD-3-Clause", kind, matplotlib.colormaps["cmr." + n]))
    return out


def cet_maps():
    out = []
    for n in sorted(colorcet.cm):
        if not n.startswith("CET_") or n.endswith("_r") or (n.endswith("s") and n[-2].isdigit()):
            continue  # shifted cyclic variants are rotations of the same map
        code = n[4:].rstrip("0123456789A")
        kind = {
            "L": SEQ, "CBL": SEQ, "CBTL": SEQ,
            "D": DIV, "CBD": DIV, "CBTD": DIV,
            "C": CYC, "CBC": CYC, "CBTC": CYC,
        }.get(code, MISC)
        out.append((n, "colorcet (Kovesi, CET)", "CC-BY-4.0", kind, colorcet.cm[n]))
    for n in ("glasbey", "glasbey_dark", "glasbey_light"):
        out.append((n, "colorcet (Glasbey)", "CC-BY-4.0", QUAL, colorcet.cm[n]))
    return out


def main():
    here = os.path.dirname(os.path.abspath(__file__))
    assets = os.path.join(here, "..", "crates", "render", "assets")
    maps = []
    seen = set()
    prefixes = {"cmocean": "cmo.", "Scientific": "scm.", "CMasher": "cmr.", "colorcet": "cet."}
    for group in (mpl_maps(), cmocean_maps(), crameri_maps(), cmasher_maps(), cet_maps()):
        for name, fam, lic, kind, cmap in group:
            if name.lower() in seen:
                name = next(p for k, p in prefixes.items() if fam.startswith(k)) + name
            seen.add(name.lower())
            maps.append((name, fam, lic, kind, cmap))

    buf = bytearray(b"GSCM")
    buf += struct.pack("<HH", 1, len(maps))
    for name, family, lic, kind, cmap in maps:
        rgba = cmap(np.linspace(0.0, 1.0, 256))
        rgb = np.clip(np.round(rgba[:, :3] * 255.0), 0, 255).astype(np.uint8)
        for s in (name, family, lic):
            b = s.encode()
            buf += struct.pack("<B", len(b)) + b
        buf += struct.pack("<B", kind)
        buf += rgb.tobytes()
    with open(os.path.join(assets, "colormaps.bin"), "wb") as f:
        f.write(buf)

    # Sources and licenses.
    fams = {}
    for name, fam, lic, _, _ in maps:
        fams.setdefault((fam, lic), []).append(name)
    lines = [
        "# Colormaps: sources and licenses",
        "",
        f"FirstLook includes {len(maps)} colormaps, sampled at 256 points from their original",
        "packages by `scripts/gen_colormaps.py`. Reversed versions are not stored; any map can be",
        "reversed in the app.",
        "",
        "| Source | License | Maps |",
        "|---|---|---|",
    ]
    for (fam, lic), names in fams.items():
        lines.append(f"| {fam} | {lic} | {len(names)}: {', '.join(names)} |")
    lines += [
        "",
        "Credits:",
        "",
        "- matplotlib: viridis, plasma, inferno, magma, cividis by Stéfan van der Walt, Nathaniel J. Smith,",
        "  Eric Firing and Jamie R. Nuñez (CC0); other maps under the Matplotlib license.",
        "- ColorBrewer: Cynthia Brewer, Mark Harrower and The Pennsylvania State University (Apache-2.0).",
        "- turbo: Copyright 2019 Google LLC (Apache-2.0).",
        "- cmocean: Thyng, K. M., Greene, C. A., Hetland, R. D., Zimmerle, H. M., & DiMarco, S. F. (2016).",
        "  True colors of oceanography. Oceanography 29(3), 9–13. MIT license.",
        "- Scientific Colour Maps: Crameri, F. (2018). Scientific colour maps. Zenodo.",
        "  doi:10.5281/zenodo.1243862. MIT license.",
        "- CMasher: van der Velden, E. (2020). CMasher: Scientific colormaps for making accessible,",
        "  informative and 'cmashing' plots. JOSS 5(46), 2004. BSD-3-Clause.",
        "- colorcet: Kovesi, P. (2015). Good colour maps: how to design them. arXiv:1509.03700;",
        "  Glasbey, C. et al. (2007). Colour displays for categorical images. CC BY 4.0.",
        "",
    ]
    with open(os.path.join(assets, "COLORMAPS.md"), "w") as f:
        f.write("\n".join(lines))
    print(f"wrote {len(maps)} colormaps, {len(buf)} bytes")


if __name__ == "__main__":
    main()
