//! The figure editor: the page on screen, the grid, panels and insets,
//! text and arrows, the formatting controls, and the page drawing shared
//! with the export.

use super::{
    Axes, BarSpace, BarSpec, FigArrow, FigText, Figure, FontKind, Frame, INK, Legend, LetterFormat,
    PT_PER_CM, PageMap, Panel, PanelView, Place, SharedBar, draw_arrow, draw_axes, draw_colorbar,
    frame_of, has_colorbar, margins, step_ticks,
};
use crate::panes::{Dash, MarkerKind, Pane, PaneId};
use crate::state::ColorSettings;
use crate::ui::layout::PaneCtx;
use crate::{Action, FirstLookApp};
use egui::{Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};

/// Something on the page other than a panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    Text(usize),
    Arrow(usize),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Drag {
    /// The line between columns k and k + 1, or rows k and k + 1.
    ColEdge(usize),
    RowEdge(usize),
    /// The page's right or bottom edge (its width or height).
    PageRight,
    PageBottom,
    InsetMove(usize),
    InsetSize(usize),
    Text(usize),
    ArrowFrom(usize),
    ArrowTo(usize),
}

/// The editor's state.
#[derive(Default)]
pub struct FigureEditor {
    pub figure: Figure,
    pub selected: Option<usize>,
    pub item: Option<Item>,
    /// Screen points per page point; `None` fits the page in the window.
    pub zoom: Option<f32>,
    drag: Option<Drag>,
}

impl FigureEditor {
    pub fn panel_of(&self, pane: PaneId) -> Option<usize> {
        self.figure.panels.iter().position(|p| p.pane == pane)
    }
}

/// The view a pane shows, per page point (zoom-independent).
fn capture(pane: &Pane, z: f32) -> Option<PanelView> {
    match pane {
        Pane::Map(m) if m.projection.is_none() && !m.auto_fit => {
            let (v, r) = (m.view?, m.last_rect?);
            let _ = z;
            Some(PanelView::Extent {
                center: v.center,
                half: [
                    v.scale[0] * r.width() as f64 / 2.0,
                    v.scale[1] * r.height() as f64 / 2.0,
                ],
            })
        }
        Pane::Map(m) if m.projection.is_some() => m.geo_view.map(|mut v| {
            v.scale *= z as f64;
            PanelView::Geo(v)
        }),
        _ => None,
    }
}

/// Whether two saved views differ only by rounding. Storing the view read
/// back from the map every frame would let it drift by rounding, and the
/// axis ticks at its edges would flicker.
fn same_view(a: Option<PanelView>, b: Option<PanelView>) -> bool {
    let close = |x: f64, y: f64, size: f64| (x - y).abs() <= 1e-6 * size.abs().max(1e-12);
    match (a, b) {
        (
            Some(PanelView::Extent {
                center: c0,
                half: h0,
            }),
            Some(PanelView::Extent {
                center: c1,
                half: h1,
            }),
        ) => (0..2).all(|k| close(c0[k], c1[k], h0[k]) && close(h0[k], h1[k], h0[k])),
        (a, b) => a == b,
    }
}

/// Show a panel's saved view at zoom `z` in `rect`.
fn restore(pane: &mut Pane, view: Option<PanelView>, z: f32, rect: Rect) {
    // Limits typed in the controls win over the saved view (which is then
    // captured from the map after it is drawn).
    if let Pane::Map(m) = pane
        && std::mem::take(&mut m.view_typed)
    {
        m.last_rect = Some(rect);
        return;
    }
    match (pane, view) {
        (Pane::Map(m), Some(PanelView::Grid(mut v))) if m.projection.is_none() => {
            v.scale = [v.scale[0] / z as f64, v.scale[1] / z as f64];
            m.view = Some(v);
            m.target_view = Some(v);
            m.auto_fit = false;
            m.needs_fit = false;
            m.last_rect = Some(rect);
        }
        (Pane::Map(m), Some(PanelView::Extent { center, half })) if m.projection.is_none() => {
            let (w, h) = (rect.width().max(1.0) as f64, rect.height().max(1.0) as f64);
            // The extent fills the rectangle (shaped to it by `data_rect`).
            let scale = if m.lock_aspect {
                let ux = m.coords[m.x_dim].step().abs().max(1e-12);
                let uy = m.coords[m.y_dim].step().abs().max(1e-12);
                let k = (2.0 * half[0] * ux / w).max(2.0 * half[1] * uy / h);
                [k / ux, k / uy]
            } else {
                [2.0 * half[0] / w, 2.0 * half[1] / h]
            };
            let v = crate::state::View { center, scale };
            m.view = Some(v);
            m.target_view = Some(v);
            m.auto_fit = false;
            m.needs_fit = false;
            m.last_rect = Some(rect);
        }
        (Pane::Map(m), Some(PanelView::Geo(mut v))) if m.projection.is_some() => {
            v.scale /= z as f64;
            m.geo_view = Some(v);
            m.geo_target = Some(v);
        }
        _ => {}
    }
}

fn color_of(p: &Pane) -> Option<(&ColorSettings, (f64, f64))> {
    match p {
        Pane::Map(m) => Some((&m.color, m.range)),
        Pane::Mesh(m) => Some((&m.color, m.range)),
        Pane::Scene(s) => Some((&s.color, s.range)),
        _ => None,
    }
}

fn color_mut(p: &mut Pane) -> Option<(&mut ColorSettings, &mut (f64, f64))> {
    match p {
        Pane::Map(m) => Some((&mut m.color, &mut m.range)),
        Pane::Mesh(m) => Some((&mut m.color, &mut m.range)),
        Pane::Scene(s) => Some((&mut s.color, &mut s.range)),
        _ => None,
    }
}

/// The default colorbar label: long name (or name) and units.
pub(crate) fn bar_label(p: &Pane) -> String {
    let var = match p {
        Pane::Map(m) => &m.var,
        Pane::Mesh(m) => &m.var,
        Pane::Scene(s) => &s.var,
        _ => return String::new(),
    };
    let name = var.attr_str("long_name").unwrap_or(&var.name);
    match var.units() {
        Some(u) => format!("{name} [{u}]"),
        None => name.to_string(),
    }
}

fn norm_of(c: &ColorSettings, range: (f64, f64)) -> firstlook_render::Norm {
    firstlook_render::Norm {
        kind: c.norm,
        vmin: range.0,
        vmax: range.1,
        linthresh: c.linthresh,
        levels: c.levels,
    }
}

/// The room each panel keeps for colorbars: its own, or a shared one
/// when it is on the group's right (or bottom) edge.
pub(crate) fn bar_spaces_for(app: &FirstLookApp, fig: &Figure) -> Vec<BarSpace> {
    let mut out = vec![BarSpace::None; fig.panels.len()];
    for (i, p) in fig.panels.iter().enumerate() {
        let colored = app
            .panes
            .get(&p.pane)
            .is_some_and(|e| has_colorbar(&e.pane));
        if fig.bar_of(i).is_none() && p.colorbar && colored {
            out[i] = if p.colorbar_below {
                BarSpace::Below
            } else {
                BarSpace::Right
            };
        }
    }
    for b in &fig.bars {
        let rects: Vec<(usize, Rect)> = b
            .panels
            .iter()
            .filter_map(|&i| fig.panels.get(i).map(|p| (i, fig.panel_rect(p))))
            .collect();
        let edge = if b.below {
            rects.iter().map(|r| r.1.bottom()).fold(f32::MIN, f32::max)
        } else {
            rects.iter().map(|r| r.1.right()).fold(f32::MIN, f32::max)
        };
        for (i, r) in rects {
            let at_edge = if b.below {
                (r.bottom() - edge).abs() < 1.0
            } else {
                (r.right() - edge).abs() < 1.0
            };
            if at_edge {
                out[i] = if b.below {
                    BarSpace::Below
                } else {
                    BarSpace::Right
                };
            }
        }
    }
    out
}

/// The data rectangle of a panel (screen).
fn data_rect(
    painter: &egui::Painter,
    fig: &Figure,
    panel: &Panel,
    pane: &Pane,
    bar: BarSpace,
    map: PageMap,
) -> Rect {
    let prect = map.rect(fig.panel_rect(panel));
    // The title's height, measured (math can make it taller).
    let title = if panel.title.is_empty() {
        0.0
    } else {
        super::math::measure(
            painter,
            &panel.title,
            fig.style.font,
            fig.style.title_pt,
            false,
        )
        .y
    };
    let [mut l, r, t, b] = margins(&fig.style, frame_of(pane), bar, title);
    l += y_tick_room(painter, fig, panel, pane, prect.height() / map.z);
    let rect = Rect::from_min_max(
        prect.min + vec2(l, t) * map.z,
        prect.max - vec2(r, b) * map.z,
    );
    match map_aspect(pane, panel.view) {
        Some(a) => fit_aspect(rect, a),
        None => rect,
    }
}

/// Extra room (points) left of a panel's data for y tick labels wider than
/// the margins allow for (dates on a swapped line plot, long numbers).
/// `height` is the panel's height in points.
fn y_tick_room(
    painter: &egui::Painter,
    fig: &Figure,
    panel: &Panel,
    pane: &Pane,
    height: f32,
) -> f32 {
    let style = &fig.style;
    let font = style.font(style.tick_pt, false);
    let width = |s: String| painter.layout_no_wrap(s, font.clone(), INK).size().x;
    let widest = match pane {
        Pane::Line(lp) => {
            let Some(ax) = &lp.drawn else { return 0.0 };
            let n = (height / (style.tick_pt * 4.5)).clamp(2.0, 9.0) as usize;
            line_ticks(ax, ax.y, n, panel.y_step, ax.swap)
                .into_iter()
                .map(|(_, s)| width(s))
                .fold(0.0, f32::max)
        }
        Pane::Map(m) if m.projection.is_none() && m.coords_loaded => {
            let Some(c) = m.coords.get(m.y_dim).filter(|c| !c.is_empty()) else {
                return 0.0;
            };
            // Labels near the ends of the y coordinate (and its middle).
            [0, c.len() / 2, c.len() - 1]
                .iter()
                .map(|&i| width(crate::ui::axes::format_coord(c, c.value(i), false)))
                .fold(0.0, f32::max)
        }
        _ => 0.0,
    };
    (widest - style.tick_pt * 2.9).max(0.0)
}

