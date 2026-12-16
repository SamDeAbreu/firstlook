//! Saving a derived variable into the NetCDF file it is computed from.
//!
//! The file is open read-only (netCDF-C, plus a second HDF5 handle for
//! parallel chunk reads), and HDF5 will not open a file for writing that
//! this process already has open for reading. The derived values are
//! computed from that open file, so it cannot simply be closed first.
//! Saving therefore runs in two phases:
//!
//! 1. **Compute.** The variable is read through its [`DerivedSource`] in
//!    pieces of at most [`PIECE_BYTES`] along its slowest dimensions,
//!    exactly as tiles and exports read it, and each piece is written
//!    (byte-shuffled, LZ4-compressed) to a temporary file next to the data.
//!    The dataset stays usable meanwhile, and cancelling leaves the data
//!    file untouched.
//! 2. **Write.** [`DataSource::append_to_file`] closes the source's handles
//!    (reads wait), opens the file for writing, defines the dimensions and
//!    variables, copies the pieces in, closes it and opens it read-only
//!    again with fresh metadata. The variable carries [`INCOMPLETE_ATTR`]
//!    until its last value is written, so a save stopped half-way leaves a
//!    variable that says so; saving again under that name completes it.
//!    (It is not written under a temporary name and renamed: netCDF-C's
//!    rename leaves dimension scales that newer HDF5 versions refuse.)
//!
//! The derived definition stays. If the stored variable takes the derived
//! variable's own name, the derived one is renamed (`<name>_derived`).

use crate::error::{Error, Result};
use crate::model::{AttrValue, Attribute, Variable};
use crate::selection::{DimSlice, Hyperslab};
use serde::{Deserialize, Serialize};

/// Largest piece computed and written at once (bytes of `f32`).
pub const PIECE_BYTES: usize = 64 << 20;

/// Share of the progress of a save spent computing (the rest is writing).
pub const COMPUTE_SHARE: f32 = 0.8;

/// Attribute describing how a saved variable was computed.
pub const DERIVATION_ATTR: &str = "firstlook_derivation";

/// Attribute of a saved variable whose values are still being written (or
/// were never all written: the save stopped). Removed once complete.
pub const INCOMPLETE_ATTR: &str = "firstlook_incomplete";

/// The file a dataset's derived variables can be saved into.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveTarget {
    /// The file, as shown to the user.
    pub file: String,
    /// NetCDF-3 (classic, 64-bit offset or CDF5): adding a variable may
    /// rewrite the whole file.
    pub classic: bool,
}

/// What saving did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedVar {
    /// The new variable in the file.
    pub path: String,
    /// Dimensions added to the file, with their coordinate variables when
    /// there were any (`(dimension, coordinate written)`).
    pub dims: Vec<(String, bool)>,
    /// Length-1 dimensions left out (what a mean or other reduction keeps).
    pub dropped: Vec<String>,
    /// Derived variables renamed because the file now uses their path:
    /// (old path, new path).
    pub renamed: Vec<(String, String)>,
    /// The file written.
    pub file: String,
}

/// One variable to add to a file.
#[derive(Debug, Clone)]
pub struct AppendVar {
    pub name: String,
    /// Dimension names (existing ones or ones in [`AppendPlan::new_dims`]).
    pub dims: Vec<String>,
    pub shape: Vec<usize>,
    /// String attributes (a NaN `_FillValue` is added).
    pub attrs: Vec<Attribute>,
    /// Chunk shape for NetCDF-4 files.
    pub chunks: Option<Vec<usize>>,
    /// How many pieces the caller supplies.
    pub pieces: usize,
}

/// Variables to add to the group `group` of a file, with the dimensions
/// they need. The last variable is the one saved: it carries
/// [`INCOMPLETE_ATTR`] until every piece is written.
#[derive(Debug, Clone)]
pub struct AppendPlan {
    pub group: String,
    pub new_dims: Vec<(String, usize)>,
    pub vars: Vec<AppendVar>,
    /// The last variable is in the file already, left incomplete by a save
    /// that stopped: its values are written again instead of defining it.
    pub reuse: bool,
}

