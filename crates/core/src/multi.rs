//! Many files as one dataset: the files of a folder, or those matching a
//! pattern like `tas_*.nc`, joined along their time (record) dimension,
//! like xarray's `open_mfdataset`.
//!
//! The files must hold the same variables on the same grid; only the length
//! of the joined dimension may differ. They are joined in name order. Time
//! values in files whose units differ (`days since 2000-01-01` in one,
//! `days since 2001-01-01` in the next) are converted to the first file's.

use crate::cf::Decoder;
use crate::cf::time::CfTime;
use crate::error::{Error, Result};
use crate::model::{DType, DatasetMeta, Group, Variable};
use crate::selection::{DimSlice, Hyperslab};
use crate::source::{CancelToken, DataSource, Location, NdArray, SharedSource, next_uid};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Whether `path` names several files: a pattern (`*` or `?` in its last
/// part).
pub fn is_pattern(path: &Path) -> bool {
    path.file_name()
        .map(|n| n.to_string_lossy().contains(['*', '?']))
        .unwrap_or(false)
}

/// Whether `name` matches `pattern` (`*` any run of characters, `?` one).
pub fn matches(pattern: &str, name: &str) -> bool {
    let (p, n): (Vec<char>, Vec<char>) = (pattern.chars().collect(), name.chars().collect());
    // Classic two-pointer wildcard match with backtracking to the last `*`.
    let (mut i, mut j) = (0usize, 0usize);
    let mut star: Option<(usize, usize)> = None;
    while j < n.len() {
        if i < p.len() && (p[i] == '?' || p[i] == n[j]) {
            i += 1;
            j += 1;
        } else if i < p.len() && p[i] == '*' {
            star = Some((i, j));
            i += 1;
        } else if let Some((si, sj)) = star {
            i = si + 1;
            j = sj + 1;
            star = Some((si, sj + 1));
        } else {
            return false;
        }
    }
    p[i..].iter().all(|&c| c == '*')
}

/// The data files a folder or a pattern names, in name order.
pub fn expand(path: &Path) -> Result<Vec<PathBuf>> {
    let (dir, pattern) = if path.is_dir() {
        (path.to_path_buf(), None)
    } else {
        let dir = path
            .parent()
            .filter(|d| !d.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        (dir.to_path_buf(), Some(name))
    };
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .map_err(|e| Error::Open {
            path: path.display().to_string(),
            reason: e.to_string(),
        })?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_file())
        .filter(|p| {
            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            match &pattern {
                Some(pat) => matches(pat, &name),
                // A folder: its data files, by extension.
                None => p
                    .extension()
                    .map(|x| x.to_string_lossy().to_lowercase())
                    .is_some_and(|x| crate::open::EXTENSIONS.contains(&x.as_str())),
            }
        })
        .collect();
    files.sort();
    if files.is_empty() {
        return Err(Error::Open {
            path: path.display().to_string(),
            reason: if pattern.is_some() {
                "no files match".into()
            } else {
                "the folder has no NetCDF or HDF5 files".into()
            },
        });
    }
    Ok(files)
}

/// Converts one file's time values to the first file's units.
#[derive(Debug, Clone, Copy)]
struct TimeFix {
    from: CfTime,
    to: CfTime,
}

impl TimeFix {
    fn apply(&self, v: f64) -> f64 {
        let (Some(s), Some(z)) = (self.from.absolute_seconds(v), self.to.absolute_seconds(0.0))
        else {
            return f64::NAN;
        };
        (s - z) / self.to.unit.seconds()
    }
}

/// Files joined along one dimension.
pub struct MultiSource {
    location: Location,
    uid: u64,
    meta: Arc<DatasetMeta>,
    parts: Vec<SharedSource>,
    /// Where each file starts along the joined dimension (and the total
    /// length last).
    starts: Vec<usize>,
    /// Variables along the joined dimension: the axis it is.
    joined: HashMap<String, usize>,
    /// Time variables whose units differ between files: per file, how to
    /// convert (`None` where they match the first file's).
    time_fix: HashMap<String, Vec<Option<TimeFix>>>,
    /// Variables packed differently between files (scale, offset, fill or
    /// valid range): decoded per file, served unpacked.
    decoders: HashMap<String, Vec<Decoder>>,
}

/// Attributes that say how stored values are packed or masked.
const PACKING: [&str; 8] = [
    "scale_factor",
    "add_offset",
    "_FillValue",
    "missing_value",
    "valid_range",
    "valid_min",
    "valid_max",
    "_Unsigned",
];

fn var_mut<'g>(g: &'g mut Group, path: &str) -> Option<&'g mut Variable> {
    if let Some(i) = g.variables.iter().position(|v| v.path == path) {
        return g.variables.get_mut(i);
    }
    g.groups.iter_mut().find_map(|c| var_mut(c, path))
}

