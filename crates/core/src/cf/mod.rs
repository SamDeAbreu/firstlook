//! CF-convention interpretation of a variable: what each dimension means,
//! how values decode, and which auxiliary coordinates and grid mapping apply.

pub mod gridmap;
pub mod packing;
pub mod time;

pub use packing::Decoder;
pub use time::{CalDateTime, Calendar, CfTime, TimeResolution};

use crate::model::{DatasetMeta, Variable};
use serde::{Deserialize, Serialize};

/// What a coordinate axis represents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AxisKind {
    Longitude,
    Latitude,
    /// Depth, height, pressure, model level. `down` when values grow
    /// downward (depth, pressure).
    Vertical {
        down: bool,
    },
    Time,
    /// Projected x/y (`projection_x_coordinate`, axis = "X" in metres...).
    ProjX,
    ProjY,
    Other,
}

impl AxisKind {
    pub fn letter(self) -> &'static str {
        match self {
            AxisKind::Longitude | AxisKind::ProjX => "X",
            AxisKind::Latitude | AxisKind::ProjY => "Y",
            AxisKind::Vertical { .. } => "Z",
            AxisKind::Time => "T",
            AxisKind::Other => "",
        }
    }

    pub fn is_horizontal_x(self) -> bool {
        matches!(self, AxisKind::Longitude | AxisKind::ProjX)
    }

    pub fn is_horizontal_y(self) -> bool {
        matches!(self, AxisKind::Latitude | AxisKind::ProjY)
    }
}

const LON_UNITS: &[&str] = &[
    "degrees_east",
    "degree_east",
    "degree_e",
    "degrees_e",
    "degreee",
    "degreese",
];
const LAT_UNITS: &[&str] = &[
    "degrees_north",
    "degree_north",
    "degree_n",
    "degrees_n",
    "degreen",
    "degreesn",
];
const PRESSURE_UNITS: &[&str] = &[
    "pa", "hpa", "kpa", "mbar", "millibar", "bar", "atm", "dbar", "decibar",
];

/// Classify a (coordinate) variable by its attributes and name.
pub fn classify(v: &Variable) -> AxisKind {
    let units = v.units().unwrap_or("").to_ascii_lowercase();
    let sn = v
        .attr_str("standard_name")
        .unwrap_or("")
        .to_ascii_lowercase();
    let axis = v.attr_str("axis").unwrap_or("").trim().to_ascii_uppercase();
    let positive = v
        .attr_str("positive")
        .map(|s| s.trim().to_ascii_lowercase());
    let name = v.name.to_ascii_lowercase();

    if LON_UNITS.contains(&units.as_str()) || sn == "longitude" || sn == "grid_longitude" {
        return AxisKind::Longitude;
    }
    if LAT_UNITS.contains(&units.as_str()) || sn == "latitude" || sn == "grid_latitude" {
        return AxisKind::Latitude;
    }
    if sn == "time"
        || axis == "T"
        || (units.contains(" since ") && CfTime::parse(&units, None).is_some())
    {
        return AxisKind::Time;
    }
    if sn == "projection_x_coordinate" {
        return AxisKind::ProjX;
    }
    if sn == "projection_y_coordinate" {
        return AxisKind::ProjY;
    }
    let pressure = PRESSURE_UNITS.contains(&units.as_str());
    if let Some(p) = positive {
        return AxisKind::Vertical { down: p == "down" };
    }
    if axis == "Z"
        || pressure
        || sn.contains("depth")
        || sn.contains("height")
        || sn.contains("altitude")
        || sn.contains("pressure")
        || sn.contains("level")
        || sn.starts_with("atmosphere_")
        || sn.starts_with("ocean_")
    {
        return AxisKind::Vertical {
            down: pressure || sn.contains("depth") || name.contains("depth"),
        };
    }
    if axis == "X" {
        return AxisKind::ProjX;
    }
    if axis == "Y" {
        return AxisKind::ProjY;
    }
    // Name heuristics for files without CF attributes.
    match name.as_str() {
        "lon" | "longitude" | "long" | "nav_lon" | "glon" | "xlon" | "lon_rho" => {
            AxisKind::Longitude
        }
        "lat" | "latitude" | "nav_lat" | "glat" | "xlat" | "lat_rho" => AxisKind::Latitude,
        "time" | "t" | "times" | "valid_time" => AxisKind::Time,
        "lev" | "level" | "levels" | "plev" | "depth" | "z" | "height" | "pressure"
        | "isobaric" | "deptht" | "depthu" | "depthv" | "nz" => AxisKind::Vertical {
            down: name.contains("depth") || name.contains("p"),
        },
        "x" | "xc" | "x_rho" => AxisKind::ProjX,
        "y" | "yc" | "y_rho" => AxisKind::ProjY,
        _ => AxisKind::Other,
    }
}