/// Supplies piece `p` of variable `v` of a plan: where it goes (in the
/// variable's own dimensions) and its values, row-major.
pub type PieceFn<'a> = dyn FnMut(usize, usize) -> Result<(Hyperslab, Vec<f32>)> + 'a;

/// Whether `name` can name a new NetCDF variable (without a group): not
/// empty, at most 256 bytes, starting with a letter, digit or underscore
/// (or any non-ASCII character), without `/`, control characters or
/// trailing spaces.
pub fn valid_name(name: &str) -> std::result::Result<(), String> {
    if name.is_empty() {
        return Err("give the variable a name".into());
    }
    if name.len() > 256 {
        return Err("the name is too long (at most 256 bytes)".into());
    }
    let first = name.chars().next().unwrap_or(' ');
    if !(first.is_ascii_alphanumeric() || first == '_' || !first.is_ascii()) {
        return Err("a NetCDF name starts with a letter, digit or underscore".into());
    }
    if name.contains('/') || name.chars().any(char::is_control) {
        return Err("a NetCDF name has no slashes or control characters".into());
    }
    if name.ends_with(char::is_whitespace) {
        return Err("a NetCDF name does not end with a space".into());
    }
    Ok(())
}

/// Bytes the saved variable takes uncompressed (`f32`), length-1 reduced
/// dimensions included (they do not change the count).
pub fn estimated_bytes(var: &Variable) -> u64 {
    var.dims.iter().map(|d| d.len as u64).product::<u64>() * 4
}

/// Pieces covering `shape` in row-major order, each at most `max` elements:
/// runs along the outermost dimension whose inner part fits (a whole number
/// of chunks along it when it holds one), single indices before it.
pub fn pieces(shape: &[usize], chunks: Option<&[usize]>, max: usize) -> Vec<Hyperslab> {
    let max = max.max(1);
    if shape.contains(&0) {
        return vec![];
    }
    if shape.is_empty() {
        return vec![Hyperslab(vec![])];
    }
    let rank = shape.len();
    let inner = |k: usize| shape[k + 1..].iter().product::<usize>();
    let k = (0..rank).find(|&k| inner(k) <= max).unwrap_or(rank - 1);
    let mut run = (max / inner(k)).clamp(1, shape[k]);
    if let Some(c) = chunks.and_then(|c| c.get(k)).copied().filter(|&c| c > 0)
        && run >= c
    {
        run -= run % c;
    }
    let mut out = vec![];
    let mut outer = vec![0usize; k];
    loop {
        let mut s = 0;
        while s < shape[k] {
            let n = run.min(shape[k] - s);
            let mut slab: Vec<DimSlice> = outer.iter().map(|&i| DimSlice::index(i)).collect();
            slab.push(DimSlice::range(s, s + n));
            slab.extend(shape[k + 1..].iter().map(|&l| DimSlice::full(l)));
            out.push(Hyperslab(slab));
            s += n;
        }
        // Next index of the dimensions before k.
        let mut d = k;
        loop {
            if d == 0 {
                return out;
            }
            d -= 1;
            outer[d] += 1;
            if outer[d] < shape[d] {
                break;
            }
            outer[d] = 0;
        }
    }
}

/// The attributes a saved variable gets from its derived variable: its
/// string attributes, without FirstLook's own, plus `firstlook_derivation`.
pub fn saved_attrs(var: &Variable) -> Vec<Attribute> {
    let mut out: Vec<Attribute> = var
        .attrs
        .iter()
        .filter(|a| !a.name.starts_with("firstlook_") && !a.name.starts_with('_'))
        .filter_map(|a| match &a.value {
            AttrValue::Str(_) => Some(a.clone()),
            AttrValue::Strs(v) => Some(Attribute {
                name: a.name.clone(),
                value: AttrValue::Str(v.join(", ")),
            }),
            _ => None,
        })
        .collect();
    let how = var
        .attr_str(crate::analysis::DERIVED_ATTR)
        .or(var.attr_str("long_name"))
        .unwrap_or(&var.name);
    out.push(Attribute {
        name: DERIVATION_ATTR.into(),
        value: AttrValue::Str(format!("{how} (computed by FirstLook {})", crate::VERSION)),
    });
    out
}

