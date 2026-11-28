#!/usr/bin/env python3
"""Write small synthetic files on unstructured and cubed-sphere grids.

    python3 scripts/gen_meshes.py OUT_DIR [--level 4] [--cube 24] [--steps 4]

Writes four files, each holding the same analytic fields (a temperature-like
scalar and a Rossby–Haurwitz wave's winds with its exact vorticity; the wave
is non-divergent), so derivatives on every grid can be checked against the truth:

  ugrid_icosa.nc   UGRID 1.0 triangle mesh (mesh topology, face values)
  icon_icosa.nc    ICON-style triangles (clon/clat + clon_bnds/clat_bnds)
  mpas_hex.nc      MPAS-style Voronoi cells (lonCell, verticesOnCell, …)
  cubed_sphere.nc  six gnomonic tiles (lons/lats on nf × Ydim × Xdim)

Only numpy and netCDF4 are needed.
"""

import argparse
import os

import numpy as np
from netCDF4 import Dataset

A = 6371000.0          # Earth radius used for the winds (m)
OMEGA = 7.848e-6       # Rossby–Haurwitz parameters (Williamson et al. 1992)
K = 7.848e-6
R = 4


def icosahedron(level):
    t = (1 + 5 ** 0.5) / 2
    v = [(-1, t, 0), (1, t, 0), (-1, -t, 0), (1, -t, 0), (0, -1, t), (0, 1, t),
         (0, -1, -t), (0, 1, -t), (t, 0, -1), (t, 0, 1), (-t, 0, -1), (-t, 0, 1)]
    f = [(0, 11, 5), (0, 5, 1), (0, 1, 7), (0, 7, 10), (0, 10, 11), (1, 5, 9), (5, 11, 4),
         (11, 10, 2), (10, 7, 6), (7, 1, 8), (3, 9, 4), (3, 4, 2), (3, 2, 6), (3, 6, 8),
         (3, 8, 9), (4, 9, 5), (2, 4, 11), (6, 2, 10), (8, 6, 7), (9, 8, 1)]
    verts = [np.array(p, float) / np.linalg.norm(p) for p in v]
    faces = f
    for _ in range(level):
        mid = {}

        def m(a, b):
            k = (min(a, b), max(a, b))
            if k not in mid:
                p = verts[a] + verts[b]
                verts.append(p / np.linalg.norm(p))
                mid[k] = len(verts) - 1
            return mid[k]

        nf = []
        for a, b, c in faces:
            ab, bc, ca = m(a, b), m(b, c), m(c, a)
            nf += [(a, ab, ca), (b, bc, ab), (c, ca, bc), (ab, bc, ca)]
        faces = nf
    return np.array(verts), np.array(faces)


def lonlat(xyz):
    lon = np.degrees(np.arctan2(xyz[..., 1], xyz[..., 0]))
    lat = np.degrees(np.arcsin(np.clip(xyz[..., 2] / np.linalg.norm(xyz, axis=-1), -1, 1)))
    return lon, lat


def fields(lon, lat, t):
    """Scalar, winds and their exact vorticity at step t."""
    lam = np.radians(lon) - 0.15 * t
    phi = np.radians(lat)
    c, s = np.cos(phi), np.sin(phi)
    temp = 230 + 55 * c ** 2 + 6 * c ** R * np.cos(R * lam) + 3 * c ** 2 * s * np.cos(2 * lam + 0.4)
    u = A * OMEGA * c + A * K * c ** (R - 1) * (R * s ** 2 - c ** 2) * np.cos(R * lam)
    v = -A * K * R * c ** (R - 1) * s * np.sin(R * lam)
    zeta = 2 * OMEGA * s - K * s * c ** R * (R ** 2 + 3 * R + 2) * np.cos(R * lam)
    return temp, u, v, zeta