/// Width / height of what a map shows: a grid map with a locked aspect,
/// its saved extent or the whole grid; a projected map, a globe or a mesh,
/// the whole map's outline (so the colorbar matches its height). `None`
/// for other panes.
fn map_aspect(pane: &Pane, view: Option<PanelView>) -> Option<f32> {
    if let Pane::Mesh(m) = pane {
        m.geom.as_ref()?;
        let [x0, y0, x1, y1] = m.bounds();
        let a = (x1 - x0) / (y1 - y0).max(1e-30);
        return (a.is_finite() && a > 0.0).then_some(a as f32);
    }
    let Pane::Map(m) = pane else { return None };
    if !m.coords_loaded {
        return None;
    }
    if let Some(p) = m.projection {
        let [x0, y0, x1, y1] = m.geo_bounds(&p);
        let a = (x1 - x0) / (y1 - y0).max(1e-30);
        return (a.is_finite() && a > 0.0).then_some(a as f32);
    }
    if !m.lock_aspect {
        return None;
    }
    let ux = m.coords[m.x_dim].step().abs().max(1e-12);
    let uy = m.coords[m.y_dim].step().abs().max(1e-12);
    let (hx, hy) = match view {
        Some(PanelView::Extent { half, .. }) => (half[0], half[1]),
        _ => {
            let (nx, ny) = m.extent();
            (nx.max(1) as f64 / 2.0, ny.max(1) as f64 / 2.0)
        }
    };
    let a = (hx * ux) / (hy * uy).max(1e-30);
    (a.is_finite() && a > 0.0).then_some(a as f32)
}

/// Resize panel `sel` so its map fills it at the current width: an inset's
/// height changes; for a grid cell, its (last) row does and the page grows or
/// shrinks by the same amount, so the other rows keep their sizes.
fn fit_panel_to_map(app: &mut FirstLookApp, ui: &Ui, sel: usize) {
    let f = &app.figure.figure;
    let Some(panel) = f.panels.get(sel) else {
        return;
    };
    let Some(pane) = app.panes.get(&panel.pane).map(|e| &e.pane) else {
        return;
    };
    let Some(a) = map_aspect(pane, panel.view) else {
        return;
    };
    // The data area without the aspect fitting, in page points (with the
    // room kept for its own or a shared colorbar, as when drawn).
    let bar = bar_spaces_for(app, f)
        .get(sel)
        .copied()
        .unwrap_or(BarSpace::None);
    let prect = f.panel_rect(panel);
    let title = if panel.title.is_empty() {
        0.0
    } else {
        super::math::measure(
            ui.painter(),
            &panel.title,
            f.style.font,
            f.style.title_pt,
            false,
        )
        .y
    };
    let [l, r, t, b] = margins(&f.style, frame_of(pane), bar, title);
    let l = l + y_tick_room(ui.painter(), f, panel, pane, prect.height());
    let (w, h) = (prect.width() - l - r, prect.height() - t - b);
    if w <= 1.0 || h <= 1.0 {
        return;
    }
    // Never shorter than the vertical texts beside the map (the y label and
    // a colorbar label on the right), which would otherwise overflow.
    let info = pane_info(Some(pane));
    let measure =
        |t: &str| super::math::measure(ui.painter(), t, f.style.font, f.style.label_pt, false).x;
    let ylab = panel.y_label.clone().unwrap_or(info.auto_y);
    let mut tallest = measure(&ylab);
    // (A shared bar spans its group, so one panel need not hold its label.)
    if matches!(bar, BarSpace::Right) && f.bar_of(sel).is_none() {
        let bl = panel.colorbar_label.clone().unwrap_or(info.auto_bar);
        tallest = tallest.max(measure(&bl));
    }
    let delta = (w / a).max(tallest + 4.0) - h; // points
    let f = &mut app.figure.figure;
    match f.panels[sel].place {
        Place::Inset { .. } => {
            if let Place::Inset { h, .. } = &mut f.panels[sel].place {
                *h = (((*h + delta / PT_PER_CM) * 100.0).round() / 100.0).max(0.5);
            }
        }
        Place::Cell { row, rows, .. } => {
            let heights: Vec<f32> = (0..f.rows.len())
                .map(|r| f.cell_rect(r, 0, 1, 1).height())
                .collect();
            let last = (row + rows.max(1) - 1).min(heights.len() - 1);
            let mut heights = heights;
            heights[last] = (heights[last] + delta).max(10.0);
            let grown = heights.iter().sum::<f32>()
                - (0..f.rows.len())
                    .map(|r| f.cell_rect(r, 0, 1, 1).height())
                    .sum::<f32>();
            f.height_cm = ((f.height_cm + grown / PT_PER_CM) * 100.0).round() / 100.0;
            f.height_cm = f.height_cm.clamp(2.0, 60.0);
            f.rows = heights;
        }
    }
}

/// The largest rectangle of aspect `a` (width / height) centred in `r`.
fn fit_aspect(r: Rect, a: f32) -> Rect {
    let (w, h) = (r.width(), r.height());
    if w <= 0.0 || h <= 0.0 {
        return r;
    }
    let size = if w / h > a {
        vec2(h * a, h)
    } else {
        vec2(w, w / a)
    };
    Rect::from_center_size(r.center(), size)
}

/// Where things were drawn, for the editor's interaction.
#[derive(Default)]
pub struct PageOut {
    pub panels: Vec<(usize, Rect)>,
    /// Per panel: the frame around its data, and the area its view drew.
    pub frames: Vec<Option<Rect>>,
    pub data: Vec<Option<Rect>>,
    pub texts: Vec<Rect>,
    pub arrows: Vec<(Pos2, Pos2)>,
}

/// Draw the page: white paper, every panel's data, axes, legends and
/// colorbars, shared colorbars, letters, text and arrows. `editing` draws
/// placeholders and keeps panel views in sync with the screen.
pub fn draw_page(app: &mut FirstLookApp, ui: &mut Ui, map: PageMap, editing: bool) -> PageOut {
    sync_shared_colors(app);
    let fig = app.figure.figure.clone();
    let style = &fig.style;
    let z = map.z;
    let page = map.rect(Rect::from_min_size(Pos2::ZERO, fig.page()));
    let painter = ui.painter().with_clip_rect(page.intersect(ui.clip_rect()));
    painter.rect_filled(page, 0.0, Color32::WHITE);
    let spaces = bar_spaces_for(app, &fig);
    let mut out = PageOut::default();
    let mut frames: Vec<Option<Rect>> = vec![None; fig.panels.len()];
    let mut datas: Vec<Option<Rect>> = vec![None; fig.panels.len()];
    let cells =
        (0..fig.panels.len()).filter(|i| matches!(fig.panels[*i].place, Place::Cell { .. }));
    let insets =
        (0..fig.panels.len()).filter(|i| matches!(fig.panels[*i].place, Place::Inset { .. }));
    let order: Vec<usize> = cells.chain(insets).collect();
    let selected_pane = app
        .figure
        .selected
        .and_then(|s| fig.panels.get(s))
        .map(|p| p.pane);
    for i in order {
        let panel = &fig.panels[i];
        let prect = map.rect(fig.panel_rect(panel));
        out.panels.push((i, prect));
        if matches!(panel.place, Place::Inset { .. }) {
            painter.rect_filled(prect, 0.0, Color32::WHITE);
        }
        let FirstLookApp {
            panes,
            store,
            colormaps,
            settings,
            requests,
            actions,
            hover,
            annotations,
            figure,
            ..
        } = app;
        let Some(entry) = panes.get_mut(&panel.pane) else {
            continue;
        };
        let frame = frame_of(&entry.pane);
        if frame == Frame::Empty {
            if editing {
                painter.text(
                    prect.center(),
                    Align2::CENTER_CENTER,
                    "Click a variable in the Data panel\nto show it here",
                    FontId::proportional(11.0),
                    Color32::from_gray(120),
                );
            }
            continue;
        }
        let data = data_rect(&painter, &fig, panel, &entry.pane, spaces[i], map);
        if !data.is_positive() || data.width() < 4.0 || data.height() < 4.0 {
            continue;
        }
        restore(&mut entry.pane, panel.view, z, data);
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(data)
                .layer_id(ui.layer_id()),
        );
        child.set_clip_rect(data.intersect(painter.clip_rect()));
        *child.visuals_mut() = egui::Visuals::light();
        let mut pointer_sink = None;
        let mut pctx = PaneCtx {
            id: panel.pane,
            store,
            colormaps,
            settings,
            requests,
            actions,
            hover,
            picker_open: false,
            focused: editing && selected_pane == Some(panel.pane),
            prefetch_ahead: 1,
            prefetch_behind: 0,
            animated: false,
            looping: false,
            annotations,
            exporting: true,
            print: true,
            // Coastlines 0.55 pt, series 0.9 pt on paper (× the style).
            line_scale: z * 0.55 * style.data_line,
            page_scale: z,
            linked: false,
            time_cursor: None,
            tools: editing && selected_pane == Some(panel.pane),
            pointer: None,
            pointer_out: &mut pointer_sink,
            link_view: false,
        };
        match &mut entry.pane {
            Pane::Map(m) => crate::ui::map_view::show(&mut pctx, m, &mut child),
            Pane::Line(l) => crate::ui::line_view::show(&mut pctx, l, &mut child),
            Pane::Scene(s) => crate::ui::scene_view::show(&mut pctx, s, &mut child),
            Pane::Mesh(me) => crate::ui::mesh_view::show(&mut pctx, me, &mut child),
            Pane::Empty => {}
        }
        if editing {
            let v = capture(&entry.pane, z);
            if let Some(p) = figure.figure.panels.get_mut(i)
                && !same_view(p.view, v)
            {
                p.view = v;
            }
        }
        let deco = painter.with_clip_rect(prect.expand(2.0 * z).intersect(painter.clip_rect()));
        let framed = axes_for(&deco, &entry.pane, panel, data, style, z);
        frames[i] = Some(framed);
        datas[i] = Some(data);
        if !panel.title.is_empty() {
            super::math::draw(
                &deco,
                pos2(framed.center().x, framed.top() - style.title_pad_pt * z),
                Align2::CENTER_BOTTOM,
                &panel.title,
                style.font,
                style.title_pt * z,
                false,
                INK,
                0.0,
            );
        }
        if let Pane::Line(l) = &entry.pane {
            legend(&deco, l, panel.legend, framed, style, z);
        }
        if fig.bar_of(i).is_none()
            && spaces[i] != BarSpace::None
            && let Some((c, range)) = color_of(&entry.pane)
            && let Some(ci) = colormaps.index_of(&c.cmap)
        {
            let label = panel
                .colorbar_label
                .clone()
                .unwrap_or_else(|| bar_label(&entry.pane));
            draw_colorbar(
                &deco,
                framed,
                spaces[i] == BarSpace::Below,
                frame_of(&entry.pane) == Frame::Axes,
                style,
                z,
                &BarSpec {
                    cm: colormaps.get(ci),
                    reversed: c.reversed,
                    norm: &norm_of(c, range),
                    label: &label,
                    step: None,
                },
            );
        }
    }
    // Shared colorbars, along the panels that keep room for them.
    for b in &fig.bars {
        let axes = b.panels.iter().any(|&i| {
            fig.panels
                .get(i)
                .and_then(|p| app.panes.get(&p.pane))
                .is_some_and(|e| frame_of(&e.pane) == Frame::Axes)
        });
        let union = shared_bar_along(b, &frames, &spaces, axes, style, z);
        let lead = b.panels.first().and_then(|&i| fig.panels.get(i));
        let (Some(union), Some(lead)) = (union, lead) else {
            continue;
        };
        let Some(entry) = app.panes.get(&lead.pane) else {
            continue;
        };
        let Some((c, range)) = color_of(&entry.pane) else {
            continue;
        };
        let Some(ci) = app.colormaps.index_of(&c.cmap) else {
            continue;
        };
        let label = b.label.clone().unwrap_or_else(|| bar_label(&entry.pane));
        draw_colorbar(
            &painter,
            union,
            b.below,
            axes,
            style,
            z,
            &BarSpec {
                cm: app.colormaps.get(ci),
                reversed: c.reversed,
                norm: &norm_of(c, range),
                label: &label,
                step: None,
            },
        );
    }
    // Panel letters, in reading order.
    if style.letters {
        for (k, i) in fig.reading_order().into_iter().enumerate() {
            let p = &fig.panels[i];
            let text = style.letter_format.apply(k);
            let font = style.font(style.letter_pt * z, style.letter_bold);
            match (style.letter_inside, frames[i]) {
                (true, Some(f)) => {
                    let pos = f.min + vec2(2.5, 1.5) * z;
                    let galley = painter.layout_no_wrap(text.clone(), font.clone(), INK);
                    let r = Rect::from_min_size(pos, galley.size());
                    // Keep it readable over data.
                    painter.rect_filled(r.expand(0.8 * z), 0.0, Color32::from_white_alpha(200));
                    painter.text(pos, Align2::LEFT_TOP, &text, font, INK);
                }
                _ => {
                    let r = map.rect(fig.panel_rect(p));
                    painter.text(r.min, Align2::LEFT_TOP, &text, font, INK);
                }
            }
        }
    }
    // Free text and arrows, on top.
    for a in &fig.arrows {
        let (p, q) = (map.cm(a.from[0], a.from[1]), map.cm(a.to[0], a.to[1]));
        draw_arrow(&painter, p, q, a.width_pt * z, a.head, a.color);
        out.arrows.push((p, q));
    }
    for t in &fig.texts {
        let r = super::math::draw(
            &painter,
            map.cm(t.x, t.y),
            Align2::LEFT_TOP,
            &t.text,
            style.font,
            t.size_pt * z,
            t.bold,
            t.color,
            -t.angle_deg.to_radians(),
        );
        out.texts.push(r);
    }
    out.frames = frames;
    out.data = datas;
    out
}

