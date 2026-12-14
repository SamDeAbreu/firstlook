#!/usr/bin/env python3
"""Write the small sample files used by FirstLook's tests (tests/data/).

Requires: pip install netCDF4 h5py numpy
The outputs are committed, so this only needs re-running when fixtures change.
"""
import os
import sys

import h5py
import netCDF4
import numpy as np

OUT = sys.argv[1] if len(sys.argv) > 1 else os.path.join(os.path.dirname(__file__), "..", "tests", "data")
os.makedirs(OUT, exist_ok=True)


def cf_basic(path):
    """NetCDF-4: packed int16 with fill, noleap time, a sub-group, chunked+zlib."""
    ds = netCDF4.Dataset(path, "w", format="NETCDF4")
    ds.title = "FirstLook CF test file"
    ds.Conventions = "CF-1.8"
    ds.createDimension("time", None)
    ds.createDimension("lat", 18)
    ds.createDimension("lon", 36)
    t = ds.createVariable("time", "f8", ("time",))
    t.units = "days since 2000-01-01 00:00:00"
    t.calendar = "noleap"
    t.standard_name = "time"
    t[:] = np.arange(4) * 31.0
    lat = ds.createVariable("lat", "f4", ("lat",))
    lat.units = "degrees_north"
    lat[:] = np.linspace(-85, 85, 18)
    lon = ds.createVariable("lon", "f4", ("lon",))
    lon.units = "degrees_east"
    lon[:] = np.linspace(-175, 175, 36)
    sst = ds.createVariable("sst", "i2", ("time", "lat", "lon"), zlib=True, complevel=4,
                            shuffle=True, chunksizes=(1, 9, 18), fill_value=np.int16(-32767))
    sst.scale_factor = np.float32(0.01)
    sst.add_offset = np.float32(10.0)
    sst.units = "degC"
    sst.long_name = "Sea surface temperature"
    sst.standard_name = "sea_surface_temperature"
    # value(t, j, i) = t + j/10 + i/100 (in degC), exactly representable at 0.01.
    T, J, I = np.meshgrid(np.arange(4), np.arange(18), np.arange(36), indexing="ij")
    vals = T + J / 10.0 + I / 100.0
    sst.set_auto_maskandscale(True)
    data = np.ma.masked_array(vals, mask=np.zeros_like(vals, bool))
    data.mask[0, 0, 0] = True  # one missing value
    sst[:] = data
    g = ds.createGroup("ocean")
    g.createDimension("depth", 3)
    d = g.createVariable("depth", "f4", ("depth",))
    d.units = "m"
    d.positive = "down"
    d[:] = [5.0, 50.0, 500.0]
    temp = g.createVariable("temp", "f4", ("depth", "lat", "lon"))
    temp.units = "K"
    temp[:] = 280.0 + np.arange(3)[:, None, None] * np.ones((3, 18, 36))
    ds.close()


def classic(path):
    """NetCDF-3 classic: pressure levels, char labels, 360_day time, missing_value."""
    ds = netCDF4.Dataset(path, "w", format="NETCDF3_CLASSIC")
    ds.createDimension("time", 2)
    ds.createDimension("plev", 3)
    ds.createDimension("station", 4)
    ds.createDimension("strlen", 8)
    t = ds.createVariable("time", "f8", ("time",))
    t.units = "days since 1850-01-01"
    t.calendar = "360_day"
    t[:] = [0.0, 59.0]
    p = ds.createVariable("plev", "f4", ("plev",))
    p.units = "hPa"
    p[:] = [1000.0, 850.0, 500.0]
    s = ds.createVariable("station_name", "S1", ("station", "strlen"))
    s[:] = netCDF4.stringtochar(np.array(["ALPHA", "BRAVO", "CHARLIE", "DELTA"], dtype="S8"))
    ta = ds.createVariable("ta", "f4", ("time", "plev", "station"))
    ta.missing_value = np.float32(-999.0)
    ta.units = "K"
    v = 200.0 + np.arange(24, dtype="f4").reshape(2, 3, 4)
    v[1, 2, 3] = -999.0
    ta.set_auto_maskandscale(False)
    ta[:] = v
    ds.close()


def plain_hdf5(path):
    """HDF5 written without netCDF: one dataset with dimension scales, one without."""
    with h5py.File(path, "w") as f:
        f.attrs["instrument"] = "synthetic"
        x = f.create_dataset("x", data=np.arange(5, dtype="f8"))
        x.make_scale("x")
        y = f.create_dataset("y", data=np.arange(3, dtype="f8") * 10)
        y.make_scale("y")
        img = f.create_dataset("image", data=np.arange(15, dtype="f4").reshape(3, 5),
                               chunks=(3, 5), compression="gzip")
        img.dims[0].attach_scale(y)
        img.dims[1].attach_scale(x)
        img.attrs["units"] = "counts"
        grp = f.create_group("raw")
        grp.create_dataset("frame", data=np.arange(12, dtype="u2").reshape(4, 3))


