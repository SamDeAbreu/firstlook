//! Small procedural vector icons, drawn with the painter so they look the
//! same on every platform and theme (no font glyphs or emoji).

use egui::{Color32, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, Vec2, pos2, vec2};
use std::f32::consts::TAU;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Open,
    Recent,
    Sun,
    Moon,
    Info,
    Close,
    Search,
    ChevronLeft,
    ChevronRight,
    Dataset,
    Variable,
    Heatmap,
    Line,
    Globe,
    Volume,
    Surface,
    Points,
    Remote,
    Reset,
    Swap,
    Folder,
    Logo,
    Link,
    SplitRight,
    SplitDown,
    Database,
    Derive,
    Play,
    Pause,
    Loop,
    Maximize,
    Restore,
    PanelLeft,
    PanelRight,
    ToolPan,
    ToolPoint,
    ToolBox,
    ToolPolygon,
    ToolLine,
    ToolPen,
    Export,
    /// A page with panels (Figure mode).
    Figure,
    /// "</>": code.
    Code,
}

pub fn paint(p: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let c = rect.center();
    let s = rect.width().min(rect.height());
    let u = s / 16.0; // design grid: 16 x 16
    let at = |x: f32, y: f32| pos2(c.x + (x - 8.0) * u, c.y + (y - 8.0) * u);
    let st = Stroke::new((1.4 * u).max(1.0), color);
    let line = |pts: &[(f32, f32)]| {
        p.add(Shape::line(
            pts.iter().map(|&(x, y)| at(x, y)).collect(),
            st,
        ));
    };
    match icon {
        Icon::Open | Icon::Folder => {
            line(&[
                (1.5, 13.0),
                (1.5, 3.5),
                (6.0, 3.5),
                (7.5, 5.0),
                (14.5, 5.0),
                (14.5, 13.0),
                (1.5, 13.0),
            ]);
            if icon == Icon::Open {
                line(&[(1.5, 13.0), (4.0, 7.5), (15.5, 7.5), (14.5, 13.0)]);
            }
        }
        Icon::Recent => {
            p.circle_stroke(at(8.0, 8.0), 6.2 * u, st);
            line(&[(8.0, 4.5), (8.0, 8.0), (10.8, 9.8)]);
        }
        Icon::Sun => {
            p.circle_stroke(at(8.0, 8.0), 3.0 * u, st);
            for k in 0..8 {
                let a = k as f32 / 8.0 * TAU;
                let (dx, dy) = (a.cos(), a.sin());
                line(&[
                    (8.0 + dx * 5.0, 8.0 + dy * 5.0),
                    (8.0 + dx * 6.8, 8.0 + dy * 6.8),
                ]);
            }
        }
        Icon::Moon => {
            let pts: Vec<Pos2> = (0..=24)
                .map(|i| {
                    let a = -0.25 * TAU + i as f32 / 24.0 * 0.78 * TAU;
                    at(8.0 + 6.0 * a.cos(), 8.0 + 6.0 * a.sin())
                })
                .chain((0..=24).map(|i| {
                    let a = 0.53 * TAU - i as f32 / 24.0 * 0.62 * TAU + 0.25 * TAU;
                    at(10.5 + 4.6 * a.cos(), 6.0 + 4.6 * a.sin())
                }))
                .collect();
            p.add(Shape::line(pts, st));
        }
        Icon::Info => {
            p.circle_stroke(at(8.0, 8.0), 6.5 * u, st);
            line(&[(8.0, 7.0), (8.0, 11.5)]);
            p.circle_filled(at(8.0, 4.8), 0.95 * u, color);
        }
        Icon::Close => {
            line(&[(4.0, 4.0), (12.0, 12.0)]);
            line(&[(12.0, 4.0), (4.0, 12.0)]);
        }
        Icon::Search => {
            p.circle_stroke(at(7.0, 7.0), 4.5 * u, st);
            line(&[(10.3, 10.3), (14.0, 14.0)]);
        }
        Icon::ChevronLeft => line(&[(10.0, 3.5), (5.5, 8.0), (10.0, 12.5)]),
        Icon::ChevronRight => line(&[(6.0, 3.5), (10.5, 8.0), (6.0, 12.5)]),
        Icon::Dataset => {
            let ell = |y: f32, full: bool| {
                let n = 20;
                let pts: Vec<Pos2> = (0..=n)
                    .map(|i| {
                        let t = if full {
                            i as f32 / n as f32 * TAU
                        } else {
                            i as f32 / n as f32 * 0.5 * TAU
                        };
                        at(8.0 + 5.5 * t.cos(), y + 1.8 * t.sin())
                    })
                    .collect();
                p.add(Shape::line(pts, st));
            };
            ell(3.8, true);
            ell(8.0, false);
            ell(12.2, false);
            line(&[(2.5, 3.8), (2.5, 12.2)]);
            line(&[(13.5, 3.8), (13.5, 12.2)]);
        }
        Icon::Variable => {
            line(&[
                (5.5, 2.5),
                (3.5, 2.5),
                (3.5, 7.0),
                (2.0, 8.0),
                (3.5, 9.0),
                (3.5, 13.5),
                (5.5, 13.5),
            ]);
            line(&[
                (10.5, 2.5),
                (12.5, 2.5),
                (12.5, 7.0),
                (14.0, 8.0),
                (12.5, 9.0),
                (12.5, 13.5),
                (10.5, 13.5),
            ]);
            p.circle_filled(at(8.0, 8.0), 1.4 * u, color);
        }
        Icon::Heatmap => {
            let r = Rect::from_min_max(at(2.0, 2.0), at(14.0, 14.0));
            p.rect_stroke(r, 1.5 * u, st, egui::StrokeKind::Middle);
            for k in [6.0, 10.0] {
                line(&[(k, 2.0), (k, 14.0)]);
                line(&[(2.0, k), (14.0, k)]);
            }
            p.rect_filled(Rect::from_min_max(at(6.0, 6.0), at(10.0, 10.0)), 0.0, color);
        }
        Icon::Line => {
            line(&[(2.0, 2.0), (2.0, 14.0), (14.0, 14.0)]);
            line(&[(3.5, 11.0), (6.5, 7.0), (9.0, 9.5), (13.5, 3.5)]);
        }
        Icon::Globe => {
            p.circle_stroke(at(8.0, 8.0), 6.3 * u, st);
            line(&[(1.7, 8.0), (14.3, 8.0)]);
            let n = 24;
            let pts: Vec<Pos2> = (0..=n)
                .map(|i| {
                    let t = -0.25 * TAU + i as f32 / n as f32 * 0.5 * TAU;
                    at(8.0 + 2.8 * t.cos(), 8.0 + 6.3 * t.sin())
                })
                .collect();
            p.add(Shape::line(pts.clone(), st));
            p.add(Shape::line(
                pts.iter().map(|q| pos2(2.0 * c.x - q.x, q.y)).collect(),
                st,
            ));
        }
        Icon::Volume => {
            line(&[
                (8.0, 1.5),
                (14.0, 4.8),
                (14.0, 11.2),
                (8.0, 14.5),
                (2.0, 11.2),
                (2.0, 4.8),
                (8.0, 1.5),
            ]);
            line(&[(2.0, 4.8), (8.0, 8.0), (14.0, 4.8)]);
            line(&[(8.0, 8.0), (8.0, 14.5)]);
        }
        Icon::Surface => {
            for (k, y) in [5.0f32, 8.5, 12.0].iter().enumerate() {
                let n = 16;
                let pts: Vec<Pos2> = (0..=n)
                    .map(|i| {
                        let x = 1.5 + 13.0 * i as f32 / n as f32;
                        at(x, y + 1.5 * ((x * 0.6) + k as f32).sin())
                    })
                    .collect();
                p.add(Shape::line(pts, st));
            }
        }
        Icon::Points => {
            for (x, y) in [
                (3.5, 11.5),
                (6.0, 6.0),
                (8.5, 10.0),
                (11.0, 4.0),
                (12.5, 9.0),
                (5.0, 3.0),
                (13.0, 13.0),
            ] {
                p.circle_filled(at(x, y), 1.3 * u, color);
            }
        }
        Icon::Play => {
            p.add(Shape::convex_polygon(
                vec![at(4.5, 2.5), at(13.0, 8.0), at(4.5, 13.5)],
                color,
                Stroke::NONE,
            ));
        }
        Icon::Pause => {
            p.rect_filled(
                Rect::from_min_max(at(4.0, 2.5), at(6.8, 13.5)),
                0.6 * u,
                color,
            );
            p.rect_filled(
                Rect::from_min_max(at(9.2, 2.5), at(12.0, 13.5)),
                0.6 * u,
                color,
            );
        }
        Icon::Loop => {
            line(&[(3.0, 9.5), (3.0, 5.0), (12.0, 5.0)]);
            line(&[(10.0, 3.0), (12.0, 5.0), (10.0, 7.0)]);
            line(&[(13.0, 6.5), (13.0, 11.0), (4.0, 11.0)]);
            line(&[(6.0, 9.0), (4.0, 11.0), (6.0, 13.0)]);
        }
        Icon::Derive => {
            p.text(
                c,
                egui::Align2::CENTER_CENTER,
                "∂",
                egui::FontId::proportional(15.0 * u),
                color,
            );
        }
        Icon::Remote => {
            let r1 = Rect::from_min_max(at(2.0, 2.5), at(14.0, 7.0));
            let r2 = Rect::from_min_max(at(2.0, 9.0), at(14.0, 13.5));
            p.rect_stroke(r1, 1.2 * u, st, egui::StrokeKind::Middle);
            p.rect_stroke(r2, 1.2 * u, st, egui::StrokeKind::Middle);
            p.circle_filled(at(11.5, 4.75), 0.9 * u, color);
            p.circle_filled(at(11.5, 11.25), 0.9 * u, color);
        }
        Icon::Reset => {
            let n = 24;
            let pts: Vec<Pos2> = (0..=n)
                .map(|i| {
                    let t = 0.1 * TAU + i as f32 / n as f32 * 0.8 * TAU;
                    at(8.0 + 5.5 * t.cos(), 8.0 + 5.5 * t.sin())
                })
                .collect();
            p.add(Shape::line(pts, st));
            line(&[(13.8, 2.8), (13.4, 6.4), (9.9, 5.8)]);
        }
        Icon::Swap => {
            line(&[(2.5, 5.0), (13.5, 5.0)]);
            line(&[(10.5, 2.0), (13.5, 5.0), (10.5, 8.0)]);
            line(&[(13.5, 11.0), (2.5, 11.0)]);
            line(&[(5.5, 8.0), (2.5, 11.0), (5.5, 14.0)]);
        }
        Icon::Link => {
            // Two interlocking chain links, diagonal.
            let ring = |cx: f32, cy: f32| {
                let n = 20;
                let pts: Vec<Pos2> = (0..=n)
                    .map(|i| {
                        let t = i as f32 / n as f32 * TAU;
                        let (x, y) = (3.6 * t.cos(), 2.0 * t.sin());
                        let (c, s) = (0.785f32.cos(), 0.785f32.sin());
                        at(cx + x * c - y * s, cy + x * s + y * c)
                    })
                    .collect();
                p.add(Shape::line(pts, st));
            };
            ring(5.8, 10.2);
            ring(10.2, 5.8);
        }
        Icon::SplitRight => {
            let r = Rect::from_min_max(at(2.0, 3.0), at(14.0, 13.0));
            p.rect_stroke(r, 1.5 * u, st, egui::StrokeKind::Middle);
            line(&[(8.0, 3.0), (8.0, 13.0)]);
            line(&[(10.2, 8.0), (12.8, 8.0)]);
            line(&[(11.5, 6.7), (11.5, 9.3)]);
        }
        Icon::Maximize => {
            line(&[(2.5, 6.0), (2.5, 2.5), (6.0, 2.5)]);
            line(&[(10.0, 2.5), (13.5, 2.5), (13.5, 6.0)]);
            line(&[(13.5, 10.0), (13.5, 13.5), (10.0, 13.5)]);
            line(&[(6.0, 13.5), (2.5, 13.5), (2.5, 10.0)]);
        }
        Icon::Restore => {
            line(&[(2.5, 6.0), (6.0, 6.0), (6.0, 2.5)]);
            line(&[(10.0, 2.5), (10.0, 6.0), (13.5, 6.0)]);
            line(&[(13.5, 10.0), (10.0, 10.0), (10.0, 13.5)]);
            line(&[(6.0, 13.5), (6.0, 10.0), (2.5, 10.0)]);
        }
        Icon::ToolPan => {
            line(&[(8.0, 1.5), (8.0, 14.5)]);
            line(&[(1.5, 8.0), (14.5, 8.0)]);
            line(&[(6.0, 3.5), (8.0, 1.5), (10.0, 3.5)]);
            line(&[(6.0, 12.5), (8.0, 14.5), (10.0, 12.5)]);
            line(&[(3.5, 6.0), (1.5, 8.0), (3.5, 10.0)]);
            line(&[(12.5, 6.0), (14.5, 8.0), (12.5, 10.0)]);
        }
        Icon::ToolPoint => {
            // A map pin.
            p.circle_stroke(at(8.0, 6.0), 4.0 * u, st);
            p.circle_filled(at(8.0, 6.0), 1.4 * u, color);
            line(&[(5.2, 8.9), (8.0, 14.5), (10.8, 8.9)]);
        }
        Icon::ToolBox => {
            for (a, b) in [
                ((2.5, 2.5), (6.0, 2.5)),
                ((10.0, 2.5), (13.5, 2.5)),
                ((13.5, 2.5), (13.5, 6.0)),
                ((13.5, 10.0), (13.5, 13.5)),
                ((13.5, 13.5), (10.0, 13.5)),
                ((6.0, 13.5), (2.5, 13.5)),
                ((2.5, 13.5), (2.5, 10.0)),
                ((2.5, 6.0), (2.5, 2.5)),
            ] {
                line(&[a, b]);
            }
            p.circle_filled(at(8.0, 8.0), 1.3 * u, color);
        }
        Icon::ToolPolygon => {
            let pts = [
                (3.0, 5.0),
                (9.5, 2.0),
                (14.0, 7.5),
                (10.5, 14.0),
                (2.5, 12.0),
                (3.0, 5.0),
            ];
            line(&pts);
            for &(x, y) in &pts[..5] {
                p.circle_filled(at(x, y), 1.3 * u, color);
            }
        }
        Icon::Figure => {
            line(&[
                (3.0, 2.0),
                (13.0, 2.0),
                (13.0, 14.0),
                (3.0, 14.0),
                (3.0, 2.0),
            ]);
            line(&[(3.0, 8.0), (13.0, 8.0)]);
            line(&[(8.0, 2.0), (8.0, 8.0)]);
        }
        Icon::Code => {
            line(&[(5.5, 4.0), (1.5, 8.0), (5.5, 12.0)]);
            line(&[(10.5, 4.0), (14.5, 8.0), (10.5, 12.0)]);
            line(&[(9.5, 2.5), (6.5, 13.5)]);
        }
        Icon::Export => {
            line(&[(8.0, 10.5), (8.0, 2.0)]);
            line(&[(4.5, 5.5), (8.0, 2.0), (11.5, 5.5)]);
            line(&[(2.5, 9.5), (2.5, 14.0), (13.5, 14.0), (13.5, 9.5)]);
        }
        Icon::ToolPen => {
            line(&[
                (3.0, 13.0),
                (4.0, 9.5),
                (11.5, 2.0),
                (14.0, 4.5),
                (6.5, 12.0),
                (3.0, 13.0),
            ]);
            line(&[(10.0, 3.5), (12.5, 6.0)]);
        }
        Icon::ToolLine => {
            line(&[(2.5, 13.0), (13.5, 3.0)]);
            p.circle_filled(at(2.5, 13.0), 1.8 * u, color);
            p.circle_filled(at(13.5, 3.0), 1.8 * u, color);
        }
        Icon::PanelLeft | Icon::PanelRight => {
            let r = Rect::from_min_max(at(1.5, 3.0), at(14.5, 13.0));
            p.rect_stroke(r, 1.5 * u, st, egui::StrokeKind::Middle);
            let x = if icon == Icon::PanelLeft { 6.0 } else { 10.0 };
            line(&[(x, 3.0), (x, 13.0)]);
        }
        Icon::SplitDown => {
            let r = Rect::from_min_max(at(2.0, 3.0), at(14.0, 13.0));
            p.rect_stroke(r, 1.5 * u, st, egui::StrokeKind::Middle);
            line(&[(2.0, 8.0), (14.0, 8.0)]);
            line(&[(6.7, 10.8), (9.3, 10.8)]);
            line(&[(8.0, 9.5), (8.0, 12.1)]);
        }
        Icon::Database => {
            p.rect_stroke(
                Rect::from_min_max(at(2.5, 3.0), at(13.5, 13.0)),
                1.5 * u,
                st,
                egui::StrokeKind::Middle,
            );
            line(&[(2.5, 6.5), (13.5, 6.5)]);
            line(&[(2.5, 9.8), (13.5, 9.8)]);
            p.circle_filled(at(4.6, 4.8), 0.8 * u, color);
            p.circle_filled(at(4.6, 8.1), 0.8 * u, color);
            p.circle_filled(at(4.6, 11.4), 0.8 * u, color);
        }
        Icon::Logo => {
            // The globe of the desktop icon (scripts/gen_icon.py).
            let _ = color;
            let sq = Rect::from_center_size(c, vec2(s, s));
            p.image(
                logo_texture(p.ctx()),
                sq,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                Color32::WHITE,
            );
        }
    }
}

