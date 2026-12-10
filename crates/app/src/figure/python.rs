//! Python export: a matplotlib script that rebuilds the figure, with the
//! data it shows in a NetCDF file next to it.
//!
//! - `NAME.py`: plain, commented matplotlib (and cartopy for maps). Every
//!   axes and colorbar is placed where FirstLook placed it on the page,
//!   with the same fonts, sizes, ticks, limits, labels (math included),
//!   legends, letters, text and arrows. Edit it freely.
//! - `NAME_data.nc`: exactly what each panel shows: map planes at full
//!   resolution over the visible extent (thinned to at most 2000 cells per
//!   side), line-plot series, each panel's colormap as a 256-color table,
//!   and the coastlines, so the script needs no download.
//! - `NAME_panel_X.png`: 3-D views and unstructured meshes, rendered by
//!   FirstLook at the export resolution and placed as images.

use super::{BarSpace, Figure, Legend, PT_PER_CM, Panel, bar_rect};
use crate::FirstLookApp;
use crate::panes::{Dash, MarkerKind, Pane};
use egui::Rect;
use firstlook_core::backends::netcdf::{OutData, OutVar, write_netcdf};
use firstlook_core::model::{AttrValue, Attribute, Variable};
use firstlook_core::{CancelToken, DimSlice, Hyperslab, SharedSource};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// The largest plane side written; larger planes are thinned.
const MAX_SIDE: usize = 2000;

/// A map plane to read in the background.
pub struct PlaneRead {
    prefix: String,
    source: SharedSource,
    var: Variable,
    slab: Hyperslab,
    /// x comes before y among the variable's dimensions.
    x_first: bool,
    attrs: Vec<Attribute>,
}

/// Everything to write, prepared on the UI thread.
pub struct PyPlan {
    pub script_path: PathBuf,
    pub data_path: PathBuf,
    script: String,
    dims: Vec<(String, usize)>,
    vars: Vec<OutVar>,
    reads: Vec<PlaneRead>,
    images: Vec<(PathBuf, egui::ColorImage)>,
    /// Font files written beside the script (Computer Modern).
    files: Vec<(PathBuf, &'static [u8])>,
}

/// Font weight keywords: Computer Modern's bold is Bold Extended (as in
/// LaTeX), which matplotlib picks only when asked for that width.
fn bold_kw(style: &super::FigStyle, bold: bool) -> &'static str {
    match (bold, style.font == super::FontKind::ComputerModern) {
        (true, true) => "fontweight=\"bold\", fontstretch=\"expanded\"",
        (true, false) => "fontweight=\"bold\"",
        (false, _) => "fontweight=\"normal\"",
    }
}

/// A Python string literal (raw when possible, so math reads naturally).
pub fn py_str(s: &str) -> String {
    if !s.contains('"') && !s.ends_with('\\') && !s.contains('\n') {
        format!("r\"{s}\"")
    } else {
        let mut out = String::from("\"");
        for c in s.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '"' => out.push_str("\\\""),
                '\n' => out.push_str("\\n"),
                c => out.push(c),
            }
        }
        out.push('"');
        out
    }
}

/// A float as Python reads it.
fn py_f(v: f64) -> String {
    if v.is_finite() {
        let s = format!("{v}");
        if s.contains('.') || s.contains('e') || s.contains("inf") {
            s
        } else {
            format!("{s}.0")
        }
    } else {
        "np.nan".into()
    }
}

fn hex(c: egui::Color32) -> String {
    let [r, g, b, _] = c.to_srgba_unmultiplied();
    format!("\"#{r:02x}{g:02x}{b:02x}\"")
}

fn attr(name: &str, v: &str) -> Attribute {
    Attribute {
        name: name.into(),
        value: AttrValue::Str(v.into()),
    }
}

/// Attributes worth carrying over from a variable.
fn keep(v: Option<&Variable>) -> Vec<Attribute> {
    v.map(|v| {
        v.attrs
            .iter()
            .filter(|a| {
                matches!(
                    a.name.as_str(),
                    "units" | "long_name" | "standard_name" | "calendar" | "axis" | "positive"
                )
            })
            .cloned()
            .collect()
    })
    .unwrap_or_default()
}

/// The figure-fraction rectangle of a page rectangle (points).
fn frac(r: Rect, page: egui::Vec2) -> String {
    format!(
        "[{:.5}, {:.5}, {:.5}, {:.5}]",
        r.left() / page.x,
        1.0 - r.bottom() / page.y,
        r.width() / page.x,
        r.height() / page.y
    )
}

/// cartopy's version of a FirstLook projection.
fn cartopy_proj(p: &firstlook_render::projection::ProjParams) -> String {
    use firstlook_render::projection::Projection as P;
    let (l, b) = (py_f(p.lon0), py_f(p.lat0));
    match p.proj {
        P::PlateCarree => format!("ccrs.PlateCarree(central_longitude={l})"),
        P::Mercator => format!("ccrs.Mercator(central_longitude={l})"),
        P::EqualEarth => format!("ccrs.EqualEarth(central_longitude={l})"),
        P::Mollweide => format!("ccrs.Mollweide(central_longitude={l})"),
        P::LambertAzimuthal => {
            format!("ccrs.LambertAzimuthalEqualArea(central_longitude={l}, central_latitude={b})")
        }
        P::NorthPolarStereo => format!("ccrs.NorthPolarStereo(central_longitude={l})"),
        P::SouthPolarStereo => format!("ccrs.SouthPolarStereo(central_longitude={l})"),
        P::Orthographic => {
            format!("ccrs.Orthographic(central_longitude={l}, central_latitude={b})")
        }
    }
}

struct Ctx<'a> {
    app: &'a FirstLookApp,
    fig: &'a Figure,
    page: egui::Vec2,
    s: String,
    dims: Vec<(String, usize)>,
    vars: Vec<OutVar>,
    reads: Vec<PlaneRead>,
    images: Vec<(PathBuf, egui::ColorImage)>,
    uses_cartopy: bool,
    coast: bool,
    /// A map has arrows or streamlines: the sampling helper.
    vectors: bool,
}

