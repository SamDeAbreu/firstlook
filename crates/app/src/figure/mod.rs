//! Figure mode: panels composed on a page at its printed size.
//!
//! A figure is a page (in cm), a grid of rows and columns (with relative
//! sizes, gaps and an outer margin), and panels: each fills a grid cell or
//! a span of cells, or floats on top as an inset. Every panel owns a pane
//! (a map, line plot, 3-D view, …) that is not part of the viewing layout;
//! the pane's own view draws the data inside the panel's frame, and the
//! figure draws print-style axes, labels, legends and colorbars around it,
//! panel letters, free text and arrows.
//!
//! The page is laid out in typographic points (1/72 in): on screen it is
//! drawn scaled to fit, and for export it is drawn again in its own egui
//! context at the target resolution (see `render`).

pub mod file;
pub mod math;
#[cfg(not(target_arch = "wasm32"))]
pub mod python;
#[cfg(not(target_arch = "wasm32"))]
pub mod render;
pub mod tabs;
pub mod ui;

use crate::panes::{Pane, PaneId};
use egui::{Align2, Color32, FontFamily, FontId, Pos2, Rect, Stroke, pos2, vec2};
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Legend {
    None,
    #[default]
    UpperRight,
    UpperLeft,
    LowerRight,
    LowerLeft,
}

