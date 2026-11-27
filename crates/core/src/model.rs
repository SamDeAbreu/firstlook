//! Format-neutral description of a dataset: groups, dimensions, variables and
//! attributes. Every reader produces this, and the protocol ships it as-is, so
//! the UI never sees format-specific types.

use serde::{Deserialize, Serialize};

/// Element type of a variable as stored on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DType {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    I64,
    U64,
    F32,
    F64,
    Char,
    String,
    /// Compound, enum, opaque, vlen: listed in the tree but not plottable.
    Other,
}

impl DType {
    pub fn is_numeric(self) -> bool {
        !matches!(self, DType::Char | DType::String | DType::Other)
    }

    pub fn is_integer(self) -> bool {
        matches!(
            self,
            DType::I8
                | DType::U8
                | DType::I16
                | DType::U16
                | DType::I32
                | DType::U32
                | DType::I64
                | DType::U64
        )
    }

    pub fn is_unsigned(self) -> bool {
        matches!(self, DType::U8 | DType::U16 | DType::U32 | DType::U64)
    }

    /// Size of one element in bytes (0 when unknown).
    pub fn size(self) -> usize {
        match self {
            DType::I8 | DType::U8 | DType::Char => 1,
            DType::I16 | DType::U16 => 2,
            DType::I32 | DType::U32 | DType::F32 => 4,
            DType::I64 | DType::U64 | DType::F64 => 8,
            DType::String | DType::Other => 0,
        }
    }

    /// Short lowercase name, as ncdump prints it.
    pub fn name(self) -> &'static str {
        match self {
            DType::I8 => "byte",
            DType::U8 => "ubyte",
            DType::I16 => "short",
            DType::U16 => "ushort",
            DType::I32 => "int",
            DType::U32 => "uint",
            DType::I64 => "int64",
            DType::U64 => "uint64",
            DType::F32 => "float",
            DType::F64 => "double",
            DType::Char => "char",
            DType::String => "string",
            DType::Other => "user type",
        }
    }
}

/// An attribute value. Numeric attributes keep their width class so that
/// `_FillValue` comparisons stay exact.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AttrValue {
    Str(String),
    Strs(Vec<String>),
    Ints(Vec<i64>),
    UInts(Vec<u64>),
    Floats(Vec<f64>),
}