/// The dimension to join along: the record (unlimited) dimension, else one
/// whose coordinate is a CF time.
fn join_dim(meta: &DatasetMeta) -> Option<String> {
    if let Some(d) = meta.root.dims.iter().find(|d| d.unlimited) {
        return Some(d.name.clone());
    }
    meta.root
        .dims
        .iter()
        .find(|d| {
            meta.variable(&format!("/{}", d.name))
                .and_then(|v| v.attr_str("units"))
                .is_some_and(|u| CfTime::parse(u, None).is_some())
        })
        .map(|d| d.name.clone())
}

fn dim_len(meta: &DatasetMeta, name: &str) -> Option<usize> {
    meta.root
        .dims
        .iter()
        .find(|d| d.name == name)
        .map(|d| d.len)
        .or_else(|| {
            meta.all_variables()
                .flat_map(|v| v.dims.iter())
                .find(|d| d.name == name)
                .map(|d| d.len)
        })
}

fn time_of(v: &Variable) -> Option<CfTime> {
    CfTime::parse(v.attr_str("units")?, v.attr_str("calendar"))
}

fn set_len(g: &mut Group, name: &str, len: usize) {
    for d in g.dims.iter_mut().filter(|d| d.name == name) {
        d.len = len;
    }
    for v in &mut g.variables {
        for d in v.dims.iter_mut().filter(|d| d.name == name) {
            d.len = len;
        }
    }
    for c in &mut g.groups {
        set_len(c, name, len);
    }
}

impl MultiSource {
    /// Join already opened `parts` (in order), naming the result `location`.
    pub fn new(location: Location, parts: Vec<SharedSource>) -> Result<MultiSource> {
        let fail = |reason: String| Error::Open {
            path: location.display(),
            reason,
        };
        let first = parts
            .first()
            .ok_or_else(|| fail("no files".into()))?
            .metadata();
        let dim = join_dim(&first).ok_or_else(|| {
            fail("the files have no time or record dimension to join them along".into())
        })?;
        let mut starts = vec![0usize];
        let mut joined = HashMap::new();
        for v in first.all_variables() {
            if let Some(a) = v.dims.iter().position(|d| d.name == dim) {
                joined.insert(v.path.clone(), a);
            }
        }
        let mut time_fix: HashMap<String, Vec<Option<TimeFix>>> = HashMap::new();
        let mut decoders: HashMap<String, Vec<Decoder>> = HashMap::new();
        let mut part_decoders: HashMap<String, Vec<Decoder>> = HashMap::new();
        for (i, p) in parts.iter().enumerate() {
            let m = p.metadata();
            let name = p.location().file_name();
            let n =
                dim_len(&m, &dim).ok_or_else(|| fail(format!("{name} has no dimension {dim}")))?;
            starts.push(starts[i] + n);
            for (path, &axis) in &joined {
                let want = first.variable(path).expect("listed from the first file");
                let got = m
                    .variable(path)
                    .ok_or_else(|| fail(format!("{name} has no variable {path}")))?;
                let same = got.dims.len() == want.dims.len()
                    && got
                        .dims
                        .iter()
                        .zip(&want.dims)
                        .enumerate()
                        .all(|(k, (a, b))| a.name == b.name && (k == axis || a.len == b.len));
                if !same {
                    return Err(fail(format!(
                        "{path} in {name} is on a different grid than in the first file"
                    )));
                }
                part_decoders
                    .entry(path.clone())
                    .or_default()
                    .push(Decoder::for_variable(got));
                if let (Some(from), Some(to)) = (time_of(got), time_of(want))
                    && from != to
                {
                    let fixes = time_fix
                        .entry(path.clone())
                        .or_insert_with(|| vec![None; parts.len()]);
                    fixes[i] = Some(TimeFix { from, to });
                }
            }
        }
        let total = *starts.last().unwrap_or(&0);
        let mut meta = (*first).clone();
        set_len(&mut meta.root, &dim, total);
        // Files packed differently are each decoded with their own
        // attributes (else all would be decoded with the first file's).
        for (path, ds) in part_decoders {
            if ds.iter().all(|d| *d == ds[0]) {
                continue;
            }
            if let Some(v) = var_mut(&mut meta.root, &path) {
                v.attrs.retain(|a| !PACKING.contains(&a.name.as_str()));
                v.attrs.push(crate::model::Attribute {
                    name: "_FillValue".into(),
                    value: crate::model::AttrValue::Floats(vec![f64::NAN]),
                });
                if v.dtype != DType::F64 {
                    v.dtype = DType::F32;
                }
            }
            decoders.insert(path, ds);
        }
        meta.title = format!("{} ({} files)", location.file_name(), parts.len());
        Ok(MultiSource {
            location,
            uid: next_uid(),
            meta: Arc::new(meta),
            parts,
            starts,
            joined,
            time_fix,
            decoders,
        })
    }

