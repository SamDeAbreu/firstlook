//! Figure mode: panels composed on a page at its printed size.
//!
//! A figure is a page (in cm), a grid of rows and columns (with relative
//! sizes, gaps and an outer margin), and panels: each fills a grid cell or
//! a span of cells, or floats on top as an inset. Every panel owns a pane
//! (a map, line plot, 3-D view, …) that is not part of the viewing layout;
//! the pane's own view draws the data inside the panel's frame, and the
//! figure draws print-style axes, labels and colorbars around it.
//!
//! The page is laid out in typographic points (1/72 in): on screen it is
//! drawn scaled to fit, and for export it is drawn again in its own egui
//! context at the target resolution (see `render`).

#[cfg(not(target_arch = "wasm32"))]
pub mod render;
pub mod ui;

use crate::panes::{Pane, PaneId};
use egui::{Align2, Color32, FontId, Pos2, Rect, Stroke, pos2, vec2};
use serde::{Deserialize, Serialize};

/// Points per centimetre.
pub const PT_PER_CM: f32 = 72.0 / 2.54;

/// Widths of common journal layouts, in cm.
pub const PRESETS: [(&str, f32); 4] = [
    ("One column (8.5 cm)", 8.5),
    ("1.5 columns (11.4 cm)", 11.4),
    ("Two columns (17.8 cm)", 17.8),
    ("Slide, 16:9 (25.4 cm)", 25.4),
];

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Place {
    /// Grid cells `row..row+rows`, `col..col+cols`.
    Cell {
        row: usize,
        col: usize,
        rows: usize,
        cols: usize,
    },
    /// Free placement on top of the grid: position and size in cm from the
    /// page's top-left corner.
    Inset { x: f32, y: f32, w: f32, h: f32 },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Panel {
    /// The pane drawn in this panel (not in the viewing layout).
    #[serde(skip)]
    pub pane: PaneId,
    pub place: Place,
    /// A colorbar beside the panel (maps, meshes, 3-D views).
    pub colorbar: bool,
    /// The extent shown, per page point (kept when zoomed, so the export
    /// shows what the screen shows).
    #[serde(skip)]
    pub view: Option<PanelView>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PanelView {
    Grid(crate::state::View),
    Geo(crate::panes::GeoView),
}

/// Sizes in points.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FigStyle {
    pub tick_pt: f32,
    pub label_pt: f32,
    pub line_pt: f32,
    pub tick_len_pt: f32,
    pub colorbar_pt: f32,
}

impl Default for FigStyle {
    fn default() -> Self {
        FigStyle {
            tick_pt: 7.0,
            label_pt: 8.0,
            line_pt: 0.6,
            tick_len_pt: 3.0,
            colorbar_pt: 7.0,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Figure {
    pub width_cm: f32,
    pub height_cm: f32,
    pub margin_cm: f32,
    /// Relative row heights and column widths.
    pub rows: Vec<f32>,
    pub cols: Vec<f32>,
    pub hgap_cm: f32,
    pub vgap_cm: f32,
    pub panels: Vec<Panel>,
    pub style: FigStyle,
    /// Resolution of raster exports and of the data embedded in PDF/SVG.
    pub dpi: u32,
}

impl Default for Figure {
    fn default() -> Self {
        Figure {
            width_cm: 17.8,
            height_cm: 8.0,
            margin_cm: 0.2,
            rows: vec![1.0],
            cols: vec![1.0, 1.0],
            hgap_cm: 0.4,
            vgap_cm: 0.4,
            panels: vec![],
            style: FigStyle::default(),
            dpi: 600,
        }
    }
}

impl Figure {
    /// The page in points.
    pub fn page(&self) -> egui::Vec2 {
        vec2(self.width_cm, self.height_cm) * PT_PER_CM
    }

    /// Grid cells (top-left origin, points).
    pub fn cell_rect(&self, row: usize, col: usize, rows: usize, cols: usize) -> Rect {
        let page = self.page();
        let m = self.margin_cm * PT_PER_CM;
        let (hg, vg) = (self.hgap_cm * PT_PER_CM, self.vgap_cm * PT_PER_CM);
        let nc = self.cols.len().max(1);
        let nr = self.rows.len().max(1);
        let free_w = (page.x - 2.0 * m - hg * (nc - 1) as f32).max(1.0);
        let free_h = (page.y - 2.0 * m - vg * (nr - 1) as f32).max(1.0);
        let sum_c: f32 = self.cols.iter().map(|c| c.max(0.01)).sum();
        let sum_r: f32 = self.rows.iter().map(|r| r.max(0.01)).sum();
        let span = |sizes: &[f32], sum: f32, free: f32, gap: f32, i: usize, n: usize| {
            let start: f32 = sizes[..i.min(sizes.len())]
                .iter()
                .map(|s| s.max(0.01))
                .sum();
            let end: f32 = sizes[..(i + n).min(sizes.len())]
                .iter()
                .map(|s| s.max(0.01))
                .sum();
            let i_end = (i + n).min(sizes.len());
            (
                m + start / sum * free + gap * i as f32,
                m + end / sum * free + gap * (i_end.max(1) - 1) as f32,
            )
        };
        let (x0, x1) = span(&self.cols, sum_c, free_w, hg, col, cols.max(1));
        let (y0, y1) = span(&self.rows, sum_r, free_h, vg, row, rows.max(1));
        Rect::from_min_max(pos2(x0, y0), pos2(x1, y1))
    }

    pub fn panel_rect(&self, p: &Panel) -> Rect {
        match p.place {
            Place::Cell {
                row,
                col,
                rows,
                cols,
            } => self.cell_rect(row, col, rows, cols),
            Place::Inset { x, y, w, h } => {
                Rect::from_min_size(pos2(x, y) * PT_PER_CM, vec2(w, h) * PT_PER_CM)
            }
        }
    }

    /// Whether grid cell (r, c) is covered by a panel.
    pub fn covered(&self, r: usize, c: usize) -> Option<usize> {
        self.panels.iter().position(|p| match p.place {
            Place::Cell {
                row,
                col,
                rows,
                cols,
            } => (row..row + rows).contains(&r) && (col..col + cols).contains(&c),
            Place::Inset { .. } => false,
        })
    }

    /// The first grid cell without a panel, adding a row when full.
    pub fn free_cell(&mut self) -> (usize, usize) {
        for r in 0..self.rows.len() {
            for c in 0..self.cols.len() {
                if self.covered(r, c).is_none() {
                    return (r, c);
                }
            }
        }
        self.rows.push(1.0);
        // Keep the cells about the same size: the page grows.
        self.height_cm *= self.rows.len() as f32 / (self.rows.len() - 1) as f32;
        (self.rows.len() - 1, 0)
    }

    /// Keep cell panels inside the grid after rows or columns are removed.
    pub fn clamp_places(&mut self) {
        let (nr, nc) = (self.rows.len().max(1), self.cols.len().max(1));
        for p in &mut self.panels {
            if let Place::Cell {
                row,
                col,
                rows,
                cols,
            } = &mut p.place
            {
                *row = (*row).min(nr - 1);
                *col = (*col).min(nc - 1);
                *rows = (*rows).clamp(1, nr - *row);
                *cols = (*cols).clamp(1, nc - *col);
            }
        }
    }
}

/// What kind of frame a pane gets in a figure.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Frame {
    /// x/y axes with ticks (grids in index space, line plots).
    Axes,
    /// No axes (projected maps, globes, meshes, 3-D views).
    Bare,
    Empty,
}

pub fn frame_of(p: &Pane) -> Frame {
    match p {
        Pane::Map(m) if m.projection.is_none() => Frame::Axes,
        Pane::Line(_) => Frame::Axes,
        Pane::Map(_) | Pane::Mesh(_) | Pane::Scene(_) => Frame::Bare,
        Pane::Empty => Frame::Empty,
    }
}

pub fn has_colorbar(p: &Pane) -> bool {
    matches!(p, Pane::Map(_) | Pane::Mesh(_) | Pane::Scene(_))
}

/// Space around the data for axes and the colorbar (points): left, right,
/// top, bottom.
pub fn margins(style: &FigStyle, frame: Frame, colorbar: bool) -> [f32; 4] {
    let ticks = style.tick_len_pt + 2.0;
    let label = style.label_pt * 1.35;
    let (mut l, mut r, mut t, mut b) = match frame {
        Frame::Axes => (
            ticks + style.tick_pt * 2.9 + label,
            style.tick_pt * 0.8,
            style.tick_pt * 0.7,
            ticks + style.tick_pt * 1.25 + label,
        ),
        _ => (1.0, 1.0, 1.0, 1.0),
    };
    if colorbar {
        r += 4.0 + style.colorbar_pt + ticks + style.tick_pt * 2.9 + label;
    }
    if frame == Frame::Bare {
        // Room for a bare panel to breathe.
        l = l.max(2.0);
        t = t.max(2.0);
        b = b.max(2.0);
    }
    [l, r, t, b]
}

/// Page points → screen.
#[derive(Debug, Clone, Copy)]
pub struct PageMap {
    pub origin: Pos2,
    pub z: f32,
}

impl PageMap {
    pub fn rect(&self, r: Rect) -> Rect {
        Rect::from_min_max(self.pos(r.min), self.pos(r.max))
    }
    pub fn pos(&self, p: Pos2) -> Pos2 {
        self.origin + p.to_vec2() * self.z
    }
}

pub const INK: Color32 = Color32::from_rgb(20, 20, 20);

/// Draw text rotated by `angle` (radians) around `pos`, anchored like
/// `Painter::text`.
pub fn text_rotated(
    painter: &egui::Painter,
    pos: Pos2,
    anchor: Align2,
    text: &str,
    font: FontId,
    color: Color32,
    angle: f32,
) {
    let galley = painter.layout_no_wrap(text.to_string(), font, color);
    let size = galley.size();
    // Anchor offset in the text's own frame, then rotated.
    let off = vec2(
        -size.x
            * match anchor.x() {
                egui::Align::Min => 0.0,
                egui::Align::Center => 0.5,
                egui::Align::Max => 1.0,
            },
        -size.y
            * match anchor.y() {
                egui::Align::Min => 0.0,
                egui::Align::Center => 0.5,
                egui::Align::Max => 1.0,
            },
    );
    let rot = egui::emath::Rot2::from_angle(angle);
    let start = pos + rot * off;
    painter.add(egui::epaint::TextShape::new(start, galley, color).with_angle(angle));
}

/// Print-style axes around `frame`: outward ticks, labels and titles.
#[allow(clippy::too_many_arguments)]
pub fn draw_axes(
    painter: &egui::Painter,
    frame: Rect,
    style: &FigStyle,
    z: f32,
    xt: &[(f32, String)],
    yt: &[(f32, String)],
    x_label: &str,
    y_label: &str,
) {
    let stroke = Stroke::new(style.line_pt * z, INK);
    let tl = style.tick_len_pt * z;
    let tick_font = FontId::proportional(style.tick_pt * z);
    let label_font = FontId::proportional(style.label_pt * z);
    painter.rect_stroke(frame, 0.0, stroke, egui::StrokeKind::Middle);
    for (x, label) in xt {
        painter.line_segment(
            [pos2(*x, frame.bottom()), pos2(*x, frame.bottom() + tl)],
            stroke,
        );
        painter.text(
            pos2(*x, frame.bottom() + tl + 1.0 * z),
            Align2::CENTER_TOP,
            label,
            tick_font.clone(),
            INK,
        );
    }
    let mut widest: f32 = 0.0;
    for (y, label) in yt {
        painter.line_segment(
            [pos2(frame.left() - tl, *y), pos2(frame.left(), *y)],
            stroke,
        );
        let r = painter.text(
            pos2(frame.left() - tl - 1.5 * z, *y),
            Align2::RIGHT_CENTER,
            label,
            tick_font.clone(),
            INK,
        );
        widest = widest.max(r.width());
    }
    if !x_label.is_empty() {
        painter.text(
            pos2(
                frame.center().x,
                frame.bottom() + tl + 1.0 * z + style.tick_pt * 1.2 * z,
            ),
            Align2::CENTER_TOP,
            x_label,
            label_font.clone(),
            INK,
        );
    }
    if !y_label.is_empty() {
        let x = frame.left() - tl - 1.5 * z - widest - 1.5 * z;
        text_rotated(
            painter,
            pos2(x, frame.center().y),
            Align2::CENTER_BOTTOM,
            y_label,
            label_font,
            INK,
            -std::f32::consts::FRAC_PI_2,
        );
    }
}

/// A vertical colorbar with ticks and a label, right of `frame`.
#[allow(clippy::too_many_arguments)]
pub fn draw_colorbar(
    painter: &egui::Painter,
    frame: Rect,
    style: &FigStyle,
    z: f32,
    cm: &firstlook_render::Colormap,
    reversed: bool,
    norm: &firstlook_render::Norm,
    label: &str,
) {
    let bar = Rect::from_min_size(
        pos2(frame.right() + 4.0 * z, frame.top()),
        vec2(style.colorbar_pt * z, frame.height()),
    );
    // A vertical gradient: one quad per step.
    let steps = 128;
    let mut mesh = egui::Mesh::default();
    for k in 0..=steps {
        let t = k as f32 / steps as f32;
        let [r, g, b] = cm.sample(t, reversed);
        let c = Color32::from_rgb(r, g, b);
        let y = bar.bottom() - t * bar.height();
        let i = mesh.vertices.len() as u32;
        mesh.colored_vertex(pos2(bar.left(), y), c);
        mesh.colored_vertex(pos2(bar.right(), y), c);
        if k > 0 {
            mesh.add_triangle(i - 2, i - 1, i);
            mesh.add_triangle(i - 1, i + 1, i);
        }
    }
    painter.add(mesh);
    let stroke = Stroke::new(style.line_pt * z, INK);
    painter.rect_stroke(bar, 0.0, stroke, egui::StrokeKind::Middle);
    let tl = style.tick_len_pt * z;
    let lo = norm.value_at(0.0);
    let hi = norm.value_at(1.0);
    let ticks = crate::ui::axes::nice_ticks(
        lo.min(hi),
        lo.max(hi),
        (bar.height() / (style.tick_pt * z * 3.0)) as usize,
    );
    let labels = crate::ui::axes::format_ticks(&ticks);
    let mut widest: f32 = 0.0;
    for (v, l) in ticks.iter().zip(labels) {
        let t = norm.apply(*v) as f32;
        if !(-1e-4..=1.0001).contains(&t) {
            continue;
        }
        let y = bar.bottom() - t * bar.height();
        painter.line_segment([pos2(bar.right(), y), pos2(bar.right() + tl, y)], stroke);
        let r = painter.text(
            pos2(bar.right() + tl + 1.5 * z, y),
            Align2::LEFT_CENTER,
            l,
            FontId::proportional(style.tick_pt * z),
            INK,
        );
        widest = widest.max(r.width());
    }
    if !label.is_empty() {
        // A long label shrinks to the bar's height (down to 60 %).
        let mut size = style.label_pt * z;
        let w = painter
            .layout_no_wrap(label.to_string(), FontId::proportional(size), INK)
            .size()
            .x;
        if w > bar.height() {
            size *= (bar.height() / w).max(0.6);
        }
        text_rotated(
            painter,
            pos2(bar.right() + tl + 3.0 * z + widest, bar.center().y),
            Align2::CENTER_TOP,
            label,
            FontId::proportional(size),
            INK,
            -std::f32::consts::FRAC_PI_2,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_cells_tile_the_page() {
        let f = Figure {
            width_cm: 10.0,
            height_cm: 6.0,
            margin_cm: 0.5,
            rows: vec![1.0, 2.0],
            cols: vec![1.0, 1.0, 2.0],
            hgap_cm: 0.2,
            vgap_cm: 0.3,
            ..Default::default()
        };
        let m = 0.5 * PT_PER_CM;
        let a = f.cell_rect(0, 0, 1, 1);
        assert!((a.left() - m).abs() < 1e-3 && (a.top() - m).abs() < 1e-3);
        let last = f.cell_rect(1, 2, 1, 1);
        assert!((last.right() - (10.0 * PT_PER_CM - m)).abs() < 1e-3);
        assert!((last.bottom() - (6.0 * PT_PER_CM - m)).abs() < 1e-3);
        // Gaps between neighbours, and relative sizes.
        let b = f.cell_rect(0, 1, 1, 1);
        assert!((b.left() - a.right() - 0.2 * PT_PER_CM).abs() < 1e-3);
        assert!((last.width() - 2.0 * b.width()).abs() < 1e-3);
        assert!((f.cell_rect(1, 0, 1, 1).height() - 2.0 * a.height()).abs() < 1e-3);
        // A span covers its cells and the gaps between them.
        let s = f.cell_rect(0, 0, 2, 3);
        assert!(
            (s.right() - last.right()).abs() < 1e-3 && (s.bottom() - last.bottom()).abs() < 1e-3
        );
    }

    #[test]
    fn free_cells_fill_then_add_rows() {
        let mut f = Figure::default();
        f.panels.push(Panel {
            pane: 1,
            place: Place::Cell {
                row: 0,
                col: 0,
                rows: 1,
                cols: 1,
            },
            colorbar: true,
            view: None,
        });
        assert_eq!(f.free_cell(), (0, 1));
        f.panels.push(Panel {
            pane: 2,
            place: Place::Cell {
                row: 0,
                col: 1,
                rows: 1,
                cols: 1,
            },
            colorbar: true,
            view: None,
        });
        let h = f.height_cm;
        assert_eq!(f.free_cell(), (1, 0));
        assert_eq!(f.rows.len(), 2);
        assert!((f.height_cm - 2.0 * h).abs() < 1e-4);
    }
}
