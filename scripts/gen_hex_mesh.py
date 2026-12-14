#!/usr/bin/env python3
"""Synthetic hexagon meshes for timing mesh loads (scratch data, not fixtures).

    python3 scripts/gen_hex_mesh.py OUT_DIR COLS ROWS   # 2000 1000: 2 million cells

Writes hex_bounds.nc (ICON/CF cell bounds) and hex_ugrid.nc (UGRID nodes and
face-node connectivity) of the same COLS x ROWS hexagons, each with a field t.
Only numpy and netCDF4 are needed.
"""
import sys
import numpy as np
from netCDF4 import Dataset

out, W, R = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
w = 360.0 / W
r = w / np.sqrt(3.0)
dy = 1.5 * r
j, i = np.meshgrid(np.arange(R), np.arange(W), indexing="ij")
cx = -180.0 + (i + 0.5 * (j % 2) + 0.25) * w
cy = (j - (R - 1) / 2.0) * dy
cx, cy = cx.ravel(), cy.ravel()
ang = np.radians(30.0 + 60.0 * np.arange(6))
bx = cx[:, None] + r * np.cos(ang)[None, :]
by = cy[:, None] + r * np.sin(ang)[None, :]
bx = (bx + 180.0) % 360.0 - 180.0
n = cx.size
val = (np.sin(np.radians(cx) * 3) * np.cos(np.radians(cy) * 2)).astype("f4")
print("cells", n, "lat span", cy.min(), cy.max())

with Dataset(out + "/hex_bounds.nc", "w") as d:
    d.createDimension("ncells", n)
    d.createDimension("nv", 6)
    d.createDimension("time", 1)
    v = d.createVariable("clon", "f8", ("ncells",)); v[:] = cx
    v.units = "degrees_east"; v.standard_name = "longitude"; v.bounds = "clon_bnds"
    v = d.createVariable("clat", "f8", ("ncells",)); v[:] = cy
    v.units = "degrees_north"; v.standard_name = "latitude"; v.bounds = "clat_bnds"
    d.createVariable("clon_bnds", "f8", ("ncells", "nv"))[:] = bx
    d.createVariable("clat_bnds", "f8", ("ncells", "nv"))[:] = by
    v = d.createVariable("t", "f4", ("time", "ncells")); v[0] = val
    v.coordinates = "clon clat"

# UGRID: dedupe corners into nodes.
key = np.round(bx * 1e6).astype(np.int64) * 1_000_000_000 + np.round(by * 1e6).astype(np.int64)
uk, inv = np.unique(key.ravel(), return_inverse=True)
first = np.zeros(uk.size, np.int64)
first[inv[::-1]] = np.arange(inv.size)[::-1]
nx = bx.ravel()[first]; ny = by.ravel()[first]
print("nodes", uk.size)
with Dataset(out + "/hex_ugrid.nc", "w") as d:
    d.createDimension("nface", n)
    d.createDimension("nnode", uk.size)
    d.createDimension("nmax", 6)
    d.createDimension("time", 1)
    m = d.createVariable("mesh", "i4", ())
    m.cf_role = "mesh_topology"; m.topology_dimension = 2
    m.node_coordinates = "node_x node_y"; m.face_node_connectivity = "faces"
    m.face_coordinates = "face_x face_y"
    v = d.createVariable("node_x", "f8", ("nnode",)); v[:] = nx
    v.standard_name = "longitude"; v.units = "degrees_east"
    v = d.createVariable("node_y", "f8", ("nnode",)); v[:] = ny
    v.standard_name = "latitude"; v.units = "degrees_north"
    v = d.createVariable("face_x", "f8", ("nface",)); v[:] = cx
    v.standard_name = "longitude"; v.units = "degrees_east"
    v = d.createVariable("face_y", "f8", ("nface",)); v[:] = cy
    v.standard_name = "latitude"; v.units = "degrees_north"
    f = d.createVariable("faces", "i4", ("nface", "nmax")); f[:] = inv.reshape(n, 6)
    f.start_index = 0
    v = d.createVariable("t", "f4", ("time", "nface")); v[0] = val
    v.mesh = "mesh"; v.location = "face"
