//! Saving a derived variable to a new NetCDF file.
//!
//! The data file is never written to: the derived variable is computed in
//! full and written, with its coordinates, to a new NetCDF-4 file. That
//! file is written under a temporary name next to where it goes and only
//! takes its name once complete, so a save that stops (cancelled, failed,
//! the program killed, the disk full) leaves no half-written file under
//! that name, and never touches an existing one unless asked to replace
//! it. A file open in FirstLook (any dataset's) is never replaced.
//!
//! The new file holds:
//! - the variable, 32-bit floats with a NaN `_FillValue`, its dimensions
//!   as they are (length-1 ones a mean keeps included), chunked like the
//!   data and compressed;
//! - the coordinate variable of each dimension (decoded, 64-bit), with its
//!   `bounds` variable, the auxiliary coordinates the variable names in its
//!   `coordinates` attribute when they fit its dimensions, and its
//!   `grid_mapping` variable;
//! - the data file's global attributes, with a line added to `history`.
//!
//! The values are read through the [`DerivedSource`] in pieces of at most
//! [`PIECE_BYTES`], exactly as tiles and exports read them, and written as
//! they are computed.

use crate::error::{Error, Result};
use crate::model::{AttrValue, Attribute, Variable};
use serde::{Deserialize, Serialize};

/// Largest piece computed and written at once (bytes of `f32`).
pub const PIECE_BYTES: usize = 64 << 20;

/// Attribute describing how a saved variable was computed.
pub const DERIVATION_ATTR: &str = "firstlook_derivation";

/// Where a dataset's derived variables are saved by default: next to its
/// data, on the machine that holds it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveTarget {
    /// The data file (or the pattern of several), a path on that machine.
    pub file: String,
}

impl SaveTarget {
    /// `<folder>/<data file's name>_<name>.nc`.
    pub fn default_dest(&self, name: &str) -> String {
        default_dest(&self.file, name)
    }
}

/// What saving wrote.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedFile {
    /// The new file, a path on the machine that holds the data.
    pub file: String,
    /// The variable's name in it.
    pub var: String,
    /// The other variables written with it (coordinates and the like).
    pub with: Vec<String>,
    /// Whether an existing file was replaced.
    pub replaced: bool,
}

/// `<folder>/<file's stem>_<name>.nc` for data file `file` (a path with `/`
/// or `\` separators; wildcards of a pattern of several files dropped).
pub fn default_dest(file: &str, name: &str) -> String {
    let cut = file.rfind(['/', '\\']).map(|i| i + 1).unwrap_or(0);
    let (dir, base) = file.split_at(cut);
    let stem = match base.rfind('.') {
        Some(i) if i > 0 => &base[..i],
        _ => base,
    };
    let stem: String = stem
        .chars()
        .filter(|c| !matches!(c, '*' | '?' | '[' | ']' | '{' | '}'))
        .collect();
    let stem = stem.trim_matches(['_', '-', '.', ' ']);
    if stem.is_empty() {
        format!("{dir}{name}.nc")
    } else {
        format!("{dir}{stem}_{name}.nc")
    }
}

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

/// Bytes the saved variable takes uncompressed (`f32`).
pub fn estimated_bytes(var: &Variable) -> u64 {
    var.dims.iter().map(|d| d.len as u64).product::<u64>() * 4
}

