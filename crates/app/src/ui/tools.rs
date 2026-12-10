//! The tool strip in a map's corner and the gestures it selects: pan and
//! pick a point, draw a box or a polygon to average over, or draw a line
//! (a transect). Works in source index space through closures, so flat and
//! projected maps share it.

use crate::annotations::ShapeKind;
use crate::icons::{self, Icon};
use egui::{Color32, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, pos2, vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Tool {
    /// Drag to pan.
    #[default]
    Pan,
    /// Click a point: its time series (drag still pans).
    Point,
    /// Drag a box: its mean over time.
    Box,
    /// Click corners, double-click to finish: the polygon's mean over time.
    Polygon,
    /// Drag a line: values along it (a vertical section for 3-D fields).
    Line,
    /// Draw an annotation of this kind.
    Draw(ShapeKind),
}

impl Tool {
    /// Panes of unstructured meshes: no drawing tools.
    pub const MESH: [Tool; 5] = [Tool::Pan, Tool::Point, Tool::Box, Tool::Polygon, Tool::Line];

    pub const ALL: [Tool; 6] = [
        Tool::Pan,
        Tool::Point,
        Tool::Box,
        Tool::Polygon,
        Tool::Line,
        Tool::Draw(ShapeKind::Circle),
    ];

    fn same_button(self, other: Tool) -> bool {
        matches!((self, other), (Tool::Draw(_), Tool::Draw(_))) || self == other
    }

    fn icon(self) -> Icon {
        match self {
            Tool::Pan => Icon::ToolPan,
            Tool::Point => Icon::ToolPoint,
            Tool::Box => Icon::ToolBox,
            Tool::Polygon => Icon::ToolPolygon,
            Tool::Line => Icon::ToolLine,
            Tool::Draw(_) => Icon::ToolPen,
        }
    }

    pub fn tip(self) -> &'static str {
        match self {
            Tool::Pan => "Pan: drag to move, scroll to zoom",
            Tool::Point => {
                "Point: click a point to plot its time series (drag still moves the map)"
            }
            Tool::Box => {
                "Box mean: drag a box to plot its area-weighted mean over time (Shift+drag works with any tool)"
            }
            Tool::Polygon => {
                "Polygon mean: click the corners, then double-click (or click the first corner, or press Enter) to plot its area-weighted mean over time. Esc cancels, Backspace removes the last corner"
            }
            Tool::Line => {
                "Line: drag a line to plot the values along it (a vertical section for fields with levels)"
            }
            Tool::Draw(_) => {
                "Draw annotations (circle, box, line, polygon, point, text) in data coordinates; edit them under Annotations in the controls"
            }
        }
    }
}

/// Maps an index-space polyline (closed or not) to screen polylines.
pub type PathFn<'a> = &'a dyn Fn(&[[f64; 2]], bool) -> Vec<Vec<Pos2>>;

/// A finished gesture, in source index space (cell `i` spans `[i, i + 1)`).
#[derive(Debug, Clone, PartialEq)]
pub enum Gesture {
    Polygon(Vec<[f64; 2]>),
    Line([f64; 2], [f64; 2]),
    /// An annotation's defining points: circle (centre, edge), box and
    /// line (two ends), polygon (corners), point and text (one).
    Draw(ShapeKind, Vec<[f64; 2]>),
}

/// A gesture in progress.
#[derive(Debug, Clone, Default)]
pub struct Draft {
    pub points: Vec<[f64; 2]>,
    pub line_start: Option<[f64; 2]>,
}

