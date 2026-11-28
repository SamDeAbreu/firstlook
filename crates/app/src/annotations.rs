//! Annotations: circles, boxes, lines, polygons, points and text drawn over
//! maps and 3-D views, in data coordinates (the plotted axes' coordinate
//! values, such as longitude and latitude), with an optional vertical
//! position for 3-D views. One list is shared by every pane, so a shape
//! appears on each view of the same grid.

use egui::{Color32, Pos2, RichText, Shape as EShape, Stroke, Ui};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Shape {
    Circle { center: [f64; 2], radius: f64 },
    Rect { a: [f64; 2], b: [f64; 2] },
    Line { points: Vec<[f64; 2]> },
    Polygon { points: Vec<[f64; 2]> },
    Point { at: [f64; 2] },
    Text { at: [f64; 2], text: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ShapeKind {
    #[default]
    Circle,
    Rect,
    Line,
    Polygon,
    Point,
    Text,
}

impl ShapeKind {
    pub const ALL: [ShapeKind; 6] = [
        ShapeKind::Circle,
        ShapeKind::Rect,
        ShapeKind::Line,
        ShapeKind::Polygon,
        ShapeKind::Point,
        ShapeKind::Text,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ShapeKind::Circle => "Circle",
            ShapeKind::Rect => "Box",
            ShapeKind::Line => "Line",
            ShapeKind::Polygon => "Polygon",
            ShapeKind::Point => "Point",
            ShapeKind::Text => "Text",
        }
    }

    pub fn how(self) -> &'static str {
        match self {
            ShapeKind::Circle => "drag from the centre outward",
            ShapeKind::Rect => "drag from corner to corner",
            ShapeKind::Line => "drag from one end to the other",
            ShapeKind::Polygon => "click the corners, double-click to finish",
            ShapeKind::Point => "click",
            ShapeKind::Text => "click where the text goes, then edit it in the Annotations list",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Annotation {
    pub id: u64,
    pub shape: Shape,
    /// Vertical coordinate value (e.g. depth or pressure) for 3-D views;
    /// `None` draws at the bottom of the box.
    pub z: Option<f64>,
    pub color: [u8; 4],
    pub width: f32,
    pub visible: bool,
}

impl Shape {
    pub fn kind(&self) -> ShapeKind {
        match self {
            Shape::Circle { .. } => ShapeKind::Circle,
            Shape::Rect { .. } => ShapeKind::Rect,
            Shape::Line { .. } => ShapeKind::Line,
            Shape::Polygon { .. } => ShapeKind::Polygon,
            Shape::Point { .. } => ShapeKind::Point,
            Shape::Text { .. } => ShapeKind::Text,
        }
    }

    /// A default shape of `kind` around `c`, about `size` across.
    pub fn new(kind: ShapeKind, c: [f64; 2], size: f64) -> Shape {
        let h = size / 2.0;
        match kind {
            ShapeKind::Circle => Shape::Circle {
                center: c,
                radius: h,
            },
            ShapeKind::Rect => Shape::Rect {
                a: [c[0] - h, c[1] - h],
                b: [c[0] + h, c[1] + h],
            },
            ShapeKind::Line => Shape::Line {
                points: vec![[c[0] - h, c[1]], [c[0] + h, c[1]]],
            },
            ShapeKind::Polygon => Shape::Polygon {
                points: vec![[c[0] - h, c[1] - h], [c[0] + h, c[1] - h], [c[0], c[1] + h]],
            },
            ShapeKind::Point => Shape::Point { at: c },
            ShapeKind::Text => Shape::Text {
                at: c,
                text: "Label".into(),
            },
        }
    }

    /// Polylines in data coordinates (closed ones repeat their first
    /// point); a point or text gives one single-point polyline.
    pub fn outline(&self) -> Vec<Vec<[f64; 2]>> {
        match self {
            Shape::Circle { center, radius } => {
                let n = 96;
                vec![
                    (0..=n)
                        .map(|k| {
                            let t = k as f64 / n as f64 * std::f64::consts::TAU;
                            [center[0] + radius * t.cos(), center[1] + radius * t.sin()]
                        })
                        .collect(),
                ]
            }
            Shape::Rect { a, b } => vec![densify(
                &[
                    [a[0], a[1]],
                    [b[0], a[1]],
                    [b[0], b[1]],
                    [a[0], b[1]],
                    [a[0], a[1]],
                ],
                16,
            )],
            Shape::Line { points } => vec![densify(points, 16)],
            Shape::Polygon { points } => {
                let mut p = points.clone();
                if let Some(f) = points.first() {
                    p.push(*f);
                }
                vec![densify(&p, 16)]
            }
            Shape::Point { at } | Shape::Text { at, .. } => vec![vec![*at]],
        }
    }
}

/// Insert `per` steps along each segment, so outlines bend with projections.
fn densify(p: &[[f64; 2]], per: usize) -> Vec<[f64; 2]> {
    let mut out = Vec::new();
    for w in p.windows(2) {
        for k in 0..per {
            let t = k as f64 / per as f64;
            out.push([
                w[0][0] + (w[1][0] - w[0][0]) * t,
                w[0][1] + (w[1][1] - w[0][1]) * t,
            ]);
        }
    }
    if let Some(l) = p.last() {
        out.push(*l);
    }
    out
}

/// Maps data-coordinate points to screen polylines.
pub type ScreenMap<'a> = &'a dyn Fn(&[[f64; 2]]) -> Vec<Vec<Pos2>>;

impl Annotation {
    pub fn color32(&self) -> Color32 {
        let [r, g, b, a] = self.color;
        Color32::from_rgba_unmultiplied(r, g, b, a)
    }

    /// Draw through `map` (data coordinates to screen polylines; a
    /// single-point input gives that point's position, if visible).
    pub fn paint(&self, painter: &egui::Painter, map: ScreenMap<'_>) {
        if !self.visible {
            return;
        }
        let color = self.color32();
        let stroke = Stroke::new(self.width, color);
        let shadow = Stroke::new(self.width + 2.0, Color32::from_black_alpha(110));
        match &self.shape {
            Shape::Point { at } => {
                if let Some(p) = map(&[*at]).first().and_then(|r| r.first()).copied() {
                    painter.circle(
                        p,
                        2.5 + self.width,
                        color,
                        Stroke::new(1.5, Color32::from_black_alpha(160)),
                    );
                }
            }
            Shape::Text { at, text } => {
                if let Some(p) = map(&[*at]).first().and_then(|r| r.first()).copied() {
                    let font = egui::FontId::proportional(11.0 + 2.0 * self.width);
                    // A dark halo keeps text readable over any colormap.
                    for d in [
                        egui::vec2(1.0, 1.0),
                        egui::vec2(-1.0, -1.0),
                        egui::vec2(1.0, -1.0),
                        egui::vec2(-1.0, 1.0),
                    ] {
                        painter.text(
                            p + d,
                            egui::Align2::CENTER_CENTER,
                            text,
                            font.clone(),
                            Color32::from_black_alpha(170),
                        );
                    }
                    painter.text(p, egui::Align2::CENTER_CENTER, text, font, color);
                }
            }
            s => {
                for line in s.outline() {
                    for run in map(&line) {
                        if run.len() > 1 {
                            painter.add(EShape::line(run.clone(), shadow));
                            painter.add(EShape::line(run, stroke));
                        }
                    }
                }
            }
        }
    }
}

/// Colors offered for new annotations (cycled).
const PALETTE: [[u8; 4]; 6] = [
    [255, 255, 255, 255],
    [255, 80, 80, 255],
    [255, 200, 40, 255],
    [80, 220, 120, 255],
    [90, 170, 255, 255],
    [230, 110, 230, 255],
];

static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub fn new_annotation(shape: Shape, z: Option<f64>, index: usize) -> Annotation {
    Annotation {
        id: NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        shape,
        z,
        color: PALETTE[index % PALETTE.len()],
        width: 2.0,
        visible: true,
    }
}

/// What the focused view offers the editor: axis names and a sensible
/// centre and size for new shapes (in data coordinates).
pub struct EditorContext {
    pub x_name: String,
    pub y_name: String,
    pub z_name: Option<String>,
    pub center: [f64; 2],
    pub size: f64,
}

/// The Annotations section: add, edit, hide and delete shapes.
pub fn editor(ui: &mut Ui, list: &mut Vec<Annotation>, cx: &EditorContext) {
    crate::ui::widgets::section(ui, "Annotations", true, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Add").small());
            for k in ShapeKind::ALL {
                if ui
                    .small_button(k.label())
                    .on_hover_text(format!(
                        "A {} at the centre of the view; or draw one with the pen tool ({})",
                        k.label().to_lowercase(),
                        k.how()
                    ))
                    .clicked()
                {
                    let n = list.len();
                    list.push(new_annotation(Shape::new(k, cx.center, cx.size), None, n));
                }
            }
        });
        ui.label(
            RichText::new(format!(
                "In data coordinates ({}, {}{}). Shown on every map and 3-D view.",
                cx.x_name,
                cx.y_name,
                cx.z_name
                    .as_ref()
                    .map(|z| format!(", {z}"))
                    .unwrap_or_default()
            ))
            .weak()
            .small(),
        );
        let mut remove = None;
        for (i, a) in list.iter_mut().enumerate() {
            ui.push_id(a.id, |ui| {
                ui.separator();
                ui.horizontal(|ui| {
                    ui.checkbox(&mut a.visible, "");
                    let mut c = a.color32();
                    if ui.color_edit_button_srgba(&mut c).changed() {
                        a.color = c.to_srgba_unmultiplied();
                    }
                    ui.label(RichText::new(a.shape.kind().label()).strong());
                    ui.add(
                        egui::DragValue::new(&mut a.width)
                            .range(0.5..=8.0)
                            .speed(0.05)
                            .prefix("width "),
                    );
                    if crate::icons::small(ui, crate::icons::Icon::Close, "Delete").clicked() {
                        remove = Some(i);
                    }
                });
                let step = (cx.size / 100.0).max(1e-9);
                let pair = |ui: &mut Ui, label: &str, p: &mut [f64; 2]| {
                    ui.horizontal(|ui| {
                        ui.label(label);
                        ui.add(
                            egui::DragValue::new(&mut p[0])
                                .speed(step)
                                .prefix(format!("{} ", cx.x_name)),
                        );
                        ui.add(
                            egui::DragValue::new(&mut p[1])
                                .speed(step)
                                .prefix(format!("{} ", cx.y_name)),
                        );
                    });
                };
                match &mut a.shape {
                    Shape::Circle { center, radius } => {
                        pair(ui, "Centre", center);
                        ui.horizontal(|ui| {
                            ui.label("Radius");
                            ui.add(
                                egui::DragValue::new(radius)
                                    .speed(step)
                                    .range(0.0..=f64::MAX),
                            );
                        });
                    }
                    Shape::Rect { a: p, b: q } => {
                        pair(ui, "From", p);
                        pair(ui, "To", q);
                    }
                    Shape::Line { points } | Shape::Polygon { points } => {
                        let mut del = None;
                        for (k, p) in points.iter_mut().enumerate() {
                            ui.horizontal(|ui| {
                                pair(ui, &format!("{}", k + 1), p);
                                if ui
                                    .small_button("−")
                                    .on_hover_text("Remove this point")
                                    .clicked()
                                {
                                    del = Some(k);
                                }
                            });
                        }
                        let min = if a.shape.kind() == ShapeKind::Polygon {
                            3
                        } else {
                            2
                        };
                        if let Some(k) = del
                            && let Shape::Line { points } | Shape::Polygon { points } = &mut a.shape
                            && points.len() > min
                        {
                            points.remove(k);
                        }
                        if ui.small_button("+ point").clicked()
                            && let Shape::Line { points } | Shape::Polygon { points } = &mut a.shape
                            && let Some(l) = points.last().copied()
                        {
                            points.push([l[0] + cx.size / 10.0, l[1]]);
                        }
                    }
                    Shape::Point { at } => pair(ui, "At", at),
                    Shape::Text { at, text } => {
                        ui.text_edit_singleline(text);
                        pair(ui, "At", at);
                    }
                }
                if let Some(zn) = &cx.z_name {
                    ui.horizontal(|ui| {
                        let mut on = a.z.is_some();
                        if ui.checkbox(&mut on, format!("At {zn}")).changed() {
                            a.z = on.then_some(0.0);
                        }
                        if let Some(z) = &mut a.z {
                            ui.add(egui::DragValue::new(z).speed(1.0));
                        } else {
                            ui.label(RichText::new("(bottom of 3-D views)").weak().small());
                        }
                    });
                }
            });
        }
        if let Some(i) = remove {
            list.remove(i);
        }
        if !list.is_empty() && ui.small_button("Delete all").clicked() {
            list.clear();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outlines() {
        let c = Shape::Circle {
            center: [1.0, 2.0],
            radius: 3.0,
        };
        let o = &c.outline()[0];
        assert_eq!(o.len(), 97);
        assert!((o[0][0] - 4.0).abs() < 1e-12 && (o[96][0] - 4.0).abs() < 1e-9);
        let p = Shape::Polygon {
            points: vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
        };
        let o = &p.outline()[0];
        assert_eq!(o.first(), o.last());
        assert_eq!(
            Shape::Text {
                at: [0.0, 0.0],
                text: "x".into()
            }
            .outline()[0]
                .len(),
            1
        );
    }
}