impl Ctx<'_> {
    fn line(&mut self, l: impl AsRef<str>) {
        self.s.push_str(l.as_ref());
        self.s.push('\n');
    }

    fn var1(&mut self, name: &str, data: OutData, attrs: Vec<Attribute>) {
        let n = match &data {
            OutData::F32(v) => v.len(),
            OutData::F64(v) => v.len(),
        };
        self.dims.push((name.to_string(), n));
        self.vars.push(OutVar {
            name: name.to_string(),
            dims: vec![name.to_string()],
            data,
            attrs,
        });
    }

    /// A panel's colormap as a 256 × 3 table.
    fn cmap(&mut self, prefix: &str, name: &str, reversed: bool) -> String {
        let reg = &self.app.colormaps;
        let cm = reg.index_of(name).map(|i| reg.get(i));
        let mut v = Vec::with_capacity(256 * 3);
        for k in 0..256 {
            let [r, g, b] = cm
                .map(|c| c.sample(k as f32 / 255.0, reversed))
                .unwrap_or([0, 0, 0]);
            v.extend([r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0]);
        }
        let n = format!("{prefix}_cmap");
        if !self.dims.iter().any(|d| d.0 == "rgb") {
            self.dims.push(("rgb".into(), 3));
        }
        self.dims.push((format!("{n}_n"), 256));
        self.vars.push(OutVar {
            name: n.clone(),
            dims: vec![format!("{n}_n"), "rgb".into()],
            data: OutData::F32(v),
            attrs: vec![attr("long_name", &format!("colormap {name}"))],
        });
        n
    }

    /// The matplotlib normalization for a color setting.
    fn norm(c: &crate::state::ColorSettings, range: (f64, f64)) -> String {
        use firstlook_render::NormKind;
        let (a, b) = (py_f(range.0), py_f(range.1));
        if c.levels > 0 && c.norm == NormKind::Linear {
            return format!(
                "BoundaryNorm(np.linspace({a}, {b}, {}), ncolors=256)",
                c.levels + 1
            );
        }
        match c.norm {
            NormKind::Linear => format!("Normalize({a}, {b})"),
            NormKind::Log => format!("LogNorm({}, {b})", py_f(range.0.max(1e-30))),
            NormKind::SymLog => format!(
                "SymLogNorm(linthresh={}, vmin={a}, vmax={b})",
                py_f(c.linthresh)
            ),
        }
    }

    fn colorbar(&mut self, mappable: &str, along: Rect, below: bool, axes: bool, label: &str) {
        let r = bar_rect(along, below, axes, &self.fig.style, 1.0);
        let fr = frac(r, self.page);
        self.line(format!("cax = fig.add_axes({fr})"));
        self.line(format!(
            "cb = fig.colorbar({mappable}, cax=cax, orientation={})",
            if below {
                "\"horizontal\""
            } else {
                "\"vertical\""
            }
        ));
        if !label.is_empty() {
            self.line(format!("cb.set_label({})", py_str(label)));
        }
    }
}

/// A map's arrows (quiver) or streamlines (streamplot) from its u and v,
/// read over the same cells as the plane. `area` is the axes on the page.
#[allow(clippy::too_many_arguments)]
fn vectors_code(
    c: &mut Ctx,
    prefix: &str,
    m: &crate::panes::MapPane,
    vec: &crate::panes::Vectors,
    source: &SharedSource,
    cells: ((usize, usize), (usize, usize), usize),
    (cartopy, geo): (bool, bool),
    area: Rect,
) {
    let ((x0, x1), (y0, y1), stride) = cells;
    let (un, vn) = (format!("{prefix}_u"), format!("{prefix}_v"));
    for (name, var) in [(&un, &vec.u), (&vn, &vec.v)] {
        let Some(key) = m.plane_of(var) else { return };
        let slab = Hyperslab(
            (0..var.ndim())
                .map(|d| {
                    if d == key.x_dim {
                        DimSlice::strided(x0, x1, stride)
                    } else if d == key.y_dim {
                        DimSlice::strided(y0, y1, stride)
                    } else {
                        DimSlice::index(key.fixed[d])
                    }
                })
                .collect(),
        );
        let mut attrs = keep(Some(var));
        attrs.push(attr(
            "source",
            &format!(
                "{} in {}",
                var.path,
                crate::view::location_key(source.location())
            ),
        ));
        c.reads.push(PlaneRead {
            prefix: name.clone(),
            source: source.clone(),
            var: var.clone(),
            slab,
            x_first: key.x_dim < key.y_dim,
            attrs,
        });
    }
    let sp = vec.spacing.max(4.0) as f64;
    let units = vec.u.units().unwrap_or("").to_string();
    let (w, h) = (area.width() as f64, area.height() as f64);
    c.vectors = true;
    c.line(format!(
        "x, y, u, v = (data[k].values for k in (\"{prefix}_x\", \"{prefix}_y\", \"{un}\", \"{vn}\"))"
    ));
    match vec.ref_speed {
        Some(r) => c.line(format!(
            "ref = {}  # reference speed: the field's 90th percentile, as FirstLook found it",
            py_f(r as f64)
        )),
        None => c.line("ref = np.nanpercentile(np.hypot(u, v), 90)  # reference speed"),
    }
    let lon = if cartopy && geo { "True" } else { "False" };
    if vec.streamlines {
        // matplotlib's density 1 is a 30-cell mask across the axes, and its
        // lines end up about 1.7 cells apart.
        let (dx, dy) = (w / (18.0 * sp), h / (18.0 * sp));
        let (nx, ny) = (
            ((w * 2.0) as usize).clamp(60, 600),
            ((h * 2.0) as usize).clamp(60, 600),
        );
        c.line(format!(
            "# Streamlines about {} pt apart, thicker where faster (as in FirstLook).",
            py_f(sp)
        ));
        c.line(format!(
            "gx, gy, gu, gv = on_axes(ax, x, y, u, v, {nx}, {ny}, lon={lon})"
        ));
        c.line("lw = 0.7 + 1.1 * np.clip(np.nan_to_num(np.hypot(gu, gv)) / ref, 0, 1.5)");
        c.line(format!(
            "st = ax.streamplot(gx, gy, gu, gv, density=({}, {}), color=\"#1a1a1a\", linewidth=lw, arrowsize=0.8)\nst.lines.set_path_effects([withStroke(linewidth=2.2, foreground=\"white\", alpha=0.45)])",
            py_f((dx * 100.0).round() / 100.0),
            py_f((dy * 100.0).round() / 100.0),
        ));
    } else {
        // Arrows `spacing` apart, centred on their points; a speed of `ref`
        // is 0.9 × spacing × length long (FirstLook's scale).
        let len = sp * 0.9 * vec.scale as f64;
        let (nx, ny) = (
            ((w / sp).round() as usize).max(1),
            ((h / sp).round() as usize).max(1),
        );
        c.line(format!(
            "# Arrows about {} pt apart; a speed of ref is {} pt long.",
            py_f(sp),
            py_f(len)
        ));
        c.line(format!(
            "gx, gy, gu, gv = on_axes(ax, x, y, u, v, {nx}, {ny}, lon={lon})"
        ));
        c.line(format!(
            "q = ax.quiver(gx, gy, gu, gv, pivot=\"middle\", color=\"#1a1a1a\", edgecolor=\"white\", linewidth=0.4, units=\"inches\", width=0.9 / 72,\n    headwidth=4, headlength=4.5, headaxislength=4, scale_units=\"inches\", scale=ref / ({} / 72))",
            py_f(len)
        ));
        c.line(format!(
            "ax.quiverkey(q, 1.0, 1.04, ref, f\"{{ref:.3g}} {}\", labelpos=\"W\", coordinates=\"axes\",\n             fontproperties={{\"size\": {}}})  # the key, above the top right corner",
            units.replace('"', "'").replace('{', "{{").replace('}', "}}"),
            py_f(c.fig.style.tick_pt as f64)
        ));
    }
}