impl Legend {
    pub const ALL: [Legend; 5] = [
        Legend::None,
        Legend::UpperRight,
        Legend::UpperLeft,
        Legend::LowerRight,
        Legend::LowerLeft,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Legend::None => "None",
            Legend::UpperRight => "Upper right",
            Legend::UpperLeft => "Upper left",
            Legend::LowerRight => "Lower right",
            Legend::LowerLeft => "Lower left",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Panel {
    /// The pane drawn in this panel (not in the viewing layout).
    #[serde(skip)]
    pub pane: PaneId,
    pub place: Place,
    /// A colorbar of its own (maps, meshes, 3-D views), right or below.
    pub colorbar: bool,
    pub colorbar_below: bool,
    pub title: String,
    /// Axis and colorbar labels; `None` uses the data's names and units.
    pub x_label: Option<String>,
    pub y_label: Option<String>,
    pub colorbar_label: Option<String>,
    /// Tick spacing in data units; `None` picks it.
    pub x_step: Option<f64>,
    pub y_step: Option<f64>,
    pub grid: bool,
    pub legend: Legend,
    /// The extent shown, per page point (kept when zoomed, so the export
    /// shows what the screen shows).
    pub view: Option<PanelView>,
}

impl Default for Panel {
    fn default() -> Self {
        Panel {
            pane: 0,
            place: Place::Cell {
                row: 0,
                col: 0,
                rows: 1,
                cols: 1,
            },
            colorbar: true,
            colorbar_below: false,
            title: String::new(),
            x_label: None,
            y_label: None,
            colorbar_label: None,
            x_step: None,
            y_step: None,
            grid: false,
            legend: Legend::UpperRight,
            view: None,
        }
    }
}

impl Panel {
    pub fn at(pane: PaneId, place: Place) -> Panel {
        Panel {
            pane,
            place,
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum PanelView {
    /// A zoom per page point (older figures): the extent grows with the
    /// panel. Turned into `Extent` once shown.
    Grid(crate::state::View),
    Geo(crate::panes::GeoView),
    /// The part of the grid shown, in index units (center and half sizes):
    /// the panel's size does not change it.
    Extent {
        center: [f64; 2],
        half: [f64; 2],
    },
}

/// One colorbar for several panels: their colors follow the first one.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SharedBar {
    /// Panels by index into `Figure::panels`.
    pub panels: Vec<usize>,
    pub below: bool,
    pub label: Option<String>,
}

/// Free text on the page (cm from the top-left corner).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FigText {
    pub x: f32,
    pub y: f32,
    pub text: String,
    pub size_pt: f32,
    pub bold: bool,
    pub color: Color32,
    pub angle_deg: f32,
}

impl Default for FigText {
    fn default() -> Self {
        FigText {
            x: 1.0,
            y: 1.0,
            text: "Text".into(),
            size_pt: 8.0,
            bold: false,
            color: INK,
            angle_deg: 0.0,
        }
    }
}

/// An arrow on the page (cm), head at `to`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FigArrow {
    pub from: [f32; 2],
    pub to: [f32; 2],
    pub width_pt: f32,
    pub head: bool,
    pub color: Color32,
}

impl Default for FigArrow {
    fn default() -> Self {
        FigArrow {
            from: [1.0, 1.0],
            to: [2.5, 2.0],
            width_pt: 0.8,
            head: true,
            color: INK,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FontKind {
    /// Liberation Sans (Arial's metrics).
    #[default]
    Sans,
    /// Liberation Serif (Times New Roman's metrics).
    Serif,
    /// DejaVu Sans: matplotlib's default font.
    DejaVu,
    /// Computer Modern (CMU Serif): the LaTeX look.
    ComputerModern,
}

impl FontKind {
    pub const ALL: [FontKind; 4] = [
        FontKind::DejaVu,
        FontKind::ComputerModern,
        FontKind::Sans,
        FontKind::Serif,
    ];

    /// The egui family names start with this (`-bold`, `-italic` added).
    pub fn prefix(self) -> &'static str {
        match self {
            FontKind::Sans => "fig-sans",
            FontKind::Serif => "fig-serif",
            FontKind::DejaVu => "fig-dejavu",
            FontKind::ComputerModern => "fig-cm",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            FontKind::Sans => "Sans (Arial-like)",
            FontKind::Serif => "Serif (Times-like)",
            FontKind::DejaVu => "DejaVu Sans (matplotlib)",
            FontKind::ComputerModern => "Computer Modern (LaTeX)",
        }
    }

    pub fn is_serif(self) -> bool {
        matches!(self, FontKind::Serif | FontKind::ComputerModern)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum LetterFormat {
    /// (a)
    #[default]
    Paren,
    /// a)
    Close,
    /// a
    Plain,
    /// A
    Upper,
    /// (A)
    UpperParen,
}

impl LetterFormat {
    pub const ALL: [LetterFormat; 5] = [
        LetterFormat::Paren,
        LetterFormat::Close,
        LetterFormat::Plain,
        LetterFormat::Upper,
        LetterFormat::UpperParen,
    ];
    pub fn apply(self, i: usize) -> String {
        let lower = (b'a' + (i % 26) as u8) as char;
        let upper = lower.to_ascii_uppercase();
        match self {
            LetterFormat::Paren => format!("({lower})"),
            LetterFormat::Close => format!("{lower})"),
            LetterFormat::Plain => lower.to_string(),
            LetterFormat::Upper => upper.to_string(),
            LetterFormat::UpperParen => format!("({upper})"),
        }
    }
}

/// Typography and lines of the whole figure; sizes in points.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FigStyle {
    pub font: FontKind,
    pub tick_pt: f32,
    pub label_pt: f32,
    pub title_pt: f32,
    pub letter_pt: f32,
    pub line_pt: f32,
    pub tick_len_pt: f32,
    pub ticks_inward: bool,
    pub colorbar_pt: f32,
    /// Width of data lines (coastlines, series) relative to the default.
    pub data_line: f32,
    pub letters: bool,
    pub letter_format: LetterFormat,
    pub letter_bold: bool,
    /// Letters inside the frame's corner instead of outside it.
    pub letter_inside: bool,
    /// Gap between a tick and its label, and between tick labels and the
    /// axis label (matplotlib's `xtick.major.pad`, `axes.labelpad`).
    #[serde(default = "legacy_tick_pad")]
    pub tick_pad_pt: f32,
    #[serde(default = "legacy_label_pad")]
    pub label_pad_pt: f32,
    /// Gap between the frame and the title (`axes.titlepad`).
    #[serde(default = "legacy_title_pad")]
    pub title_pad_pt: f32,
    /// Legends with matplotlib's rounded, translucent light-grey frame.
    #[serde(default)]
    pub legend_rounded: bool,
    /// Shrink a colorbar label longer than its bar (matplotlib does not).
    #[serde(default = "legacy_shrink")]
    pub shrink_labels: bool,
}

fn legacy_shrink() -> bool {
    true
}

// Figures saved before these settings existed keep their spacing.
fn legacy_tick_pad() -> f32 {
    1.5
}
fn legacy_label_pad() -> f32 {
    1.0
}
fn legacy_title_pad() -> f32 {
    2.8
}

impl Default for FigStyle {
    /// New figures look like matplotlib's defaults.
    fn default() -> Self {
        FigStyle::matplotlib()
    }
}

impl FigStyle {
    /// matplotlib's default style (rcParams of a fresh install): DejaVu
    /// Sans at 10 pt (titles 12 pt), 0.8 pt axes and ticks 3.5 pt long
    /// pointing out, 1.5 pt lines, 3.5 / 4 / 6 pt label pads, rounded
    /// legends.
    pub fn matplotlib() -> FigStyle {
        FigStyle {
            font: FontKind::DejaVu,
            tick_pt: 10.0,
            label_pt: 10.0,
            title_pt: 12.0,
            letter_pt: 12.0,
            line_pt: 0.8,
            tick_len_pt: 3.5,
            ticks_inward: false,
            colorbar_pt: 12.0,
            // Series are 0.88 pt × this: 1.5 pt.
            data_line: 1.7,
            letters: true,
            letter_format: LetterFormat::Paren,
            letter_bold: true,
            letter_inside: false,
            tick_pad_pt: 3.5,
            label_pad_pt: 4.0,
            title_pad_pt: 6.0,
            legend_rounded: true,
            shrink_labels: false,
        }
    }

    /// FirstLook's compact paper style (Arial-like, 7/8 pt).
    pub fn paper() -> FigStyle {
        FigStyle {
            font: FontKind::Sans,
            tick_pt: 7.0,
            label_pt: 8.0,
            title_pt: 8.0,
            letter_pt: 9.0,
            line_pt: 0.6,
            tick_len_pt: 3.0,
            ticks_inward: false,
            colorbar_pt: 7.0,
            data_line: 1.0,
            letters: true,
            letter_format: LetterFormat::Paren,
            letter_bold: true,
            letter_inside: false,
            tick_pad_pt: legacy_tick_pad(),
            label_pad_pt: legacy_label_pad(),
            title_pad_pt: legacy_title_pad(),
            legend_rounded: false,
            shrink_labels: true,
        }
    }
}

impl FigStyle {
    /// Styles that come with FirstLook.
    pub fn presets() -> Vec<(&'static str, FigStyle)> {
        let paper = FigStyle::paper();
        vec![
            ("matplotlib default", FigStyle::matplotlib()),
            (
                "matplotlib + LaTeX (Computer Modern)",
                FigStyle {
                    font: FontKind::ComputerModern,
                    ..FigStyle::matplotlib()
                },
            ),
            ("Paper, sans (7/8 pt)", paper.clone()),
            (
                "Paper, serif (7/8 pt)",
                FigStyle {
                    font: FontKind::Serif,
                    ..paper.clone()
                },
            ),
            (
                "Compact (6/7 pt)",
                FigStyle {
                    tick_pt: 6.0,
                    label_pt: 7.0,
                    title_pt: 7.0,
                    letter_pt: 8.0,
                    line_pt: 0.5,
                    tick_len_pt: 2.5,
                    colorbar_pt: 6.0,
                    ..paper.clone()
                },
            ),
            (
                "Slides (large type)",
                FigStyle {
                    tick_pt: 14.0,
                    label_pt: 16.0,
                    title_pt: 18.0,
                    letter_pt: 18.0,
                    line_pt: 1.2,
                    tick_len_pt: 5.0,
                    colorbar_pt: 12.0,
                    data_line: 2.0,
                    ..paper.clone()
                },
            ),
            (
                "Poster",
                FigStyle {
                    tick_pt: 20.0,
                    label_pt: 24.0,
                    title_pt: 28.0,
                    letter_pt: 28.0,
                    line_pt: 1.6,
                    tick_len_pt: 7.0,
                    colorbar_pt: 18.0,
                    data_line: 2.6,
                    ..paper
                },
            ),
        ]
    }

    /// The figure's font at `size` (already scaled to the screen).
    pub fn font(&self, size: f32, bold: bool) -> FontId {
        let p = self.font.prefix();
        let name = if bold {
            format!("{p}-bold")
        } else {
            p.to_string()
        };
        FontId::new(size, FontFamily::Name(name.into()))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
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
    pub bars: Vec<SharedBar>,
    pub texts: Vec<FigText>,
    pub arrows: Vec<FigArrow>,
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
            cols: vec![1.0],
            hgap_cm: 0.4,
            vgap_cm: 0.4,
            panels: vec![],
            bars: vec![],
            texts: vec![],
            arrows: vec![],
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

    /// Put panel `i`, moved or resized from `old`, where it now says. A
    /// panel already there trades places with it; when trading cannot work
    /// (several panels in the way, or the two spots overlap) it stays at
    /// `old`. Cell panels never overlap.
    pub fn settle_cell(&mut self, i: usize, old: Place) {
        let new = self.panels[i].place;
        if new == old {
            return;
        }
        let hits: Vec<usize> = (0..self.panels.len())
            .filter(|&j| j != i && cells_overlap(&self.panels[j].place, &new))
            .collect();
        match hits.as_slice() {
            [] => {}
            [j] if !cells_overlap(&old, &new) => self.panels[*j].place = old,
            _ => self.panels[i].place = old,
        }
    }

    /// Set the grid to `nr` rows and `nc` columns. Grid panels whose cell
    /// is in a removed row or column are removed and returned (insets
    /// stay); panels spanning into removed cells are cut back.
    pub fn shrink_grid(&mut self, nr: usize, nc: usize) -> Vec<Panel> {
        let (nr, nc) = (nr.max(1), nc.max(1));
        // Rows keep their height: the page grows or shrinks with them (as
        // when sending a pane adds a row). The width is the journal's.
        let (old_sum, old_n) = (self.rows.iter().sum::<f32>(), self.rows.len());
        if nr != old_n && old_sum > 0.0 {
            let new_sum = if nr < old_n {
                self.rows[..nr].iter().sum::<f32>()
            } else {
                old_sum + (nr - old_n) as f32
            };
            let m = 2.0 * self.margin_cm;
            let gaps = |n: usize| self.vgap_cm * (n.max(1) - 1) as f32;
            let cells = (self.height_cm - m - gaps(old_n)).max(0.1);
            let h = cells * new_sum / old_sum + m + gaps(nr);
            self.height_cm = ((h * 10.0).round() / 10.0).clamp(2.0, 60.0);
        }
        self.rows.resize(nr, 1.0);
        self.cols.resize(nc, 1.0);
        let mut gone = vec![];
        let mut i = 0;
        while i < self.panels.len() {
            match self.panels[i].place {
                Place::Cell { row, col, .. } if row >= nr || col >= nc => {
                    gone.push(self.remove_panel(i));
                }
                _ => i += 1,
            }
        }
        self.clamp_into_grid();
        gone
    }

    /// Keep cell panels inside the grid after rows or columns are removed;
    /// one pushed onto another's cell moves to a free cell (rows are added
    /// when needed).
    pub fn clamp_places(&mut self) {
        let before: Vec<Place> = self.panels.iter().map(|p| p.place).collect();
        self.clamp_into_grid();
        // Panels that did not move keep their cells; moved ones give way.
        let moved: Vec<usize> = (0..self.panels.len())
            .filter(|&i| self.panels[i].place != before[i])
            .collect();
        for i in moved {
            let place = self.panels[i].place;
            let clash = (0..self.panels.len())
                .any(|j| j != i && cells_overlap(&self.panels[j].place, &place));
            if clash {
                // Out of the way while looking for a free cell.
                self.panels[i].place = Place::Inset {
                    x: 0.0,
                    y: 0.0,
                    w: 1.0,
                    h: 1.0,
                };
                let (row, col) = self.free_cell();
                self.panels[i].place = Place::Cell {
                    row,
                    col,
                    rows: 1,
                    cols: 1,
                };
            }
        }
    }

    fn clamp_into_grid(&mut self) {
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

    /// Panels in reading order (grid cells by row then column, then
    /// insets): the order of their letters.
    pub fn reading_order(&self) -> Vec<usize> {
        let mut cells: Vec<(usize, usize, usize)> = vec![];
        let mut insets = vec![];
        for (i, p) in self.panels.iter().enumerate() {
            match p.place {
                Place::Cell { row, col, .. } => cells.push((row, col, i)),
                Place::Inset { .. } => insets.push(i),
            }
        }
        cells.sort();
        cells.into_iter().map(|c| c.2).chain(insets).collect()
    }

    /// The shared colorbar panel `i` belongs to.
    pub fn bar_of(&self, i: usize) -> Option<usize> {
        self.bars.iter().position(|b| b.panels.contains(&i))
    }

    /// Remove panel `i`, fixing the indices kept elsewhere.
    pub fn remove_panel(&mut self, i: usize) -> Panel {
        let p = self.panels.remove(i);
        for b in &mut self.bars {
            b.panels.retain(|&k| k != i);
            for k in &mut b.panels {
                if *k > i {
                    *k -= 1;
                }
            }
        }
        self.bars.retain(|b| b.panels.len() > 1);
        p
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

/// Room a panel keeps for a colorbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarSpace {
    None,
    Right,
    Below,
}

/// Space around the data for axes, title and colorbar (points): left,
/// right, top, bottom.
/// `title` is the title's height in points (0 for none).
pub fn margins(style: &FigStyle, frame: Frame, bar: BarSpace, title: f32) -> [f32; 4] {
    let ticks = if style.ticks_inward {
        style.tick_pad_pt
    } else {
        style.tick_len_pt + style.tick_pad_pt
    };
    let label = style.label_pt * 1.2 + style.label_pad_pt;
    let (mut l, mut r, mut t, mut b) = match frame {
        Frame::Axes => (
            ticks + style.tick_pt * 2.9 + label,
            style.tick_pt * 0.8,
            style.tick_pt * 0.7,
            ticks + style.tick_pt * 1.25 + label,
        ),
        _ => (2.0, 2.0, 2.0, 2.0),
    };
    let bar_ticks = style.tick_len_pt + style.tick_pad_pt;
    match bar {
        BarSpace::Right => r += 4.0 + style.colorbar_pt + bar_ticks + style.tick_pt * 2.9 + label,
        BarSpace::Below => b += 6.0 + style.colorbar_pt + bar_ticks + style.tick_pt * 1.25 + label,
        BarSpace::None => {}
    }
    if title > 0.0 {
        t += title.max(style.title_pt) + style.title_pad_pt + style.title_pt * 0.05;
    }
    if style.letters && !style.letter_inside {
        t = t.max(style.letter_pt * 1.3);
        l = l.max(style.letter_pt * 1.6);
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
    /// A point in cm on the page.
    pub fn cm(&self, x: f32, y: f32) -> Pos2 {
        self.pos(pos2(x, y) * PT_PER_CM)
    }
}

pub const INK: Color32 = Color32::from_rgb(20, 20, 20);

/// Draw text rotated by `angle` (radians) around `pos`, anchored like
/// `Painter::text`. Returns its bounding box (unrotated).
pub fn text_rotated(
    painter: &egui::Painter,
    pos: Pos2,
    anchor: Align2,
    text: &str,
    font: FontId,
    color: Color32,
    angle: f32,
) -> Rect {
    let galley = painter.layout_no_wrap(text.to_string(), font, color);
    let size = galley.size();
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
    Rect::from_min_size(pos + off, size)
}

/// Ticks at multiples of `step` within [lo, hi].
pub fn step_ticks(lo: f64, hi: f64, step: f64) -> Vec<f64> {
    let (lo, hi) = (lo.min(hi), lo.max(hi));
    if step.is_nan() || step <= 0.0 || (hi - lo) / step > 200.0 {
        return vec![];
    }
    let mut v = (lo / step).ceil() * step;
    let mut out = vec![];
    while v <= hi + step * 1e-9 {
        out.push(if v.abs() < step * 1e-9 { 0.0 } else { v });
        v += step;
    }
    out
}

/// What to draw around a panel's frame.
pub struct Axes<'a> {
    pub xt: &'a [(f32, String)],
    pub yt: &'a [(f32, String)],
    pub x_label: &'a str,
    pub y_label: &'a str,
    pub grid: bool,
}

/// Print-style axes around `frame`: ticks, labels and titles.
pub fn draw_axes(painter: &egui::Painter, frame: Rect, style: &FigStyle, z: f32, a: &Axes) {
    let stroke = Stroke::new(style.line_pt * z, INK);
    let tl = style.tick_len_pt * z;
    // Ticks point out (from the frame to `out`) or in.
    let (out, inn) = if style.ticks_inward {
        (0.0, tl)
    } else {
        (tl, 0.0)
    };
    let tick_font = style.font(style.tick_pt * z, false);
    let label_font = style.font(style.label_pt * z, false);
    if a.grid {
        let g = Stroke::new(style.line_pt * 0.5 * z, Color32::from_gray(200));
        for (x, _) in a.xt {
            painter.line_segment([pos2(*x, frame.top()), pos2(*x, frame.bottom())], g);
        }
        for (y, _) in a.yt {
            painter.line_segment([pos2(frame.left(), *y), pos2(frame.right(), *y)], g);
        }
    }
    painter.rect_stroke(frame, 0.0, stroke, egui::StrokeKind::Middle);
    for (x, label) in a.xt {
        painter.line_segment(
            [
                pos2(*x, frame.bottom() - inn),
                pos2(*x, frame.bottom() + out),
            ],
            stroke,
        );
        painter.text(
            pos2(*x, frame.bottom() + out + style.tick_pad_pt * z),
            Align2::CENTER_TOP,
            label,
            tick_font.clone(),
            INK,
        );
    }
    let mut widest: f32 = 0.0;
    for (y, label) in a.yt {
        painter.line_segment(
            [pos2(frame.left() - out, *y), pos2(frame.left() + inn, *y)],
            stroke,
        );
        let r = painter.text(
            pos2(frame.left() - out - style.tick_pad_pt * z, *y),
            Align2::RIGHT_CENTER,
            label,
            tick_font.clone(),
            INK,
        );
        widest = widest.max(r.width());
    }
    if !a.x_label.is_empty() {
        math::draw(
            painter,
            pos2(
                frame.center().x,
                frame.bottom()
                    + out
                    + style.tick_pad_pt * z
                    + style.tick_pt * 1.2 * z
                    + (style.label_pad_pt - 1.0) * z,
            ),
            Align2::CENTER_TOP,
            a.x_label,
            style.font,
            label_font.size,
            false,
            INK,
            0.0,
        );
    }
    if !a.y_label.is_empty() {
        let x = frame.left() - out - style.tick_pad_pt * z - widest - style.label_pad_pt * z;
        math::draw(
            painter,
            pos2(x, frame.center().y),
            Align2::CENTER_BOTTOM,
            a.y_label,
            style.font,
            label_font.size,
            false,
            INK,
            -std::f32::consts::FRAC_PI_2,
        );
    }
}

/// What a colorbar shows.
pub struct BarSpec<'a> {
    pub cm: &'a firstlook_render::Colormap,
    pub reversed: bool,
    pub norm: &'a firstlook_render::Norm,
    pub label: &'a str,
    pub step: Option<f64>,
}

/// Where a colorbar goes beside `along` (right of it, or below it). Below
/// a panel with axes it clears the x tick labels and axis label; below a
/// bare one (projected map, globe, 3-D view) it sits just under the data.
pub fn bar_rect(along: Rect, below: bool, axes: bool, style: &FigStyle, z: f32) -> Rect {
    let w = style.colorbar_pt * z;
    if below {
        let labels = if axes {
            let ticks = if style.ticks_inward {
                style.tick_pad_pt
            } else {
                style.tick_len_pt + style.tick_pad_pt
            };
            ticks + style.tick_pt * 1.25 + style.label_pt * 1.2 + style.label_pad_pt
        } else {
            0.0
        };
        let top = along.bottom() + (labels + 6.0) * z;
        Rect::from_min_size(pos2(along.left(), top), vec2(along.width(), w))
    } else {
        Rect::from_min_size(
            pos2(along.right() + 4.0 * z, along.top()),
            vec2(w, along.height()),
        )
    }
}

/// A colorbar beside `along` (right of it, or below it when `below`);
/// `axes` when `along` has axes drawn around it.
pub fn draw_colorbar(
    painter: &egui::Painter,
    along: Rect,
    below: bool,
    axes: bool,
    style: &FigStyle,
    z: f32,
    spec: &BarSpec,
) {
    let bar = bar_rect(along, below, axes, style, z);
    // The gradient: one quad per step.
    let steps = 128;
    let mut mesh = egui::Mesh::default();
    for k in 0..=steps {
        let t = k as f32 / steps as f32;
        let [r, g, b] = spec.cm.sample(t, spec.reversed);
        let c = Color32::from_rgb(r, g, b);
        let i = mesh.vertices.len() as u32;
        if below {
            let x = bar.left() + t * bar.width();
            mesh.colored_vertex(pos2(x, bar.top()), c);
            mesh.colored_vertex(pos2(x, bar.bottom()), c);
        } else {
            let y = bar.bottom() - t * bar.height();
            mesh.colored_vertex(pos2(bar.left(), y), c);
            mesh.colored_vertex(pos2(bar.right(), y), c);
        }
        if k > 0 {
            mesh.add_triangle(i - 2, i - 1, i);
            mesh.add_triangle(i - 1, i + 1, i);
        }
    }
    painter.add(mesh);
    let stroke = Stroke::new(style.line_pt * z, INK);
    painter.rect_stroke(bar, 0.0, stroke, egui::StrokeKind::Middle);
    let tl = style.tick_len_pt * z;
    let lo = spec.norm.value_at(0.0);
    let hi = spec.norm.value_at(1.0);
    let len = if below { bar.width() } else { bar.height() };
    let ticks = match spec.step {
        Some(s) => step_ticks(lo, hi, s),
        None => crate::ui::axes::nice_ticks(
            lo.min(hi),
            lo.max(hi),
            // At least two ticks, like the axes: a short bar showed only one.
            ((len / (style.tick_pt * z * if below { 5.0 } else { 3.0 })) as usize).max(2),
        ),
    };
    let labels = crate::ui::axes::format_ticks(&ticks);
    let font = style.font(style.tick_pt * z, false);
    let mut widest: f32 = 0.0;
    for (v, l) in ticks.iter().zip(labels) {
        let t = spec.norm.apply(*v) as f32;
        if !(-1e-4..=1.0001).contains(&t) {
            continue;
        }
        if below {
            let x = bar.left() + t * bar.width();
            painter.line_segment([pos2(x, bar.bottom()), pos2(x, bar.bottom() + tl)], stroke);
            painter.text(
                pos2(x, bar.bottom() + tl + style.tick_pad_pt * z),
                Align2::CENTER_TOP,
                l,
                font.clone(),
                INK,
            );
        } else {
            let y = bar.bottom() - t * bar.height();
            painter.line_segment([pos2(bar.right(), y), pos2(bar.right() + tl, y)], stroke);
            let r = painter.text(
                pos2(bar.right() + tl + style.tick_pad_pt * z, y),
                Align2::LEFT_CENTER,
                l,
                font.clone(),
                INK,
            );
            widest = widest.max(r.width());
        }
    }
    if spec.label.is_empty() {
        return;
    }
    // A long label shrinks to the bar's length (down to 60 %).
    let mut size = style.label_pt * z;
    let w = math::measure(painter, spec.label, style.font, size, false).x;
    if w > len && style.shrink_labels {
        size *= (len / w).max(0.6);
    }
    if below {
        math::draw(
            painter,
            pos2(
                bar.center().x,
                bar.bottom()
                    + tl
                    + style.tick_pad_pt * z
                    + style.tick_pt * 1.2 * z
                    + (style.label_pad_pt - 1.0) * z,
            ),
            Align2::CENTER_TOP,
            spec.label,
            style.font,
            size,
            false,
            INK,
            0.0,
        );
    } else {
        math::draw(
            painter,
            pos2(
                bar.right() + tl + (style.tick_pad_pt + style.label_pad_pt) * z + widest,
                bar.center().y,
            ),
            Align2::CENTER_TOP,
            spec.label,
            style.font,
            size,
            false,
            INK,
            -std::f32::consts::FRAC_PI_2,
        );
    }
}

/// An arrow from `a` to `b` (screen), with a filled head.
pub fn draw_arrow(
    painter: &egui::Painter,
    a: Pos2,
    b: Pos2,
    width: f32,
    head: bool,
    color: Color32,
) {
    let d = b - a;
    let len = d.length();
    if len < 0.5 {
        return;
    }
    let dir = d / len;
    let head_len = (width * 5.0).max(3.0).min(len * 0.6);
    let end = if head { b - dir * head_len * 0.8 } else { b };
    painter.line_segment([a, end], Stroke::new(width, color));
    if head {
        let n = vec2(-dir.y, dir.x) * head_len * 0.45;
        let base = b - dir * head_len;
        painter.add(egui::Shape::convex_polygon(
            vec![b, base + n, base - n],
            color,
            Stroke::NONE,
        ));
    }
}

/// Whether two cell places share a cell (insets never do).
fn cells_overlap(a: &Place, b: &Place) -> bool {
    match (*a, *b) {
        (
            Place::Cell {
                row: r0,
                col: c0,
                rows: h0,
                cols: w0,
            },
            Place::Cell {
                row: r1,
                col: c1,
                rows: h1,
                cols: w1,
            },
        ) => r0 < r1 + h1 && r1 < r0 + h0 && c0 < c1 + w1 && c1 < c0 + w0,
        _ => false,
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
        // A new figure is one cell.
        let mut f = Figure::default();
        assert_eq!((f.rows.len(), f.cols.len()), (1, 1));
        assert_eq!(f.free_cell(), (0, 0));
        f.panels.push(Panel::at(1, cell(0, 0, 1, 1)));
        // Full: a row is added and the page grows to keep the cell size.
        let h = f.height_cm;
        assert_eq!(f.free_cell(), (1, 0));
        assert_eq!(f.rows.len(), 2);
        assert!((f.height_cm - 2.0 * h).abs() < 1e-4);
        // With two columns, the free cell beside the first is used first.
        let mut f = Figure {
            cols: vec![1.0, 1.0],
            ..Default::default()
        };
        f.panels.push(Panel::at(1, cell(0, 0, 1, 1)));
        assert_eq!(f.free_cell(), (0, 1));
    }

    #[test]
    fn removing_rows_removes_their_panels() {
        let mut f = Figure {
            rows: vec![1.0, 1.0],
            cols: vec![1.0, 1.0],
            ..Default::default()
        };
        f.panels.push(Panel::at(1, cell(0, 0, 1, 1)));
        f.panels.push(Panel::at(2, cell(1, 0, 1, 1)));
        f.panels.push(Panel::at(3, cell(0, 1, 2, 1)));
        f.panels.push(Panel::at(
            4,
            Place::Inset {
                x: 1.0,
                y: 1.0,
                w: 2.0,
                h: 2.0,
            },
        ));
        f.bars.push(SharedBar {
            panels: vec![0, 1],
            below: false,
            label: None,
        });
        let h = f.height_cm;
        let gone = f.shrink_grid(1, 2);
        assert_eq!(gone.iter().map(|p| p.pane).collect::<Vec<_>>(), vec![2]);
        assert_eq!(f.rows.len(), 1);
        // The page loses the row's height (and its gap), so cells keep their shape.
        let cell_h = (h - 2.0 * f.margin_cm - f.vgap_cm) / 2.0;
        assert!(
            (f.height_cm - (cell_h + 2.0 * f.margin_cm)).abs() < 0.06,
            "{}",
            f.height_cm
        );
        // The rest stay where they were; the spanning panel is cut back,
        // the inset is untouched, and a colorbar left with one panel goes.
        assert_eq!(f.panels.len(), 3);
        assert_eq!(f.panels[0].place, cell(0, 0, 1, 1));
        assert_eq!(f.panels[1].place, cell(0, 1, 1, 1));
        assert!(matches!(f.panels[2].place, Place::Inset { .. }));
        assert!(f.bars.is_empty());
        // Removing a column works the same way.
        let gone = f.shrink_grid(1, 1);
        assert_eq!(gone.iter().map(|p| p.pane).collect::<Vec<_>>(), vec![3]);
    }

    fn cell(row: usize, col: usize, rows: usize, cols: usize) -> Place {
        Place::Cell {
            row,
            col,
            rows,
            cols,
        }
    }

    #[test]
    fn cell_panels_never_overlap() {
        let mut f = Figure {
            cols: vec![1.0, 1.0],
            ..Default::default()
        };
        f.panels.push(Panel::at(1, cell(0, 0, 1, 1)));
        f.panels.push(Panel::at(2, cell(0, 1, 1, 1)));
        // Typed onto the other panel's cell: they trade places.
        f.panels[0].place = cell(0, 1, 1, 1);
        f.settle_cell(0, cell(0, 0, 1, 1));
        assert_eq!(f.panels[1].place, cell(0, 0, 1, 1));
        // Spanning over the other (the spots overlap): refused.
        f.panels[1].place = cell(0, 0, 1, 2);
        f.settle_cell(1, cell(0, 0, 1, 1));
        assert_eq!(f.panels[1].place, cell(0, 0, 1, 1));
        // One column fewer: the panel pushed onto the other gets a new row.
        f.cols.pop();
        f.clamp_places();
        assert_eq!(f.panels[1].place, cell(0, 0, 1, 1));
        assert_eq!(f.panels[0].place, cell(1, 0, 1, 1));
        assert_eq!(f.rows.len(), 2);
    }

    #[test]
    fn letters_follow_reading_order() {
        let mut f = Figure::default();
        f.panels.push(Panel::at(
            1,
            Place::Inset {
                x: 1.0,
                y: 1.0,
                w: 2.0,
                h: 2.0,
            },
        ));
        f.panels.push(Panel::at(
            2,
            Place::Cell {
                row: 0,
                col: 1,
                rows: 1,
                cols: 1,
            },
        ));
        f.panels.push(Panel::at(
            3,
            Place::Cell {
                row: 0,
                col: 0,
                rows: 1,
                cols: 1,
            },
        ));
        assert_eq!(f.reading_order(), vec![2, 1, 0]);
        assert_eq!(LetterFormat::Paren.apply(0), "(a)");
        assert_eq!(LetterFormat::UpperParen.apply(2), "(C)");
        assert_eq!(LetterFormat::Close.apply(1), "b)");
    }

    #[test]
    fn removing_a_panel_keeps_shared_bars_consistent() {
        let mut f = Figure::default();
        for i in 0..3usize {
            f.panels.push(Panel::at(
                i as u64,
                Place::Cell {
                    row: 0,
                    col: i,
                    rows: 1,
                    cols: 1,
                },
            ));
        }
        f.bars.push(SharedBar {
            panels: vec![0, 2],
            ..Default::default()
        });
        f.bars.push(SharedBar {
            panels: vec![1, 2],
            ..Default::default()
        });
        f.remove_panel(0);
        // The first bar is left with one panel and goes; the second shifts.
        assert_eq!(f.bars.len(), 1);
        assert_eq!(f.bars[0].panels, vec![0, 1]);
    }

    #[test]
    fn step_ticks_are_multiples() {
        assert_eq!(step_ticks(-1.0, 31.0, 10.0), vec![0.0, 10.0, 20.0, 30.0]);
        assert_eq!(step_ticks(5.0, 0.0, 2.5), vec![0.0, 2.5, 5.0]);
        assert!(step_ticks(0.0, 1.0, 0.0).is_empty());
        assert!(step_ticks(0.0, 1e6, 1.0).is_empty());
    }
}
