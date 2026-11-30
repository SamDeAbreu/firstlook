//! Vector export: the shapes egui painted in a region, as SVG (and PDF
//! through svg2pdf). Lines, text, rectangles, polygons and colored meshes
//! (the colorbar) become vector elements; what the GPU drew (heatmaps,
//! meshes, 3-D scenes) is embedded as a crop of a screenshot of the same
//! frame.

use base64::Engine;
use egui::epaint::{ClippedShape, ColorMode, Shape, TextureId};
use egui::{Color32, ColorImage, Pos2, Rect};
use std::collections::HashMap;
use std::fmt::Write;

/// Convert `shapes` inside `area` (points) to an SVG document in points.
/// `raster` is a screenshot of exactly `area` at `ppp` pixels per point.
pub fn to_svg(shapes: &[ClippedShape], area: Rect, ppp: f32, raster: &ColorImage) -> String {
    let mut w = Writer {
        area,
        ppp,
        raster,
        out: String::new(),
        clips: HashMap::new(),
        defs: String::new(),
    };
    for cs in shapes {
        let clip = cs.clip_rect.intersect(area);
        if !clip.is_positive() {
            continue;
        }
        let id = w.clip_id(clip);
        let mut body = String::new();
        w.shape(&mut body, &cs.shape, clip);
        if !body.is_empty() {
            let _ = writeln!(w.out, "<g clip-path=\"url(#{id})\">{body}</g>");
        }
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<svg xmlns=\"http://www.w3.org/2000/svg\" xmlns:xlink=\"http://www.w3.org/1999/xlink\" width=\"{w}pt\" height=\"{h}pt\" viewBox=\"0 0 {w} {h}\">\n<defs>\n{defs}</defs>\n{body}</svg>\n",
        w = fmt(area.width()),
        h = fmt(area.height()),
        defs = w.defs,
        body = w.out,
    )
}

struct Writer<'a> {
    area: Rect,
    ppp: f32,
    raster: &'a ColorImage,
    out: String,
    clips: HashMap<[u32; 4], String>,
    defs: String,
}

fn fmt(v: f32) -> String {
    let s = format!("{v:.2}");
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s == "-0" { "0".into() } else { s.to_string() }
}