/// What a shared colorbar runs along: the frames of its panels on the
/// group's right (or bottom) edge, which keep room for it. A bar on the
/// right beside several rows moves out past the x tick labels that stick
/// out of the frames above it.
pub(crate) fn shared_bar_along(
    b: &SharedBar,
    frames: &[Option<Rect>],
    spaces: &[BarSpace],
    axes: bool,
    style: &super::FigStyle,
    z: f32,
) -> Option<Rect> {
    let frame = |i: usize| frames.get(i).copied().flatten();
    let edge: Vec<Rect> = b
        .panels
        .iter()
        .filter(|&&i| spaces.get(i).is_some_and(|s| *s != BarSpace::None))
        .filter_map(|&i| frame(i))
        .collect();
    let along = if edge.is_empty() {
        b.panels
            .iter()
            .filter_map(|&i| frame(i))
            .reduce(|a, r| a.union(r))?
    } else {
        edge.iter().copied().reduce(|a, r| a.union(r))?
    };
    if !b.below && axes && edge.len() > 1 {
        return Some(along.with_max_x(along.max.x + style.tick_pt * 0.8 * z));
    }
    Some(along)
}

/// Panels sharing a colorbar take the first one's colors and limits.
fn sync_shared_colors(app: &mut FirstLookApp) {
    let bars = app.figure.figure.bars.clone();
    for b in bars {
        let panes: Vec<PaneId> = b
            .panels
            .iter()
            .filter_map(|&i| app.figure.figure.panels.get(i).map(|p| p.pane))
            .collect();
        let Some(lead) = panes.first() else { continue };
        // Until the lead's data has loaded its range is a placeholder.
        let loaded = app.panes.get(lead).is_some_and(|e| match &e.pane {
            Pane::Map(m) => m.stats.is_some(),
            Pane::Mesh(m) => m.stats.is_some(),
            Pane::Scene(s) => s.stats.is_some(),
            _ => false,
        });
        if !loaded {
            continue;
        }
        let Some((c, range)) = app
            .panes
            .get(lead)
            .and_then(|e| color_of(&e.pane))
            .map(|(c, r)| (c.clone(), r))
        else {
            continue;
        };
        for p in &panes[1..] {
            if let Some((oc, or)) = app.panes.get_mut(p).and_then(|e| color_mut(&mut e.pane)) {
                let mut nc = c.clone();
                nc.limits = crate::state::LimitsMode::Manual;
                nc.manual = range;
                if *oc != nc {
                    *oc = nc;
                }
                *or = range;
            }
        }
    }
}

type TickFn<'a> = &'a dyn Fn(f64) -> f32;

/// Ticks of a map axis between source indices `s`: every `step` in data
/// units when given, else chosen.
fn map_ticks(
    coord: &firstlook_core::coords::Coord,
    s: (f64, f64),
    step: Option<f64>,
    n: usize,
    to: TickFn,
) -> Vec<(f32, String)> {
    match step {
        Some(st) if coord.dim.time.is_none() => {
            let (s0, s1) = (s.0.min(s.1), s.0.max(s.1));
            let tol = crate::ui::axes::edge_slack(s0, s1, to);
            let c0 = coord.value_at(s0 - tol - 0.5);
            let c1 = coord.value_at(s1 + tol - 0.5);
            step_ticks(c0, c1, st)
                .into_iter()
                .filter_map(|v| {
                    let i = coord.index_of(v).unwrap_or(v) + 0.5;
                    (i >= s0 - tol && i <= s1 + tol)
                        .then(|| (to(i), crate::ui::axes::format_coord(coord, v, false)))
                })
                .collect()
        }
        _ => crate::ui::axes::axis_ticks(coord, s.0, s.1, n, to),
    }
}

/// A line plot's ticks along one axis (values and labels): dates when it
/// carries the time.
fn line_ticks(
    ax: &crate::panes::LineAxes,
    range: (f64, f64),
    n: usize,
    step: Option<f64>,
    time: bool,
) -> Vec<(f64, String)> {
    let (lo, hi) = (range.0.min(range.1), range.0.max(range.1));
    let vals = match (time.then_some(ax.time.as_ref()).flatten(), step) {
        (Some(t), _) => crate::ui::axes::time_ticks(t, lo, hi, n),
        (None, Some(st)) => step_ticks(lo, hi, st),
        (None, None) => crate::ui::axes::nice_ticks(lo, hi, n),
    };
    let vals: Vec<f64> = vals.into_iter().filter(|v| (lo..=hi).contains(v)).collect();
    let labels: Vec<String> = if time && ax.time.is_some() {
        let st = vals
            .windows(2)
            .map(|w| w[1] - w[0])
            .next()
            .unwrap_or(hi - lo);
        vals.iter()
            .map(|v| crate::ui::line_view::format_x(ax.time.as_ref(), *v, st))
            .collect()
    } else {
        crate::ui::axes::format_ticks(&vals)
    };
    vals.into_iter().zip(labels).collect()
}

/// Axes (or a plain frame) around a panel's data; returns the frame.
fn axes_for(
    painter: &egui::Painter,
    pane: &Pane,
    panel: &Panel,
    data: Rect,
    style: &super::FigStyle,
    z: f32,
) -> Rect {
    let n = |len: f32, per: f32| ((len / z) / (style.tick_pt * per)).clamp(2.0, 9.0) as usize;
    match pane {
        Pane::Map(m) if m.projection.is_none() => {
            let Some(mp) = m.mapping(data) else {
                return data;
            };
            let (nx, ny) = m.extent();
            let ext = Rect::from_two_pos(
                mp.to_screen([0.0, 0.0]),
                mp.to_screen([nx as f64, ny as f64]),
            );
            let vis = ext.intersect(data);
            if !vis.is_positive() {
                return data;
            }
            let ix = (
                mp.to_index(vis.left_center())[0],
                mp.to_index(vis.right_center())[0],
            );
            let iy = (
                mp.to_index(vis.center_top())[1],
                mp.to_index(vis.center_bottom())[1],
            );
            let xc = &m.coords[m.x_dim];
            let yc = &m.coords[m.y_dim];
            let xt = map_ticks(xc, ix, panel.x_step, n(vis.width(), 4.5), &|s| {
                mp.x_to_screen(s)
            });
            let yt = map_ticks(yc, iy, panel.y_step, n(vis.height(), 4.5), &|s| {
                mp.y_to_screen(s)
            });
            let xl = panel.x_label.clone().unwrap_or_else(|| xc.dim.label());
            let yl = panel.y_label.clone().unwrap_or_else(|| yc.dim.label());
            draw_axes(
                painter,
                vis,
                style,
                z,
                &Axes {
                    xt: &xt,
                    yt: &yt,
                    x_label: &xl,
                    y_label: &yl,
                    grid: panel.grid,
                },
            );
            vis
        }
        Pane::Line(l) => {
            let Some(ax) = &l.drawn else {
                return data;
            };
            let sx =
                |x: f64| data.left() + ((x - ax.x.0) / (ax.x.1 - ax.x.0)) as f32 * data.width();
            let sy =
                |y: f64| data.bottom() - ((y - ax.y.0) / (ax.y.1 - ax.y.0)) as f32 * data.height();
            let ticks = |range: (f64, f64), len: f32, per: f32, step: Option<f64>, time: bool| {
                line_ticks(ax, range, n(len, per), step, time)
            };
            let xt: Vec<(f32, String)> = ticks(ax.x, data.width(), 7.0, panel.x_step, !ax.swap)
                .into_iter()
                .map(|(v, l)| (sx(v), l))
                .collect();
            let yt: Vec<(f32, String)> = ticks(ax.y, data.height(), 4.5, panel.y_step, ax.swap)
                .into_iter()
                .map(|(v, l)| (sy(v), l))
                .collect();
            let xl = panel.x_label.clone().unwrap_or_else(|| ax.x_label.clone());
            let ylab = panel.y_label.clone().unwrap_or_else(|| ax.y_label.clone());
            draw_axes(
                painter,
                data,
                style,
                z,
                &Axes {
                    xt: &xt,
                    yt: &yt,
                    x_label: &xl,
                    y_label: &ylab,
                    grid: panel.grid,
                },
            );
            data
        }
        _ => data,
    }
}