/// Draw the tool strip in the top-left corner of `rect`; returns its area
/// (pointer input there belongs to the strip).
pub fn toolbar(
    ui: &mut Ui,
    rect: Rect,
    id: egui::Id,
    tools: &[Tool],
    tool: &mut Tool,
    draft: &mut Draft,
) -> Rect {
    let size = 28.0;
    let pad = 4.0;
    let strip = Rect::from_min_size(
        rect.left_top() + vec2(8.0, 8.0),
        vec2(size + 2.0 * pad, tools.len() as f32 * size + 2.0 * pad),
    );
    let dark = ui.visuals().dark_mode;
    ui.painter()
        .rect_filled(strip, 6.0, crate::theme::card_fill(dark));
    for (k, &t) in tools.iter().enumerate() {
        let r = Rect::from_min_size(
            strip.min + vec2(pad, pad + k as f32 * size),
            vec2(size, size),
        );
        let resp = ui
            .interact(r, id.with(("tool", k)), Sense::click())
            .on_hover_text(t.tip());
        let selected = tool.same_button(t);
        if selected {
            ui.painter().rect_filled(
                r.shrink(1.0),
                4.0,
                crate::theme::ACCENT.gamma_multiply(0.85),
            );
        } else if resp.hovered() {
            ui.painter()
                .rect_filled(r.shrink(1.0), 4.0, ui.visuals().widgets.hovered.bg_fill);
        }
        let color = if selected {
            Color32::WHITE
        } else {
            ui.visuals().text_color()
        };
        icons::paint(ui.painter(), r.shrink(6.0), t.icon(), color);
        if resp.clicked() && !selected {
            *tool = t;
            *draft = Draft::default();
        }
    }
    // The pen's shapes, beside the strip.
    let mut all = strip;
    if let Tool::Draw(kind) = *tool
        && let Some(pen) = tools.iter().position(|t| matches!(t, Tool::Draw(_)))
    {
        let y = strip.min.y + pad + pen as f32 * size;
        let w = 62.0;
        let flyout = Rect::from_min_size(
            egui::pos2(strip.max.x + 4.0, y - pad),
            vec2(
                w + 2.0 * pad,
                ShapeKind::ALL.len() as f32 * 22.0 + 2.0 * pad,
            ),
        );
        ui.painter()
            .rect_filled(flyout, 6.0, crate::theme::card_fill(dark));
        for (k, sk) in ShapeKind::ALL.into_iter().enumerate() {
            let r =
                Rect::from_min_size(flyout.min + vec2(pad, pad + k as f32 * 22.0), vec2(w, 22.0));
            let resp = ui
                .interact(r, id.with(("shape", k)), Sense::click())
                .on_hover_text(sk.how());
            let selected = sk == kind;
            if selected {
                ui.painter().rect_filled(
                    r.shrink(1.0),
                    4.0,
                    crate::theme::ACCENT.gamma_multiply(0.85),
                );
            } else if resp.hovered() {
                ui.painter()
                    .rect_filled(r.shrink(1.0), 4.0, ui.visuals().widgets.hovered.bg_fill);
            }
            ui.painter().text(
                r.left_center() + vec2(8.0, 0.0),
                egui::Align2::LEFT_CENTER,
                sk.label(),
                egui::FontId::proportional(12.0),
                if selected {
                    Color32::WHITE
                } else {
                    ui.visuals().text_color()
                },
            );
            if resp.clicked() {
                *tool = Tool::Draw(sk);
                *draft = Draft::default();
            }
        }
        all = all.union(flyout);
    }
    all
}

/// Whether the pane should pan on this drag: secondary or middle button
/// always, the primary button with the pan tool.
pub fn pans(resp: &Response, tool: Tool, area_mode: bool) -> bool {
    resp.dragged_by(egui::PointerButton::Secondary)
        || resp.dragged_by(egui::PointerButton::Middle)
        || (matches!(tool, Tool::Pan | Tool::Point)
            && !area_mode
            && resp.dragged_by(egui::PointerButton::Primary))
}