/// The logo (`assets/logo.png`) as a texture, decoded once.
fn logo_texture(ctx: &egui::Context) -> egui::TextureId {
    let id = egui::Id::unique("firstlook_logo_texture");
    if let Some(t) = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)) {
        return t.id();
    }
    let (size, rgba) =
        decode_rgba_png(include_bytes!("../assets/logo.png")).unwrap_or(([1, 1], vec![0; 4]));
    let tex = ctx.load_texture(
        "firstlook_logo",
        egui::ColorImage::from_rgba_unmultiplied(size, &rgba),
        egui::TextureOptions::LINEAR,
    );
    let tid = tex.id();
    ctx.data_mut(|d| d.insert_temp(id, tex));
    tid
}

/// Decode an 8-bit RGBA, non-interlaced PNG (the logo) to its size and
/// pixels. eframe's PNG helper is desktop-only; this works on the web too.
fn decode_rgba_png(png: &[u8]) -> Option<([usize; 2], Vec<u8>)> {
    let be = |b: &[u8]| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize;
    if png.get(..8)? != b"\x89PNG\r\n\x1a\n" {
        return None;
    }
    let (mut pos, mut size, mut idat) = (8, None, Vec::new());
    while pos + 8 <= png.len() {
        let len = be(&png[pos..]);
        let kind = &png[pos + 4..pos + 8];
        let data = png.get(pos + 8..pos + 8 + len)?;
        match kind {
            // 8-bit RGBA (color type 6), no interlacing.
            b"IHDR" if data.len() >= 13 && data[8] == 8 && data[9] == 6 && data[12] == 0 => {
                size = Some([be(&data[0..]), be(&data[4..])]);
            }
            b"IHDR" => return None,
            b"IDAT" => idat.extend_from_slice(data),
            b"IEND" => break,
            _ => {}
        }
        pos += 12 + len;
    }
    let [w, h] = size?;
    let raw = miniz_oxide::inflate::decompress_to_vec_zlib(&idat).ok()?;
    let stride = w * 4;
    if raw.len() < h * (stride + 1) {
        return None;
    }
    let mut out = vec![0u8; h * stride];
    for y in 0..h {
        let filter = raw[y * (stride + 1)];
        let line = &raw[y * (stride + 1) + 1..(y + 1) * (stride + 1)];
        for x in 0..stride {
            let a = if x >= 4 { out[y * stride + x - 4] } else { 0 };
            let b = if y > 0 { out[(y - 1) * stride + x] } else { 0 };
            let c = if x >= 4 && y > 0 {
                out[(y - 1) * stride + x - 4]
            } else {
                0
            };
            let pred = match filter {
                0 => 0,
                1 => a,
                2 => b,
                3 => ((a as u16 + b as u16) / 2) as u8,
                4 => {
                    let p = a as i16 + b as i16 - c as i16;
                    let (pa, pb, pc) = (
                        (p - a as i16).abs(),
                        (p - b as i16).abs(),
                        (p - c as i16).abs(),
                    );
                    if pa <= pb && pa <= pc {
                        a
                    } else if pb <= pc {
                        b
                    } else {
                        c
                    }
                }
                _ => return None,
            };
            out[y * stride + x] = line[x].wrapping_add(pred);
        }
    }
    Some(([w, h], out))
}