/// Whether `var` is the coordinate of its own dimension (a section's
/// distance), which is saved with the variable using it, not alone.
pub fn is_companion(var: &Variable) -> bool {
    var.dims.len() == 1 && var.dims[0].name == var.name
}

/// Fails unless the file at `path` can be opened for writing.
pub fn check_writable(path: &std::path::Path) -> Result<()> {
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .map(|_| ())
        .map_err(|e| {
            Error::Other(format!(
                "{} cannot be written to ({}): FirstLook can only add variables to files you may change",
                path.display(),
                match e.kind() {
                    std::io::ErrorKind::PermissionDenied => "permission denied".to_string(),
                    _ => e.to_string(),
                }
            ))
        })
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::save_derived;

/// Saving needs the file system: not in the browser.
#[cfg(target_arch = "wasm32")]
pub fn save_derived(
    _src: &crate::analysis::DerivedSource,
    _var: &str,
    _name: &str,
    _cancel: &crate::CancelToken,
    _progress: &dyn Fn(f32),
) -> Result<SavedVar> {
    Err(Error::Other(
        "saving into a file is not available in the browser".into(),
    ))
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use crate::analysis::DerivedSource;
    use crate::model::{join_path, parent_path};
    use crate::source::{CancelToken, DataSource, Location};
    use std::io::{Read, Seek, SeekFrom, Write};
    use std::path::{Path, PathBuf};

    /// Save derived variable `var` of `src` into the file `src` reads, as
    /// `name` in the same group, computing all of it. See the module
    /// documentation.
    pub fn save_derived(
        src: &DerivedSource,
        var: &str,
        name: &str,
        cancel: &CancelToken,
        progress: &dyn Fn(f32),
    ) -> Result<SavedVar> {
        let base = src.base();
        let target = base.save_target().map_err(Error::Other)?;
        if let Location::Local(p) = base.location() {
            check_writable(p)?;
        }
        let plan = plan(src, var, name)?;
        let Planned {
            mut append,
            derived,
            coords,
            renamed,
            dropped,
            dims,
        } = plan;

        // 1. Compute into a temporary file.
        let slabs = pieces(
            &derived.shape(),
            derived.storage.chunks.as_deref(),
            PIECE_BYTES / 4,
        );
        let main = append.vars.len() - 1;
        append.vars[main].pieces = slabs.len();
        let total: usize = derived.dims.iter().map(|d| d.len).product::<usize>().max(1);
        // What the values depend on, to check nothing changed meanwhile.
        let defined = (src.specs(), src.radius().to_bits());
        let mut temp = TempPieces::create(base.location())?;
        let mut done = 0usize;
        progress(0.0);
        for slab in &slabs {
            cancel.check()?;
            let a = crate::coords::read_decoded_f32(src, &derived, slab, cancel)?;
            temp.push(&a.data)?;
            done += a.data.len();
            progress(COMPUTE_SHARE * done as f32 / total as f32);
        }
        let mut coord_values = vec![];
        for c in &coords {
            let a = crate::coords::read_decoded_f32(src, c, &Hyperslab::full(&c.shape()), cancel)?;
            coord_values.push(a.data.to_vec());
        }
        cancel.check()?;
        if (src.specs(), src.radius().to_bits()) != defined {
            return Err(Error::Other(format!(
                "{} or a variable it reads was changed while it was computed: nothing was written, save it again",
                derived.name
            )));
        }

        // 2. Write into the file.
        let keep: Vec<bool> = derived
            .dims
            .iter()
            .map(|d| !dropped.contains(&d.name))
            .collect();
        let mut supply = |v: usize, p: usize| -> Result<(Hyperslab, Vec<f32>)> {
            if v < coord_values.len() {
                let vals = coord_values[v].clone();
                return Ok((Hyperslab(vec![DimSlice::full(vals.len())]), vals));
            }
            let slab = &slabs[p];
            let vals = temp.read(p)?;
            let kept = slab
                .0
                .iter()
                .zip(&keep)
                .filter(|(_, k)| **k)
                .map(|(s, _)| *s)
                .collect();
            Ok((Hyperslab(kept), vals))
        };
        let written = base.append_to_file(&append, &mut supply, cancel, &|f| {
            progress(COMPUTE_SHARE + (1.0 - COMPUTE_SHARE) * f)
        });
        drop(temp);
        if let Err(e) = written {
            // A variable may have been added part-way: list it.
            src.rebase(&[]);
            return Err(e);
        }

        // 3. The derived source takes the new metadata.
        let renamed = src.rebase(&renamed);
        progress(1.0);
        Ok(SavedVar {
            path: join_path(&append.group, name),
            dims,
            dropped,
            renamed,
            file: target.file,
        })
    }

    struct Planned {
        append: AppendPlan,
        derived: Variable,
        /// Coordinate variables of new dimensions, written first.
        coords: Vec<Variable>,
        /// Derived variables to rename after saving: (path, new name).
        renamed: Vec<(String, String)>,
        dropped: Vec<String>,
        dims: Vec<(String, bool)>,
    }

    /// Check that `var` can be saved as `name` and work out what to write.
    fn plan(src: &DerivedSource, var: &str, name: &str) -> Result<Planned> {
        let meta = src.metadata();
        let base_meta = src.base().metadata();
        let fail = |m: String| Err(Error::Other(m));
        let derived = match meta.variable(var) {
            Some(v) if src.is_derived(var) => v.clone(),
            Some(_) => return fail(format!("{var} is stored in the file already")),
            None => return Err(Error::NoSuchVariable(var.to_string())),
        };
        if derived.name.starts_with("__firstlook") {
            return fail(format!("{} is an internal helper", derived.name));
        }
        if is_companion(&derived) {
            return fail(format!(
                "{} is a section's distance coordinate: it is saved with its section",
                derived.name
            ));
        }
        valid_name(name).map_err(Error::Other)?;
        let group = parent_path(var);
        let path = join_path(&group, name);
        // A variable left by a save that stopped is completed; any other
        // stored variable keeps its name.
        let unfinished = match base_meta.variable(&path) {
            Some(v) if v.attr_str(INCOMPLETE_ATTR).is_some() => Some(v.clone()),
            Some(_) => return fail(format!("the file already has a variable {name}")),
            None => None,
        };
        if path != var && src.is_derived(&path) {
            return fail(format!(
                "{name} is the name of another derived variable: choose another name"
            ));
        }
        // Dimensions visible from the group: its own and its parents'.
        let mut visible: Vec<&crate::model::Dimension> = vec![];
        let mut scope = group.clone();
        loop {
            if let Some(g) = base_meta.root.walk().into_iter().find(|g| g.path == scope) {
                visible.extend(g.dims.iter());
            }
            if scope == "/" {
                break;
            }
            scope = parent_path(&scope);
        }
        let find_dim = |n: &str| visible.iter().find(|d| d.name == n).copied();
        if find_dim(name).is_some() {
            return fail(format!(
                "{name} is the name of a dimension in the file: choose another name"
            ));
        }
        let mut new_dims = vec![];
        let mut dropped = vec![];
        let mut saved_dims = vec![];
        for d in &derived.dims {
            if d.len == 0 {
                return fail(format!("{} has no values along {}", derived.name, d.name));
            }
            valid_name(&d.name).map_err(|e| {
                Error::Other(format!("its dimension {} cannot be stored: {e}", d.name))
            })?;
            match find_dim(&d.name) {
                Some(f) if f.len == d.len => saved_dims.push(d.clone()),
                // A mean or other reduction keeps the dimension, length 1.
                Some(_) if d.len == 1 => dropped.push(d.name.clone()),
                Some(f) => {
                    return fail(format!(
                        "its dimension {} has {} points, but the file's {} has {}: it cannot be stored under that name",
                        d.name, d.len, f.name, f.len
                    ));
                }
                None => {
                    new_dims.push((d.name.clone(), d.len));
                    saved_dims.push(d.clone());
                }
            }
        }
        if let Some(u) = &unfinished {
            let same = u.dims.len() == saved_dims.len()
                && u.dims
                    .iter()
                    .zip(&saved_dims)
                    .all(|(a, b)| a.name == b.name && a.len == b.len);
            if !same {
                return fail(format!(
                    "the file has an incomplete {name} from a save that stopped, with other dimensions: choose another name (`ncks -x -v {name} in.nc out.nc` copies the file without it)"
                ));
            }
        }
        // Coordinates of new dimensions (a section's distance), when the
        // derived source has them and the file does not use the name.
        let mut coords = vec![];
        let mut dims = vec![];
        for (dname, len) in &new_dims {
            let c = meta.resolve_in_scope(var, dname).filter(|c| {
                src.is_derived(&c.path)
                    && c.dims.len() == 1
                    && c.dims[0].name == *dname
                    && c.dims[0].len == *len
                    && base_meta.resolve_in_scope(var, dname).is_none()
                    && parent_path(&c.path) == group
            });
            dims.push((dname.clone(), c.is_some()));
            coords.extend(c.cloned());
        }
        // The stored variable takes the derived one's own name: the derived
        // one is renamed, and variables reading it then read the stored
        // values, which must have its shape.
        let mut renamed = vec![];
        if path == var {
            let users = src.dependents(var);
            if !users.is_empty() && !dropped.is_empty() {
                return fail(format!(
                    "{} is read by {}, and stored it would lose its length-1 dimension{} {}: save it under another name",
                    derived.name,
                    users.join(", "),
                    if dropped.len() == 1 { "" } else { "s" },
                    dropped.join(", ")
                ));
            }
            let taken = |n: &str| {
                let p = join_path(&group, n);
                meta.variable(&p).is_some() || base_meta.variable(&p).is_some()
            };
            let mut new = format!("{name}_derived");
            let mut i = 2;
            while taken(&new) {
                new = format!("{name}_derived_{i}");
                i += 1;
            }
            renamed.push((var.to_string(), new));
        }
        let mut vars: Vec<AppendVar> = coords
            .iter()
            .map(|c| AppendVar {
                name: c.name.clone(),
                dims: vec![c.dims[0].name.clone()],
                shape: c.shape(),
                attrs: saved_attrs(c),
                chunks: None,
                pieces: 1,
            })
            .collect();
        let chunks = derived.storage.chunks.as_ref().map(|c| {
            derived
                .dims
                .iter()
                .zip(c)
                .filter(|(d, _)| !dropped.contains(&d.name))
                .map(|(d, &c)| c.clamp(1, d.len.max(1)))
                .collect()
        });
        vars.push(AppendVar {
            name: name.to_string(),
            dims: saved_dims.iter().map(|d| d.name.clone()).collect(),
            shape: saved_dims.iter().map(|d| d.len).collect(),
            attrs: saved_attrs(&derived),
            chunks,
            pieces: 0,
        });
        Ok(Planned {
            append: AppendPlan {
                group,
                new_dims,
                vars,
                reuse: unfinished.is_some(),
            },
            derived,
            coords,
            renamed,
            dropped,
            dims,
        })
    }

    /// Pieces of values in a temporary file, byte-shuffled and
    /// LZ4-compressed; deleted when dropped.
    struct TempPieces {
        path: PathBuf,
        file: std::fs::File,
        /// (offset, compressed length, values) per piece.
        index: Vec<(u64, usize, usize)>,
        end: u64,
    }

    impl TempPieces {
        /// Next to the data file (same file system, which must have room
        /// for the variable anyway), else in the temporary directory.
        fn create(loc: &Location) -> Result<TempPieces> {
            static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let name = format!(
                ".{}.firstlook-save-{}-{n}.tmp",
                loc.file_name(),
                std::process::id()
            );
            let mut dirs = vec![];
            if let Location::Local(p) = loc
                && let Some(d) = p.parent()
            {
                dirs.push(if d.as_os_str().is_empty() {
                    PathBuf::from(".")
                } else {
                    d.to_path_buf()
                });
            }
            dirs.push(std::env::temp_dir());
            let mut last = None;
            for d in dirs {
                let path = d.join(&name);
                match std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create_new(true)
                    .open(&path)
                {
                    Ok(file) => {
                        return Ok(TempPieces {
                            path,
                            file,
                            index: vec![],
                            end: 0,
                        });
                    }
                    Err(e) => last = Some(e),
                }
            }
            Err(Error::Other(format!(
                "no room for the computed values: {}",
                last.map(|e| e.to_string()).unwrap_or_default()
            )))
        }

        fn push(&mut self, vals: &[f32]) -> Result<()> {
            let n = vals.len();
            let mut planes = vec![0u8; n * 4];
            for (i, v) in vals.iter().enumerate() {
                for (b, byte) in v.to_le_bytes().into_iter().enumerate() {
                    planes[b * n + i] = byte;
                }
            }
            let packed = lz4_flex::compress(&planes);
            self.file
                .write_all(&packed)
                .map_err(|e| Error::Other(format!("writing the computed values: {e}")))?;
            self.index.push((self.end, packed.len(), n));
            self.end += packed.len() as u64;
            Ok(())
        }

        fn read(&mut self, p: usize) -> Result<Vec<f32>> {
            let (off, len, n) = self.index[p];
            let mut packed = vec![0u8; len];
            self.file.seek(SeekFrom::Start(off))?;
            self.file.read_exact(&mut packed)?;
            let planes = lz4_flex::decompress(&packed, n * 4)
                .map_err(|e| Error::Other(format!("reading the computed values: {e}")))?;
            Ok((0..n)
                .map(|i| f32::from_le_bytes(std::array::from_fn(|b| planes[b * n + i])))
                .collect())
        }
    }

    impl Drop for TempPieces {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.path);
        }
    }

    /// For tests: where temporary pieces of a save next to `path` go.
    #[doc(hidden)]
    pub fn temp_files_next_to(path: &Path) -> Vec<PathBuf> {
        let Some(dir) = path.parent() else {
            return vec![];
        };
        std::fs::read_dir(dir)
            .map(|r| {
                r.filter_map(|e| e.ok())
                    .map(|e| e.path())
                    .filter(|p| {
                        p.file_name()
                            .is_some_and(|n| n.to_string_lossy().contains(".firstlook-save-"))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[doc(hidden)]
pub use native::temp_files_next_to;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_cover_the_array_in_order() {
        for (shape, chunks, max) in [
            (vec![4, 5, 6], None, 30),
            (vec![4, 5, 6], Some(vec![2, 5, 6]), 100),
            (vec![4, 5, 6], None, 7),
            (vec![3, 1, 7], Some(vec![1, 1, 4]), 5),
            (vec![9], None, 4),
            (vec![], None, 4),
        ] {
            let ps = pieces(&shape, chunks.as_deref(), max);
            let n: usize = ps.iter().map(|p| p.num_elements().unwrap()).sum();
            assert_eq!(n, shape.iter().product::<usize>(), "{shape:?}");
            // In row-major order: each piece starts where the last ended.
            let mut next = 0usize;
            for p in &ps {
                assert!(p.num_elements().unwrap() <= max);
                let mut off = 0;
                let mut stride = 1;
                for (d, s) in p.0.iter().enumerate().rev() {
                    off += s.start * stride;
                    stride *= shape[d];
                }
                assert_eq!(off, next, "{shape:?} {p:?}");
                next += p.num_elements().unwrap();
            }
        }
        // Whole chunks along the split dimension.
        let ps = pieces(&[10, 4, 4], Some(&[3, 4, 4]), 16 * 7);
        assert!(
            ps.iter()
                .all(|p| p.0[0].count % 3 == 0 || p.0[0].end() == 10)
        );
        assert_eq!(ps[0].0[0].count, 6);
    }

    #[test]
    fn names() {
        assert!(valid_name("vort_850").is_ok());
        assert!(valid_name("_x").is_ok());
        assert!(valid_name("2m").is_ok());
        assert!(valid_name("Θ").is_ok());
        for bad in ["", "a/b", "-x", "x ", "a\nb"] {
            assert!(valid_name(bad).is_err(), "{bad:?}");
        }
    }
}