/// Run the polygon and line tools. `to_idx` maps a screen point to source
/// index space; `path` maps an index-space polyline (closed or not) to
/// screen polylines for drawing.
pub fn gestures(
    ui: &Ui,
    resp: &Response,
    tool: Tool,
    draft: &mut Draft,
    to_idx: &dyn Fn(Pos2) -> Option<[f64; 2]>,
    path: PathFn<'_>,
) -> Option<Gesture> {
    let painter = ui.painter_at(resp.rect);
    let stroke = Stroke::new(1.8, Color32::WHITE);
    let shadow = Stroke::new(3.6, Color32::from_black_alpha(140));
    let draw = |pts: &[[f64; 2]], closed: bool| {
        for run in path(pts, closed) {
            painter.add(Shape::line(run.clone(), shadow));
            painter.add(Shape::line(run, stroke));
        }
    };
    let hover = resp.hover_pos().and_then(to_idx);
    match tool {
        Tool::Polygon | Tool::Draw(ShapeKind::Polygon) => {
            let (esc, back, enter) = ui.input(|i| {
                (
                    i.key_pressed(egui::Key::Escape),
                    i.key_pressed(egui::Key::Backspace),
                    i.key_pressed(egui::Key::Enter),
                )
            });
            if esc {
                draft.points.clear();
            }
            if back {
                draft.points.pop();
            }
            let mut finish = enter && draft.points.len() >= 3;
            if resp.double_clicked() {
                // The double-click's first click added a corner already.
                finish = draft.points.len() >= 3;
            } else if resp.clicked_by(egui::PointerButton::Primary)
                && let Some(p) = resp.interact_pointer_pos()
            {
                // A click on the first corner closes the polygon.
                let near_first = draft.points.first().is_some_and(|f| {
                    path(&[*f], false)
                        .first()
                        .and_then(|r| r.first())
                        .is_some_and(|s| s.distance(p) < 9.0)
                });
                if near_first && draft.points.len() >= 3 {
                    finish = true;
                } else if let Some(i) = to_idx(p) {
                    draft.points.push(i);
                }
            }
            if finish {
                let poly = std::mem::take(&mut draft.points);
                return Some(match tool {
                    Tool::Draw(k) => Gesture::Draw(k, poly),
                    _ => Gesture::Polygon(poly),
                });
            }
            if !draft.points.is_empty() {
                let mut pts = draft.points.clone();
                if let Some(h) = hover {
                    pts.push(h);
                }
                draw(&pts, pts.len() >= 3);
                for p in &draft.points {
                    if let Some(s) = path(&[*p], false).first().and_then(|r| r.first()).copied() {
                        painter.circle(s, 3.5, Color32::WHITE, Stroke::new(1.0, Color32::BLACK));
                    }
                }
                hint(
                    ui,
                    resp.rect,
                    "Double-click, Enter or click the first corner to finish · Esc cancels",
                );
            }
        }
        Tool::Line | Tool::Draw(ShapeKind::Line | ShapeKind::Rect | ShapeKind::Circle) => {
            if resp.drag_started_by(egui::PointerButton::Primary) {
                draft.line_start = resp.interact_pointer_pos().and_then(to_idx);
            }
            if let Some(a) = draft.line_start {
                let b = ui.input(|i| i.pointer.interact_pos()).and_then(to_idx);
                if let Some(b) = b {
                    match tool {
                        Tool::Draw(ShapeKind::Rect) => {
                            draw(&[a, [b[0], a[1]], b, [a[0], b[1]]], true)
                        }
                        Tool::Draw(ShapeKind::Circle) => {
                            // A preview in index space (the shape itself is
                            // a circle in data coordinates).
                            let r = (b[0] - a[0]).hypot(b[1] - a[1]);
                            let ring: Vec<[f64; 2]> = (0..48)
                                .map(|k| {
                                    let t = k as f64 / 48.0 * std::f64::consts::TAU;
                                    [a[0] + r * t.cos(), a[1] + r * t.sin()]
                                })
                                .collect();
                            draw(&ring, true);
                        }
                        _ => draw(&[a, b], false),
                    }
                }
                if resp.drag_stopped() || !ui.input(|i| i.pointer.primary_down()) {
                    draft.line_start = None;
                    if let Some(b) = b
                        && ((b[0] - a[0]).abs() + (b[1] - a[1]).abs()) > 0.2
                    {
                        return Some(match tool {
                            Tool::Draw(k) => Gesture::Draw(k, vec![a, b]),
                            _ => Gesture::Line(a, b),
                        });
                    }
                }
            }
        }
        Tool::Draw(k @ (ShapeKind::Point | ShapeKind::Text)) => {
            if resp.clicked_by(egui::PointerButton::Primary)
                && let Some(i) = resp.interact_pointer_pos().and_then(to_idx)
            {
                return Some(Gesture::Draw(k, vec![i]));
            }
        }
        _ => {}
    }
    None
}