/// Pieces covering `shape` in row-major order, each at most `max` elements:
/// runs along the outermost dimension whose inner part fits (a whole number
/// of chunks along it when it holds one), single indices before it.
pub fn pieces(
    shape: &[usize],
    chunks: Option<&[usize]>,
    max: usize,
) -> Vec<crate::selection::Hyperslab> {
    use crate::selection::{DimSlice, Hyperslab};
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

/// The attributes a coordinate (or other companion variable) keeps once
/// its values are written decoded: all but packing, fill and valid-range
/// attributes (which describe the stored, not the decoded, values) and
/// hidden or FirstLook's own ones.
pub fn decoded_attrs(var: &Variable) -> Vec<Attribute> {
    var.attrs
        .iter()
        .filter(|a| {
            !a.name.starts_with('_')
                && !a.name.starts_with("firstlook_")
                && !matches!(
                    a.name.as_str(),
                    "scale_factor"
                        | "add_offset"
                        | "missing_value"
                        | "valid_range"
                        | "valid_min"
                        | "valid_max"
                )
        })
        .cloned()
        .collect()
}

/// Whether `var` is the coordinate of its own dimension (a section's
/// distance), which is saved with the variable using it, not alone.
pub fn is_companion(var: &Variable) -> bool {
    var.dims.len() == 1 && var.dims[0].name == var.name
}

#[cfg(feature = "netcdf")]
pub use native::save_derived;

/// Saving needs the NetCDF library: not in the browser.
#[cfg(not(feature = "netcdf"))]
pub fn save_derived(
    _src: &crate::analysis::DerivedSource,
    _var: &str,
    _name: &str,
    _dest: &str,
    _replace: bool,
    _cancel: &crate::CancelToken,
    _progress: &dyn Fn(f32),
) -> Result<SavedFile> {
    Err(Error::Other(
        "saving files is not available in the browser".into(),
    ))
}

#[cfg(feature = "netcdf")]
mod native {
    use super::*;
    use crate::analysis::DerivedSource;
    use crate::backends::netcdf::{NewFile, NewVar, OutData};
    use crate::selection::Hyperslab;
    use crate::source::{CancelToken, DataSource};
    use std::path::{Path, PathBuf};

    /// Save derived variable `var` of `src` as `name` in a new NetCDF file
    /// at `dest`, computing all of it. An existing file at `dest` is
    /// replaced only when `replace` is set, and never one open in
    /// FirstLook. See the module documentation.
    pub fn save_derived(
        src: &DerivedSource,
        var: &str,
        name: &str,
        dest: &str,
        replace: bool,
        cancel: &CancelToken,
        progress: &dyn Fn(f32),
    ) -> Result<SavedFile> {
        let dest = PathBuf::from(dest);
        check_dest(&dest, replace)?;
        let planned = plan(src, var, name)?;
        let file = NewFile {
            dims: planned.dims.clone(),
            global: planned.global.clone(),
            vars: planned.vars.iter().map(|(v, _, _)| v.clone()).collect(),
        };
        let total: usize = planned
            .vars
            .iter()
            .map(|(_, v, _)| v.dims.iter().map(|d| d.len).product::<usize>())
            .sum::<usize>()
            .max(1);
        // What the values depend on, to check nothing changed meanwhile.
        let defined = (src.specs(), src.radius().to_bits());
        let part = Part::create(&dest)?;
        let mut done = 0usize;
        progress(0.0);
        let mut supply = |i: usize, slab: &Hyperslab| -> Result<OutData> {
            cancel.check()?;
            let (_, v, wide) = &planned.vars[i];
            let out = if *wide {
                OutData::F64(
                    crate::coords::read_decoded_f64(src, v, slab, cancel)?
                        .data
                        .to_vec(),
                )
            } else {
                OutData::F32(
                    crate::coords::read_decoded_f32(src, v, slab, cancel)?
                        .data
                        .to_vec(),
                )
            };
            done += slab.num_elements().unwrap_or(0);
            progress(0.99 * done as f32 / total as f32);
            Ok(out)
        };
        crate::backends::netcdf::create_netcdf(&part.path, &file, &mut supply)?;
        cancel.check()?;
        if (src.specs(), src.radius().to_bits()) != defined {
            return Err(Error::Other(format!(
                "{} or a variable it reads was changed while it was computed: nothing was saved, save it again",
                planned.derived.name
            )));
        }
        let replaced = part.publish(&dest, replace)?;
        progress(1.0);
        Ok(SavedFile {
            file: dest.display().to_string(),
            var: name.to_string(),
            with: planned
                .vars
                .iter()
                .map(|(v, _, _)| v.name.clone())
                .filter(|n| n != name)
                .collect(),
            replaced,
        })
    }

    /// Fails unless `dest` is a file that may be created (or replaced).
    fn check_dest(dest: &Path, replace: bool) -> Result<()> {
        let fail = |m: String| Err(Error::Other(m));
        if !dest.is_absolute() {
            return fail(format!(
                "{}: give the full path of the new file",
                dest.display()
            ));
        }
        if dest.file_name().is_none() {
            return fail(format!("{}: give a file name", dest.display()));
        }
        match dest.parent() {
            Some(d) if d.is_dir() => {}
            _ => {
                return fail(format!(
                    "{}: the folder does not exist",
                    dest.parent().unwrap_or(dest).display()
                ));
            }
        }
        if dest.is_dir() {
            return fail(format!("{} is a folder", dest.display()));
        }
        if crate::backends::netcdf::is_open(dest) {
            return fail(format!(
                "{} is open in FirstLook: it is never replaced. Choose another file",
                dest.display()
            ));
        }
        if dest.exists() && !replace {
            return fail(format!(
                "{} exists already: choose another file, or choose to replace it",
                dest.display()
            ));
        }
        Ok(())
    }

    struct Planned {
        derived: Variable,
        dims: Vec<(String, usize)>,
        global: Vec<Attribute>,
        /// What to write, in order: (definition, variable read, read as
        /// 64-bit). The saved variable comes last.
        vars: Vec<(NewVar, Variable, bool)>,
    }

    /// Check that `var` can be saved as `name` and work out what to write.
    fn plan(src: &DerivedSource, var: &str, name: &str) -> Result<Planned> {
        let meta = src.metadata();
        let fail = |m: String| Err(Error::Other(m));
        let derived = match meta.variable(var) {
            Some(v) if src.is_derived(var) => v.clone(),
            Some(_) => return fail(format!("{var} is stored in the file already")),
            None => return Err(Error::NoSuchVariable(var.to_string())),
        };
        if derived.name.starts_with("__firstlook") {
            return fail(format!("{} is an internal helper", derived.name));
        }
        valid_name(name).map_err(Error::Other)?;
        let mut dims: Vec<(String, usize)> = vec![];
        for d in &derived.dims {
            if d.len == 0 {
                return fail(format!("{} has no values along {}", derived.name, d.name));
            }
            valid_name(&d.name).map_err(|e| {
                Error::Other(format!("its dimension {} cannot be stored: {e}", d.name))
            })?;
            if dims.iter().any(|(n, _)| *n == d.name) {
                return fail(format!(
                    "{} uses the dimension {} twice",
                    derived.name, d.name
                ));
            }
            dims.push((d.name.clone(), d.len));
        }
        if dims.iter().any(|(n, _)| n == name) && !is_own_coordinate(&derived, name) {
            return fail(format!(
                "{name} is the name of one of its dimensions: choose another name"
            ));
        }
        let len_of =
            |dims: &[(String, usize)], n: &str| dims.iter().find(|(d, _)| d == n).map(|(_, l)| *l);
        let numeric = |v: &Variable| v.dtype.is_numeric();
        // Every variable but the saved one, by name.
        let mut extra: Vec<(Variable, bool)> = vec![];
        let add = |v: &Variable, extra: &mut Vec<(Variable, bool)>| {
            let taken = v.name == name || extra.iter().any(|(e, _)| e.name == v.name);
            if !taken && v.path != derived.path {
                extra.push((v.clone(), true));
            }
        };
        // 1. Coordinate variables of the dimensions, and their bounds.
        for d in &derived.dims {
            let Some(c) = meta.resolve_in_scope(var, &d.name) else {
                continue;
            };
            if c.dims.len() != 1 || c.dims[0].len != d.len || !numeric(c) || c.path == derived.path
            {
                continue;
            }
            add(c, &mut extra);
            if let Some(b) = c
                .attr_str("bounds")
                .and_then(|b| meta.resolve_in_scope(&c.path, b))
                && b.dims.len() == 2
                && b.dims[0].name == d.name
                && b.dims[0].len == d.len
                && numeric(b)
                && valid_name(&b.dims[1].name).is_ok()
            {
                let nv = &b.dims[1];
                match len_of(&dims, &nv.name) {
                    Some(l) if l == nv.len => add(b, &mut extra),
                    Some(_) => {}
                    None => {
                        dims.push((nv.name.clone(), nv.len));
                        add(b, &mut extra);
                    }
                }
            }
        }
        // 2. Auxiliary coordinates that fit its dimensions.
        let fits = |v: &Variable, dims: &[(String, usize)]| {
            numeric(v) && v.dims.iter().all(|d| len_of(dims, &d.name) == Some(d.len))
        };
        if let Some(list) = derived.attr_str("coordinates") {
            for n in list.split_whitespace() {
                if let Some(c) = meta.resolve_in_scope(var, n)
                    && fits(c, &dims)
                {
                    add(c, &mut extra);
                }
            }
        }
        // 3. Its grid mapping (attributes only; a scalar).
        if let Some(g) = derived
            .attr_str("grid_mapping")
            .filter(|g| !g.contains(':'))
            .and_then(|g| meta.resolve_in_scope(var, g.trim()))
            && g.dims.is_empty()
        {
            add(g, &mut extra);
        }
        let included: Vec<String> = extra.iter().map(|(v, _)| v.name.clone()).collect();
        // Attributes naming other variables keep only those written.
        let mut attrs = saved_attrs(&derived);
        attrs.retain_mut(|a| match a.name.as_str() {
            "coordinates" => {
                let AttrValue::Str(s) = &a.value else {
                    return false;
                };
                let kept: Vec<&str> = s
                    .split_whitespace()
                    .filter(|n| included.iter().any(|i| i == n))
                    .collect();
                let kept = kept.join(" ");
                let any = !kept.is_empty();
                a.value = AttrValue::Str(kept);
                any
            }
            "grid_mapping" => a
                .value
                .as_str()
                .is_some_and(|g| included.iter().any(|i| i == g.trim())),
            "ancillary_variables" | "cell_measures" | "bounds" => false,
            _ => true,
        });
        let chunks = derived.storage.chunks.as_ref().map(|c| {
            derived
                .dims
                .iter()
                .zip(c)
                .map(|(d, &c)| c.clamp(1, d.len.max(1)))
                .collect()
        });
        let mut vars: Vec<(NewVar, Variable, bool)> = extra
            .into_iter()
            .map(|(v, wide)| {
                let mut attrs = decoded_attrs(&v);
                // Bounds name a variable that may not be written.
                attrs.retain(|a| {
                    a.name != "bounds"
                        || a.value
                            .as_str()
                            .is_some_and(|b| included.iter().any(|i| i == b))
                });
                let def = NewVar {
                    name: v.name.clone(),
                    dims: v.dims.iter().map(|d| d.name.clone()).collect(),
                    wide,
                    // A grid mapping holds attributes, not values.
                    scalar_int: v.dims.is_empty() && v.attr_str("grid_mapping_name").is_some(),
                    attrs,
                    chunks: None,
                    fill: false,
                };
                (def, v, wide)
            })
            .collect();
        vars.push((
            NewVar {
                name: name.to_string(),
                dims: derived.dims.iter().map(|d| d.name.clone()).collect(),
                wide: false,
                scalar_int: false,
                attrs,
                chunks,
                fill: true,
            },
            derived.clone(),
            false,
        ));
        // Global attributes: the data file's, with this save in `history`.
        let from = src.location().display();
        let line = format!(
            "{}: {} saved by FirstLook {} from {} ({})",
            today(),
            name,
            crate::VERSION,
            from,
            derived
                .attr_str(crate::analysis::DERIVED_ATTR)
                .unwrap_or(&derived.name)
        );
        let mut global: Vec<Attribute> = meta
            .global_attrs()
            .iter()
            .filter(|a| !a.name.starts_with('_') && !a.name.starts_with("firstlook_"))
            .cloned()
            .collect();
        match global.iter_mut().find(|a| a.name == "history") {
            Some(h) => {
                let old = match &h.value {
                    AttrValue::Str(s) => s.clone(),
                    AttrValue::Strs(v) => v.join("\n"),
                    _ => String::new(),
                };
                h.value = AttrValue::Str(if old.is_empty() {
                    line
                } else {
                    format!("{line}\n{old}")
                });
            }
            None => global.push(Attribute {
                name: "history".into(),
                value: AttrValue::Str(line),
            }),
        }
        Ok(Planned {
            derived,
            dims,
            global,
            vars,
        })
    }

    /// A section's distance (a 1-D variable named after its own dimension)
    /// may be saved under that name.
    fn is_own_coordinate(v: &Variable, name: &str) -> bool {
        v.dims.len() == 1 && v.dims[0].name == name
    }

    /// Today's date (UTC), `YYYY-MM-DD`.
    fn today() -> String {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        // Days to a civil date (Howard Hinnant's algorithm).
        let z = secs.div_euclid(86_400) + 719_468;
        let era = z.div_euclid(146_097);
        let doe = z - era * 146_097;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = yoe + era * 400 + i64::from(m <= 2);
        format!("{y:04}-{m:02}-{d:02}")
    }

    /// The new file while it is written: a hidden name next to where it
    /// goes (the same file system, so it can be renamed into place),
    /// deleted if it is not published.
    struct Part {
        path: PathBuf,
        published: bool,
    }

    impl Part {
        fn create(dest: &Path) -> Result<Part> {
            static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let name = format!(
                ".{}.firstlook-part-{}-{n}",
                dest.file_name()
                    .map(|f| f.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                std::process::id()
            );
            let path = dest.with_file_name(name);
            // netCDF creates it; a leftover of the same name would be
            // overwritten, so make sure it is ours.
            let _ = std::fs::remove_file(&path);
            Ok(Part {
                path,
                published: false,
            })
        }

        /// Give the complete file its name: atomically, replacing a file
        /// there only when `replace` is set. Returns whether one was.
        fn publish(mut self, dest: &Path, replace: bool) -> Result<bool> {
            let existed = dest.exists();
            if crate::backends::netcdf::is_open(dest) {
                return Err(Error::Other(format!(
                    "{} was opened in FirstLook meanwhile: it is never replaced. Nothing was saved",
                    dest.display()
                )));
            }
            if replace {
                std::fs::rename(&self.path, dest).map_err(|e| {
                    Error::Other(format!("could not name the file {}: {e}", dest.display()))
                })?;
            } else {
                // A hard link fails if the name is taken, unlike a rename.
                match std::fs::hard_link(&self.path, dest) {
                    Ok(()) => {
                        remove(&self.path);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                        return Err(Error::Other(format!(
                            "{} was created meanwhile: nothing was saved. Choose another file, or choose to replace it",
                            dest.display()
                        )));
                    }
                    // File systems without hard links.
                    Err(_) if !dest.exists() => {
                        std::fs::rename(&self.path, dest).map_err(|e| {
                            Error::Other(format!("could not name the file {}: {e}", dest.display()))
                        })?;
                    }
                    Err(e) => {
                        return Err(Error::Other(format!(
                            "could not name the file {}: {e}",
                            dest.display()
                        )));
                    }
                }
            }
            self.published = true;
            Ok(existed && replace)
        }
    }

    impl Drop for Part {
        fn drop(&mut self) {
            if !self.published {
                remove(&self.path);
            }
        }
    }

    /// Delete `path`, retrying for a moment: on Windows a file just closed
    /// may still be held briefly (by a virus scanner or the indexer).
    fn remove(path: &Path) {
        for i in 0..40 {
            match std::fs::remove_file(path) {
                Ok(()) => return,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
                Err(e) => {
                    if i == 39 {
                        log::warn!("could not delete {}: {e}", path.display());
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
        }
    }

    /// For tests: unfinished files of saves next to `path`.
    #[doc(hidden)]
    pub fn part_files_next_to(path: &Path) -> Vec<PathBuf> {
        let Some(dir) = path.parent() else {
            return vec![];
        };
        std::fs::read_dir(dir)
            .map(|r| {
                r.filter_map(|e| e.ok())
                    .map(|e| e.path())
                    .filter(|p| {
                        p.file_name()
                            .is_some_and(|n| n.to_string_lossy().contains(".firstlook-part-"))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

#[cfg(feature = "netcdf")]
#[doc(hidden)]
pub use native::part_files_next_to;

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

    #[test]
    fn default_destinations() {
        assert_eq!(default_dest("/d/run.nc", "vort"), "/d/run_vort.nc");
        assert_eq!(default_dest("C:\\d\\run.nc", "v"), "C:\\d\\run_v.nc");
        assert_eq!(default_dest("/d/run_*.nc", "v"), "/d/run_v.nc");
        assert_eq!(default_dest("/d/*.nc", "v"), "/d/v.nc");
        assert_eq!(default_dest("/d/data", "v"), "/d/data_v.nc");
        assert_eq!(default_dest("/d/.hidden", "v"), "/d/hidden_v.nc");
    }
}