/// Prepare the export. `page` is the export pass's layout (points), `img`
/// its raster of the GPU-drawn data at `ppp` pixels per point.
pub fn plan(
    app: &FirstLookApp,
    page: &super::ui::PageOut,
    img: &egui::ColorImage,
    ppp: f32,
    script_path: &Path,
) -> Result<PyPlan, String> {
    let fig = &app.figure.figure;
    let stem = script_path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "figure".into());
    let dir = script_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let data_name = format!("{stem}_data.nc");
    let mut c = Ctx {
        app,
        fig,
        page: fig.page(),
        s: String::new(),
        dims: vec![],
        vars: vec![],
        reads: vec![],
        images: vec![],
        uses_cartopy: false,
        coast: false,
        vectors: false,
    };
    let style = &fig.style;
    let order = fig.reading_order();
    let letter = |i: usize| {
        order
            .iter()
            .position(|&k| k == i)
            .map(|k| style.letter_format.apply(k))
            .unwrap_or_default()
    };
    let spaces = super::ui::bar_spaces_for(app, fig);
    let mut body = Ctx {
        s: String::new(),
        ..c
    };
    // Each panel's mappable, for shared colorbars.
    let mut mappables: Vec<Option<String>> = vec![None; fig.panels.len()];
    for &i in &order {
        let panel = &fig.panels[i];
        let (Some(frame), Some(data)) = (
            page.frames.get(i).copied().flatten(),
            page.data.get(i).copied().flatten(),
        ) else {
            continue;
        };
        let Some(entry) = app.panes.get(&panel.pane) else {
            continue;
        };
        let k = i + 1;
        let prefix = format!("p{k}");
        let tag = letter(i);
        body.line("");
        body.line(format!("# ---- Panel {tag} ----"));
        let mappable = panel_code(
            &mut body,
            &prefix,
            panel,
            &entry.pane,
            frame,
            data,
            img,
            ppp,
            &dir,
            &stem,
            &tag,
        )?;
        mappables[i] = mappable.clone();
        if let Some(m) = &mappable
            && fig.bar_of(i).is_none()
            && spaces[i] != BarSpace::None
        {
            let label = panel
                .colorbar_label
                .clone()
                .unwrap_or_else(|| super::ui::bar_label(&entry.pane));
            let axes = super::frame_of(&entry.pane) == super::Frame::Axes;
            body.colorbar(m, frame, spaces[i] == BarSpace::Below, axes, &label);
        }
    }
    // Shared colorbars.
    for b in &fig.bars {
        let axes = b.panels.iter().any(|&i| {
            fig.panels
                .get(i)
                .and_then(|p| app.panes.get(&p.pane))
                .is_some_and(|e| super::frame_of(&e.pane) == super::Frame::Axes)
        });
        let union = super::ui::shared_bar_along(b, &page.frames, &spaces, axes, style, 1.0);
        let lead = b.panels.first().copied();
        let (Some(union), Some(lead)) = (union, lead) else {
            continue;
        };
        let Some(m) = mappables.get(lead).cloned().flatten() else {
            continue;
        };
        let label = b.label.clone().unwrap_or_else(|| {
            app.panes
                .get(&fig.panels[lead].pane)
                .map(|e| super::ui::bar_label(&e.pane))
                .unwrap_or_default()
        });
        body.line("");
        body.line("# ---- Shared colorbar ----");
        body.colorbar(&m, union, b.below, axes, &label);
    }
    // Letters, text and arrows.
    let pt = |v: f32| format!("{v:.2}");
    if style.letters {
        body.line("");
        body.line("# ---- Panel letters ----");
        for (k, &i) in order.iter().enumerate() {
            let text = style.letter_format.apply(k);
            let weight = bold_kw(style, style.letter_bold);
            let pos = match (style.letter_inside, page.frames.get(i).copied().flatten()) {
                (true, Some(f)) => f.min + egui::vec2(2.5, 1.5),
                _ => fig.panel_rect(&fig.panels[i]).min,
            };
            let bbox = if style.letter_inside {
                ", bbox=dict(facecolor=\"white\", edgecolor=\"none\", alpha=0.8, pad=0.8)"
            } else {
                ""
            };
            body.line(format!(
                "fig.text({:.5}, {:.5}, {}, ha=\"left\", va=\"top\", fontsize={}, {weight}{bbox})",
                pos.x / body.page.x,
                1.0 - pos.y / body.page.y,
                py_str(&text),
                pt(style.letter_pt)
            ));
        }
    }
    if !fig.texts.is_empty() || !fig.arrows.is_empty() {
        body.line("");
        body.line("# ---- Text and arrows (positions in cm from the top-left) ----");
    }
    for t in &fig.texts {
        let (x, y) = (
            t.x * PT_PER_CM / body.page.x,
            1.0 - t.y * PT_PER_CM / body.page.y,
        );
        body.line(format!(
            "fig.text({x:.5}, {y:.5}, {}, ha=\"left\", va=\"top\", fontsize={}, color={}, rotation={}, rotation_mode=\"anchor\", {})",
            py_str(&t.text),
            pt(t.size_pt),
            hex(t.color),
            py_f(t.angle_deg as f64),
            bold_kw(style, t.bold)
        ));
    }
    for a in &fig.arrows {
        let p = |q: [f32; 2]| {
            format!(
                "({:.5}, {:.5})",
                q[0] * PT_PER_CM / body.page.x,
                1.0 - q[1] * PT_PER_CM / body.page.y
            )
        };
        body.line(format!(
            "fig.add_artist(FancyArrowPatch({}, {}, transform=fig.transFigure, arrowstyle=\"{}\", mutation_scale={}, linewidth={}, color={}))",
            p(a.from),
            p(a.to),
            if a.head { "-|>" } else { "-" },
            pt((a.width_pt * 6.0).max(6.0)),
            pt(a.width_pt),
            hex(a.color)
        ));
    }
    // The coastlines, once, if a map uses them.
    if body.coast {
        let mut lon = vec![];
        let mut lat = vec![];
        for line in firstlook_render::coast::coastlines(firstlook_render::coast::Detail::Medium) {
            for p in line {
                lon.push(p[0]);
                lat.push(p[1]);
            }
            lon.push(f64::NAN);
            lat.push(f64::NAN);
        }
        body.dims.push(("coast_n".into(), lon.len()));
        for (name, v, unit) in [
            ("coast_lon", lon, "degrees_east"),
            ("coast_lat", lat, "degrees_north"),
        ] {
            body.vars.push(OutVar {
                name: name.into(),
                dims: vec!["coast_n".into()],
                data: OutData::F64(v),
                attrs: vec![
                    attr("units", unit),
                    attr(
                        "comment",
                        "Natural Earth 1:50m coastlines (public domain); NaN separates lines",
                    ),
                ],
            });
        }
    }
    c = body;
    let header = header(&c, fig, &stem, &data_name);
    let footer = format!(
        "\nfig.savefig(HERE / \"{stem}.pdf\")\nfig.savefig(HERE / \"{stem}.png\", dpi={})\nplt.show()\n",
        fig.dpi
    );
    let script = header + &c.s + &footer;
    // Computer Modern is rarely installed: ship CMU Serif (OFL) with it.
    let mut files = vec![];
    if fig.style.font == super::FontKind::ComputerModern {
        let fonts = dir.join(format!("{stem}_fonts"));
        for f in crate::theme::FIGURE_FONTS
            .iter()
            .filter(|f| f.family == "CMU Serif")
        {
            files.push((fonts.join(format!("{}.ttf", f.name)), f.data));
        }
        files.push((
            fonts.join("LICENSE-CMU.txt"),
            crate::theme::CMU_LICENSE.as_bytes(),
        ));
    }
    Ok(PyPlan {
        script_path: script_path.to_path_buf(),
        data_path: dir.join(data_name),
        script,
        dims: c.dims,
        vars: c.vars,
        reads: c.reads,
        images: c.images,
        files,
    })
}