def chunks(path):
    """Chunk layouts and filters for the parallel chunk decoder (h5chunks.rs):
    edge chunks, unwritten chunks, shuffle/deflate/fletcher32, big-endian,
    every integer width, and a variable whose name clashes with a dimension."""
    rng = np.random.default_rng(7)
    ds = netCDF4.Dataset(path, "w", format="NETCDF4")
    ds.createDimension("t", 4)
    ds.createDimension("y", 21)
    ds.createDimension("x", 35)
    shape = (4, 21, 35)
    base = rng.standard_normal(shape)
    specs = [
        ("f4_zlib", "f4", dict(zlib=True, shuffle=True, complevel=3), {}),
        ("f8_plain", "f8", dict(), {}),
        ("f4_fletcher", "f4", dict(zlib=True, shuffle=True, fletcher32=True), {}),
        ("f4_big", "f4", dict(zlib=True, endian="big"), {}),
        ("i1", "i1", dict(zlib=True), {}),
        ("u1", "u1", dict(zlib=True), {}),
        ("i2", "i2", dict(zlib=True, shuffle=True), {}),
        ("u2", "u2", dict(zlib=True, shuffle=True), {}),
        ("i4", "i4", dict(zlib=True, shuffle=True, endian="big"), {}),
        ("u4", "u4", dict(zlib=True), {}),
        ("i8", "i8", dict(zlib=True, shuffle=True), {}),
        ("u8", "u8", dict(zlib=True), {}),
    ]
    for name, dt, kw, _ in specs:
        v = ds.createVariable(name, dt, ("t", "y", "x"), chunksizes=(2, 8, 16), **kw)
        info = np.iinfo(dt) if dt[0] in "iu" else None
        if info is not None:
            lo, hi = max(info.min, -(2**40)), min(info.max, 2**40)
            data = rng.integers(lo, hi, size=shape, dtype=dt, endpoint=True)
            data.flat[:4] = [info.min, info.max, 0, 1]
        else:
            data = base.astype(dt) * 100
        v[:] = data
    # Some chunks never written: reads must return the fill value.
    part = ds.createVariable("partial", "f4", ("t", "y", "x"), chunksizes=(1, 8, 16),
                             zlib=True, fill_value=np.float32(-999.0))
    part[1, 0:8, 0:16] = np.ones((8, 16), dtype="f4")
    part[3, 10:21, 20:35] = base[3, 10:21, 20:35].astype("f4")
    # A variable named like a dimension but on other dimensions: netCDF-C
    # stores it as "_nc4_non_coord_y".
    ds.createDimension("n", 40)
    ycl = ds.createVariable("y", "f4", ("n",), chunksizes=(7,), zlib=True)
    ycl[:] = np.arange(40, dtype="f4") * 0.5
    g = ds.createGroup("sub")
    gv = g.createVariable("deep", "f4", ("y", "x"), chunksizes=(8, 8), zlib=True)
    gv[:] = base[0].astype("f4")
    ds.close()


def zstd(path):
    """Zstandard compression (netCDF-C >= 4.9, HDF5 filter 32015), which the
    static netCDF-C has no plugin for, beside the same data uncompressed;
    and a bzip2 variable, which FirstLook cannot decode."""
    rng = np.random.default_rng(11)
    ds = netCDF4.Dataset(path, "w", format="NETCDF4")
    ds.createDimension("t", 3)
    ds.createDimension("y", 21)
    ds.createDimension("x", 35)
    dims = ("t", "y", "x")
    data = (rng.standard_normal((3, 21, 35)) * 100).astype("f4")
    ds.createVariable("ref", "f4", dims)[:] = data
    ds.createVariable("f4", "f4", dims, chunksizes=(1, 8, 16), compression="zstd",
                      complevel=4)[:] = data
    ds.createVariable("f4_fletcher", "f4", dims, chunksizes=(2, 8, 16), compression="zstd",
                      fletcher32=True)[:] = data
    ds.createVariable("i2", "i2", dims, chunksizes=(3, 21, 35),
                      compression="zstd")[:] = np.round(data).astype("i2")
    ds.createVariable("bzip2", "f4", dims, chunksizes=(1, 21, 35),
                      compression="bzip2")[:] = data
    ds.close()


if __name__ == "__main__":
    if len(sys.argv) > 2:
        globals()[sys.argv[2]](os.path.join(OUT, sys.argv[2] + ".nc"))
        sys.exit(0)
    cf_basic(os.path.join(OUT, "cf_basic.nc"))
    classic(os.path.join(OUT, "classic.nc"))
    plain_hdf5(os.path.join(OUT, "plain.h5"))
    chunks(os.path.join(OUT, "chunks.nc"))
    zstd(os.path.join(OUT, "zstd.nc"))
    for f in sorted(os.listdir(OUT)):
        print(f, os.path.getsize(os.path.join(OUT, f)))