/// `fill="…" fill-opacity="…"` style attributes for a color.
fn paint(attr: &str, c: Color32) -> String {
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    if a == 255 {
        format!("{attr}=\"#{r:02x}{g:02x}{b:02x}\"")
    } else {
        format!(
            "{attr}=\"#{r:02x}{g:02x}{b:02x}\" {attr}-opacity=\"{:.3}\"",
            a as f32 / 255.0
        )
    }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

impl Writer<'_> {
    fn p(&self, q: Pos2) -> (String, String) {
        (fmt(q.x - self.area.min.x), fmt(q.y - self.area.min.y))
    }

    fn clip_id(&mut self, r: Rect) -> String {
        let key = [
            r.min.x.to_bits(),
            r.min.y.to_bits(),
            r.max.x.to_bits(),
            r.max.y.to_bits(),
        ];
        if let Some(id) = self.clips.get(&key) {
            return id.clone();
        }
        let id = format!("c{}", self.clips.len());
        let (x, y) = self.p(r.min);
        let _ = writeln!(
            self.defs,
            "<clipPath id=\"{id}\"><rect x=\"{x}\" y=\"{y}\" width=\"{}\" height=\"{}\"/></clipPath>",
            fmt(r.width()),
            fmt(r.height())
        );
        self.clips.insert(key, id.clone());
        id
    }

    fn stroke_attrs(width: f32, c: Color32) -> String {
        if width <= 0.0 || c.a() == 0 {
            return "stroke=\"none\"".into();
        }
        format!(
            "{} stroke-width=\"{}\" stroke-linejoin=\"round\" stroke-linecap=\"round\"",
            paint("stroke", c),
            fmt(width)
        )
    }

    fn fill_attrs(c: Color32) -> String {
        if c.a() == 0 {
            "fill=\"none\"".into()
        } else {
            paint("fill", c)
        }
    }

    /// A crop of the screenshot over `r` (points), as an embedded PNG.
    fn raster(&self, out: &mut String, r: Rect) {
        let r = r.intersect(self.area);
        if !r.is_positive() {
            return;
        }
        let [iw, ih] = self.raster.size;
        let px = |v: f32, lim: usize| ((v * self.ppp).round().max(0.0) as usize).min(lim);
        let (x0, y0) = (
            px(r.min.x - self.area.min.x, iw),
            px(r.min.y - self.area.min.y, ih),
        );
        let (x1, y1) = (
            px(r.max.x - self.area.min.x, iw),
            px(r.max.y - self.area.min.y, ih),
        );
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let mut img = image::RgbaImage::new((x1 - x0) as u32, (y1 - y0) as u32);
        for y in y0..y1 {
            for x in x0..x1 {
                let c = self.raster.pixels[y * iw + x];
                let [r, g, b, a] = c.to_srgba_unmultiplied();
                img.put_pixel((x - x0) as u32, (y - y0) as u32, image::Rgba([r, g, b, a]));
            }
        }
        let mut png = Vec::new();
        if img
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .is_err()
        {
            return;
        }
        let (sx, sy) = self.p(r.min);
        let _ = write!(
            out,
            "<image x=\"{sx}\" y=\"{sy}\" width=\"{}\" height=\"{}\" preserveAspectRatio=\"none\" xlink:href=\"data:image/png;base64,{}\"/>",
            fmt(r.width()),
            fmt(r.height()),
            base64::engine::general_purpose::STANDARD.encode(&png)
        );
    }

    fn shape(&mut self, out: &mut String, s: &Shape, clip: Rect) {
        match s {
            Shape::Noop => {}
            Shape::Vec(v) => {
                for s in v {
                    self.shape(out, s, clip);
                }
            }
            Shape::Circle(c) => {
                let (x, y) = self.p(c.center);
                let _ = write!(
                    out,
                    "<circle cx=\"{x}\" cy=\"{y}\" r=\"{}\" {} {}/>",
                    fmt(c.radius),
                    Self::fill_attrs(c.fill),
                    Self::stroke_attrs(c.stroke.width, c.stroke.color)
                );
            }
            Shape::Ellipse(e) => {
                let (x, y) = self.p(e.center);
                let _ = write!(
                    out,
                    "<ellipse cx=\"{x}\" cy=\"{y}\" rx=\"{}\" ry=\"{}\" {} {}/>",
                    fmt(e.radius.x),
                    fmt(e.radius.y),
                    Self::fill_attrs(e.fill),
                    Self::stroke_attrs(e.stroke.width, e.stroke.color)
                );
            }
            Shape::LineSegment { points, stroke } => {
                let (a, b) = (self.p(points[0]), self.p(points[1]));
                let _ = write!(
                    out,
                    "<line x1=\"{}\" y1=\"{}\" x2=\"{}\" y2=\"{}\" {}/>",
                    a.0,
                    a.1,
                    b.0,
                    b.1,
                    Self::stroke_attrs(stroke.width, stroke.color)
                );
            }
            Shape::Path(p) => {
                if p.points.len() < 2 {
                    return;
                }
                let pts: Vec<String> = p
                    .points
                    .iter()
                    .map(|q| {
                        let (x, y) = self.p(*q);
                        format!("{x},{y}")
                    })
                    .collect();
                let stroke_color = match &p.stroke.color {
                    ColorMode::Solid(c) => *c,
                    _ => Color32::GRAY,
                };
                let tag = if p.closed { "polygon" } else { "polyline" };
                let fill = if p.closed {
                    Self::fill_attrs(p.fill)
                } else {
                    "fill=\"none\"".into()
                };
                let _ = write!(
                    out,
                    "<{tag} points=\"{}\" {fill} {}/>",
                    pts.join(" "),
                    Self::stroke_attrs(p.stroke.width, stroke_color)
                );
            }
            Shape::Rect(r) => {
                let (x, y) = self.p(r.rect.min);
                let cr = r.corner_radius;
                let rx = (cr.nw as f32 + cr.ne as f32 + cr.sw as f32 + cr.se as f32) / 4.0;
                let _ = write!(
                    out,
                    "<rect x=\"{x}\" y=\"{y}\" width=\"{}\" height=\"{}\" rx=\"{}\" {} {}/>",
                    fmt(r.rect.width()),
                    fmt(r.rect.height()),
                    fmt(rx),
                    Self::fill_attrs(r.fill),
                    Self::stroke_attrs(r.stroke.width, r.stroke.color)
                );
            }
            Shape::Text(t) => {
                let g = &t.galley;
                let format = g
                    .job
                    .sections
                    .first()
                    .map(|s| s.format.clone())
                    .unwrap_or_default();
                let mut color = t.override_text_color.unwrap_or(format.color);
                if color == Color32::PLACEHOLDER {
                    color = t.fallback_color;
                }
                let color = color.gamma_multiply(t.opacity_factor);
                let (family, weight) = match &format.font_id.family {
                    egui::FontFamily::Monospace => ("monospace", ""),
                    egui::FontFamily::Name(n) => crate::theme::FIGURE_FONTS
                        .iter()
                        .find(|f| f.name == n.as_ref())
                        .map(|f| {
                            (
                                match f.family {
                                    "Liberation Sans" => "'Liberation Sans', 'DejaVu Sans'",
                                    "Liberation Serif" => "'Liberation Serif', 'DejaVu Sans'",
                                    "CMU Serif" => "'CMU Serif', 'DejaVu Sans'",
                                    _ => "'DejaVu Sans'",
                                },
                                match (f.bold, f.italic) {
                                    (true, _) => " font-weight=\"bold\"",
                                    (false, true) => " font-style=\"italic\"",
                                    _ => "",
                                },
                            )
                        })
                        .unwrap_or(("sans-serif", "")),
                    _ => ("sans-serif", ""),
                };
                for row in &g.rows {
                    let glyphs: Vec<_> = row
                        .row
                        .glyphs
                        .iter()
                        .filter(|gl| !gl.chr.is_control())
                        .collect();
                    if glyphs.iter().all(|gl| gl.chr.is_whitespace()) {
                        continue;
                    }
                    let base = t.pos + row.pos.to_vec2();
                    let xs: Vec<String> = glyphs
                        .iter()
                        .map(|gl| self.p(base + gl.pos.to_vec2()).0)
                        .collect();
                    let y = self.p(base + glyphs[0].pos.to_vec2()).1;
                    let text: String = glyphs.iter().map(|gl| gl.chr).collect();
                    let rot = if t.angle != 0.0 {
                        let (px, py) = self.p(t.pos);
                        format!(
                            " transform=\"rotate({} {px} {py})\"",
                            fmt(t.angle.to_degrees())
                        )
                    } else {
                        String::new()
                    };
                    let _ = write!(
                        out,
                        "<text x=\"{}\" y=\"{y}\" font-family=\"{family}\"{weight} font-size=\"{}\" {}{rot} xml:space=\"preserve\">{}</text>",
                        xs.join(" "),
                        fmt(format.font_id.size),
                        paint("fill", color),
                        escape(&text)
                    );
                }
            }
            Shape::Mesh(m) => {
                if m.texture_id != TextureId::default() {
                    // An image: take it from the screenshot.
                    let mut r = Rect::NOTHING;
                    for v in &m.vertices {
                        r.extend_with(v.pos);
                    }
                    self.raster(out, r.intersect(clip));
                    return;
                }
                // Colored triangles (gradients): one polygon each, with the
                // mean of its corner colors.
                for tri in m.indices.as_chunks::<3>().0 {
                    let v: Vec<_> = tri
                        .iter()
                        .filter_map(|&i| m.vertices.get(i as usize))
                        .collect();
                    if v.len() < 3 {
                        continue;
                    }
                    let mut acc = [0u32; 4];
                    for x in &v {
                        let c = x.color.to_srgba_unmultiplied();
                        for k in 0..4 {
                            acc[k] += c[k] as u32;
                        }
                    }
                    let c = Color32::from_rgba_unmultiplied(
                        (acc[0] / 3) as u8,
                        (acc[1] / 3) as u8,
                        (acc[2] / 3) as u8,
                        (acc[3] / 3) as u8,
                    );
                    if c.a() == 0 {
                        continue;
                    }
                    let pts: Vec<String> = v
                        .iter()
                        .map(|x| {
                            let (a, b) = self.p(x.pos);
                            format!("{a},{b}")
                        })
                        .collect();
                    // A hairline of the same color hides seams between
                    // neighbouring triangles.
                    let _ = write!(
                        out,
                        "<polygon points=\"{}\" {} {} stroke-width=\"0.3\"/>",
                        pts.join(" "),
                        paint("fill", c),
                        paint("stroke", c)
                    );
                }
            }
            Shape::QuadraticBezier(b) => {
                let p: Vec<(String, String)> = b.points.iter().map(|q| self.p(*q)).collect();
                let stroke = match &b.stroke.color {
                    ColorMode::Solid(c) => *c,
                    _ => Color32::GRAY,
                };
                let _ = write!(
                    out,
                    "<path d=\"M{} {} Q{} {} {} {}\" {} {}/>",
                    p[0].0,
                    p[0].1,
                    p[1].0,
                    p[1].1,
                    p[2].0,
                    p[2].1,
                    if b.closed {
                        Self::fill_attrs(b.fill)
                    } else {
                        "fill=\"none\"".into()
                    },
                    Self::stroke_attrs(b.stroke.width, stroke)
                );
            }
            Shape::CubicBezier(b) => {
                let p: Vec<(String, String)> = b.points.iter().map(|q| self.p(*q)).collect();
                let stroke = match &b.stroke.color {
                    ColorMode::Solid(c) => *c,
                    _ => Color32::GRAY,
                };
                let _ = write!(
                    out,
                    "<path d=\"M{} {} C{} {} {} {} {} {}\" {} {}/>",
                    p[0].0,
                    p[0].1,
                    p[1].0,
                    p[1].1,
                    p[2].0,
                    p[2].1,
                    p[3].0,
                    p[3].1,
                    if b.closed {
                        Self::fill_attrs(b.fill)
                    } else {
                        "fill=\"none\"".into()
                    },
                    Self::stroke_attrs(b.stroke.width, stroke)
                );
            }
            Shape::Callback(cb) => self.raster(out, cb.rect.intersect(clip)),
            // Anything else is drawn from the screenshot.
            other => self.raster(out, other.visual_bounding_rect().intersect(clip)),
        }
    }
}

