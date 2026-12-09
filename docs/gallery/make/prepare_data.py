#!/usr/bin/env python3
"""Download and prepare the data behind the README gallery.

Usage: prepare_data.py WORKDIR

Real data, from https://github.com/pydata/xarray-data:
  ersst.nc        NOAA ERSSTv5 monthly SST and its anomaly from the 1981-2010
                  monthly climatology (the one step done outside FirstLook).
  eraint_uvz.nc   ERA-Interim monthly u, v, z, used as downloaded.
Everything else the gallery shows (the Niño 3.4 index, the equatorial
section, vorticity, the vorticity gradient) is derived in FirstLook, from
the definitions in the session files.
Synthetic data, made by the scripts beside this one:
  hurricane.nc   an idealized hurricane, radar reflectivity in 3-D (fast).
  turbulence.nc  decaying 2-D turbulence, 384² (about 10 minutes).
  convection.nc  convection in a spherical shell, like Earth's mantle
                 (about 10 minutes).

Needs numpy, xarray, netCDF4.
"""
import os
import subprocess
import sys
import urllib.request

import xarray as xr

BASE = "https://raw.githubusercontent.com/pydata/xarray-data/master/"
HERE = os.path.dirname(os.path.abspath(__file__))


def fetch(name, work):
    path = os.path.join(work, name)
    if not os.path.exists(path):
        print("downloading", name)
        urllib.request.urlretrieve(BASE + name, path)
    return path


def ersst(work):
    out = os.path.join(work, "ersst.nc")
    if os.path.exists(out):
        return
    d = xr.open_dataset(fetch("ersstv5.nc", work))
    sst = d.sst
    clim = sst.sel(time=slice("1981", "2010")).groupby("time.month").mean()
    anom = (sst.groupby("time.month") - clim).drop_vars("month")
    o = xr.Dataset({"sst": sst.astype("f4"), "sst_anomaly": anom.astype("f4")})
    o.sst.attrs = {"units": "degC", "long_name": "sea surface temperature"}
    o.sst_anomaly.attrs = {
        "units": "degC",
        "long_name": "sea surface temperature anomaly (from 1981-2010)",
    }
    o.attrs["title"] = "NOAA ERSSTv5 monthly sea surface temperature and anomaly"
    o.to_netcdf(out, encoding={k: {"zlib": True} for k in o.data_vars})
    print("wrote", out)


def synthetic(work, script, name):
    out = os.path.join(work, name)
    if not os.path.exists(out):
        print("generating", name)
        subprocess.run([sys.executable, os.path.join(HERE, script), out], check=True)


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    work = os.path.abspath(sys.argv[1])
    os.makedirs(work, exist_ok=True)
    ersst(work)
    fetch("eraint_uvz.nc", work)
    synthetic(work, "hurricane.py", "hurricane.nc")
    synthetic(work, "turbulence.py", "turbulence.nc")
    synthetic(work, "convection.py", "convection.nc")
    # Session and figure files with this data folder filled in.
    sessions = os.path.join(HERE, "sessions")
    for f in sorted(os.listdir(sessions)):
        if f.endswith(".in"):
            text = open(os.path.join(sessions, f)).read().replace("@DATA@", work)
            open(os.path.join(work, f[:-3]), "w").write(text)
    print("sessions written to", work)


if __name__ == "__main__":
    main()