/// A line plot's legend inside its frame.
fn legend(
    painter: &egui::Painter,
    l: &crate::panes::LinePane,
    pos: Legend,
    frame: Rect,
    style: &super::FigStyle,
    z: f32,
) {
    if pos == Legend::None {
        return;
    }
    let shown: Vec<&crate::panes::Series> = l.series.iter().filter(|s| s.visible).collect();
    if shown.is_empty() {
        return;
    }
    let font = style.font(style.tick_pt * z, false);
    let fs = font.size;
    // matplotlib's legend spacing is in font sizes: 2 em lines, 0.8 em
    // before the text, 0.4 em border, 0.5 em between rows and from the axes.
    let (row, sample, pad, text_pad, inset) = if style.legend_rounded {
        (fs * 1.45, 2.0 * fs, 0.4 * fs, 0.8 * fs, 0.5 * fs)
    } else {
        (
            style.tick_pt * 1.35 * z,
            14.0 * z,
            3.0 * z,
            3.0 * z,
            4.0 * z,
        )
    };
    let width = shown
        .iter()
        .map(|s| super::math::measure(painter, &s.label, style.font, font.size, false).x)
        .fold(0.0, f32::max)
        + sample
        + 2.0 * pad
        + text_pad;
    let size = vec2(width, row * shown.len() as f32 + pad * 1.2);
    let min = match pos {
        Legend::UpperLeft => frame.min + vec2(inset, inset),
        Legend::LowerLeft => pos2(frame.left() + inset, frame.bottom() - inset - size.y),
        Legend::LowerRight => frame.max - vec2(inset, inset) - size,
        _ => pos2(frame.right() - inset - size.x, frame.top() + inset),
    };
    let r = Rect::from_min_size(min, size);
    if style.legend_rounded {
        // framealpha 0.8, edgecolor 0.8, rounded by 0.2 em, 1 pt edge.
        let round = 0.2 * fs;
        painter.rect_filled(r, round, Color32::from_white_alpha(204));
        painter.rect_stroke(
            r,
            round,
            Stroke::new(1.0 * z, Color32::from_gray(204)),
            egui::StrokeKind::Inside,
        );
    } else {
        painter.rect_filled(r, 0.0, Color32::from_white_alpha(230));
        painter.rect_stroke(
            r,
            0.0,
            Stroke::new(style.line_pt * 0.6 * z, Color32::from_gray(150)),
            egui::StrokeKind::Inside,
        );
    }
    for (k, s) in shown.iter().enumerate() {
        let y = r.top() + pad * 0.6 + row * (k as f32 + 0.5);
        let x0 = r.left() + pad;
        let w = 1.6 * 0.55 * z * style.data_line * s.style.width;
        let (a, b) = (pos2(x0, y), pos2(x0 + sample, y));
        match s.style.dash {
            Dash::Solid => {
                painter.line_segment([a, b], Stroke::new(w, s.color));
            }
            Dash::Dashed => {
                let u = w.max(0.3);
                painter.extend(egui::Shape::dashed_line(
                    &[a, b],
                    Stroke::new(w, s.color),
                    6.6 * u,
                    4.4 * u,
                ));
            }
            Dash::Dotted => {
                let u = w.max(0.5);
                painter.extend(egui::Shape::dotted_line(&[a, b], s.color, 2.0 * u, 0.6 * u));
            }
        }
        // One marker mid-line, as matplotlib's legends show it, sized and
        // shaped like the plot's.
        let n = s.values().map(|v| v.len()).unwrap_or(0);
        let marker = match s.style.marker {
            MarkerKind::Auto if n <= 64 => MarkerKind::Circle,
            MarkerKind::Auto => MarkerKind::None,
            m => m,
        };
        let c = pos2(x0 + sample / 2.0, y);
        let r = 2.5 * 0.55 * z * style.data_line * s.style.width;
        match marker {
            MarkerKind::Circle => {
                painter.circle_filled(c, r, s.color);
            }
            MarkerKind::Square => {
                painter.rect_filled(
                    Rect::from_center_size(c, vec2(1.7 * r, 1.7 * r)),
                    0.0,
                    s.color,
                );
            }
            MarkerKind::Triangle => {
                painter.add(egui::Shape::convex_polygon(
                    vec![
                        c + vec2(0.0, -1.15 * r),
                        c + vec2(r, 0.7 * r),
                        c + vec2(-r, 0.7 * r),
                    ],
                    s.color,
                    Stroke::NONE,
                ));
            }
            _ => {}
        }
        super::math::draw(
            painter,
            pos2(x0 + sample + text_pad, y),
            Align2::LEFT_CENTER,
            &s.label,
            style.font,
            font.size,
            false,
            INK,
            0.0,
        );
    }
}

/// The central area in Figure mode.
pub fn show(app: &mut FirstLookApp, ui: &mut Ui) {
    super::tabs::strip(app, ui);
    toolbar(app, ui);
    let avail = ui.available_rect_before_wrap();
    let page = app.figure.figure.page();
    let fit = ((avail.width() - 48.0) / page.x)
        .min((avail.height() - 48.0) / page.y)
        .max(0.05);
    let z = app.figure.zoom.unwrap_or(fit);
    let size = page * z + vec2(48.0, 48.0);
    egui::ScrollArea::both()
        .id_salt("figure_page")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let (outer, _) =
                ui.allocate_exact_size(size.max(avail.size() - vec2(16.0, 16.0)), Sense::hover());
            let origin = pos2(
                outer.center().x - page.x * z / 2.0,
                outer.top() + 24.0 + (outer.height() - 48.0 - page.y * z).max(0.0) / 2.0,
            );
            let map = PageMap { origin, z };
            let page_rect = map.rect(Rect::from_min_size(Pos2::ZERO, page));
            ui.painter().rect_filled(
                page_rect.translate(vec2(2.0, 3.0)),
                0.0,
                Color32::from_black_alpha(60),
            );
            let drawn = draw_page(app, ui, map, true);
            // Resize handles first, so the selected panel's grips (added
            // later, so on top) win where they overlap a grid line.
            layout_handles(app, ui, map);
            interact(app, ui, map, &drawn);
            grid_overlay(app, ui, map);
        });
}

/// Click to select; empty cells; dragging insets, text and arrows.
fn interact(app: &mut FirstLookApp, ui: &mut Ui, map: PageMap, drawn: &PageOut) {
    let accent = crate::theme::ACCENT;
    let fig = &app.figure.figure;
    // Empty grid cells: click to add a panel there.
    let mut add = None;
    for r in 0..fig.rows.len() {
        for c in 0..fig.cols.len() {
            if fig.covered(r, c).is_some() {
                continue;
            }
            let rect = map.rect(fig.cell_rect(r, c, 1, 1));
            let resp = ui.interact(rect, ui.scope_id().with(("fig_cell", r, c)), Sense::click());
            ui.painter().rect_stroke(
                rect,
                2.0,
                Stroke::new(
                    1.0,
                    Color32::from_gray(if resp.hovered() { 120 } else { 190 }),
                ),
                egui::StrokeKind::Inside,
            );
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                "+ Click to add a panel here,\nor send a pane from View mode",
                FontId::proportional(11.0),
                Color32::from_gray(140),
            );
            if resp.clicked() {
                add = Some((r, c));
            }
        }
    }
    if let Some((r, c)) = add {
        let id = app.add_figure_pane(Pane::Empty);
        app.figure.figure.panels.push(Panel::at(
            id,
            Place::Cell {
                row: r,
                col: c,
                rows: 1,
                cols: 1,
            },
        ));
        select(app, app.figure.figure.panels.len() - 1);
    }
    // A press selects what is on top: arrows, text, insets, cells.
    let ptr = ui.input(|i| i.pointer.interact_pos());
    let pressed = ui.input(|i| i.pointer.primary_pressed());
    // The selected inset's strip and corner stick out over other panels;
    // a press on them drags the inset instead of selecting what is below.
    let grips = app
        .figure
        .selected
        .and_then(|s| drawn.panels.iter().find(|(i, _)| *i == s))
        .map(|(_, r)| inset_grips(*r));
    let on_handle = ptr.is_some_and(|p| {
        handle_list(&app.figure.figure)
            .iter()
            .any(|(_, a, b, _, v)| handle_hit(map, *a, *b, *v).contains(p))
            || grips.is_some_and(|(strip, corner)| strip.contains(p) || corner.contains(p))
    });
    if pressed
        && !on_handle
        && let Some(p) = ptr
    {
        let near_arrow = drawn
            .arrows
            .iter()
            .position(|(a, b)| seg_dist(p, *a, *b) < 5.0);
        let on_text = drawn.texts.iter().position(|r| r.expand(2.0).contains(p));
        let on_panel = drawn
            .panels
            .iter()
            .rev()
            .find(|(_, r)| r.contains(p))
            .map(|(i, _)| *i);
        if let Some(a) = near_arrow {
            app.figure.item = Some(Item::Arrow(a));
            app.figure.selected = None;
        } else if let Some(t) = on_text {
            app.figure.item = Some(Item::Text(t));
            app.figure.selected = None;
        } else if let Some(i) = on_panel {
            select(app, i);
        }
    }
    // Handles for the selected text or arrow.
    match app.figure.item {
        Some(Item::Text(t)) if t < drawn.texts.len() => {
            let r = drawn.texts[t];
            ui.painter().rect_stroke(
                r.expand(2.0),
                2.0,
                Stroke::new(1.2, accent),
                egui::StrokeKind::Outside,
            );
            let resp = ui.interact(
                r.expand(2.0),
                ui.scope_id().with(("fig_text", t)),
                Sense::drag(),
            );
            drag(app, &resp, Drag::Text(t), map);
        }
        Some(Item::Arrow(a)) if a < drawn.arrows.len() => {
            let (p, q) = drawn.arrows[a];
            for (k, (pt, d)) in [(p, Drag::ArrowFrom(a)), (q, Drag::ArrowTo(a))]
                .into_iter()
                .enumerate()
            {
                ui.painter().circle_filled(pt, 4.0, accent);
                let h = Rect::from_center_size(pt, vec2(12.0, 12.0));
                let resp = ui.interact(h, ui.scope_id().with(("fig_arrow", a, k)), Sense::drag());
                drag(app, &resp, d, map);
            }
        }
        _ => {}
    }
    // The selected panel: outline, and handles for insets.
    let Some(sel) = app.figure.selected else {
        return;
    };
    let Some((_, rect)) = drawn.panels.iter().find(|(i, _)| *i == sel).copied() else {
        return;
    };
    ui.painter().rect_stroke(
        rect.expand(2.0),
        2.0,
        Stroke::new(1.5, accent),
        egui::StrokeKind::Outside,
    );
    if let Some(Place::Cell { .. }) = app.figure.figure.panels.get(sel).map(|p| p.place) {
        move_cell(app, ui, map, sel, rect);
    }
    if let Some(Place::Inset { .. }) = app.figure.figure.panels.get(sel).map(|p| p.place) {
        let (strip, corner) = inset_grips(rect);
        ui.painter()
            .rect_filled(strip, 2.0, accent.gamma_multiply(0.7));
        ui.painter().text(
            strip.center(),
            Align2::CENTER_CENTER,
            "drag to move",
            FontId::proportional(9.0),
            Color32::WHITE,
        );
        ui.painter().rect_filled(corner, 2.0, accent);
        let mv = ui.interact(
            strip,
            ui.scope_id().with(("inset_move", sel)),
            Sense::drag(),
        );
        let rs = ui.interact(
            corner,
            ui.scope_id().with(("inset_size", sel)),
            Sense::drag(),
        );
        drag(app, &mv, Drag::InsetMove(sel), map);
        drag(app, &rs, Drag::InsetSize(sel), map);
    }
}