/// One dimension of a variable, with its coordinate variable if any.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DimCoord {
    pub dim: String,
    pub len: usize,
    /// Path of the 1-D coordinate variable (same name as the dimension).
    pub var: Option<String>,
    pub kind: AxisKind,
    pub units: Option<String>,
    pub long_name: Option<String>,
    pub time: Option<CfTime>,
    pub bounds: Option<String>,
}

impl DimCoord {
    /// Label for UI: `long_name (units)` or the dimension name.
    pub fn label(&self) -> String {
        let name = self.long_name.clone().unwrap_or_else(|| self.dim.clone());
        match (&self.units, &self.time) {
            (Some(u), None) => format!("{name} [{u}]"),
            _ => name,
        }
    }
}

/// Everything CF says about one data variable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VarCf {
    pub decoder: Decoder,
    pub dims: Vec<DimCoord>,
    /// Paths of variables named by the `coordinates` attribute.
    pub aux_coords: Vec<String>,
    /// 2-D (or n-D) longitude/latitude auxiliary coordinates (curvilinear).
    pub aux_lon: Option<String>,
    pub aux_lat: Option<String>,
    pub grid_mapping: Option<String>,
    /// UGRID `mesh` attribute.
    pub mesh: Option<String>,
}

impl VarCf {
    pub fn analyze(meta: &DatasetMeta, v: &Variable) -> VarCf {
        let dims = v
            .dims
            .iter()
            .map(|d| {
                let cv = meta
                    .resolve_in_scope(&v.path, &d.name)
                    .filter(|c| c.ndim() == 1 && c.dims[0].name == d.name);
                match cv {
                    Some(c) => {
                        let units = c.units().map(str::to_string);
                        let time = units
                            .as_deref()
                            .and_then(|u| CfTime::parse(u, c.attr_str("calendar")));
                        let mut kind = classify(c);
                        if time.is_some() && kind == AxisKind::Other {
                            kind = AxisKind::Time;
                        }
                        DimCoord {
                            dim: d.name.clone(),
                            len: d.len,
                            var: Some(c.path.clone()),
                            kind,
                            units,
                            long_name: c.attr_str("long_name").map(str::to_string),
                            time,
                            bounds: c.attr_str("bounds").map(str::to_string),
                        }
                    }
                    None => {
                        // No coordinate variable: classify by dimension name.
                        let pseudo = Variable {
                            name: d.name.clone(),
                            path: String::new(),
                            dims: vec![],
                            dtype: crate::model::DType::Other,
                            attrs: vec![],
                            storage: Default::default(),
                        };
                        DimCoord {
                            dim: d.name.clone(),
                            len: d.len,
                            var: None,
                            kind: classify(&pseudo),
                            units: None,
                            long_name: None,
                            time: None,
                            bounds: None,
                        }
                    }
                }
            })
            .collect();

        let mut aux_coords = Vec::new();
        let (mut aux_lon, mut aux_lat) = (None, None);
        if let Some(coords) = v.attr_str("coordinates") {
            for name in coords.split_whitespace() {
                if let Some(c) = meta.resolve_in_scope(&v.path, name) {
                    aux_coords.push(c.path.clone());
                    if c.ndim() >= 2 {
                        match classify(c) {
                            AxisKind::Longitude => aux_lon = Some(c.path.clone()),
                            AxisKind::Latitude => aux_lat = Some(c.path.clone()),
                            _ => {}
                        }
                    }
                }
            }
        }
        VarCf {
            decoder: Decoder::for_variable(v),
            dims,
            aux_coords,
            aux_lon,
            aux_lat,
            grid_mapping: v.attr_str("grid_mapping").map(|s| s.trim().to_string()),
            mesh: v.attr_str("mesh").map(str::to_string),
        }
    }