fn header(c: &Ctx, fig: &Figure, stem: &str, data_name: &str) -> String {
    let st = &fig.style;
    let mut h = String::new();
    let _ = writeln!(
        h,
        "\"\"\"Rebuilds a figure exported from FirstLook {}.\n\nThe data each panel shows is in {data_name} next to this script{}.\nRun it with `python {stem}.py`: it writes {stem}.pdf and {stem}.png and shows the figure.\nNeeds numpy, matplotlib, xarray and netCDF4{}. Positions are fractions of the page\n(0 = left/bottom, 1 = right/top); sizes are in points. Edit freely.\n\"\"\"",
        firstlook_core::VERSION,
        if c.images.is_empty() {
            ""
        } else {
            ", with 3-D views and meshes as images"
        },
        if c.uses_cartopy {
            ", and cartopy for the maps"
        } else {
            ""
        }
    );
    h.push_str("from pathlib import Path\n\nimport numpy as np\nimport xarray as xr\nimport matplotlib as mpl\nimport matplotlib.pyplot as plt\n");
    h.push_str("from matplotlib.colors import BoundaryNorm, ListedColormap, LogNorm, Normalize, SymLogNorm\nfrom matplotlib.patches import FancyArrowPatch\n");
    if c.vectors {
        h.push_str("from matplotlib.patheffects import withStroke\n");
    }
    if c.uses_cartopy {
        h.push_str("import cartopy.crs as ccrs\n");
    }
    if c.coast {
        h.push_str("from shapely.geometry import MultiLineString\n");
    }
    let _ = write!(
        h,
        "\nHERE = Path(__file__).resolve().parent\ndata = xr.open_dataset(HERE / \"{data_name}\")\n\n"
    );
    if st.font == super::FontKind::ComputerModern {
        let _ = writeln!(
            h,
            "# Computer Modern (CMU Serif, SIL Open Font License) comes with this script.\nfrom matplotlib import font_manager\n\nfor font in sorted((HERE / \"{stem}_fonts\").glob(\"*.ttf\")):\n    font_manager.fontManager.addfont(font)\n"
        );
    }
    let _ = writeln!(h, "# Typography and lines, as in FirstLook (points).");
    let (family, fonts, math) = match st.font {
        super::FontKind::DejaVu => ("sans-serif", "[\"DejaVu Sans\"]", "dejavusans"),
        super::FontKind::ComputerModern => (
            "serif",
            "[\"CMU Serif\", \"cmr10\", \"Computer Modern Roman\", \"DejaVu Serif\"]",
            "cm",
        ),
        super::FontKind::Serif => (
            "serif",
            "[\"Liberation Serif\", \"Times New Roman\", \"DejaVu Serif\"]",
            "dejavuserif",
        ),
        super::FontKind::Sans => (
            "sans-serif",
            "[\"Liberation Sans\", \"Arial\", \"Helvetica\", \"DejaVu Sans\"]",
            "dejavusans",
        ),
    };
    let dir = if st.ticks_inward { "in" } else { "out" };
    let cm = st.font == super::FontKind::ComputerModern;
    let _ = writeln!(
        h,
        "mpl.rcParams.update({{\n    \"font.family\": \"{family}\",\n    \"font.{family}\": {fonts},\n    \"mathtext.fontset\": \"{math}\",\n{}    \"font.size\": {},\n    \"axes.labelsize\": {},\n    \"axes.titlesize\": {},\n    \"xtick.labelsize\": {},\n    \"ytick.labelsize\": {},\n    \"legend.fontsize\": {},\n    \"axes.linewidth\": {},\n    \"xtick.major.width\": {},\n    \"ytick.major.width\": {},\n    \"xtick.major.size\": {},\n    \"ytick.major.size\": {},\n    \"xtick.major.pad\": {},\n    \"ytick.major.pad\": {},\n    \"axes.labelpad\": {},\n    \"axes.titlepad\": {},\n    \"xtick.direction\": \"{dir}\",\n    \"ytick.direction\": \"{dir}\",\n    \"pdf.fonttype\": 42,\n    \"svg.fonttype\": \"none\",\n}})",
        if cm {
            "    \"axes.formatter.use_mathtext\": True,\n"
        } else {
            ""
        },
        st.label_pt,
        st.label_pt,
        st.title_pt,
        st.tick_pt,
        st.tick_pt,
        st.tick_pt,
        st.line_pt,
        st.line_pt,
        st.line_pt,
        st.tick_len_pt,
        st.tick_len_pt,
        st.tick_pad_pt,
        st.tick_pad_pt,
        st.label_pad_pt,
        st.title_pad_pt,
    );
    if cm {
        let _ = writeln!(
            h,
            "# Computer Modern through matplotlib's own math renderer (no TeX needed).\n# For real LaTeX instead (needs a TeX installation):\n# mpl.rcParams[\"text.usetex\"] = True"
        );
    }
    let _ = writeln!(
        h,
        "\n\ndef cmap(name):\n    \"\"\"A panel's colormap, as FirstLook drew it (256 colors).\"\"\"\n    return ListedColormap(data[name].values, name=name)\n"
    );
    if c.coast {
        let _ = writeln!(
            h,
            "\ndef coastlines(ax, linewidth={}):\n    \"\"\"Natural Earth coastlines, saved with the data (no download needed).\"\"\"\n    lon, lat = data[\"coast_lon\"].values, data[\"coast_lat\"].values\n    breaks = np.flatnonzero(np.isnan(lon))\n    lines = [np.column_stack([lo, la]) for lo, la in zip(np.split(lon, breaks), np.split(lat, breaks))]\n    lines = [ln[~np.isnan(ln[:, 0])] for ln in lines]\n    ax.add_geometries([MultiLineString([ln for ln in lines if len(ln) > 1])], ccrs.PlateCarree(),\n                      facecolor=\"none\", edgecolor=\"#141414\", linewidth=linewidth)\n",
            py_f((0.55 * st.data_line) as f64)
        );
    }
    if c.vectors {
        h.push_str(
            "\ndef sample(x, y, f, px, py):\n    \"\"\"f on the grid x, y (1-D, either order) at points px, py: bilinear, NaN outside.\"\"\"\n    def at(c, p):\n        o = np.argsort(c)\n        return np.interp(p, c[o], np.arange(len(c), dtype=float)[o], left=np.nan, right=np.nan)\n    tx, ty = at(x, px), at(y, py)\n    ok = np.isfinite(tx) & np.isfinite(ty)\n    tx, ty = np.where(ok, tx, 0), np.where(ok, ty, 0)\n    i = np.clip(tx.astype(int), 0, max(len(x) - 2, 0))\n    j = np.clip(ty.astype(int), 0, max(len(y) - 2, 0))\n    fx, fy = tx - i, ty - j\n    i1, j1 = np.minimum(i + 1, len(x) - 1), np.minimum(j + 1, len(y) - 1)\n    v = (f[j, i] * (1 - fx) * (1 - fy) + f[j, i1] * fx * (1 - fy)\n         + f[j1, i] * (1 - fx) * fy + f[j1, i1] * fx * fy)\n    return np.where(ok, v, np.nan)\n\n\ndef on_axes(ax, x, y, u, v, nx, ny, lon=False):\n    \"\"\"u and v at the centres of an even nx \u{d7} ny grid over the axes, in the axes' own\n    coordinates and, on a map, directions (eastward/northward turned by the projection).\"\"\"\n    geo = hasattr(ax, \"projection\")\n    if geo:\n        x0, x1, y0, y1 = ax.get_extent()\n    else:\n        (x0, x1), (y0, y1) = sorted(ax.get_xlim()), sorted(ax.get_ylim())\n    gx = x0 + (np.arange(nx) + 0.5) * (x1 - x0) / nx\n    gy = y0 + (np.arange(ny) + 0.5) * (y1 - y0) / ny\n    px, py = np.meshgrid(gx, gy)\n    if geo:\n        ll = ccrs.PlateCarree().transform_points(ax.projection, px, py)\n        px, py = ll[..., 0], ll[..., 1]\n    qx = np.nanmin(x) + (px - np.nanmin(x)) % 360 if lon else px\n    gu, gv = sample(x, y, u, qx, py), sample(x, y, v, qx, py)\n    if geo:\n        ok = np.isfinite(gu) & np.isfinite(gv) & np.isfinite(px) & np.isfinite(py)\n        tu, tv = np.full_like(gu, np.nan), np.full_like(gv, np.nan)\n        if ok.any():\n            tu[ok], tv[ok] = ax.projection.transform_vectors(ccrs.PlateCarree(), px[ok], py[ok], gu[ok], gv[ok])\n        gu, gv = tu, tv\n    return gx, gy, gu, gv\n",
        );
    }
    let _ = writeln!(
        h,
        "\n# The page: {:.2} cm × {:.2} cm.\nfig = plt.figure(figsize=({:.4}, {:.4}))",
        fig.width_cm,
        fig.height_cm,
        fig.width_cm / 2.54,
        fig.height_cm / 2.54
    );
    h
}