/// The selected grid panel's "drag to move" strip: dropped on another
/// panel the two trade places; dropped on an empty cell it moves there.
fn move_cell(app: &mut FirstLookApp, ui: &mut Ui, map: PageMap, sel: usize, rect: Rect) {
    let accent = crate::theme::ACCENT;
    let strip = cell_grip(rect);
    let resp = ui
        .interact(strip, ui.scope_id().with(("cell_move", sel)), Sense::drag())
        .on_hover_text("Drag onto another panel to swap them, or onto an empty cell to move there");
    ui.painter().rect_filled(
        strip,
        strip.height() / 2.0,
        accent.gamma_multiply(if resp.hovered() || resp.dragged() {
            1.0
        } else {
            0.85
        }),
    );
    ui.painter().text(
        strip.center(),
        Align2::CENTER_CENTER,
        "drag to move",
        FontId::proportional(11.0),
        Color32::WHITE,
    );
    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
    }
    // The cell under the pointer.
    let f = &app.figure.figure;
    let target = ui.input(|i| i.pointer.interact_pos()).and_then(|p| {
        (0..f.rows.len())
            .flat_map(|r| (0..f.cols.len()).map(move |c| (r, c)))
            .find(|&(r, c)| map.rect(f.cell_rect(r, c, 1, 1)).contains(p))
    });
    if resp.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        // Where it would go: the panel there (it swaps) or the empty cell.
        if let Some((r, c)) = target {
            let to = match f.covered(r, c) {
                Some(j) => map.rect(f.panel_rect(&f.panels[j])),
                None => map.rect(f.cell_rect(r, c, 1, 1)),
            };
            ui.painter()
                .rect_filled(to, 2.0, accent.gamma_multiply(0.18));
            ui.painter()
                .rect_stroke(to, 2.0, Stroke::new(2.0, accent), egui::StrokeKind::Inside);
        }
        if let Some(p) = ui.input(|i| i.pointer.interact_pos()) {
            ui.painter().rect_stroke(
                Rect::from_center_size(p, rect.size() * 0.35),
                2.0,
                Stroke::new(1.5, accent.gamma_multiply(0.8)),
                egui::StrokeKind::Middle,
            );
        }
    }
    if resp.drag_stopped()
        && let Some((r, c)) = target
    {
        let f = &mut app.figure.figure;
        let old = f.panels[sel].place;
        let Place::Cell { rows, cols, .. } = old else {
            return;
        };
        // Onto another panel: take its cell (its top-left); keep the span
        // where it fits.
        let (r, c) = match f.covered(r, c) {
            Some(j) if j != sel => match f.panels[j].place {
                Place::Cell { row, col, .. } => (row, col),
                _ => (r, c),
            },
            Some(_) => return,
            None => (r, c),
        };
        f.panels[sel].place = Place::Cell {
            row: r,
            col: c,
            rows: rows.min(f.rows.len() - r),
            cols: cols.min(f.cols.len() - c),
        };
        f.settle_cell(sel, old);
    }
}

/// A grid panel's move grip: a pill inside the top of the panel, clear of
/// the row and column lines in the gaps around it.
fn cell_grip(rect: Rect) -> Rect {
    let w = 110.0_f32.min(rect.width() - 8.0).max(24.0);
    Rect::from_center_size(pos2(rect.center().x, rect.top() + 14.0), vec2(w, 20.0))
}

/// An inset's move strip (above it) and resize corner, on screen.
fn inset_grips(rect: Rect) -> (Rect, Rect) {
    (
        Rect::from_min_size(rect.min - vec2(0.0, 14.0), vec2(rect.width(), 12.0)),
        Rect::from_center_size(rect.max, vec2(12.0, 12.0)),
    )
}

fn seg_dist(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let t = ((p - a).dot(ab) / ab.length_sq().max(1e-6)).clamp(0.0, 1.0);
    (a + ab * t - p).length()
}

/// Apply a drag on a handle (deltas in cm).
fn drag(app: &mut FirstLookApp, resp: &egui::Response, what: Drag, map: PageMap) {
    if resp.drag_started() {
        app.figure.drag = Some(what);
    }
    if resp.dragged() && app.figure.drag == Some(what) {
        let d = resp.drag_delta() / map.z / PT_PER_CM;
        let f = &mut app.figure.figure;
        match what {
            Drag::ColEdge(k) | Drag::RowEdge(k) => {
                let col = matches!(what, Drag::ColEdge(_));
                let page = f.page();
                let m = f.margin_cm * PT_PER_CM;
                let (n, gap, length, moved) = if col {
                    (f.cols.len(), f.hgap_cm, page.x, d.x)
                } else {
                    (f.rows.len(), f.vgap_cm, page.y, d.y)
                };
                let free = (length - 2.0 * m - gap * PT_PER_CM * (n as f32 - 1.0)).max(1.0);
                let sizes = if col { &mut f.cols } else { &mut f.rows };
                if k + 1 < sizes.len() {
                    let sum: f32 = sizes.iter().map(|v| v.max(0.01)).sum();
                    let shift = moved * PT_PER_CM / free * sum;
                    let min = 0.05 * sum;
                    let pair = sizes[k] + sizes[k + 1];
                    let a = (sizes[k] + shift).clamp(min, pair - min);
                    sizes[k] = a;
                    sizes[k + 1] = pair - a;
                }
            }
            Drag::PageRight => f.width_cm = (f.width_cm + d.x).clamp(2.0, 60.0),
            Drag::PageBottom => f.height_cm = (f.height_cm + d.y).clamp(2.0, 60.0),
            Drag::InsetMove(i) | Drag::InsetSize(i) => {
                if let Some(Place::Inset { x, y, w, h }) = f.panels.get_mut(i).map(|p| &mut p.place)
                {
                    if matches!(what, Drag::InsetSize(_)) {
                        *w = (*w + d.x).max(0.5);
                        *h = (*h + d.y).max(0.5);
                    } else {
                        *x += d.x;
                        *y += d.y;
                    }
                }
            }
            Drag::Text(t) => {
                if let Some(t) = f.texts.get_mut(t) {
                    t.x += d.x;
                    t.y += d.y;
                }
            }
            Drag::ArrowFrom(a) | Drag::ArrowTo(a) => {
                if let Some(arrow) = f.arrows.get_mut(a) {
                    let p = if matches!(what, Drag::ArrowFrom(_)) {
                        &mut arrow.from
                    } else {
                        &mut arrow.to
                    };
                    p[0] += d.x;
                    p[1] += d.y;
                }
            }
        }
    }
    if resp.drag_stopped() {
        app.figure.drag = None;
    }
}

/// Draggable lines between grid columns and rows, and the page's right and
/// bottom edges: highlighted with arrows on hover, together with the panels
/// they resize.
/// The layout handles: (handle, line from, line to (page points), cells it
/// resizes, vertical line?).
type Handle = (Drag, Pos2, Pos2, Vec<Rect>, bool);

fn handle_list(f: &Figure) -> Vec<Handle> {
    let page = f.page();
    let m = f.margin_cm * PT_PER_CM;
    let (nc, nr) = (f.cols.len(), f.rows.len());
    let mut handles: Vec<Handle> = Vec::new();
    for k in 0..nc.saturating_sub(1) {
        let a = f.cell_rect(0, k, nr.max(1), 1);
        let b = f.cell_rect(0, k + 1, nr.max(1), 1);
        let x = (a.right() + b.left()) / 2.0;
        handles.push((
            Drag::ColEdge(k),
            pos2(x, m),
            pos2(x, page.y - m),
            vec![a, b],
            true,
        ));
    }
    for k in 0..nr.saturating_sub(1) {
        let a = f.cell_rect(k, 0, 1, nc.max(1));
        let b = f.cell_rect(k + 1, 0, 1, nc.max(1));
        let y = (a.bottom() + b.top()) / 2.0;
        handles.push((
            Drag::RowEdge(k),
            pos2(m, y),
            pos2(page.x - m, y),
            vec![a, b],
            false,
        ));
    }
    let whole = Rect::from_min_size(Pos2::ZERO, page);
    handles.push((
        Drag::PageRight,
        pos2(page.x, 0.0),
        pos2(page.x, page.y),
        vec![whole],
        true,
    ));
    handles.push((
        Drag::PageBottom,
        pos2(0.0, page.y),
        pos2(page.x, page.y),
        vec![whole],
        false,
    ));
    handles
}

/// A handle's hit area on screen.
fn handle_hit(map: PageMap, a: Pos2, b: Pos2, vertical: bool) -> Rect {
    Rect::from_two_pos(map.pos(a), map.pos(b)).expand2(if vertical {
        vec2(5.0, 0.0)
    } else {
        vec2(0.0, 5.0)
    })
}