/// A frameless icon button with an optional text label, Octant-style. When
/// `selected`, it gets a filled pill.
pub fn button(
    ui: &mut Ui,
    icon: Icon,
    label: Option<&str>,
    selected: bool,
    tooltip: &str,
) -> Response {
    let icon_size = 15.0;
    let pad = vec2(7.0, 4.0);
    let galley = label.map(|l| {
        ui.painter().layout_no_wrap(
            l.to_string(),
            egui::TextStyle::Button.resolve(ui.style()),
            Color32::PLACEHOLDER,
        )
    });
    let text_w = galley.as_ref().map(|g| g.size().x + 6.0).unwrap_or(0.0);
    let size = vec2(icon_size + text_w, icon_size.max(18.0)) + pad * 2.0;
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let vis = ui.style().interact_selectable(&resp, selected);
        if selected || resp.hovered() || resp.has_focus() {
            let fill = if selected {
                ui.visuals().selection.bg_fill
            } else {
                vis.weak_bg_fill
            };
            ui.painter().rect_filled(rect, 5.0, fill);
        }
        let color = if selected {
            ui.visuals().strong_text_color()
        } else {
            vis.fg_stroke.color
        };
        let icon_rect = Rect::from_center_size(
            pos2(rect.left() + pad.x + icon_size / 2.0, rect.center().y),
            Vec2::splat(icon_size),
        );
        paint(ui.painter(), icon_rect, icon, color);
        if let Some(g) = galley {
            let pos = pos2(icon_rect.right() + 6.0, rect.center().y - g.size().y / 2.0);
            ui.painter().galley(pos, g, color);
        }
    }
    resp.on_hover_text(tooltip)
}

/// Icon-only small button (e.g. close, steppers).
pub fn small(ui: &mut Ui, icon: Icon, tooltip: &str) -> Response {
    let size = Vec2::splat(20.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let vis = ui.style().interact(&resp);
        if resp.hovered() || resp.has_focus() {
            ui.painter().rect_filled(rect, 4.0, vis.weak_bg_fill);
        }
        paint(ui.painter(), rect.shrink(3.0), icon, vis.fg_stroke.color);
    }
    resp.on_hover_text(tooltip)
}

/// Draw an icon inline at the current cursor (non-interactive).
pub fn inline(ui: &mut Ui, icon: Icon, size: f32, color: Color32) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    paint(ui.painter(), rect, icon, color);
    resp
}

#[cfg(test)]
mod png_tests {
    #[test]
    fn the_logo_decodes_like_eframe_does() {
        let png = include_bytes!("../assets/logo.png");
        let (size, rgba) = super::decode_rgba_png(png).unwrap();
        let want = eframe::icon_data::from_png_bytes(png).unwrap();
        assert_eq!(size, [want.width as usize, want.height as usize]);
        assert_eq!(rgba, want.rgba);
    }
}