/// The code (and data) for one panel; returns its mappable's name, if it
/// has colors.
#[allow(clippy::too_many_arguments)]
fn panel_code(
    c: &mut Ctx,
    prefix: &str,
    panel: &Panel,
    pane: &Pane,
    frame: Rect,
    data: Rect,
    img: &egui::ColorImage,
    ppp: f32,
    dir: &Path,
    stem: &str,
    tag: &str,
) -> Result<Option<String>, String> {
    let style = &c.fig.style;
    let title = |c: &mut Ctx| {
        if !panel.title.is_empty() {
            c.line(format!(
                "ax.set_title({}, pad={:.2})",
                py_str(&panel.title),
                style.title_pad_pt
            ));
        }
    };
    match pane {
        Pane::Map(m) => {
            let (nx, ny) = m.extent();
            let xc = &m.coords[m.x_dim];
            let yc = &m.coords[m.y_dim];
            // The cells shown: the visible extent for plain maps, the whole
            // plane for projected ones.
            let (ix, iy) = if m.projection.is_none() {
                let mp = m.mapping(data).ok_or("a map has no view yet")?;
                let a = mp.to_index(frame.left_top());
                let b = mp.to_index(frame.right_bottom());
                (
                    (a[0].min(b[0]), a[0].max(b[0])),
                    (a[1].min(b[1]), a[1].max(b[1])),
                )
            } else {
                ((0.0, nx as f64), (0.0, ny as f64))
            };
            let clamp = |lo: f64, hi: f64, n: usize| {
                let a = (lo.floor().max(0.0) as usize).min(n.saturating_sub(1));
                let b = (hi.ceil().max(0.0) as usize).clamp(a + 1, n);
                (a, b)
            };
            let (x0, x1) = clamp(ix.0, ix.1, nx);
            let (y0, y1) = clamp(iy.0, iy.1, ny);
            let stride = ((x1 - x0).max(y1 - y0)).div_ceil(MAX_SIDE).max(1);
            let xs: Vec<f64> = (x0..x1).step_by(stride).map(|i| xc.value(i)).collect();
            let ys: Vec<f64> = (y0..y1).step_by(stride).map(|i| yc.value(i)).collect();
            let meta = c
                .app
                .datasets
                .iter()
                .find(|d| d.id == m.dataset)
                .map(|d| (d.source.clone(), d.meta.clone()))
                .ok_or("a panel's file is no longer open")?;
            let coord_var = |cd: &firstlook_core::coords::Coord| {
                cd.dim
                    .var
                    .as_deref()
                    .and_then(|p| meta.1.variable(p))
                    .cloned()
            };
            let mut xa = keep(coord_var(xc).as_ref());
            let mut ya = keep(coord_var(yc).as_ref());
            xa.retain(|a| a.name != "calendar");
            ya.retain(|a| a.name != "calendar");
            let (xn, yn, zn) = (
                format!("{prefix}_x"),
                format!("{prefix}_y"),
                format!("{prefix}_z"),
            );
            c.var1(&xn, OutData::F64(xs), xa);
            c.var1(&yn, OutData::F64(ys), ya);
            let slab = Hyperslab(
                (0..m.var.ndim())
                    .map(|d| {
                        if d == m.x_dim {
                            DimSlice::strided(x0, x1, stride)
                        } else if d == m.y_dim {
                            DimSlice::strided(y0, y1, stride)
                        } else {
                            DimSlice::index(m.indices.get(d).copied().unwrap_or(0))
                        }
                    })
                    .collect(),
            );
            let mut attrs = keep(Some(&m.var));
            let at: Vec<String> = m
                .var
                .dims
                .iter()
                .enumerate()
                .filter(|(d, _)| *d != m.x_dim && *d != m.y_dim)
                .map(|(d, dim)| {
                    format!(
                            "{} = {}",
                            dim.name,
                            m.coords
                                .get(d)
                                .map(|cd| cd
                                    .format_index(m.indices.get(d).copied().unwrap_or(0), false))
                                .unwrap_or_default()
                        )
                })
                .collect();
            if !at.is_empty() {
                attrs.push(attr("comment", &format!("at {}", at.join(", "))));
            }
            attrs.push(attr(
                "source",
                &format!(
                    "{} in {}",
                    m.var.path,
                    crate::view::location_key(meta.0.location())
                ),
            ));
            c.reads.push(PlaneRead {
                prefix: zn.clone(),
                source: meta.0.clone(),
                var: m.var.clone(),
                slab,
                x_first: m.x_dim < m.y_dim,
                attrs,
            });
            let cm = c.cmap(prefix, &m.color.cmap, m.color.reversed);
            let norm = Ctx::norm(&m.color, m.range);
            let fr = frac(if m.projection.is_none() { frame } else { data }, c.page);
            let geo = matches!(
                (xc.dim.kind, yc.dim.kind),
                (
                    firstlook_core::cf::AxisKind::Longitude,
                    firstlook_core::cf::AxisKind::Latitude
                )
            );
            let mappable = format!("im_{prefix}");
            match m.projection {
                Some(p) => {
                    c.uses_cartopy = true;
                    c.line(format!(
                        "ax = fig.add_axes({fr}, projection={})",
                        cartopy_proj(&p)
                    ));
                    c.line(format!(
                        "{mappable} = ax.pcolormesh(data[\"{xn}\"], data[\"{yn}\"], data[\"{zn}\"], cmap=cmap(\"{cm}\"),\n    norm={norm}, shading=\"nearest\", transform=ccrs.PlateCarree(), rasterized=True)"
                    ));
                    c.line(
                        "ax.set_global()  # FirstLook's zoom on projected maps is not carried over",
                    );
                    if m.coastlines {
                        c.coast = true;
                        c.line("coastlines(ax)");
                    }
                    if m.graticule {
                        c.line(format!(
                            "ax.gridlines(linewidth={}, color=\"#999999\", alpha=0.6)",
                            py_f((0.3 * style.data_line) as f64)
                        ));
                    }
                    title(c);
                }
                None => {
                    // Limits: the frame's edges, in data units.
                    let mp = m.mapping(data).ok_or("a map has no view yet")?;
                    let e = |cd: &firstlook_core::coords::Coord, s: f64| cd.value_at(s - 0.5);
                    let (fx0, fx1) = (
                        mp.to_index(frame.left_center())[0],
                        mp.to_index(frame.right_center())[0],
                    );
                    let (fy0, fy1) = (
                        mp.to_index(frame.center_bottom())[1],
                        mp.to_index(frame.center_top())[1],
                    );
                    let (lx0, lx1) = (e(xc, fx0), e(xc, fx1));
                    let (ly0, ly1) = (e(yc, fy0), e(yc, fy1));
                    let (lx0, lx1) = (lx0.min(lx1), lx0.max(lx1));
                    let (ly0, ly1) = (ly0.min(ly1), ly0.max(ly1));
                    // Ticks as FirstLook chose them.
                    let n = |len: f32| (len / (style.tick_pt * 4.5)).clamp(2.0, 9.0) as usize;
                    let ticks = |cd: &firstlook_core::coords::Coord,
                                 lo: f64,
                                 hi: f64,
                                 step: Option<f64>,
                                 len: f32|
                     -> Vec<f64> {
                        let v = match step {
                            Some(st) => super::step_ticks(lo, hi, st),
                            None => crate::ui::axes::coord_ticks(cd, lo, hi, n(len)),
                        };
                        v.into_iter()
                            .filter(|t| *t >= lo - 1e-9 && *t <= hi + 1e-9)
                            .collect()
                    };
                    let xt = ticks(xc, lx0, lx1, panel.x_step, frame.width());
                    let yt = ticks(yc, ly0, ly1, panel.y_step, frame.height());
                    let fmt_list =
                        |v: &[f64]| v.iter().map(|x| py_f(*x)).collect::<Vec<_>>().join(", ");
                    let lab_list = |cd: &firstlook_core::coords::Coord, v: &[f64]| {
                        v.iter()
                            .map(|x| py_str(&crate::ui::axes::format_coord(cd, *x, false)))
                            .collect::<Vec<_>>()
                            .join(", ")
                    };
                    if geo && m.coastlines {
                        c.uses_cartopy = true;
                        c.coast = true;
                        let mid = (lx0 + lx1) / 2.0;
                        c.line(format!(
                            "ax = fig.add_axes({fr}, projection=ccrs.PlateCarree(central_longitude={}))",
                            py_f(mid)
                        ));
                        c.line(format!(
                            "{mappable} = ax.pcolormesh(data[\"{xn}\"], data[\"{yn}\"], data[\"{zn}\"], cmap=cmap(\"{cm}\"),\n    norm={norm}, shading=\"nearest\", transform=ccrs.PlateCarree(), rasterized=True)"
                        ));
                        // Limits in the projection's own x (longitude minus
                        // the central one), which works for any span.
                        c.line(format!(
                            "ax.set_xlim({} - {mc}, {} - {mc})  # longitudes {} to {}",
                            py_f(lx0),
                            py_f(lx1),
                            py_f(lx0),
                            py_f(lx1),
                            mc = py_f(mid)
                        ));
                        c.line(format!("ax.set_ylim({}, {})", py_f(ly0), py_f(ly1)));
                        c.line("ax.set_aspect(\"auto\")");
                        c.line("coastlines(ax)");
                        c.line(format!(
                            "ax.set_xticks([{}], crs=ccrs.PlateCarree())",
                            fmt_list(&xt)
                        ));
                        c.line(format!("ax.set_xticklabels([{}])", lab_list(xc, &xt)));
                        c.line(format!(
                            "ax.set_yticks([{}], crs=ccrs.PlateCarree())",
                            fmt_list(&yt)
                        ));
                        c.line(format!("ax.set_yticklabels([{}])", lab_list(yc, &yt)));
                    } else {
                        c.line(format!("ax = fig.add_axes({fr})"));
                        c.line(format!(
                            "{mappable} = ax.pcolormesh(data[\"{xn}\"], data[\"{yn}\"], data[\"{zn}\"], cmap=cmap(\"{cm}\"),\n    norm={norm}, shading=\"nearest\", rasterized=True)"
                        ));
                        c.line(format!("ax.set_xlim({}, {})", py_f(lx0), py_f(lx1)));
                        c.line(format!("ax.set_ylim({}, {})", py_f(ly0), py_f(ly1)));
                        c.line(format!(
                            "ax.set_xticks([{}], [{}])",
                            fmt_list(&xt),
                            lab_list(xc, &xt)
                        ));
                        c.line(format!(
                            "ax.set_yticks([{}], [{}])",
                            fmt_list(&yt),
                            lab_list(yc, &yt)
                        ));
                    }
                    let xl = panel.x_label.clone().unwrap_or_else(|| xc.dim.label());
                    let yl = panel.y_label.clone().unwrap_or_else(|| yc.dim.label());
                    c.line(format!("ax.set_xlabel({})", py_str(&xl)));
                    c.line(format!("ax.set_ylabel({})", py_str(&yl)));
                    if panel.grid {
                        c.line("ax.grid(True, color=\"#c8c8c8\", linewidth=0.3)");
                    }
                    title(c);
                }
            }
            if let Some(vec) = m.vectors.as_ref().filter(|v| v.visible) {
                let cartopy = m.projection.is_some() || (geo && m.coastlines);
                let area = if m.projection.is_none() { frame } else { data };
                vectors_code(
                    c,
                    prefix,
                    m,
                    vec,
                    &meta.0,
                    ((x0, x1), (y0, y1), stride),
                    (cartopy, geo),
                    area,
                );
            }
            Ok(Some(mappable))
        }
        Pane::Line(l) => {
            let fr = frac(frame, c.page);
            c.line(format!("ax = fig.add_axes({fr})"));
            let mut time = false;
            for (k, s) in l.series.iter().filter(|s| s.visible).enumerate() {
                let Some(v) = s.values() else { continue };
                let xs = crate::ui::line_view::series_xs(s);
                let n = v.len().min(xs.len());
                let (xn, yn) = (
                    format!("{prefix}_s{}_x", k + 1),
                    format!("{prefix}_s{}_y", k + 1),
                );
                let mut xattrs = vec![];
                if let Some(t) = &s.x_coord().dim.time {
                    time = true;
                    xattrs.push(attr("units", "seconds since 1970-01-01"));
                    xattrs.push(attr("calendar", t.calendar.name()));
                }
                c.var1(&xn, OutData::F64(xs[..n].to_vec()), xattrs);
                c.dims.retain(|d| d.0 != yn);
                let mut ya = keep(Some(&s.var));
                ya.push(attr("long_name", &s.label));
                c.vars.push(OutVar {
                    name: yn.clone(),
                    dims: vec![xn.clone()],
                    data: OutData::F32(v[..n].to_vec()),
                    attrs: ya,
                });
                let lw = 1.6 * 0.55 * style.data_line * s.style.width;
                let ls = match s.style.dash {
                    Dash::Solid => "-",
                    Dash::Dashed => "--",
                    Dash::Dotted => ":",
                };
                let marker = match s.style.marker {
                    MarkerKind::Auto if n <= 64 => "\"o\"",
                    MarkerKind::Circle => "\"o\"",
                    MarkerKind::Square => "\"s\"",
                    MarkerKind::Triangle => "\"^\"",
                    _ => "None",
                };
                // Swapped axes: the coordinate runs up the y axis.
                let (px, py) = if l.swap { (&yn, &xn) } else { (&xn, &yn) };
                c.line(format!(
                    "ax.plot(data[\"{px}\"], data[\"{py}\"], color={}, linewidth={}, linestyle=\"{ls}\",\n        marker={marker}, markersize={}, label={})",
                    hex(s.color),
                    py_f(lw as f64),
                    py_f((2.5 * 2.0 * 0.55 * style.data_line * s.style.width) as f64),
                    py_str(&s.label)
                ));
            }
            if let Some(ax) = &l.drawn {
                // Limits and ticks as FirstLook drew them; the axis with the
                // coordinate gets dates when it is time.
                let n = |len: f32, per: f32| (len / (style.tick_pt * per)).clamp(2.0, 9.0) as usize;
                let iso = |v: f64| {
                    ax.time
                        .as_ref()
                        .and_then(|t| t.decode(v))
                        .map(|d| format!("np.datetime64(\"{}\")", d.to_string().replace(' ', "T")))
                        .unwrap_or_else(|| "np.datetime64(\"NaT\")".into())
                };
                let axis = |c: &mut Ctx,
                            name: &str,
                            range: (f64, f64),
                            len: f32,
                            per: f32,
                            step: Option<f64>,
                            is_time: bool| {
                    let (lo, hi) = (range.0.min(range.1), range.0.max(range.1));
                    let vals = match (is_time.then_some(ax.time.as_ref()).flatten(), step) {
                        (Some(t), _) => crate::ui::axes::time_ticks(t, lo, hi, n(len, per)),
                        (None, Some(st)) => super::step_ticks(lo, hi, st),
                        (None, None) => crate::ui::axes::nice_ticks(lo, hi, n(len, per)),
                    };
                    let vals: Vec<f64> =
                        vals.into_iter().filter(|v| (lo..=hi).contains(v)).collect();
                    let labels: Vec<String> = if is_time {
                        let st = vals
                            .windows(2)
                            .map(|w| w[1] - w[0])
                            .next()
                            .unwrap_or(hi - lo);
                        vals.iter()
                            .map(|v| {
                                py_str(&crate::ui::line_view::format_x(ax.time.as_ref(), *v, st))
                            })
                            .collect()
                    } else {
                        crate::ui::axes::format_ticks(&vals)
                            .iter()
                            .map(|l| py_str(l))
                            .collect()
                    };
                    let (a, b, pos): (String, String, Vec<String>) = if is_time {
                        (
                            iso(range.0),
                            iso(range.1),
                            vals.iter().map(|v| iso(*v)).collect(),
                        )
                    } else {
                        (
                            py_f(range.0),
                            py_f(range.1),
                            vals.iter().map(|v| py_f(*v)).collect(),
                        )
                    };
                    c.line(format!("ax.set_{name}lim({a}, {b})"));
                    c.line(format!(
                        "ax.set_{name}ticks([{}], [{}])",
                        pos.join(", "),
                        labels.join(", ")
                    ));
                };
                axis(
                    c,
                    "x",
                    ax.x,
                    data.width(),
                    7.0,
                    panel.x_step,
                    time && !ax.swap,
                );
                axis(
                    c,
                    "y",
                    ax.y,
                    data.height(),
                    4.5,
                    panel.y_step,
                    time && ax.swap,
                );
                let xl = panel.x_label.clone().unwrap_or_else(|| ax.x_label.clone());
                let yl = panel.y_label.clone().unwrap_or_else(|| ax.y_label.clone());
                c.line(format!("ax.set_xlabel({})", py_str(&xl)));
                c.line(format!("ax.set_ylabel({})", py_str(&yl)));
            }
            if panel.grid {
                c.line("ax.grid(True, color=\"#c8c8c8\", linewidth=0.3)");
            }
            let loc = match panel.legend {
                Legend::None => None,
                Legend::UpperRight => Some("upper right"),
                Legend::UpperLeft => Some("upper left"),
                Legend::LowerRight => Some("lower right"),
                Legend::LowerLeft => Some("lower left"),
            };
            if let Some(loc) = loc {
                if style.legend_rounded {
                    // matplotlib's own legend style.
                    c.line(format!("ax.legend(loc=\"{loc}\")"));
                } else {
                    c.line(format!(
                        "ax.legend(loc=\"{loc}\", frameon=True, fancybox=False, edgecolor=\"#969696\", framealpha=0.9)"
                    ));
                }
            }
            title(c);
            Ok(None)
        }
        Pane::Scene(_) | Pane::Mesh(_) => {
            // FirstLook's render of the data area, at the export resolution.
            let crop = crate::export::crop(img, data, ppp);
            let file = format!(
                "{stem}_panel_{}.png",
                tag.trim_matches(|ch: char| !ch.is_alphanumeric())
            );
            c.images.push((dir.join(&file), crop));
            let fr = frac(data, c.page);
            c.line(format!("ax = fig.add_axes({fr})"));
            c.line(format!(
                "ax.imshow(plt.imread(HERE / \"{file}\"), aspect=\"auto\")  # rendered by FirstLook"
            ));
            c.line("ax.set_axis_off()");
            title(c);
            let (color, range) = match pane {
                Pane::Scene(s) => (&s.color, s.range),
                Pane::Mesh(m) => (&m.color, m.range),
                _ => unreachable!(),
            };
            let cm = c.cmap(prefix, &color.cmap, color.reversed);
            let norm = Ctx::norm(color, range);
            let mappable = format!("sm_{prefix}");
            c.line(format!(
                "{mappable} = mpl.cm.ScalarMappable(norm={norm}, cmap=cmap(\"{cm}\"))  # for the colorbar"
            ));
            Ok(Some(mappable))
        }
        Pane::Empty => Ok(None),
    }
}