impl AttrValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            AttrValue::Str(s) => Some(s.as_str()),
            AttrValue::Strs(v) if v.len() == 1 => Some(v[0].as_str()),
            _ => None,
        }
    }

    /// All values as f64 (strings parse if they can).
    pub fn as_f64s(&self) -> Vec<f64> {
        match self {
            AttrValue::Ints(v) => v.iter().map(|&x| x as f64).collect(),
            AttrValue::UInts(v) => v.iter().map(|&x| x as f64).collect(),
            AttrValue::Floats(v) => v.clone(),
            AttrValue::Str(s) => s.trim().parse::<f64>().ok().into_iter().collect(),
            AttrValue::Strs(v) => v.iter().filter_map(|s| s.trim().parse().ok()).collect(),
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        self.as_f64s().first().copied()
    }

    pub fn len(&self) -> usize {
        match self {
            AttrValue::Str(_) => 1,
            AttrValue::Strs(v) => v.len(),
            AttrValue::Ints(v) => v.len(),
            AttrValue::UInts(v) => v.len(),
            AttrValue::Floats(v) => v.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Display form, as in ncdump (`1, 2, 3` or the string).
    pub fn display(&self) -> String {
        fn join<T: std::fmt::Display>(v: &[T]) -> String {
            v.iter()
                .map(|x| x.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        }
        match self {
            AttrValue::Str(s) => s.clone(),
            AttrValue::Strs(v) => v.join(", "),
            AttrValue::Ints(v) => join(v),
            AttrValue::UInts(v) => join(v),
            AttrValue::Floats(v) => v
                .iter()
                .map(|x| format_g(*x))
                .collect::<Vec<_>>()
                .join(", "),
        }
    }
}

/// Compact float formatting similar to C's `%g` with enough digits to round-trip
/// typical attribute values.
pub fn format_g(x: f64) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if x == x.trunc() && x.abs() < 1e15 {
        return format!("{}", x as i64);
    }
    let a = x.abs();
    if !(1e-4..1e7).contains(&a) {
        let s = format!("{x:.6e}");
        // Trim trailing zeros in the mantissa: 1.500000e3 -> 1.5e3
        if let Some((m, e)) = s.split_once('e') {
            let m = m.trim_end_matches('0').trim_end_matches('.');
            return format!("{m}e{e}");
        }
        return s;
    }
    let s = format!("{x:.7}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    // Remove float noise like 0.1000000015 (f32 widened).
    let short = format!("{}", x as f32);
    if short.len() < s.len() && (short.parse::<f64>().unwrap_or(f64::NAN) - x).abs() < a * 1e-6 {
        return short;
    }
    s.to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Attribute {
    pub name: String,
    pub value: AttrValue,
}

/// Look up an attribute by name in a list.
pub fn find_attr<'a>(attrs: &'a [Attribute], name: &str) -> Option<&'a AttrValue> {
    attrs.iter().find(|a| a.name == name).map(|a| &a.value)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dimension {
    pub name: String,
    pub len: usize,
    pub unlimited: bool,
}

/// How a variable is stored: contiguous or chunked, and which filters apply.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Storage {
    /// Chunk shape when chunked; `None` for contiguous/classic storage.
    pub chunks: Option<Vec<usize>>,
    /// Human-readable filter pipeline, e.g. `["shuffle", "deflate(4)"]`.
    pub filters: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Variable {
    pub name: String,
    /// Full path including groups, e.g. `/ocean/temp`. Root variables: `/temp`.
    pub path: String,
    pub dims: Vec<Dimension>,
    pub dtype: DType,
    pub attrs: Vec<Attribute>,
    pub storage: Storage,
}

impl Variable {
    pub fn shape(&self) -> Vec<usize> {
        self.dims.iter().map(|d| d.len).collect()
    }

    pub fn ndim(&self) -> usize {
        self.dims.len()
    }

    /// Total number of elements, `None` on overflow.
    pub fn num_elements(&self) -> Option<usize> {
        self.dims
            .iter()
            .try_fold(1usize, |acc, d| acc.checked_mul(d.len))
    }

    pub fn attr(&self, name: &str) -> Option<&AttrValue> {
        find_attr(&self.attrs, name)
    }

    pub fn attr_str(&self, name: &str) -> Option<&str> {
        self.attr(name).and_then(|v| v.as_str())
    }

    pub fn dim_index(&self, name: &str) -> Option<usize> {
        self.dims.iter().position(|d| d.name == name)
    }

    /// `long_name`, else `standard_name`, else the variable name.
    pub fn display_name(&self) -> &str {
        self.attr_str("long_name")
            .or_else(|| self.attr_str("standard_name"))
            .unwrap_or(&self.name)
    }

    pub fn units(&self) -> Option<&str> {
        self.attr_str("units")
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    /// Uncompressed size in bytes, if known.
    pub fn nbytes(&self) -> Option<u64> {
        let n = self.num_elements()? as u64;
        n.checked_mul(self.dtype.size() as u64)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub name: String,
    /// `/` for the root group, `/a/b` for nested groups.
    pub path: String,
    pub dims: Vec<Dimension>,
    pub attrs: Vec<Attribute>,
    pub variables: Vec<Variable>,
    pub groups: Vec<Group>,
}

impl Group {
    /// Depth-first iterator over this group and all sub-groups.
    pub fn walk(&self) -> Vec<&Group> {
        let mut out = vec![self];
        let mut i = 0;
        while i < out.len() {
            let g = out[i];
            out.extend(g.groups.iter());
            i += 1;
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DatasetMeta {
    /// File name or URI shown to the user.
    pub title: String,
    /// e.g. "NetCDF-4/HDF5", "NetCDF classic", "HDF5".
    pub format: String,
    pub root: Group,
}

impl DatasetMeta {
    pub fn global_attrs(&self) -> &[Attribute] {
        &self.root.attrs
    }

    /// All variables in all groups, depth first.
    pub fn all_variables(&self) -> impl Iterator<Item = &Variable> {
        self.root
            .walk()
            .into_iter()
            .flat_map(|g| g.variables.iter())
    }

    pub fn variable(&self, path: &str) -> Option<&Variable> {
        self.all_variables().find(|v| v.path == path)
    }

    /// The group holding `var_path`.
    pub fn group_of(&self, var_path: &str) -> Option<&Group> {
        self.root
            .walk()
            .into_iter()
            .find(|g| g.variables.iter().any(|v| v.path == var_path))
    }

    /// Find a variable visible from the group holding `from_var`: same group
    /// first, then parents (netCDF-4 dimension/coordinate scoping).
    pub fn resolve_in_scope(&self, from_var: &str, name: &str) -> Option<&Variable> {
        if name.starts_with('/') {
            return self.variable(name);
        }
        let mut scope = parent_path(from_var);
        loop {
            let candidate = join_path(&scope, name);
            if let Some(v) = self.variable(&candidate) {
                return Some(v);
            }
            if scope == "/" {
                return None;
            }
            scope = parent_path(&scope);
        }
    }

    pub fn total_variables(&self) -> usize {
        self.all_variables().count()
    }

    /// Add (or replace) `var` in the group its path names.
    pub fn insert_variable(&mut self, var: Variable) {
        let group = parent_path(&var.path);
        if let Some(g) = find_group_mut(&mut self.root, &group) {
            g.variables.retain(|v| v.path != var.path);
            g.variables.push(var);
        }
    }

    pub fn remove_variable(&mut self, path: &str) {
        if let Some(g) = find_group_mut(&mut self.root, &parent_path(path)) {
            g.variables.retain(|v| v.path != path);
        }
    }
}

fn find_group_mut<'a>(g: &'a mut Group, path: &str) -> Option<&'a mut Group> {
    if g.path == path {
        return Some(g);
    }
    g.groups.iter_mut().find_map(|c| find_group_mut(c, path))
}

/// `/a/b/c` -> `/a/b`; `/c` -> `/`.
pub fn parent_path(path: &str) -> String {
    match path.rfind('/') {
        Some(0) | None => "/".to_string(),
        Some(i) => path[..i].to_string(),
    }
}

pub fn join_path(group: &str, name: &str) -> String {
    if group == "/" {
        format!("/{name}")
    } else {
        format!("{group}/{name}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(parent_path("/a/b/c"), "/a/b");
        assert_eq!(parent_path("/c"), "/");
        assert_eq!(join_path("/", "x"), "/x");
        assert_eq!(join_path("/g", "x"), "/g/x");
    }

    #[test]
    fn format_g_is_compact() {
        assert_eq!(format_g(1.0), "1");
        assert_eq!(format_g(0.5), "0.5");
        assert_eq!(format_g(0.1f32 as f64), "0.1");
        assert_eq!(format_g(1.0e20), "1e20");
        assert_eq!(format_g(1.5e-7), "1.5e-7");
        assert_eq!(format_g(-273.15), "-273.15");
    }

    #[test]
    fn attr_values() {
        let v = AttrValue::Ints(vec![1, 2]);
        assert_eq!(v.as_f64s(), vec![1.0, 2.0]);
        assert_eq!(v.display(), "1, 2");
        assert_eq!(AttrValue::Str("3.5".into()).as_f64(), Some(3.5));
    }
}
