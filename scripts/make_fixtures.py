#!/usr/bin/env python3
"""Write the small sample files used by Gridscope's tests (tests/data/).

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
    ds.title = "Gridscope CF test file"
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


if __name__ == "__main__":
    cf_basic(os.path.join(OUT, "cf_basic.nc"))
    classic(os.path.join(OUT, "classic.nc"))
    plain_hdf5(os.path.join(OUT, "plain.h5"))
    for f in sorted(os.listdir(OUT)):
        print(f, os.path.getsize(os.path.join(OUT, f)))
