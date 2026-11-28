//! Data export: what a pane shows, as CSV or NetCDF, written on this
//! computer. Maps write their current plane at full resolution with its
//! coordinates (the other dimensions as length-1 dimensions, so the step is
//! recorded); line plots write every series; mesh panes write the cells
//! shown with their centres.

use super::DataFormat;
use firstlook_core::backends::netcdf::{OutData, OutVar, write_netcdf};
use firstlook_core::coords::{Coord, read_decoded_f32};
use firstlook_core::model::{AttrValue, Attribute, DatasetMeta, Variable};
use firstlook_core::{CancelToken, DataSource, DimSlice, Hyperslab};
use std::fmt::Write as _;
use std::path::Path;

/// Copy the attributes worth keeping from a variable.
fn keep_attrs(v: Option<&Variable>) -> Vec<Attribute> {
    let Some(v) = v else { return vec![] };
    v.attrs
        .iter()
        .filter(|a| {
            matches!(
                a.name.as_str(),
                "units"
                    | "long_name"
                    | "standard_name"
                    | "calendar"
                    | "axis"
                    | "positive"
                    | "bounds_note"
                    | "comment"
            )
        })
        .cloned()
        .collect()
}

fn history(source: &str) -> Vec<Attribute> {
    vec![
        Attribute {
            name: "history".into(),
            value: AttrValue::Str(format!(
                "Exported by FirstLook {} from {source}",
                firstlook_core::VERSION
            )),
        },
        Attribute {
            name: "source".into(),
            value: AttrValue::Str(source.to_string()),
        },
    ]
}

/// A coordinate value for CSV: dates as ISO text, others as numbers.
fn csv_coord(c: &Coord, i: usize) -> String {
    if c.dim.time.is_some() || c.labels.is_some() {
        format!("\"{}\"", c.format_index(i, false).replace('"', "'"))
    } else {
        let v = c.value(i);
        if v.is_finite() {
            format!("{v}")
        } else {
            String::new()
        }
    }
}

fn csv_value(v: f32) -> String {
    if v.is_finite() {
        format!("{v}")
    } else {
        String::new()
    }
}

/// The plane of `var` at `indices`, with `x`/`y` in full.
#[allow(clippy::too_many_arguments)]
pub fn map_plane(
    src: &dyn DataSource,
    meta: &DatasetMeta,
    var: &Variable,
    x: usize,
    y: usize,
    indices: &[usize],
    coords: &[Coord],
    format: DataFormat,
    path: &Path,
) -> Result<(), String> {
    let slab = Hyperslab(
        (0..var.ndim())
            .map(|d| {
                if d == x || d == y {
                    DimSlice::range(0, var.dims[d].len)
                } else {
                    DimSlice::index(indices[d].min(var.dims[d].len.saturating_sub(1)))
                }
            })
            .collect(),
    );
    let arr = read_decoded_f32(src, var, &slab, &CancelToken::new()).map_err(|e| e.to_string())?;
    let counts: Vec<usize> = slab.0.iter().map(|s| s.count).collect();
    let starts: Vec<usize> = slab.0.iter().map(|s| s.start).collect();
    let source = crate::view::location_key(src.location());
    match format {
        DataFormat::Csv => {
            let mut out = String::new();
            let names: Vec<String> = var.dims.iter().map(|d| d.name.clone()).collect();
            let units = var.units().map(|u| format!(" [{u}]")).unwrap_or_default();
            let _ = writeln!(out, "{},{}{}", names.join(","), var.name, units);
            let total: usize = counts.iter().product();
            let mut idx = vec![0usize; counts.len()];
            for (k, v) in arr.data.iter().enumerate().take(total) {
                let mut r = k;
                for d in (0..counts.len()).rev() {
                    idx[d] = r % counts[d];
                    r /= counts[d];
                }
                let cols: Vec<String> = (0..counts.len())
                    .map(|d| csv_coord(&coords[d], starts[d] + idx[d]))
                    .collect();
                let _ = writeln!(out, "{},{}", cols.join(","), csv_value(*v));
            }
            std::fs::write(path, out).map_err(|e| format!("{}: {e}", path.display()))
        }
        DataFormat::NetCdf => {
            let dims: Vec<(String, usize)> = var
                .dims
                .iter()
                .zip(&counts)
                .map(|(d, n)| (d.name.clone(), *n))
                .collect();
            let mut vars = Vec::new();
            for (d, c) in coords.iter().enumerate() {
                if c.values.is_none() {
                    continue;
                }
                let vals: Vec<f64> = (0..counts[d]).map(|i| c.value(starts[d] + i)).collect();
                let cvar = c.dim.var.as_deref().and_then(|p| meta.variable(p));
                vars.push(OutVar {
                    name: var.dims[d].name.clone(),
                    dims: vec![var.dims[d].name.clone()],
                    data: OutData::F64(vals),
                    attrs: keep_attrs(cvar),
                });
            }
            vars.push(OutVar {
                name: var.name.clone(),
                dims: var.dims.iter().map(|d| d.name.clone()).collect(),
                data: OutData::F32(arr.data.to_vec()),
                attrs: keep_attrs(Some(var)),
            });
            write_netcdf(path, &dims, &vars, &history(&source)).map_err(|e| e.to_string())
        }
    }
}