/// Read the planes and write the files (in the background).
pub fn write(plan: PyPlan) -> Result<String, String> {
    let PyPlan {
        script_path,
        data_path,
        script,
        mut dims,
        mut vars,
        reads,
        images,
        files,
    } = plan;
    for (path, bytes) in files {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    for r in reads {
        let arr = firstlook_core::coords::read_decoded_f32(
            r.source.as_ref(),
            &r.var,
            &r.slab,
            &CancelToken::new(),
        )
        .map_err(|e| e.to_string())?;
        // The two plotted dimensions, in the variable's order.
        let (nx, ny) = {
            let p = &r.prefix[..r.prefix.len() - 2];
            let n = |name: String| dims.iter().find(|d| d.0 == name).map(|d| d.1).unwrap_or(0);
            (n(format!("{p}_x")), n(format!("{p}_y")))
        };
        let data: Vec<f32> = if r.x_first {
            // Stored (x, y): transpose to (y, x).
            let mut out = vec![f32::NAN; nx * ny];
            for ix in 0..nx {
                for iy in 0..ny {
                    out[iy * nx + ix] = arr.data.get(ix * ny + iy).copied().unwrap_or(f32::NAN);
                }
            }
            out
        } else {
            arr.data.iter().take(nx * ny).copied().collect()
        };
        let p = &r.prefix[..r.prefix.len() - 2];
        vars.push(OutVar {
            name: r.prefix.clone(),
            dims: vec![format!("{p}_y"), format!("{p}_x")],
            data: OutData::F32(data),
            attrs: r.attrs,
        });
    }
    dims.dedup_by(|a, b| a.0 == b.0);
    write_netcdf(
        &data_path,
        &dims,
        &vars,
        &[Attribute {
            name: "history".into(),
            value: AttrValue::Str(format!(
                "Written by FirstLook {} with {}",
                firstlook_core::VERSION,
                script_path
                    .file_name()
                    .map(|f| f.to_string_lossy().into_owned())
                    .unwrap_or_default()
            )),
        }],
    )
    .map_err(|e| e.to_string())?;
    for (path, img) in images {
        let [w, h] = img.size;
        let rgba: Vec<u8> = img
            .pixels
            .iter()
            .flat_map(|c| c.to_srgba_unmultiplied())
            .collect();
        image::RgbaImage::from_raw(w as u32, h as u32, rgba)
            .ok_or("bad image")?
            .save(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    std::fs::write(&script_path, script).map_err(|e| format!("{}: {e}", script_path.display()))?;
    Ok(script_path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn python_strings() {
        assert_eq!(py_str(r"$\partial T$ [K]"), r#"r"$\partial T$ [K]""#);
        assert_eq!(py_str("say \"hi\""), r#""say \"hi\"""#);
        assert_eq!(py_str("a\\"), r#""a\\""#);
        assert_eq!(py_str("two\nlines"), r#""two\nlines""#);
        assert_eq!(py_f(2.0), "2.0");
        assert_eq!(py_f(-0.5), "-0.5");
        assert_eq!(py_f(f64::NAN), "np.nan");
        assert_eq!(py_f(1e-30), "0.000000000000000000000000000001");
    }

    #[test]
    fn figure_fractions_flip_y() {
        let page = egui::vec2(200.0, 100.0);
        let r = Rect::from_min_size(egui::pos2(20.0, 10.0), egui::vec2(100.0, 40.0));
        assert_eq!(frac(r, page), "[0.10000, 0.50000, 0.50000, 0.40000]");
    }
}