/// Convert SVG text to a one-page PDF, with egui's fonts for text.
pub fn svg_to_pdf(svg: &str) -> Result<Vec<u8>, String> {
    use svg2pdf::usvg;
    use usvg::fontdb::Source;
    let mut options = usvg::Options::default();
    let db = options.fontdb_mut();
    // Figure fonts first: usvg takes a missing glyph from the first font
    // that has it, and math symbols should come from DejaVu Sans.
    for f in [&crate::theme::SYMBOL_FONT]
        .into_iter()
        .chain(crate::theme::FIGURE_FONTS.iter())
    {
        db.load_font_source(Source::Binary(std::sync::Arc::new(f.data.to_vec())));
    }
    let defs = egui::FontDefinitions::default();
    // Load egui's fonts and note each one's family name.
    let mut family: HashMap<String, String> = HashMap::new();
    for (name, data) in &defs.font_data {
        let bytes: &[u8] = (*data.font).as_ref();
        let ids = db.load_font_source(Source::Binary(std::sync::Arc::new(bytes.to_vec())));
        if let Some(f) = ids
            .first()
            .and_then(|id| db.face(*id))
            .and_then(|f| f.families.first())
        {
            family.insert(name.clone(), f.0.clone());
        }
    }
    let first = |fam: egui::FontFamily| {
        defs.families
            .get(&fam)
            .and_then(|v| v.first())
            .and_then(|n| family.get(n))
            .cloned()
    };
    if let Some(f) = first(egui::FontFamily::Proportional) {
        db.set_sans_serif_family(f);
    }
    if let Some(f) = first(egui::FontFamily::Monospace) {
        db.set_monospace_family(f);
    }
    let tree = usvg::Tree::from_str(svg, &options).map_err(|e| format!("SVG: {e}"))?;
    svg2pdf::to_pdf(
        &tree,
        svg2pdf::ConversionOptions::default(),
        // usvg turns the SVG's points into CSS pixels (96 per inch); say so,
        // so a page of W pt becomes a PDF page of W pt.
        svg2pdf::PageOptions { dpi: 96.0 },
    )
    .map_err(|e| format!("PDF: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdf_pages_keep_their_size_in_points() {
        let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"504.57pt\" height=\"226.77pt\" viewBox=\"0 0 504.57 226.77\"><rect width=\"10\" height=\"10\"/></svg>";
        let pdf = svg_to_pdf(svg).unwrap();
        let text = String::from_utf8_lossy(&pdf);
        let i = text.find("/MediaBox").unwrap();
        let nums: Vec<f32> = text[i + 9..]
            .split(']')
            .next()
            .unwrap()
            .trim_start_matches([' ', '['])
            .split_whitespace()
            .map(|v| v.parse().unwrap())
            .collect();
        // 17.8 cm × 8 cm.
        assert!(
            (nums[2] - 504.57).abs() < 0.1 && (nums[3] - 226.77).abs() < 0.1,
            "{nums:?}"
        );
    }
    use egui::epaint::{CircleShape, RectShape};
    use egui::{CornerRadius, Stroke, StrokeKind, pos2, vec2};

    #[test]
    fn shapes_become_svg_and_pdf() {
        let area = Rect::from_min_size(pos2(10.0, 20.0), vec2(100.0, 50.0));
        let shapes = vec![
            ClippedShape {
                clip_rect: area,
                transform_after_tessellation: egui::emath::TSTransform::IDENTITY,
                shape: Shape::Rect(RectShape::new(
                    Rect::from_min_size(pos2(20.0, 30.0), vec2(10.0, 10.0)),
                    CornerRadius::same(2),
                    Color32::RED,
                    Stroke::new(1.0, Color32::WHITE),
                    StrokeKind::Inside,
                )),
            },
            ClippedShape {
                clip_rect: area,
                transform_after_tessellation: egui::emath::TSTransform::IDENTITY,
                shape: Shape::Circle(CircleShape::filled(
                    pos2(60.0, 45.0),
                    5.0,
                    Color32::from_rgba_unmultiplied(0, 0, 255, 128),
                )),
            },
            ClippedShape {
                clip_rect: area,
                transform_after_tessellation: egui::emath::TSTransform::IDENTITY,
                shape: Shape::line_segment(
                    [pos2(10.0, 20.0), pos2(110.0, 70.0)],
                    Stroke::new(2.0, Color32::BLACK),
                ),
            },
        ];
        let raster = ColorImage::filled([200, 100], Color32::DARK_GRAY);
        let svg = to_svg(&shapes, area, 2.0, &raster);
        assert!(svg.contains(
            "<rect x=\"10\" y=\"10\" width=\"10\" height=\"10\" rx=\"2\" fill=\"#ff0000\""
        ));
        assert!(svg.contains("fill-opacity=\"0.502\""));
        assert!(svg.contains("<line x1=\"0\" y1=\"0\" x2=\"100\" y2=\"50\""));
        let pdf = svg_to_pdf(&svg).unwrap();
        assert!(pdf.starts_with(b"%PDF"));
    }
}