fn layout_handles(app: &mut FirstLookApp, ui: &mut Ui, map: PageMap) {
    let accent = crate::theme::ACCENT;
    let handles = handle_list(&app.figure.figure);
    for (what, a, b, cells, vertical) in handles {
        let (sa, sb) = (map.pos(a), map.pos(b));
        let hit = handle_hit(map, a, b, vertical);
        let id = ui
            .scope_id()
            .with(("fig_layout_handle", format!("{what:?}")));
        let resp = ui.interact(hit, id, Sense::drag());
        let active = resp.hovered() || resp.dragged();
        if active {
            ui.ctx().set_cursor_icon(if vertical {
                egui::CursorIcon::ResizeHorizontal
            } else {
                egui::CursorIcon::ResizeVertical
            });
            for c in &cells {
                let r = map.rect(*c);
                ui.painter()
                    .rect_filled(r, 0.0, accent.gamma_multiply(0.08));
                ui.painter().rect_stroke(
                    r,
                    0.0,
                    Stroke::new(1.0, accent.gamma_multiply(0.6)),
                    egui::StrokeKind::Inside,
                );
            }
            ui.painter()
                .line_segment([sa, sb], Stroke::new(2.0, accent));
            let mid = sa + (sb - sa) / 2.0;
            ui.painter().circle_filled(mid, 9.0, accent);
            ui.painter().text(
                mid,
                Align2::CENTER_CENTER,
                if vertical { "↔" } else { "↕" },
                FontId::proportional(12.0),
                Color32::WHITE,
            );
            let tip = match what {
                Drag::PageRight => "Drag to change the page width",
                Drag::PageBottom => "Drag to change the page height",
                Drag::ColEdge(_) => "Drag to resize these columns",
                _ => "Drag to resize these rows",
            };
            resp.clone().on_hover_text(tip);
        }
        drag(app, &resp, what, map);
    }
}

/// Thin guides for the grid while editing.
fn grid_overlay(app: &FirstLookApp, ui: &Ui, map: PageMap) {
    let fig = &app.figure.figure;
    let stroke = Stroke::new(0.5, Color32::from_rgba_unmultiplied(70, 130, 220, 70));
    for r in 0..fig.rows.len() {
        for c in 0..fig.cols.len() {
            ui.painter().rect_stroke(
                map.rect(fig.cell_rect(r, c, 1, 1)),
                0.0,
                stroke,
                egui::StrokeKind::Middle,
            );
        }
    }
}

pub fn select(app: &mut FirstLookApp, i: usize) {
    app.figure.selected = Some(i);
    app.figure.item = None;
    if let Some(p) = app.figure.figure.panels.get(i) {
        app.actions.push(Action::Focus(p.pane));
    }
}

/// The bar above the page: page size, grid, add, zoom, export.
fn toolbar(app: &mut FirstLookApp, ui: &mut Ui) {
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        let f = &mut app.figure.figure;
        ui.add_space(6.0);
        ui.label("Width");
        egui::ComboBox::from_id_salt("fig_width")
            .selected_text(format!("{:.1} cm", f.width_cm))
            .show_ui(ui, |ui| {
                for (name, w) in super::PRESETS {
                    if ui
                        .selectable_label((f.width_cm - w).abs() < 0.01, name)
                        .clicked()
                    {
                        let ratio = f.height_cm / f.width_cm;
                        f.width_cm = w;
                        f.height_cm = (w * ratio * 10.0).round() / 10.0;
                    }
                }
            });
        ui.add(
            egui::DragValue::new(&mut f.width_cm)
                .range(2.0..=60.0)
                .speed(0.05)
                .suffix(" cm"),
        );
        ui.label("×");
        ui.add(
            egui::DragValue::new(&mut f.height_cm)
                .range(2.0..=60.0)
                .speed(0.05)
                .suffix(" cm"),
        )
        .on_hover_text("Page height");
        ui.separator();
        let mut nr = f.rows.len();
        let mut nc = f.cols.len();
        ui.label("Grid");
        ui.add(egui::DragValue::new(&mut nr).range(1..=8).suffix(" rows"));
        ui.add(egui::DragValue::new(&mut nc).range(1..=8).suffix(" cols"));
        if nr != f.rows.len() || nc != f.cols.len() {
            // Panels in removed rows or columns go (undo brings them back).
            let gone = f.shrink_grid(nr, nc);
            if !gone.is_empty() {
                // Indices after removed panels shifted.
                app.figure.selected = None;
            }
            for p in gone {
                if let Some(e) = app.panes.remove(&p.pane) {
                    crate::cancel_pane(&e.pane);
                }
            }
        }
        ui.label("Gaps");
        ui.add(
            egui::DragValue::new(&mut f.hgap_cm)
                .range(0.0..=5.0)
                .speed(0.02)
                .suffix(" cm"),
        )
        .on_hover_text("Between columns");
        ui.add(
            egui::DragValue::new(&mut f.vgap_cm)
                .range(0.0..=5.0)
                .speed(0.02)
                .suffix(" cm"),
        )
        .on_hover_text("Between rows");
        ui.label("Margin");
        ui.add(
            egui::DragValue::new(&mut f.margin_cm)
                .range(0.0..=5.0)
                .speed(0.02)
                .suffix(" cm"),
        );
        ui.separator();
        if ui
            .button("+ Inset")
            .on_hover_text("A panel on top of the others, placed freely")
            .clicked()
        {
            let id = app.add_figure_pane(Pane::Empty);
            let f = &mut app.figure.figure;
            let (w, h) = (f.width_cm * 0.3, f.height_cm * 0.35);
            f.panels.push(Panel::at(
                id,
                Place::Inset {
                    x: f.width_cm - w - 1.0,
                    y: 0.8,
                    w,
                    h,
                },
            ));
            let n = app.figure.figure.panels.len() - 1;
            select(app, n);
        }
        if ui.button("+ Text").clicked() {
            let f = &mut app.figure.figure;
            f.texts.push(FigText {
                x: f.width_cm / 2.0,
                y: f.height_cm / 2.0,
                ..Default::default()
            });
            app.figure.item = Some(Item::Text(app.figure.figure.texts.len() - 1));
            app.figure.selected = None;
        }
        if ui.button("+ Arrow").clicked() {
            let f = &mut app.figure.figure;
            let (cx, cy) = (f.width_cm / 2.0, f.height_cm / 2.0);
            f.arrows.push(FigArrow {
                from: [cx - 1.0, cy - 0.5],
                to: [cx, cy],
                ..Default::default()
            });
            app.figure.item = Some(Item::Arrow(app.figure.figure.arrows.len() - 1));
            app.figure.selected = None;
        }
        ui.separator();
        if ui
            .selectable_label(app.figure.zoom.is_none(), "Fit")
            .clicked()
        {
            app.figure.zoom = None;
        }
        if ui
            .selectable_label(app.figure.zoom == Some(1.0), "100 %")
            .on_hover_text("1 page point = 1 screen point")
            .clicked()
        {
            app.figure.zoom = Some(1.0);
        }
    });
    ui.add_space(2.0);
}

/// Shown over every field that takes figure text.
pub const MATH_HINT: &str = "Math goes between dollar signs, as in matplotlib: e.g. SST anomaly [$^\\circ$C], $\\partial T/\\partial x$ [K m$^{-1}$], $\\frac{a}{b}$, $\\sqrt{x}$, $\\bar{u}$, Greek ($\\alpha$, $\\Delta$), $\\mathrm{hPa}$. Type \\$ for a dollar sign.";

/// An optional label: a text field that is "automatic" when empty.
fn label_field(ui: &mut Ui, name: &str, value: &mut Option<String>, auto: &str) {
    ui.label(name);
    let mut text = value.clone().unwrap_or_default();
    let r = ui
        .add(
            egui::TextEdit::singleline(&mut text)
                .hint_text(auto)
                .desired_width(170.0),
        )
        .on_hover_text(MATH_HINT);
    if r.changed() {
        *value = if text.is_empty() { None } else { Some(text) };
    }
    ui.end_row();
}

/// An optional number with an on/off box ("auto" when off).
fn opt_value(ui: &mut Ui, name: &str, value: &mut Option<f64>, default: f64) {
    ui.label(name);
    ui.horizontal(|ui| {
        let mut on = value.is_some();
        if ui.checkbox(&mut on, "").changed() {
            *value = on.then_some(default);
        }
        match value {
            Some(v) => {
                let speed = (v.abs() * 0.01).max(1e-6);
                ui.add(egui::DragValue::new(v).speed(speed));
            }
            None => {
                ui.label(RichText::new("auto").weak());
            }
        }
    });
    ui.end_row();
}

/// The right panel in Figure mode: the selected text or arrow, or the
/// selected panel (placement, labels, axes, colorbar, legend, series),
/// and the figure's style.
pub fn panel_controls(app: &mut FirstLookApp, ui: &mut Ui) {
    if let Some(item) = app.figure.item {
        item_controls(app, ui, item);
        ui.separator();
    }
    if let Some(sel) = app.figure.selected
        && sel < app.figure.figure.panels.len()
    {
        panel_section(app, ui, sel);
    } else if app.figure.item.is_none() {
        ui.label(RichText::new("Click a panel, text or arrow on the page to edit it.").weak());
    }
    egui::CollapsingHeader::new(RichText::new("Figure style").strong())
        .id_salt("fig_style")
        .default_open(app.figure.selected.is_none() && app.figure.item.is_none())
        .show(ui, |ui| {
            presets(app, ui);
            style_section(&mut app.figure.figure.style, ui)
        });
    ui.separator();
}

fn item_controls(app: &mut FirstLookApp, ui: &mut Ui, item: Item) {
    let f = &mut app.figure.figure;
    let delete;
    match item {
        Item::Text(i) => {
            let Some(t) = f.texts.get_mut(i) else { return };
            ui.label(RichText::new("Text").strong());
            ui.add(
                egui::TextEdit::multiline(&mut t.text)
                    .desired_rows(2)
                    .desired_width(f32::INFINITY),
            )
            .on_hover_text(MATH_HINT);
            egui::Grid::new("fig_text").num_columns(2).show(ui, |ui| {
                ui.label("Size");
                ui.add(
                    egui::DragValue::new(&mut t.size_pt)
                        .range(4.0..=72.0)
                        .speed(0.1)
                        .suffix(" pt"),
                );
                ui.end_row();
                ui.label("Bold");
                ui.checkbox(&mut t.bold, "");
                ui.end_row();
                ui.label("Color");
                ui.color_edit_button_srgba(&mut t.color);
                ui.end_row();
                ui.label("Angle");
                ui.add(
                    egui::DragValue::new(&mut t.angle_deg)
                        .range(-180.0..=180.0)
                        .suffix("°"),
                );
                ui.end_row();
                ui.label("Position");
                ui.horizontal(|ui| {
                    ui.add(egui::DragValue::new(&mut t.x).speed(0.02).suffix(" cm"));
                    ui.add(egui::DragValue::new(&mut t.y).speed(0.02).suffix(" cm"));
                });
                ui.end_row();
            });
            ui.label(
                RichText::new("Drag it on the page to move it.")
                    .weak()
                    .small(),
            );
            delete = ui.button("Delete text").clicked();
            if delete {
                f.texts.remove(i);
            }
        }
        Item::Arrow(i) => {
            let Some(a) = f.arrows.get_mut(i) else { return };
            ui.label(RichText::new("Arrow").strong());
            egui::Grid::new("fig_arrow").num_columns(2).show(ui, |ui| {
                ui.label("Width");
                ui.add(
                    egui::DragValue::new(&mut a.width_pt)
                        .range(0.1..=10.0)
                        .speed(0.02)
                        .suffix(" pt"),
                );
                ui.end_row();
                ui.label("Head");
                ui.checkbox(&mut a.head, "");
                ui.end_row();
                ui.label("Color");
                ui.color_edit_button_srgba(&mut a.color);
                ui.end_row();
            });
            ui.label(RichText::new("Drag its ends on the page.").weak().small());
            delete = ui.button("Delete arrow").clicked();
            if delete {
                f.arrows.remove(i);
            }
        }
    }
    if delete {
        app.figure.item = None;
    }
}