    /// The files joined, in order.
    pub fn parts(&self) -> &[SharedSource] {
        &self.parts
    }

    /// Read `slab` of `var` piece by piece from the files it spans, and
    /// put the pieces together along the joined axis.
    fn read_joined<T: Copy + Default + Send + Sync + 'static>(
        &self,
        var: &str,
        slab: &Hyperslab,
        cancel: &CancelToken,
        read: impl Fn(&SharedSource, &Hyperslab) -> Result<NdArray<T>>,
        fix: impl Fn(T, &TimeFix) -> T,
        decode: impl Fn(&Decoder, &mut [T]),
    ) -> Result<NdArray<T>> {
        let Some(&axis) = self.joined.get(var) else {
            return read(&self.parts[0], slab);
        };
        let shape = self
            .meta
            .variable(var)
            .ok_or_else(|| Error::NoSuchVariable(var.to_string()))?
            .shape();
        slab.validate(&shape)?;
        let sel = slab.0[axis];
        // Runs of selected indices that fall in the same file.
        let mut pieces: Vec<(usize, DimSlice)> = vec![];
        let mut i = 0;
        while i < sel.count {
            cancel.check()?;
            let g = sel.source_index(i);
            let f = self.starts.partition_point(|&s| s <= g) - 1;
            let end = self.starts[f + 1];
            // How many of the selected indices from here on are in file f.
            let n = (end - g).div_ceil(sel.stride).min(sel.count - i);
            pieces.push((
                f,
                DimSlice {
                    start: g - self.starts[f],
                    count: n,
                    stride: sel.stride,
                },
            ));
            i += n;
        }
        let fixes = self.time_fix.get(var);
        let decs = self.decoders.get(var);
        let mut arrays = Vec::with_capacity(pieces.len());
        for (f, d) in &pieces {
            let mut s = slab.clone();
            s.0[axis] = *d;
            let mut a = read(&self.parts[*f], &s)?;
            if let Some(d) = decs.map(|x| &x[*f]) {
                let mut data = a.data.to_vec();
                decode(d, &mut data);
                a = NdArray::new(a.shape, data);
            }
            if let Some(tf) = fixes.and_then(|x| x[*f].as_ref()) {
                let data: Vec<T> = a.data.iter().map(|&v| fix(v, tf)).collect();
                a = NdArray::new(a.shape, data);
            }
            arrays.push(a);
        }
        if arrays.len() == 1 {
            return Ok(arrays.pop().expect("one piece"));
        }
        let out_shape = slab.shape();
        let outer: usize = out_shape[..axis].iter().product();
        let inner: usize = out_shape[axis + 1..].iter().product();
        let mut out = Vec::with_capacity(out_shape.iter().product());
        for o in 0..outer {
            for a in &arrays {
                let run = a.shape[axis] * inner;
                out.extend_from_slice(&a.data[o * run..(o + 1) * run]);
            }
        }
        Ok(NdArray::new(out_shape, out))
    }
}

