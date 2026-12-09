# Idealized convection in a spherical shell, like Earth's mantle: the
# temperature between the core and the surface, without dimensions, and its
# anomaly (K, from the mean at each depth). Synthetic, for illustration,
# with the planform of vigorous convection heated from below:
#   - cold sheets sink from a network under the surface and break into drips
#     as they go down; where sheets meet, columns sink to the core;
#   - hot sheets gather on the core into a network, with plumes rising where
#     they meet; each plume carries a mushroom head, some still rising
#     through the mantle, others flattened under the surface.
# The networks are Voronoi cell edges on the sphere, warped by multi-octave
# noise, drifting and tilting with depth.
#
# Usage: convection.py [OUT.nc] [STEPS]   (about 50 s a step, 12 steps)
import sys

import netCDF4 as nc
import numpy as np

nt = int(sys.argv[2]) if len(sys.argv) > 2 else 12
# 96 × 240 × 480 = 11 million voxels: within what the app draws at full size.
nz, nlat, nlon = 96, 240, 480
R_EARTH, R_CORE = 6371.0, 3480.0
depth = np.linspace(0, R_EARTH - R_CORE, nz)  # km, from the surface down
lat = np.linspace(-90 + 90 / nlat, 90 - 90 / nlat, nlat)
lon = np.linspace(180 / nlon, 360 - 180 / nlon, nlon)
rng = np.random.default_rng(7)

la, lo = np.meshgrid(np.radians(lat), np.radians(lon), indexing="ij")
P = np.stack([np.cos(la) * np.cos(lo), np.cos(la) * np.sin(lo), np.sin(la)]).astype("f4")


def unit(v, axis=0):
    return v / np.linalg.norm(v, axis=axis, keepdims=True)


def rotate(v, axis, ang):
    """Vectors v (n, 3) each turned by ang (n,) about axis (n, 3)."""
    axis = unit(axis, 1)
    c, s = np.cos(ang)[:, None], np.sin(ang)[:, None]
    return v * c + np.cross(axis, v) * s + axis * (axis * v).sum(1, keepdims=True) * (1 - c)


class Noise:
    """Smooth noise in 3-D: random waves of wavenumber kmin..kmax, drifting."""

    def __init__(self, n, kmin, kmax):
        k = rng.standard_normal((n, 3))
        self.k = (k * (rng.uniform(kmin, kmax, n) / np.linalg.norm(k, axis=1))[:, None]).astype("f4")
        self.ph = rng.uniform(0, 2 * np.pi, n).astype("f4")
        self.sp = rng.uniform(-0.2, 0.2, n).astype("f4")

    def __call__(self, pts, t):
        a = np.tensordot(self.k, pts, 1) + (self.ph + self.sp * t)[:, None, None]
        return np.cos(a).sum(0) / np.sqrt(len(self.k) / 2)


def fbm(octaves, pts, t):
    return sum(f(pts, t) * 0.55**i for i, f in enumerate(octaves))


warp = [[Noise(24, 1.5 * 2**i, 3 * 2**i) for i in range(4)] for _ in range(3)]
texture = [Noise(24, 4 * 2**i, 8 * 2**i) for i in range(4)]
low = Noise(24, 1.0, 2.5)  # where plume heads are, how strong plumes are
drips = Noise(40, 12, 24)
# Bends with depth: noise sampled along a path, so conduits and sheets wander.
bend = [[Noise(16, 2, 4), Noise(16, 4, 8)] for _ in range(3)]
PATH = np.array([0.9, -0.5, 0.7], "f4")


def network(seeds, pts):
    """Distances (rad) to the nearest cell edge and the nearest vertex."""
    d = np.arccos(np.clip(np.tensordot(seeds.astype("f4"), pts, 1), -1, 1))
    d.partition(2, axis=0)
    return (d[1] - d[0]) / 2, (d[2] - d[0]) / 2


def seeds(n):
    return dict(
        p=unit(rng.standard_normal((n, 3)), 1),
        axis=rng.standard_normal((n, 3)),
        rate=rng.uniform(-0.02, 0.02, n),
        shear=rng.standard_normal((n, 3)),
        tilt=rng.uniform(0.04, 0.16, n),
    )


top, bottom = seeds(80), seeds(34)


def at(sd, t, up):
    """Seed positions at time t, tilted by `up` (0..1) away from their root."""
    p = rotate(sd["p"], sd["axis"], sd["rate"] * t)
    return rotate(p, sd["shear"], sd["tilt"] * up)


def sig(x):
    return 1 / (1 + np.exp(-x))