    /// Pick the dimensions to plot as (x, y) for a 2-D view: longitude-like
    /// for x and latitude-like for y when present, else the last two
    /// dimensions longer than one.
    pub fn suggest_xy(&self) -> Option<(usize, usize)> {
        let x = self
            .dims
            .iter()
            .rposition(|d| d.kind.is_horizontal_x() && d.len > 1);
        let y = self
            .dims
            .iter()
            .rposition(|d| d.kind.is_horizontal_y() && d.len > 1);
        if let (Some(x), Some(y)) = (x, y)
            && x != y
        {
            return Some((x, y));
        }
        let big: Vec<usize> = (0..self.dims.len())
            .filter(|&i| self.dims[i].len > 1)
            .collect();
        match big.len() {
            0 | 1 => None,
            n => Some((big[n - 1], big[n - 2])),
        }
    }

    /// The dimension to use for a 1-D plot: time if present, else the
    /// longest dimension.
    pub fn suggest_line_dim(&self) -> Option<usize> {
        if let Some(t) = self
            .dims
            .iter()
            .position(|d| d.kind == AxisKind::Time && d.len > 1)
        {
            return Some(t);
        }
        (0..self.dims.len())
            .filter(|&i| self.dims[i].len > 1)
            .max_by_key(|&i| self.dims[i].len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AttrValue, Attribute, DType, Dimension, Group, Storage};

    fn var(name: &str, dims: &[(&str, usize)], attrs: &[(&str, &str)]) -> Variable {
        Variable {
            name: name.into(),
            path: format!("/{name}"),
            dims: dims
                .iter()
                .map(|(n, l)| Dimension {
                    name: n.to_string(),
                    len: *l,
                    unlimited: false,
                })
                .collect(),
            dtype: DType::F32,
            attrs: attrs
                .iter()
                .map(|(k, v)| Attribute {
                    name: k.to_string(),
                    value: AttrValue::Str(v.to_string()),
                })
                .collect(),
            storage: Storage::default(),
        }
    }

    #[test]
    fn classify_axes() {
        assert_eq!(
            classify(&var("x", &[], &[("units", "degrees_east")])),
            AxisKind::Longitude
        );
        assert_eq!(
            classify(&var("y", &[], &[("standard_name", "latitude")])),
            AxisKind::Latitude
        );
        assert_eq!(
            classify(&var("t", &[], &[("units", "hours since 2000-1-1")])),
            AxisKind::Time
        );
        assert_eq!(
            classify(&var("p", &[], &[("units", "hPa")])),
            AxisKind::Vertical { down: true }
        );
        assert_eq!(
            classify(&var("z", &[], &[("positive", "up"), ("units", "m")])),
            AxisKind::Vertical { down: false }
        );
        assert_eq!(classify(&var("lon", &[], &[])), AxisKind::Longitude);
        assert_eq!(classify(&var("foo", &[], &[])), AxisKind::Other);
    }

    #[test]
    fn analyze_and_suggest() {
        let root = Group {
            name: "/".into(),
            path: "/".into(),
            variables: vec![
                var(
                    "time",
                    &[("time", 3)],
                    &[("units", "days since 2000-01-01"), ("calendar", "noleap")],
                ),
                var("lat", &[("lat", 4)], &[("units", "degrees_north")]),
                var("lon", &[("lon", 5)], &[("units", "degrees_east")]),
                var(
                    "tas",
                    &[("time", 3), ("lat", 4), ("lon", 5)],
                    &[("units", "K")],
                ),
                var("weird", &[("lon", 5), ("lat", 4)], &[]),
            ],
            ..Default::default()
        };
        let meta = DatasetMeta {
            title: "t".into(),
            format: "test".into(),
            root,
        };
        let tas = meta.variable("/tas").unwrap();
        let cf = VarCf::analyze(&meta, tas);
        assert_eq!(cf.dims[0].kind, AxisKind::Time);
        assert_eq!(cf.dims[0].time.unwrap().calendar, Calendar::NoLeap);
        assert_eq!(cf.suggest_xy(), Some((2, 1)));
        assert_eq!(cf.suggest_line_dim(), Some(0));
        // Transposed storage still picks lon for x.
        let w = VarCf::analyze(&meta, meta.variable("/weird").unwrap());
        assert_eq!(w.suggest_xy(), Some((0, 1)));
    }
}