impl DataSource for MultiSource {
    fn location(&self) -> &Location {
        &self.location
    }
    fn uid(&self) -> u64 {
        self.uid
    }
    fn metadata(&self) -> Arc<DatasetMeta> {
        self.meta.clone()
    }
    fn read_f32(&self, var: &str, slab: &Hyperslab, cancel: &CancelToken) -> Result<NdArray<f32>> {
        self.read_joined(
            var,
            slab,
            cancel,
            |p, s| p.read_f32(var, s, cancel),
            |v, f| f.apply(v as f64) as f32,
            |d, x| d.apply_f32(x),
        )
    }
    fn read_f64(&self, var: &str, slab: &Hyperslab, cancel: &CancelToken) -> Result<NdArray<f64>> {
        self.read_joined(
            var,
            slab,
            cancel,
            |p, s| p.read_f64(var, s, cancel),
            |v, f| f.apply(v),
            |d, x| d.apply_f64(x),
        )
    }
    fn read_strings(&self, var: &str) -> Result<Vec<String>> {
        if !self.joined.contains_key(var) {
            return self.parts[0].read_strings(var);
        }
        let mut out = vec![];
        for p in &self.parts {
            out.extend(p.read_strings(var)?);
        }
        Ok(out)
    }
}

/// Open the files a folder or a pattern names as one dataset.
pub fn open_many(
    path: &Path,
    open: impl Fn(&Path) -> Result<SharedSource>,
) -> Result<SharedSource> {
    let files = expand(path)?;
    let parts = files.iter().map(|f| open(f)).collect::<Result<Vec<_>>>()?;
    Ok(Arc::new(MultiSource::new(
        Location::Local(path.to_path_buf()),
        parts,
    )?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::AttrValue;
    use crate::source::MemSource;

    fn s(v: &str) -> AttrValue {
        AttrValue::Str(v.into())
    }

    /// A file with `nt` times (from `t0`, in `units`) of a 2 × 3 field
    /// whose value is 100·(t0 + t) + 10·y + x.
    fn part(name: &str, t0: usize, nt: usize, units: &str) -> SharedSource {
        let times: Vec<f64> = (0..nt).map(|t| (t0 + t) as f64).collect();
        let mut field = vec![];
        for t in 0..nt {
            for y in 0..2 {
                for x in 0..3 {
                    field.push((100 * (t0 + t) + 10 * y + x) as f64);
                }
            }
        }
        Arc::new(MemSource::new(
            name,
            vec![
                ("time", vec![("time", nt)], vec![("units", s(units))], times),
                ("lat", vec![("lat", 2)], vec![], vec![0.0, 1.0]),
                (
                    "tas",
                    vec![("time", nt), ("lat", 2), ("lon", 3)],
                    vec![],
                    field,
                ),
            ],
        ))
    }

    /// A file of 2 times × 2 points packed with its own scale and offset
    /// (raw −999 is its fill), all values 290.1 but the last (missing).
    fn packed(name: &str, scale: f64, offset: f64, fill: bool) -> SharedSource {
        let raw = ((290.1 - offset) / scale).round();
        let mut v = vec![raw; 4];
        if fill {
            v[3] = -999.0;
        }
        Arc::new(MemSource::new(
            name,
            vec![
                (
                    "time",
                    vec![("time", 2)],
                    vec![("units", s("days since 2000-01-01"))],
                    vec![0.0, 1.0],
                ),
                (
                    "t2m",
                    vec![("time", 2), ("x", 2)],
                    vec![
                        ("scale_factor", AttrValue::Floats(vec![scale])),
                        ("add_offset", AttrValue::Floats(vec![offset])),
                        ("_FillValue", AttrValue::Floats(vec![-999.0])),
                    ],
                    v,
                ),
            ],
        ))
    }

    #[test]
    fn files_packed_differently_are_each_decoded_with_their_own_packing() {
        let src = MultiSource::new(
            Location::Local("era_*.nc".into()),
            vec![
                packed("a", 0.01, 250.0, false),
                packed("b", 0.002, 280.0, true),
            ],
        )
        .unwrap();
        let var = src.metadata().variable("/t2m").unwrap().clone();
        assert!(var.attr("scale_factor").is_none());
        let c = CancelToken::new();
        for slab in [
            Hyperslab::full(&var.shape()),
            Hyperslab(vec![
                DimSlice {
                    start: 2,
                    count: 2,
                    stride: 1,
                },
                DimSlice {
                    start: 0,
                    count: 2,
                    stride: 1,
                },
            ]),
        ] {
            let got = crate::coords::read_decoded_f32(&src, &var, &slab, &c).unwrap();
            let n = got.data.len();
            for (i, x) in got.data.iter().enumerate() {
                if i == n - 1 {
                    assert!(x.is_nan(), "fill decoded as {x}");
                } else {
                    assert!((x - 290.1).abs() < 1e-3, "{i}: {x}");
                }
            }
        }
        // Files packed alike keep their packing (decoded as before).
        let same = MultiSource::new(
            Location::Local("era_*.nc".into()),
            vec![
                packed("a", 0.01, 250.0, false),
                packed("b", 0.01, 250.0, false),
            ],
        )
        .unwrap();
        assert!(
            same.metadata()
                .variable("/t2m")
                .unwrap()
                .attr("scale_factor")
                .is_some()
        );
    }

    #[test]
    fn patterns_match_like_a_shell() {
        assert!(matches("tas_*.nc", "tas_2000.nc"));
        assert!(matches("tas_*.nc", "tas_.nc"));
        assert!(!matches("tas_*.nc", "pr_2000.nc"));
        assert!(matches("t?s*", "tas_x"));
        assert!(matches("*a*b", "xxaxxb"));
        assert!(!matches("*a*b", "xxaxxbc"));
    }

    #[test]
    fn files_join_along_time_and_reads_span_them() {
        let src = MultiSource::new(
            Location::Local("tas_*.nc".into()),
            vec![
                part("a", 0, 2, "days since 2000-01-01"),
                part("b", 2, 3, "days since 2000-01-01"),
                part("c", 5, 1, "days since 2000-01-01"),
            ],
        )
        .unwrap();
        let meta = src.metadata();
        assert_eq!(meta.variable("/tas").unwrap().shape(), vec![6, 2, 3]);
        assert_eq!(meta.title, "tas_*.nc (3 files)");
        let c = CancelToken::new();
        // A point series through every file.
        let slab = Hyperslab(vec![
            DimSlice::full(6),
            DimSlice::index(1),
            DimSlice::index(2),
        ]);
        let a = src.read_f64("/tas", &slab, &c).unwrap();
        assert_eq!(a.shape, vec![6, 1, 1]);
        assert_eq!(&*a.data, &[12.0, 112.0, 212.0, 312.0, 412.0, 512.0]);
        // Every other time from 1, two whole fields.
        let slab = Hyperslab(vec![
            DimSlice::strided(1, 6, 2),
            DimSlice::full(2),
            DimSlice::full(3),
        ]);
        let a = src.read_f32("/tas", &slab, &c).unwrap();
        assert_eq!(a.shape, vec![3, 2, 3]);
        let want: Vec<f32> = [1, 3, 5]
            .iter()
            .flat_map(|t| {
                (0..2).flat_map(move |y| (0..3).map(move |x| (100 * t + 10 * y + x) as f32))
            })
            .collect();
        assert_eq!(&*a.data, &want[..]);
        // Variables off the joined dimension come from the first file.
        let lat = src
            .read_f64("/lat", &Hyperslab(vec![DimSlice::full(2)]), &c)
            .unwrap();
        assert_eq!(&*lat.data, &[0.0, 1.0]);
    }

    #[test]
    fn time_units_that_differ_are_converted() {
        let src = MultiSource::new(
            Location::Local("x/*".into()),
            vec![
                part("a", 0, 2, "days since 2000-01-01"),
                // Its own epoch: day 0 here is 2000-01-03, day 2 of the first.
                part("b", 0, 2, "hours since 2000-01-03"),
            ],
        )
        .unwrap();
        let t = src
            .read_f64(
                "/time",
                &Hyperslab(vec![DimSlice::full(4)]),
                &CancelToken::new(),
            )
            .unwrap();
        assert_eq!(&*t.data, &[0.0, 1.0, 2.0, 2.0 + 1.0 / 24.0]);
    }

    #[test]
    fn files_on_different_grids_are_refused() {
        let other = Arc::new(MemSource::new(
            "b",
            vec![
                (
                    "time",
                    vec![("time", 1)],
                    vec![("units", s("days since 2000-01-01"))],
                    vec![0.0],
                ),
                (
                    "tas",
                    vec![("time", 1), ("lat", 3), ("lon", 3)],
                    vec![],
                    vec![0.0; 9],
                ),
            ],
        ));
        let err = MultiSource::new(
            Location::Local("x/*".into()),
            vec![part("a", 0, 1, "days since 2000-01-01"), other],
        )
        .err()
        .expect("refused");
        assert!(err.to_string().contains("different grid"), "{err}");
    }
}
