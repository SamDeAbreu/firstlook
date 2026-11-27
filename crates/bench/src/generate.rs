//! Synthetic benchmark files: chunked, deflate-compressed NetCDF-4 with
//! smooth fields plus quantized noise (so they compress like real data,
//! roughly 1.5–2.5×, rather than to nothing).

use netcdf_sys as nc;
use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::time::Instant;

pub struct Spec {
    pub file: &'static str,
    pub var: &'static str,
    pub units: &'static str,
    /// (name, length); the first is time.
    pub dims: Vec<(&'static str, usize)>,
    pub chunks: Vec<usize>,
}

/// The benchmark suite. `scale` multiplies the number of time steps.
pub fn suite(scale: f64) -> Vec<Spec> {
    let t = |n: usize| ((n as f64 * scale).round() as usize).max(2);
    vec![
        // A 0.1° global field: 26 MB per step.
        Spec {
            file: "global_0p1deg.nc",
            var: "t2m",
            units: "K",
            dims: vec![("time", t(48)), ("lat", 1801), ("lon", 3600)],
            chunks: vec![1, 601, 1200],
        },
        // One very large plane (800 MB per step): multi-resolution matters.
        Spec {
            file: "huge_plane.nc",
            var: "elevation",
            units: "m",
            dims: vec![("time", t(4)), ("y", 10000), ("x", 20000)],
            chunks: vec![1, 1000, 1000],
        },
        // A 4-D ocean field on depth levels.
        Spec {
            file: "ocean_3d.nc",
            var: "temp",
            units: "degC",
            dims: vec![("time", t(6)), ("depth", 40), ("lat", 721), ("lon", 1440)],
            chunks: vec![1, 1, 361, 720],
        },
    ]
}

fn check(code: i32, what: &str) -> Result<(), String> {
    if code == nc::NC_NOERR {
        Ok(())
    } else {
        // SAFETY: static string for any code.
        let msg = unsafe { std::ffi::CStr::from_ptr(nc::nc_strerror(code)) }
            .to_string_lossy()
            .into_owned();
        Err(format!("{what}: {msg}"))
    }
}

fn cs(s: &str) -> CString {
    CString::new(s).expect("no NUL in names")
}

/// Value at (t, j, i) on a plane of `ny × nx` (extra index `k` for depth).
fn value(t: usize, k: usize, j: usize, i: usize, ny: usize, nx: usize) -> f32 {
    let lat = (j as f64 / (ny - 1).max(1) as f64 - 0.5) * std::f64::consts::PI;
    let lon = i as f64 / nx as f64 * std::f64::consts::TAU;
    let smooth = 250.0
        + 40.0 * lat.cos().powi(2)
        + 8.0 * (3.0 * lon + t as f64 * 0.3).sin() * (2.0 * lat).cos()
        - 0.4 * k as f64
        + 3.0 * (17.0 * lon).sin() * (11.0 * lat).sin();
    // Cheap hash noise, quantized to 0.01 like packed reanalysis data.
    let mut h = (t as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (j as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
        ^ (i as u64).wrapping_mul(0x1656_67B1_9E37_79F9)
        ^ (k as u64) << 7;
    h ^= h >> 31;
    h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    h ^= h >> 29;
    let noise = (h % 1000) as f64 / 1000.0 - 0.5;
    ((smooth + noise * 0.6) * 100.0).round() as f32 / 100.0
}

/// Write one file; returns its path and size in bytes.
pub fn write(dir: &Path, spec: &Spec, progress: &dyn Fn(f32)) -> Result<(PathBuf, u64), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = dir.join(spec.file);
    let cpath = cs(path.to_str().ok_or("path is not UTF-8")?);
    let _g = nc::libnetcdf_lock.lock();
    let mut ncid = 0;
    // SAFETY: all pointers below point at live, correctly sized buffers.
    unsafe {
        check(
            nc::nc_create(cpath.as_ptr(), nc::NC_NETCDF4 | nc::NC_CLOBBER, &mut ncid),
            "create",
        )?;
        let mut old = 0;
        nc::nc_set_fill(ncid, nc::NC_NOFILL, &mut old);
        let title = "FirstLook synthetic benchmark data";
        check(
            nc::nc_put_att_text(
                ncid,
                nc::NC_GLOBAL,
                cs("title").as_ptr(),
                title.len(),
                title.as_ptr().cast(),
            ),
            "title",
        )?;
        let mut dimids = Vec::new();
        for (name, len) in &spec.dims {
            let mut id = 0;
            let l = if *name == "time" {
                nc::NC_UNLIMITED
            } else {
                *len
            };
            check(
                nc::nc_def_dim(ncid, cs(name).as_ptr(), l, &mut id),
                "def_dim",
            )?;
            dimids.push(id);
        }
        // 1-D coordinate variables.
        let mut coord_ids = Vec::new();
        for (k, (name, _)) in spec.dims.iter().enumerate() {
            let mut vid = 0;
            check(
                nc::nc_def_var(
                    ncid,
                    cs(name).as_ptr(),
                    nc::NC_DOUBLE,
                    1,
                    &dimids[k],
                    &mut vid,
                ),
                "def coord",
            )?;
            let units = match *name {
                "time" => "hours since 2000-01-01 00:00:00",
                "lat" => "degrees_north",
                "lon" => "degrees_east",
                "depth" => "m",
                _ => "m",
            };
            check(
                nc::nc_put_att_text(
                    ncid,
                    vid,
                    cs("units").as_ptr(),
                    units.len(),
                    units.as_ptr().cast(),
                ),
                "units",
            )?;
            coord_ids.push(vid);
        }
        let mut var = 0;
        check(
            nc::nc_def_var(
                ncid,
                cs(spec.var).as_ptr(),
                nc::NC_FLOAT,
                dimids.len() as i32,
                dimids.as_ptr(),
                &mut var,
            ),
            "def var",
        )?;
        check(
            nc::nc_def_var_chunking(ncid, var, nc::NC_CHUNKED, spec.chunks.as_ptr()),
            "chunking",
        )?;
        check(nc::nc_def_var_deflate(ncid, var, 1, 1, 1), "deflate")?;
        check(
            nc::nc_put_att_text(
                ncid,
                var,
                cs("units").as_ptr(),
                spec.units.len(),
                spec.units.as_ptr().cast(),
            ),
            "units",
        )?;
        check(nc::nc_enddef(ncid), "enddef")?;

        for (k, (name, len)) in spec.dims.iter().enumerate() {
            let vals: Vec<f64> = match *name {
                "time" => (0..*len).map(|t| t as f64 * 6.0).collect(),
                "lat" => (0..*len)
                    .map(|j| -90.0 + 180.0 * j as f64 / (*len - 1) as f64)
                    .collect(),
                "lon" => (0..*len).map(|i| 360.0 * i as f64 / *len as f64).collect(),
                "depth" => (0..*len)
                    .map(|d| (d as f64 * 1.3).powf(1.6) + 1.0)
                    .collect(),
                _ => (0..*len).map(|i| i as f64 * 100.0).collect(),
            };
            check(
                nc::nc_put_vara_double(
                    ncid,
                    coord_ids[k],
                    [0usize].as_ptr(),
                    [*len].as_ptr(),
                    vals.as_ptr(),
                ),
                "write coord",
            )?;
        }

        // Data, written one chunk-row band at a time to bound memory.
        let nd = spec.dims.len();
        let (ny, nx) = (spec.dims[nd - 2].1, spec.dims[nd - 1].1);
        let nt = spec.dims[0].1;
        let nk = if nd == 4 { spec.dims[1].1 } else { 1 };
        let band = spec.chunks[nd - 2].min(ny);
        let total = (nt * nk) as f32;
        let mut buf = vec![0f32; band * nx];
        for t in 0..nt {
            for k in 0..nk {
                let mut j0 = 0;
                while j0 < ny {
                    let h = band.min(ny - j0);
                    for j in 0..h {
                        for i in 0..nx {
                            buf[j * nx + i] = value(t, k, j0 + j, i, ny, nx);
                        }
                    }
                    let (start, count): (Vec<usize>, Vec<usize>) = if nd == 4 {
                        (vec![t, k, j0, 0], vec![1, 1, h, nx])
                    } else {
                        (vec![t, j0, 0], vec![1, h, nx])
                    };
                    check(
                        nc::nc_put_vara_float(
                            ncid,
                            var,
                            start.as_ptr(),
                            count.as_ptr(),
                            buf.as_ptr(),
                        ),
                        "write data",
                    )?;
                    j0 += h;
                }
                progress((t * nk + k + 1) as f32 / total);
            }
        }
        check(nc::nc_close(ncid), "close")?;
    }
    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    Ok((path, size))
}

pub fn generate(dir: &Path, scale: f64, only: Option<&str>) -> Result<(), String> {
    for spec in suite(scale)
        .into_iter()
        .filter(|s| only.is_none_or(|o| s.file.contains(o)))
    {
        let raw: usize = spec.dims.iter().map(|d| d.1).product::<usize>() * 4;
        println!(
            "writing {} ({:.2} GB uncompressed)…",
            spec.file,
            raw as f64 / 1e9
        );
        let t0 = Instant::now();
        let (path, size) = write(dir, &spec, &|f| {
            eprint!("\r  {:5.1}%", f * 100.0);
        })?;
        eprintln!();
        println!(
            "  {} — {:.2} GB on disk ({:.1}× compression) in {:.0} s",
            path.display(),
            size as f64 / 1e9,
            raw as f64 / size.max(1) as f64,
            t0.elapsed().as_secs_f64()
        );
    }
    Ok(())
}