def put_fields(ds, dims, lon, lat, steps, coords=None, extra=None):
    ds.createDimension("time", None)
    tv = ds.createVariable("time", "f8", ("time",))
    tv.units = "hours since 2000-01-01"
    tv.standard_name = "time"
    tv.axis = "T"
    tv[:] = np.arange(steps) * 6.0
    specs = [
        ("temp", "K", "air_temperature", "Air temperature"),
        ("u", "m s-1", "eastward_wind", "Eastward wind"),
        ("v", "m s-1", "northward_wind", "Northward wind"),
        ("zeta_true", "s-1", "atmosphere_relative_vorticity", "Exact relative vorticity"),
    ]
    out = {}
    for name, units, sn, ln in specs:
        var = ds.createVariable(name, "f4", ("time",) + dims, zlib=True)
        var.units = units
        var.standard_name = sn
        var.long_name = ln
        if coords:
            var.coordinates = coords
        for k, (a, b) in (extra or {}).items():
            var.setncattr(k, a if b is None else b)
        out[name] = var
    for t in range(steps):
        for (name, *_), val in zip(specs, fields(lon, lat, t)):
            out[name][t] = val.astype("f4")


def ugrid(path, verts, faces, steps):
    nlon, nlat = lonlat(verts)
    clon, clat = lonlat(verts[faces].mean(axis=1))
    with Dataset(path, "w") as ds:
        ds.Conventions = "CF-1.8 UGRID-1.0"
        ds.title = "Synthetic UGRID triangle mesh (FirstLook test data)"
        ds.createDimension("nMesh2_node", len(verts))
        ds.createDimension("nMesh2_face", len(faces))
        ds.createDimension("nMaxMesh2_face_nodes", 3)
        m = ds.createVariable("Mesh2", "i4")
        m.cf_role = "mesh_topology"
        m.topology_dimension = 2
        m.node_coordinates = "Mesh2_node_x Mesh2_node_y"
        m.face_node_connectivity = "Mesh2_face_nodes"
        m.face_coordinates = "Mesh2_face_x Mesh2_face_y"
        for name, dim, val, sn in [
            ("Mesh2_node_x", "nMesh2_node", nlon, "longitude"),
            ("Mesh2_node_y", "nMesh2_node", nlat, "latitude"),
            ("Mesh2_face_x", "nMesh2_face", clon, "longitude"),
            ("Mesh2_face_y", "nMesh2_face", clat, "latitude"),
        ]:
            var = ds.createVariable(name, "f8", (dim,))
            var.standard_name = sn
            var.units = "degrees_east" if sn == "longitude" else "degrees_north"
            var[:] = val
        fn = ds.createVariable("Mesh2_face_nodes", "i4", ("nMesh2_face", "nMaxMesh2_face_nodes"))
        fn.cf_role = "face_node_connectivity"
        fn.start_index = 0
        fn[:] = faces
        put_fields(ds, ("nMesh2_face",), clon, clat, steps,
                   coords="Mesh2_face_x Mesh2_face_y",
                   extra={"mesh": ("Mesh2", None), "location": ("face", None)})


def icon(path, verts, faces, steps):
    clon, clat = lonlat(verts[faces].mean(axis=1))
    blon, blat = lonlat(verts[faces])
    with Dataset(path, "w") as ds:
        ds.title = "Synthetic ICON-style triangle grid (FirstLook test data)"
        ds.createDimension("ncells", len(faces))
        ds.createDimension("vertices", 3)
        for name, val, sn in [("clon", clon, "longitude"), ("clat", clat, "latitude")]:
            var = ds.createVariable(name, "f8", ("ncells",))
            var.standard_name = sn
            var.units = "radian"
            var.bounds = name + "_bnds"
            var[:] = np.radians(val)
        for name, val in [("clon_bnds", blon), ("clat_bnds", blat)]:
            ds.createVariable(name, "f8", ("ncells", "vertices"))[:] = np.radians(val)
        put_fields(ds, ("ncells",), clon, clat, steps, coords="clon clat")