/// One series of a line plot.
pub struct SeriesOut {
    pub label: String,
    pub name: String,
    pub units: Option<String>,
    pub coord: Coord,
    pub coord_var: Option<Variable>,
    pub values: Vec<f32>,
}

pub fn series(
    series: &[SeriesOut],
    source: &str,
    format: DataFormat,
    path: &Path,
) -> Result<(), String> {
    if series.is_empty() {
        return Err("the line plot has no loaded series".into());
    }
    match format {
        DataFormat::Csv => {
            let mut out = String::from("series,label,x,value\n");
            for (k, s) in series.iter().enumerate() {
                let label = s.label.replace('"', "'");
                for (i, v) in s.values.iter().enumerate() {
                    let _ = writeln!(
                        out,
                        "{},\"{label}\",{},{}",
                        k + 1,
                        csv_coord(&s.coord, i),
                        csv_value(*v)
                    );
                }
            }
            std::fs::write(path, out).map_err(|e| format!("{}: {e}", path.display()))
        }
        DataFormat::NetCdf => {
            let mut dims = Vec::new();
            let mut vars = Vec::new();
            for (k, s) in series.iter().enumerate() {
                let dim = format!("x{}", k + 1);
                dims.push((dim.clone(), s.values.len()));
                vars.push(OutVar {
                    name: dim.clone(),
                    dims: vec![dim.clone()],
                    data: OutData::F64((0..s.values.len()).map(|i| s.coord.value(i)).collect()),
                    attrs: keep_attrs(s.coord_var.as_ref()),
                });
                let mut attrs = vec![Attribute {
                    name: "long_name".into(),
                    value: AttrValue::Str(s.label.clone()),
                }];
                if let Some(u) = &s.units {
                    attrs.push(Attribute {
                        name: "units".into(),
                        value: AttrValue::Str(u.clone()),
                    });
                }
                vars.push(OutVar {
                    name: format!("{}_{}", sanitize(&s.name), k + 1),
                    dims: vec![dim],
                    data: OutData::F32(s.values.clone()),
                    attrs,
                });
            }
            write_netcdf(path, &dims, &vars, &history(source)).map_err(|e| e.to_string())
        }
    }
}

/// The cells of a mesh pane: centres and values.
pub fn mesh(
    centers: &[[f64; 2]],
    values: &[f32],
    var: &Variable,
    source: &str,
    format: DataFormat,
    path: &Path,
) -> Result<(), String> {
    let n = centers.len().min(values.len());
    match format {
        DataFormat::Csv => {
            let units = var.units().map(|u| format!(" [{u}]")).unwrap_or_default();
            let mut out = format!("cell,lon,lat,{}{}\n", var.name, units);
            for i in 0..n {
                let _ = writeln!(
                    out,
                    "{i},{},{},{}",
                    centers[i][0],
                    centers[i][1],
                    csv_value(values[i])
                );
            }
            std::fs::write(path, out).map_err(|e| format!("{}: {e}", path.display()))
        }
        DataFormat::NetCdf => {
            let s = |v: &str| AttrValue::Str(v.into());
            let a = |n: &str, v: &str| Attribute {
                name: n.into(),
                value: s(v),
            };
            let mut attrs = keep_attrs(Some(var));
            attrs.push(a("coordinates", "lon lat"));
            write_netcdf(
                path,
                &[("cell".into(), n)],
                &[
                    OutVar {
                        name: "lon".into(),
                        dims: vec!["cell".into()],
                        data: OutData::F64(centers[..n].iter().map(|c| c[0]).collect()),
                        attrs: vec![a("units", "degrees_east"), a("standard_name", "longitude")],
                    },
                    OutVar {
                        name: "lat".into(),
                        dims: vec!["cell".into()],
                        data: OutData::F64(centers[..n].iter().map(|c| c[1]).collect()),
                        attrs: vec![a("units", "degrees_north"), a("standard_name", "latitude")],
                    },
                    OutVar {
                        name: var.name.clone(),
                        dims: vec!["cell".into()],
                        data: OutData::F32(values[..n].to_vec()),
                        attrs,
                    },
                ],
                &history(source),
            )
            .map_err(|e| e.to_string())
        }
    }
}

fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}