/// Apply a built-in or saved style; save the current one under a name.
fn presets(app: &mut FirstLookApp, ui: &mut Ui) {
    let id = ui.make_persistent_id("fig_preset_name");
    let mut name: String = ui.data_mut(|d| d.get_temp(id).unwrap_or_default());
    let mut apply = None;
    let mut delete = None;
    ui.horizontal(|ui| {
        ui.label("Preset");
        egui::ComboBox::from_id_salt("fig_presets")
            .selected_text("Apply…")
            .width(160.0)
            .show_ui(ui, |ui| {
                for (n, s) in super::FigStyle::presets() {
                    if ui.selectable_label(false, n).clicked() {
                        apply = Some(s);
                    }
                }
                if !app.settings.figure_styles.is_empty() {
                    ui.separator();
                }
                for (k, (n, s)) in app.settings.figure_styles.iter().enumerate() {
                    ui.horizontal(|ui| {
                        if ui.selectable_label(false, n).clicked() {
                            apply = Some(s.clone());
                        }
                        if ui
                            .small_button("×")
                            .on_hover_text("Delete this preset")
                            .clicked()
                        {
                            delete = Some(k);
                        }
                    });
                }
            });
    });
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut name)
                .hint_text("name")
                .desired_width(120.0),
        );
        let ok = !name.trim().is_empty();
        if ui
            .add_enabled(ok, egui::Button::new("Save as preset"))
            .on_hover_text("Keep this style (fonts, sizes, lines, letters) for other figures")
            .clicked()
        {
            let n = name.trim().to_string();
            app.settings.figure_styles.retain(|(k, _)| *k != n);
            app.settings
                .figure_styles
                .push((n, app.figure.figure.style.clone()));
            name.clear();
        }
    });
    ui.data_mut(|d| d.insert_temp(id, name));
    if let Some(s) = apply {
        app.figure.figure.style = s;
    }
    if let Some(k) = delete {
        app.settings.figure_styles.remove(k);
    }
}

fn style_section(s: &mut super::FigStyle, ui: &mut Ui) {
    egui::Grid::new("fig_style_grid")
        .num_columns(2)
        .show(ui, |ui| {
            ui.label("Font");
            ui.horizontal(|ui| {
                egui::ComboBox::from_id_salt("fig_font")
                    .selected_text(s.font.label())
                    .show_ui(ui, |ui| {
                        for k in FontKind::ALL {
                            ui.selectable_value(&mut s.font, k, k.label());
                        }
                    });
            });
            ui.end_row();
            let size = |ui: &mut Ui, name: &str, v: &mut f32| {
                ui.label(name);
                ui.add(
                    egui::DragValue::new(v)
                        .range(3.0..=30.0)
                        .speed(0.1)
                        .suffix(" pt"),
                );
                ui.end_row();
            };
            size(ui, "Tick labels", &mut s.tick_pt);
            size(ui, "Axis labels", &mut s.label_pt);
            size(ui, "Titles", &mut s.title_pt);
            size(ui, "Letters", &mut s.letter_pt);
            ui.label("Axis lines");
            ui.add(
                egui::DragValue::new(&mut s.line_pt)
                    .range(0.1..=3.0)
                    .speed(0.01)
                    .suffix(" pt"),
            );
            ui.end_row();
            ui.label("Data lines");
            ui.add(
                egui::DragValue::new(&mut s.data_line)
                    .range(0.2..=5.0)
                    .speed(0.01)
                    .suffix(" ×"),
            )
            .on_hover_text("Coastlines and series, relative to the default");
            ui.end_row();
            ui.label("Ticks");
            ui.horizontal(|ui| {
                ui.add(
                    egui::DragValue::new(&mut s.tick_len_pt)
                        .range(0.0..=10.0)
                        .speed(0.05)
                        .suffix(" pt"),
                );
                ui.radio_value(&mut s.ticks_inward, false, "out");
                ui.radio_value(&mut s.ticks_inward, true, "in");
            });
            ui.end_row();
            ui.label("Colorbar width");
            ui.add(
                egui::DragValue::new(&mut s.colorbar_pt)
                    .range(2.0..=30.0)
                    .speed(0.1)
                    .suffix(" pt"),
            );
            ui.end_row();
            ui.label("Padding");
            ui.horizontal(|ui| {
                for (v, tip) in [
                    (
                        &mut s.tick_pad_pt,
                        "Tick to tick label (matplotlib: 3.5 pt)",
                    ),
                    (
                        &mut s.label_pad_pt,
                        "Tick labels to axis label (matplotlib: 4 pt)",
                    ),
                    (&mut s.title_pad_pt, "Frame to title (matplotlib: 6 pt)"),
                ] {
                    ui.add(
                        egui::DragValue::new(v)
                            .range(0.0..=20.0)
                            .speed(0.05)
                            .suffix(" pt"),
                    )
                    .on_hover_text(tip);
                }
            });
            ui.end_row();
            ui.label("Legends");
            ui.checkbox(&mut s.legend_rounded, "Rounded (matplotlib)")
                .on_hover_text("matplotlib's rounded, translucent light-grey frame and spacing");
            ui.end_row();
            ui.label("Panel letters");
            ui.horizontal(|ui| {
                ui.checkbox(&mut s.letters, "");
                egui::ComboBox::from_id_salt("fig_letter_fmt")
                    .selected_text(s.letter_format.apply(0))
                    .width(60.0)
                    .show_ui(ui, |ui| {
                        for f in LetterFormat::ALL {
                            ui.selectable_value(&mut s.letter_format, f, f.apply(0));
                        }
                    });
                ui.checkbox(&mut s.letter_bold, "bold");
                ui.checkbox(&mut s.letter_inside, "inside");
            });
            ui.end_row();
        });
}

/// What the controls need to know about a panel's pane.
struct PaneInfo {
    frame: Frame,
    colored: bool,
    is_line: bool,
    auto_x: String,
    auto_y: String,
    auto_bar: String,
}

fn pane_info(p: Option<&Pane>) -> PaneInfo {
    let Some(p) = p else {
        return PaneInfo {
            frame: Frame::Empty,
            colored: false,
            is_line: false,
            auto_x: String::new(),
            auto_y: String::new(),
            auto_bar: String::new(),
        };
    };
    let (auto_x, auto_y) = match p {
        Pane::Map(m) => (m.coords[m.x_dim].dim.label(), m.coords[m.y_dim].dim.label()),
        Pane::Line(l) => l
            .drawn
            .as_ref()
            .map(|d| (d.x_label.clone(), d.y_label.clone()))
            .unwrap_or_default(),
        _ => Default::default(),
    };
    PaneInfo {
        frame: frame_of(p),
        colored: has_colorbar(p),
        is_line: matches!(p, Pane::Line(_)),
        auto_x,
        auto_y,
        auto_bar: bar_label(p),
    }
}