def mpas(path, verts, faces, steps):
    # Cells are the mesh vertices; MPAS vertices are the triangle centres.
    tri_c = verts[faces].mean(axis=1)
    tri_c /= np.linalg.norm(tri_c, axis=1, keepdims=True)
    around = [[] for _ in verts]
    for f, tri in enumerate(faces):
        for v in tri:
            around[v].append(f)
    n = len(verts)
    voc = np.zeros((n, 6), "i4")
    nedges = np.zeros(n, "i4")
    for c, fs in enumerate(around):
        p = verts[c]
        e1 = np.cross(p, [0.0, 0.0, 1.0] if abs(p[2]) < 0.9 else [1.0, 0.0, 0.0])
        e1 /= np.linalg.norm(e1)
        e2 = np.cross(p, e1)
        ang = [np.arctan2(tri_c[f] @ e2, tri_c[f] @ e1) for f in fs]
        order = [fs[i] for i in np.argsort(ang)]
        nedges[c] = len(order)
        voc[c, :len(order)] = np.array(order) + 1
        voc[c, len(order):] = order[-1] + 1
    clon, clat = lonlat(verts)
    vlon, vlat = lonlat(tri_c)
    with Dataset(path, "w") as ds:
        ds.title = "Synthetic MPAS-style Voronoi mesh (FirstLook test data)"
        ds.on_a_sphere = "YES"
        ds.sphere_radius = A
        ds.createDimension("nCells", n)
        ds.createDimension("nVertices", len(faces))
        ds.createDimension("maxEdges", 6)
        for name, dim, val in [("lonCell", "nCells", clon), ("latCell", "nCells", clat),
                               ("lonVertex", "nVertices", vlon), ("latVertex", "nVertices", vlat)]:
            var = ds.createVariable(name, "f8", (dim,))
            var.units = "radians"
            var[:] = np.radians(val) % (2 * np.pi) if name.startswith("lon") else np.radians(val)
        ds.createVariable("verticesOnCell", "i4", ("nCells", "maxEdges"))[:] = voc
        ds.createVariable("nEdgesOnCell", "i4", ("nCells",))[:] = nedges
        put_fields(ds, ("nCells",), clon, clat, steps)


def cubed_sphere(path, n, steps):
    a = np.radians(np.linspace(-45, 45, n + 1))
    ac = (a[:-1] + a[1:]) / 2
    x, y = np.meshgrid(np.tan(ac), np.tan(ac))
    one = np.ones_like(x)
    faces = [(one, x, y), (-x, one, y), (-one, -x, y), (x, -one, y), (-y, x, one), (y, x, -one)]
    lons = np.zeros((6, n, n))
    lats = np.zeros((6, n, n))
    for f, (px, py, pz) in enumerate(faces):
        lons[f], lats[f] = lonlat(np.stack([px, py, pz], axis=-1))
    with Dataset(path, "w") as ds:
        ds.title = "Synthetic cubed-sphere grid (FirstLook test data)"
        ds.createDimension("nf", 6)
        ds.createDimension("Ydim", n)
        ds.createDimension("Xdim", n)
        for name, val, sn, units in [("lons", lons, "longitude", "degrees_east"),
                                     ("lats", lats, "latitude", "degrees_north")]:
            var = ds.createVariable(name, "f8", ("nf", "Ydim", "Xdim"))
            var.standard_name = sn
            var.units = units
            var[:] = val
        put_fields(ds, ("nf", "Ydim", "Xdim"), lons, lats, steps, coords="lons lats")


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("out")
    ap.add_argument("--level", type=int, default=4, help="icosahedron subdivisions (4: 5120 triangles)")
    ap.add_argument("--cube", type=int, default=24, help="cells along a cubed-sphere tile edge")
    ap.add_argument("--steps", type=int, default=4, help="time steps")
    args = ap.parse_args()
    os.makedirs(args.out, exist_ok=True)
    verts, faces = icosahedron(args.level)
    ugrid(os.path.join(args.out, "ugrid_icosa.nc"), verts, faces, args.steps)
    icon(os.path.join(args.out, "icon_icosa.nc"), verts, faces, args.steps)
    mpas(os.path.join(args.out, "mpas_hex.nc"), verts, faces, args.steps)
    cubed_sphere(os.path.join(args.out, "cubed_sphere.nc"), args.cube, args.steps)


if __name__ == "__main__":
    main()