out = np.zeros((nt, nz, nlat, nlon), "f4")
for t in range(nt):
    w = np.stack([fbm(o, P, 0.3 * t) for o in warp])
    Pw0 = P + 0.075 * w
    lowf = low(P, 0.2 * t)
    head_s = 0.55 + 0.33 * sig(2.5 * lowf + 0.6) + 0.01 * t  # head heights, 0 core .. 1 surface
    strength = 0.55 + 0.45 * sig(3 * (lowf + 0.3))
    for k, d in enumerate(depth):
        r = (R_EARTH - d) / R_EARTH
        s = (R_EARTH - d - R_CORE) / (R_EARTH - R_CORE)  # 0 at the core, 1 at the surface
        km = R_EARTH * r  # km per radian at this depth
        shift = (P + (1.3 * s) * PATH[:, None, None]).astype("f4")
        Pw = unit(Pw0 + 0.05 * np.stack([fbm(o, shift, 0.3 * t) for o in bend]))
        tex = fbm(texture, P * r, 0.4 * t)

        # Cold: sheets from the surface that break into drips with depth.
        e, v = network(at(top, t, 1 - s), Pw)
        dd = 1 - s
        width = (35 + 140 * dd) / km
        breakup = sig((drips(P * r, 0.5 * t) + 1.2 - 3.5 * dd) * 2.2)
        sheet = np.exp(-((e / width) ** 2)) * np.exp(-dd / 0.45) * (0.35 + 0.65 * breakup)
        column = np.exp(-((v / ((110 + 90 * dd) / km)) ** 2) - (e / (70 / km)) ** 2)
        column *= sig((tex + 0.4) * 3)  # only some sink all the way
        pool = np.exp(-s / 0.06) * np.exp(-((v / 0.3) ** 2))  # cold piles on the core
        cold = 340 * sheet + 280 * column + 160 * pool

        # Hot: sheets on the core, plumes where they meet, mushroom heads.
        e, v = network(at(bottom, t, s), Pw)
        hsheet = np.exp(-((e / ((60 + 300 * s) / km)) ** 2)) * np.exp(-s / 0.12)
        pulse = 1 + 0.45 * np.sin(2 * np.pi * (4.0 * s - 0.2 * t) + 60 * v)
        below = sig((head_s - s) / 0.015)
        conduit = np.exp(-((v / (110 / km)) ** 2) - (e / (90 / km)) ** 2) * pulse * below
        # The head: a cap above, a rim curling down around the conduit.
        hr = (350 + 3600 * np.clip(s - 0.75, 0, None)) / km  # flattens near the surface
        dz = s - head_s
        cap = np.exp(-((v / hr) ** 2) - (dz / 0.035) ** 2)
        rim = np.exp(-(((v - 0.8 * hr) / (0.25 * hr)) ** 2) - ((dz + 0.06) / 0.035) ** 2)
        heads = (cap + 0.7 * rim) * np.exp(-((e / (400 / km)) ** 2))
        layer = np.exp(-s / 0.02) * (0.7 + 0.3 * tex)
        hot = strength * (300 * hsheet + 520 * conduit + 360 * heads) + 200 * layer

        T = (hot - cold) * (0.82 + 0.18 * tex) + 45 * tex
        out[t, k] = T - T.mean()
    print(f"step {t + 1}/{nt}", flush=True)

d = nc.Dataset(sys.argv[1] if len(sys.argv) > 1 else "convection.nc", "w")
d.title = "Idealized convection in a spherical shell: temperature anomaly (synthetic, for illustration)"
for n, v in [("time", nt), ("depth", nz), ("lat", nlat), ("lon", nlon)]:
    d.createDimension(n, v)
tv = d.createVariable("time", "f8", ("time",))
tv.units = "Myr"
tv.long_name = "model time"
tv[:] = np.arange(nt) * 10.0
zv = d.createVariable("depth", "f4", ("depth",))
zv.units = "km"
zv.positive = "down"
zv.standard_name = "depth"
zv[:] = depth
la_ = d.createVariable("lat", "f4", ("lat",))
la_.units = "degrees_north"
la_[:] = lat
lo_ = d.createVariable("lon", "f4", ("lon",))
lo_.units = "degrees_east"
lo_[:] = lon
# Temperature without dimensions: about 0.15 at the top of the grid (the base
# of the lid), 1 on the core, 0.5 between, plus the anomaly (1 = 1000 K).
s_ = ((R_EARTH - depth - R_CORE) / (R_EARTH - R_CORE))[None, :, None, None]
mean = 0.5 + 0.5 * np.exp(-s_ / 0.035) - 0.35 * np.exp(-(1 - s_) / 0.05)
temp = d.createVariable(
    "temperature", "f4", ("time", "depth", "lat", "lon"),
    zlib=True, complevel=4, chunksizes=(1, 8, nlat, nlon),
)
temp.units = "1"
temp.long_name = "temperature (without dimensions, 1 on the core)"
temp[:] = np.clip(mean + out / 1000.0, 0, 1)
var = d.createVariable(
    "temperature_anomaly", "f4", ("time", "depth", "lat", "lon"),
    zlib=True, complevel=4, chunksizes=(1, 8, nlat, nlon),
)
var.units = "K"
var.long_name = "temperature anomaly from the mean at each depth"
var[:] = out
d.close()
print("ok", float(out.min()), float(out.max()))