fn panel_section(app: &mut FirstLookApp, ui: &mut Ui, sel: usize) {
    let (nr, nc) = (app.figure.figure.rows.len(), app.figure.figure.cols.len());
    let pane_id = app.figure.figure.panels[sel].pane;
    let info = pane_info(app.panes.get(&pane_id).map(|e| &e.pane));
    let order = app.figure.figure.reading_order();
    let fmt = app.figure.figure.style.letter_format;
    // Other panels a colorbar can be shared with.
    let others: Vec<(usize, String)> = order
        .iter()
        .enumerate()
        .filter(|(_, i)| **i != sel)
        .filter(|(_, i)| {
            app.figure
                .figure
                .panels
                .get(**i)
                .and_then(|p| app.panes.get(&p.pane))
                .is_some_and(|e| has_colorbar(&e.pane))
        })
        .map(|(k, i)| (*i, fmt.apply(k)))
        .collect();
    let letter = order
        .iter()
        .position(|&i| i == sel)
        .map(|k| fmt.apply(k))
        .unwrap_or_default();
    let bar = app.figure.figure.bar_of(sel);
    // A shared bar is labelled after the group's first panel.
    let shared_auto = bar
        .and_then(|b| app.figure.figure.bars[b].panels.first())
        .and_then(|&i| app.figure.figure.panels.get(i))
        .and_then(|p| app.panes.get(&p.pane))
        .map(|e| bar_label(&e.pane))
        .unwrap_or_default();
    let mut remove = false;
    let mut to_inset = false;
    let mut reset = false;
    let mut share: Option<usize> = None;
    let f = &mut app.figure.figure;
    ui.label(RichText::new(format!("Panel {letter}")).strong());
    let old_place = f.panels[sel].place;
    let p = &mut f.panels[sel];
    match &mut p.place {
        Place::Cell {
            row,
            col,
            rows,
            cols,
        } => {
            egui::Grid::new("fig_place").num_columns(4).show(ui, |ui| {
                let one_based =
                    |v: f64, _: std::ops::RangeInclusive<usize>| format!("{}", v as usize + 1);
                let parse = |s: &str| s.parse::<f64>().ok().map(|v| v - 1.0);
                ui.label("Row");
                ui.add(
                    egui::DragValue::new(row)
                        .range(0..=nr - 1)
                        .custom_formatter(one_based)
                        .custom_parser(parse),
                );
                ui.label("spans");
                ui.add(egui::DragValue::new(rows).range(1..=nr - *row));
                ui.end_row();
                ui.label("Column");
                ui.add(
                    egui::DragValue::new(col)
                        .range(0..=nc - 1)
                        .custom_formatter(one_based)
                        .custom_parser(parse),
                );
                ui.label("spans");
                ui.add(egui::DragValue::new(cols).range(1..=nc - *col));
                ui.end_row();
            });
            *rows = (*rows).clamp(1, nr - *row);
            *cols = (*cols).clamp(1, nc - *col);
            to_inset = ui.small_button("Make it an inset").clicked();
        }
        Place::Inset { x, y, w, h } => {
            egui::Grid::new("fig_inset").num_columns(4).show(ui, |ui| {
                ui.label("x");
                ui.add(egui::DragValue::new(x).speed(0.02).suffix(" cm"));
                ui.label("y");
                ui.add(egui::DragValue::new(y).speed(0.02).suffix(" cm"));
                ui.end_row();
                ui.label("Width");
                ui.add(
                    egui::DragValue::new(w)
                        .range(0.5..=60.0)
                        .speed(0.02)
                        .suffix(" cm"),
                );
                ui.label("Height");
                ui.add(
                    egui::DragValue::new(h)
                        .range(0.5..=60.0)
                        .speed(0.02)
                        .suffix(" cm"),
                );
                ui.end_row();
            });
            ui.label(
                RichText::new("Or drag its strip and corner on the page.")
                    .weak()
                    .small(),
            );
        }
    }
    egui::Grid::new("fig_labels").num_columns(2).show(ui, |ui| {
        ui.label("Title");
        ui.add(
            egui::TextEdit::singleline(&mut p.title)
                .hint_text("none")
                .desired_width(170.0),
        )
        .on_hover_text(MATH_HINT);
        ui.end_row();
        if info.frame == Frame::Axes {
            label_field(ui, "x label", &mut p.x_label, &info.auto_x);
            label_field(ui, "y label", &mut p.y_label, &info.auto_y);
            opt_value(ui, "x tick step", &mut p.x_step, 1.0);
            opt_value(ui, "y tick step", &mut p.y_step, 1.0);
            ui.label("Gridlines");
            ui.checkbox(&mut p.grid, "");
            ui.end_row();
        }
        if info.is_line {
            ui.label("Legend");
            egui::ComboBox::from_id_salt("fig_legend")
                .selected_text(p.legend.label())
                .show_ui(ui, |ui| {
                    for l in Legend::ALL {
                        ui.selectable_value(&mut p.legend, l, l.label());
                    }
                });
            ui.end_row();
        }
    });
    if info.colored {
        ui.add_space(4.0);
        match bar {
            Some(b) => {
                let sb = &mut f.bars[b];
                ui.label(RichText::new("Shared colorbar").strong());
                ui.horizontal(|ui| {
                    ui.radio_value(&mut sb.below, false, "Right");
                    ui.radio_value(&mut sb.below, true, "Below");
                });
                egui::Grid::new("fig_sbar").num_columns(2).show(ui, |ui| {
                    label_field(ui, "Label", &mut sb.label, &shared_auto);
                });
                ui.label(
                    RichText::new("Colors and limits follow the first panel of the group.")
                        .weak()
                        .small(),
                );
                if ui.small_button("Stop sharing").clicked() {
                    sb.panels.retain(|&k| k != sel);
                }
                f.bars.retain(|b| b.panels.len() > 1);
            }
            None => {
                let p = &mut f.panels[sel];
                ui.horizontal(|ui| {
                    ui.checkbox(&mut p.colorbar, "Colorbar");
                    ui.add_enabled_ui(p.colorbar, |ui| {
                        ui.radio_value(&mut p.colorbar_below, false, "right");
                        ui.radio_value(&mut p.colorbar_below, true, "below");
                    });
                });
                if p.colorbar {
                    egui::Grid::new("fig_bar").num_columns(2).show(ui, |ui| {
                        label_field(ui, "Label", &mut p.colorbar_label, &info.auto_bar);
                    });
                }
                if !others.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Share one colorbar with");
                        for (i, l) in &others {
                            if ui.small_button(l).clicked() {
                                share = Some(*i);
                            }
                        }
                    });
                }
            }
        }
    }
    if f.panels[sel].view.is_some() && ui.small_button("Reset zoom").clicked() {
        reset = true;
    }
    let mut fit = false;
    if map_aspect(
        app.panes.get(&pane_id).map(|e| &e.pane).unwrap_or(&Pane::Empty),
        f.panels[sel].view,
    )
    .is_some()
        && ui
            .small_button("Fit panel to map")
            .on_hover_text("Make the panel just tall enough for the map at its width, so no space is left around it (the page grows or shrinks to match)")
            .clicked()
    {
        fit = true;
    }
    if ui.button("Remove panel").clicked() {
        remove = true;
    }
    if info.is_line
        && let Some(Pane::Line(l)) = app.panes.get_mut(&pane_id).map(|e| &mut e.pane)
    {
        series_controls(ui, l);
    }
    // A typed row/column/span onto another panel trades places with it.
    let f = &mut app.figure.figure;
    if matches!(old_place, Place::Cell { .. })
        && matches!(f.panels.get(sel).map(|p| p.place), Some(Place::Cell { .. }))
    {
        f.settle_cell(sel, old_place);
    }
    if to_inset {
        let f = &mut app.figure.figure;
        let r = f.panel_rect(&f.panels[sel]);
        f.panels[sel].place = Place::Inset {
            x: r.left() / PT_PER_CM + 0.5,
            y: r.top() / PT_PER_CM + 0.5,
            w: r.width() / PT_PER_CM * 0.5,
            h: r.height() / PT_PER_CM * 0.5,
        };
    }
    if let Some(other) = share {
        let f = &mut app.figure.figure;
        match f.bar_of(other) {
            Some(b) => f.bars[b].panels.push(sel),
            // The panel shared from leads: the others take its colors.
            None => f.bars.push(SharedBar {
                panels: vec![sel, other],
                below: false,
                label: None,
            }),
        }
    }
    if reset {
        app.figure.figure.panels[sel].view = None;
        if let Some(Pane::Map(m)) = app.panes.get_mut(&pane_id).map(|e| &mut e.pane) {
            m.needs_fit = true;
            m.auto_fit = true;
        }
    }
    if fit {
        fit_panel_to_map(app, ui, sel);
    }
    if remove {
        let p = app.figure.figure.remove_panel(sel);
        app.figure.selected = None;
        if let Some(e) = app.panes.remove(&p.pane) {
            crate::cancel_pane(&e.pane);
        }
    }
    ui.separator();
}

/// A line plot's series (color, legend label, width, dashes, markers)
/// and its axis limits.
fn series_controls(ui: &mut Ui, l: &mut crate::panes::LinePane) {
    ui.add_space(4.0);
    ui.label(RichText::new("Series").strong());
    egui::Grid::new("fig_series")
        .num_columns(2)
        .striped(true)
        .show(ui, |ui| {
            for s in &mut l.series {
                ui.color_edit_button_srgba(&mut s.color);
                ui.add(egui::TextEdit::singleline(&mut s.label).desired_width(170.0))
                    .on_hover_text(MATH_HINT);
                ui.end_row();
                ui.label("");
                ui.horizontal(|ui| {
                    ui.add(
                        egui::DragValue::new(&mut s.style.width)
                            .range(0.2..=6.0)
                            .speed(0.02)
                            .prefix("width ")
                            .suffix("×"),
                    );
                    let dash = match s.style.dash {
                        Dash::Solid => "solid",
                        Dash::Dashed => "dashed",
                        Dash::Dotted => "dotted",
                    };
                    egui::ComboBox::from_id_salt(("dash", s.id))
                        .width(64.0)
                        .selected_text(dash)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut s.style.dash, Dash::Solid, "solid");
                            ui.selectable_value(&mut s.style.dash, Dash::Dashed, "dashed");
                            ui.selectable_value(&mut s.style.dash, Dash::Dotted, "dotted");
                        });
                    let marks = [
                        (MarkerKind::Auto, "auto"),
                        (MarkerKind::None, "no marks"),
                        (MarkerKind::Circle, "circles"),
                        (MarkerKind::Square, "squares"),
                        (MarkerKind::Triangle, "triangles"),
                    ];
                    let current = marks
                        .iter()
                        .find(|m| m.0 == s.style.marker)
                        .map(|m| m.1)
                        .unwrap_or("auto");
                    egui::ComboBox::from_id_salt(("marker", s.id))
                        .width(64.0)
                        .selected_text(current)
                        .show_ui(ui, |ui| {
                            for (m, n) in marks {
                                ui.selectable_value(&mut s.style.marker, m, n);
                            }
                        });
                });
                ui.end_row();
            }
        });
    egui::Grid::new("fig_line_limits")
        .num_columns(2)
        .show(ui, |ui| {
            // Shown x/y; the coordinate (and any dates) is on y when swapped.
            let (dx, dy, time) = l.drawn.as_ref().map(|d| (d.x, d.y, d.time)).unwrap_or((
                (0.0, 1.0),
                (0.0, 1.0),
                None,
            ));
            let swap = l.swap;
            let (coord, value) = if swap { (dy, dx) } else { (dx, dy) };
            for (name, is_coord) in [("x limits", !swap), ("y limits", swap)] {
                let (shown, set) = if is_coord {
                    (coord, l.x_range)
                } else {
                    (value, l.y_range)
                };
                let t = if is_coord { time.as_ref() } else { None };
                if let Some(v) =
                    crate::ui::controls::range_fields(ui, ("fig", is_coord), name, shown, set, t)
                {
                    if is_coord {
                        l.x_range = v;
                    } else {
                        l.y_range = v;
                    }
                }
            }
        });
}

impl FirstLookApp {
    /// Put a copy of pane `id` (from View mode) into the figure.
    pub(crate) fn send_to_figure(&mut self, id: PaneId) {
        let ids: Vec<crate::state::DatasetId> = self.datasets.iter().map(|d| d.id).collect();
        let index = |d: crate::state::DatasetId| ids.iter().position(|x| *x == d);
        let Some(state) = self
            .panes
            .get(&id)
            .and_then(|e| Self::pane_state(e, &index))
        else {
            return;
        };
        let new = self.instantiate_pane(&state, &ids);
        if let Some(e) = self.panes.get_mut(&new) {
            e.linked = false;
            // A figure panel keeps its own camera and view.
            e.pane.set_link_view(false);
        }
        self.load_map_coords(new);
        let (row, col) = self.figure.figure.free_cell();
        self.figure.figure.panels.push(Panel::at(
            new,
            Place::Cell {
                row,
                col,
                rows: 1,
                cols: 1,
            },
        ));
        self.figure.selected = Some(self.figure.figure.panels.len() - 1);
        let name = self
            .figure_tabs
            .get(self.figure_tab)
            .map(|t| t.name.clone())
            .unwrap_or_default();
        // Its letter: panels are lettered in reading order, not as added.
        let fig = &self.figure.figure;
        let last = fig.panels.len() - 1;
        let letter = fig
            .reading_order()
            .iter()
            .position(|&i| i == last)
            .map(|k| fig.style.letter_format.apply(k))
            .unwrap_or_default();
        self.notify(
            crate::NoticeKind::Info,
            format!("Added to {name} as panel {letter} (Figure mode, top bar)."),
        );
    }
}