/// Build an annotation's shape in data coordinates from a drawing gesture
/// (points in index space, mapped by `to_data`).
pub fn shape_from(
    kind: ShapeKind,
    pts: &[[f64; 2]],
    to_data: &dyn Fn([f64; 2]) -> [f64; 2],
) -> Option<crate::annotations::Shape> {
    use crate::annotations::Shape;
    let d: Vec<[f64; 2]> = pts.iter().map(|p| to_data(*p)).collect();
    if d.iter().any(|p| !p[0].is_finite() || !p[1].is_finite()) || d.is_empty() {
        return None;
    }
    Some(match kind {
        ShapeKind::Circle if d.len() >= 2 => Shape::Circle {
            center: d[0],
            radius: (d[1][0] - d[0][0]).hypot(d[1][1] - d[0][1]),
        },
        ShapeKind::Rect if d.len() >= 2 => Shape::Rect { a: d[0], b: d[1] },
        ShapeKind::Line if d.len() >= 2 => Shape::Line { points: d },
        ShapeKind::Polygon if d.len() >= 3 => Shape::Polygon { points: d },
        ShapeKind::Point => Shape::Point { at: d[0] },
        ShapeKind::Text => Shape::Text {
            at: d[0],
            text: "Label".into(),
        },
        _ => return None,
    })
}

/// A section's line: white with a dark edge, its start marked A and end B.
pub fn paint_transect(painter: &egui::Painter, run: &[Pos2]) {
    if run.len() < 2 {
        return;
    }
    painter.add(Shape::line(
        run.to_vec(),
        Stroke::new(4.0, Color32::from_black_alpha(150)),
    ));
    painter.add(Shape::line(run.to_vec(), Stroke::new(2.0, Color32::WHITE)));
    for (p, label) in [(run[0], "A"), (run[run.len() - 1], "B")] {
        painter.circle(
            p,
            7.0,
            Color32::from_black_alpha(190),
            Stroke::new(1.5, Color32::WHITE),
        );
        painter.text(
            p,
            egui::Align2::CENTER_CENTER,
            label,
            egui::FontId::proportional(10.0),
            Color32::WHITE,
        );
    }
}

fn hint(ui: &Ui, rect: Rect, text: &str) {
    let p = pos2(rect.center().x, rect.top() + 18.0);
    let galley = ui.painter().layout_no_wrap(
        text.to_string(),
        egui::FontId::proportional(12.0),
        ui.visuals().strong_text_color(),
    );
    let r = Rect::from_center_size(p, galley.size() + vec2(16.0, 8.0));
    ui.painter()
        .rect_filled(r, 6.0, crate::theme::card_fill(ui.visuals().dark_mode));
    ui.painter()
        .galley(r.min + vec2(8.0, 4.0), galley, Color32::WHITE);
}

/// Sample an index-space polyline densely (so it bends with projections).
pub fn densify(pts: &[[f64; 2]], closed: bool, per_edge: usize) -> Vec<[f64; 2]> {
    let mut out = Vec::new();
    let n = pts.len();
    let edges = if closed { n } else { n.saturating_sub(1) };
    for e in 0..edges {
        let (a, b) = (pts[e], pts[(e + 1) % n]);
        for k in 0..per_edge {
            let t = k as f64 / per_edge as f64;
            out.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
        }
    }
    if let Some(last) = if closed { pts.first() } else { pts.last() } {
        out.push(*last);
    }
    out
}

/// Point-in-polygon (even-odd) in index space.
pub fn inside(poly: &[[f64; 2]], x: f64, y: f64) -> bool {
    let n = poly.len();
    let mut c = false;
    let mut j = n.wrapping_sub(1);
    for i in 0..n {
        let (a, b) = (poly[i], poly[j]);
        if (a[1] > y) != (b[1] > y) && x < (b[0] - a[0]) * (y - a[1]) / (b[1] - a[1]) + a[0] {
            c = !c;
        }
        j = i;
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn polygon_inside_and_densify() {
        let tri = [[0.0, 0.0], [10.0, 0.0], [0.0, 10.0]];
        assert!(inside(&tri, 2.0, 2.0));
        assert!(!inside(&tri, 6.0, 6.0));
        let d = densify(&tri, true, 4);
        assert_eq!(d.len(), 13);
        assert_eq!(d[0], [0.0, 0.0]);
        assert_eq!(*d.last().unwrap(), [0.0, 0.0]);
        assert_eq!(densify(&[[0.0, 0.0], [4.0, 0.0]], false, 4).len(), 5);
    }
}
