//! A map pane: progressive multi-resolution heatmap with pan/zoom, axes,
//! colorbar, hover card, picked points and averaged areas.

use super::layout::PaneCtx;
use super::{axes, colorbar, hover, pointer};
use crate::Action;
use crate::panes::MapPane;
use crate::state::LimitsMode;
use crate::tilestore::{TileRequest, gpu_id};
use egui::{Color32, Rect, Sense, Stroke, Ui, pos2, vec2};
use firstlook_core::stats::quantile_range;
use firstlook_core::tiles::{PlaneKey, TILE, TileKey, TileStats, level_for, tile_counts};
use firstlook_render::{Grid2D, HeatmapPaint, HeatmapStyle, TileDraw};

/// The tile level for a view showing `scale` cells per point along x and y.
/// Levels average the same number of cells along both axes, so the axis with
/// fewer cells per pixel decides (a stretched axis would otherwise show
/// blocks several pixels long), but at most 3 levels finer than the other
/// axis needs (8 times the cells), which bounds what a very stretched view
/// reads.
pub(crate) fn view_level(scale: [f64; 2], ppp: f64) -> u32 {
    let (lo, hi) = (scale[0].min(scale[1]) / ppp, scale[0].max(scale[1]) / ppp);
    level_for(lo).max(level_for(hi).saturating_sub(3))
}

/// Tiles of `level` covering source range `[x0, x1) × [y0, y1)`.
pub(crate) fn tiles_in(
    nx: usize,
    ny: usize,
    level: u32,
    x: (f64, f64),
    y: (f64, f64),
) -> Vec<(usize, usize)> {
    let span = (TILE << level) as f64;
    let (ntx, nty) = tile_counts(nx, ny, level);
    let r = |a: f64, b: f64, n: usize| -> (usize, usize) {
        let lo = (a.max(0.0) / span).floor() as usize;
        let hi = ((b.max(0.0) / span).ceil() as usize).min(n);
        (lo.min(n), hi.max(lo.min(n)))
    };
    let (tx0, tx1) = r(x.0, x.1, ntx);
    let (ty0, ty1) = r(y.0, y.1, nty);
    let mut out = Vec::with_capacity((tx1 - tx0) * (ty1 - ty0));
    for ty in ty0..ty1 {
        for tx in tx0..tx1 {
            out.push((tx, ty));
        }
    }
    out
}

pub(crate) fn key(plane: &PlaneKey, level: u32, (tx, ty): (usize, usize)) -> TileKey {
    TileKey {
        plane: plane.clone(),
        level,
        tx,
        ty,
    }
}

pub fn show(ctx: &mut PaneCtx, m: &mut MapPane, ui: &mut Ui) {
    let rect = ui.available_rect_before_wrap();
    let resp = ui.allocate_rect(rect, Sense::click_and_drag());
    if resp.clicked() || resp.drag_started() {
        ctx.actions.push(Action::Focus(ctx.id));
    }
    if let Some((params, lut)) = m.projected() {
        super::geo_view::show(ctx, m, ui, rect, &resp, params, lut);
        return;
    }
    let dark = ui.visuals().dark_mode;
    let dt = ui.input(|i| i.stable_dt).min(0.1) as f64;
    let ppp = ui.ctx().pixels_per_point() as f64;
    let shift = ui.input(|i| i.modifiers.shift);

    // ---- View: fit, follow resizes, pan, zoom, animate. ----
    if m.auto_fit && m.last_rect.is_some_and(|r| r.size() != rect.size()) && !m.needs_fit {
        let fit = m.fit_view(rect);
        m.view = Some(fit);
        m.target_view = Some(fit);
    }
    m.last_rect = Some(rect);
    if m.needs_fit {
        m.auto_fit = true;
        let fit = m.fit_view(rect);
        if m.view.is_none() || !m.coords_loaded {
            m.view = Some(fit);
        }
        m.target_view = Some(fit);
        m.needs_fit = false;
    }
    let (Some(mut view), Some(target)) = (m.view, m.target_view) else {
        return;
    };
    let target_before = m.target_view;
    let area_mode = shift || m.tool == super::tools::Tool::Box || m.area_drag.is_some();
    if super::tools::pans(&resp, m.tool, area_mode) {
        let d = resp.drag_delta();
        let (xs, ys) = m.signs();
        view.center[0] -= xs * d.x as f64 * view.scale[0];
        view.center[1] -= ys * d.y as f64 * view.scale[1];
        m.target_view = Some(view);
        m.auto_fit = false;
    }
    if resp.double_clicked() {
        m.target_view = Some(m.fit_view(rect));
        m.auto_fit = true;
    }
    if let Some(pointer) = resp.hover_pos() {
        let (scroll, zoom) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
        let factor = (-(scroll as f64) * 0.0018).exp() / zoom as f64;
        if (factor - 1.0).abs() > 1e-6
            && let Some(mut mp) = m.mapping(rect)
        {
            mp.view = view;
            let before = mp.to_index(pointer);
            let fit = m.fit_view(rect);
            let s0 = (view.scale[0] * factor).clamp(fit.scale[0] / 4000.0, fit.scale[0] * 4.0);
            let f = s0 / view.scale[0];
            view.scale = [view.scale[0] * f, view.scale[1] * f];
            mp.view = view;
            let after = mp.to_index(pointer);
            view.center[0] += before[0] - after[0];
            view.center[1] += before[1] - after[1];
            m.target_view = Some(view);
            m.auto_fit = false;
        }
    }
    // Linked panes follow a pan, zoom or reset made here.
    if m.link_view && m.target_view != target_before {
        ctx.actions
            .push(Action::SyncView(ctx.id, resp.double_clicked()));
    }
    let target = m.target_view.unwrap_or(target);
    if !view.close_to(&target) {
        view = view.lerp(&target, 1.0 - (-dt * 14.0).exp());
        ui.ctx().request_repaint();
    } else {
        view = target;
    }
    m.view = Some(view);
    let Some(mp) = m.mapping(rect) else { return };

    // ---- Levels and the tiles this view needs. ----
    let (nx, ny) = m.extent();
    let fit = m.fit_view(rect);
    let overview = level_for(fit.scale[0].max(fit.scale[1]) / ppp);
    let level = view_level(view.scale, ppp).min(overview);
    m.level = level;
    m.overview_level = overview;
    let tl = mp.to_index(rect.left_top());
    let br = mp.to_index(rect.right_bottom());
    let vx = (tl[0].min(br[0]), tl[0].max(br[0]));
    let vy = (tl[1].min(br[1]), tl[1].max(br[1]));
    let center = [(vx.0 + vx.1) / 2.0, (vy.0 + vy.1) / 2.0];
    let plane = m.plane();
    let span = |l: u32| (TILE << l) as f64;

    let overview_tiles = tiles_in(nx, ny, overview, (0.0, nx as f64), (0.0, ny as f64));
    // The overview near the view (a quarter of it beyond each side): the
    // fallback under the detail and for short pans.
    let (mx, my) = ((vx.1 - vx.0) / 4.0, (vy.1 - vy.0) / 4.0);
    let near = tiles_in(
        nx,
        ny,
        overview,
        (vx.0 - mx, vx.1 + mx),
        (vy.0 - my, vy.1 + my),
    );
    let mut visible = tiles_in(nx, ny, level, vx, vy);
    visible.sort_by(|a, b| {
        let d = |t: &(usize, usize)| {
            let cx = (t.0 as f64 + 0.5) * span(level) - center[0];
            let cy = (t.1 as f64 + 0.5) * span(level) - center[1];
            cx * cx + cy * cy
        };
        d(a).total_cmp(&d(b))
    });
    let mut ring = Vec::new();
    if level < overview {
        // One ring of neighbours, so short pans find their tiles ready.
        let pad = span(level);
        ring = tiles_in(
            nx,
            ny,
            level,
            (vx.0 - pad, vx.1 + pad),
            (vy.0 - pad, vy.1 + pad),
        );
        ring.retain(|t| !visible.contains(t));
    }
    let (view_done, overview_done) = request_plane(
        ctx,
        m.dataset,
        &plane,
        overview,
        &overview_tiles,
        &near,
        level,
        &visible,
        &ring,
    );
    prefetch_next(ctx, m, &plane, level, &visible, view_done);
    update_stats(
        ctx,
        m,
        &plane,
        overview,
        &overview_tiles,
        overview_done,
        level,
        &visible,
    );

    // ---- Draw: the previous step underneath while this one loads, then
    // coarse to fine. ----
    let mut draws: Vec<TileDraw> = Vec::new();
    let mut planes = vec![];
    if !view_done && let Some(prev) = m.shown_plane.clone().filter(|p| *p != plane) {
        planes.push(prev);
    }
    planes.push(plane.clone());
    let mut missing = 0;
    let mut total = 0;
    for p in &planes {
        for l in (level..=overview).rev() {
            for t in tiles_in(nx, ny, l, vx, vy) {
                let k = key(p, l, t);
                if l == level && p == &plane {
                    total += 1;
                }
                match ctx.store.get(&k) {
                    Some(tile) => {
                        let f = tile.factor as f64;
                        let g = |v: f64, o: usize| ((v - o as f64) / f) as f32;
                        draws.push(TileDraw {
                            grid: Grid2D {
                                width: tile.w as u32,
                                height: tile.h as u32,
                                data: tile.data.clone(),
                                version: gpu_id(&k),
                            },
                            view_min: [g(tl[0], tile.x0), g(tl[1], tile.y0)],
                            view_max: [g(br[0], tile.x0), g(br[1], tile.y0)],
                            clip_max: [
                                ((nx - tile.x0) as f64 / f) as f32,
                                ((ny - tile.y0) as f64 / f) as f32,
                            ],
                            origin: [tile.x0 as f32, tile.y0 as f32],
                            factor: f as f32,
                        });
                    }
                    None if l == level && p == &plane => missing += 1,
                    None => {}
                }
            }
        }
    }
    m.tiles_missing = missing;
    m.tiles_total = total;
    if view_done {
        m.shown_plane = Some(plane.clone());
    }
    m.overview_ready = (
        overview_tiles
            .iter()
            .filter(|t| ctx.store.has(&key(&plane, overview, **t)))
            .count(),
        overview_tiles.len(),
    );
    let painter = ui.painter_at(rect);
    if !draws.is_empty() {
        let style = HeatmapStyle {
            norm: colorbar::norm_of(m),
            cmap_row: ctx.colormaps.index_of(&m.color.cmap).unwrap_or(0) as u32,
            reversed: m.color.reversed,
            smooth: m.color.smooth,
            opacity: m.color.opacity,
            nan_color: [0.0; 4],
        };
        painter.add(egui_wgpu::Callback::new_paint_callback(
            rect,
            HeatmapPaint {
                paint_id: paint_id(ctx.id, 0),
                tiles: draws,
                style,
                geo: None,
            },
        ));
    }
    if !m.overlays.is_empty() {
        let mk = |tile: &firstlook_core::tiles::Tile, k: &TileKey| {
            let f = tile.factor as f64;
            let g = |v: f64, o: usize| ((v - o as f64) / f) as f32;
            Some(TileDraw {
                grid: Grid2D {
                    width: tile.w as u32,
                    height: tile.h as u32,
                    data: tile.data.clone(),
                    version: gpu_id(k),
                },
                view_min: [g(tl[0], tile.x0), g(tl[1], tile.y0)],
                view_max: [g(br[0], tile.x0), g(br[1], tile.y0)],
                clip_max: [
                    ((nx - tile.x0) as f64 / f) as f32,
                    ((ny - tile.y0) as f64 / f) as f32,
                ],
                origin: [tile.x0 as f32, tile.y0 as f32],
                factor: f as f32,
            })
        };
        let tiles_at = |l: u32| tiles_in(nx, ny, l, vx, vy);
        for p in overlay_paints(
            ctx,
            m,
            level,
            overview,
            &overview_tiles,
            &near,
            &tiles_at,
            &mk,
            None,
        ) {
            painter.add(egui_wgpu::Callback::new_paint_callback(rect, p));
        }
    }

    if !ctx.print {
        axes::draw(
            &painter,
            &mp,
            &axes::AxesSpec {
                x: &m.coords[m.x_dim],
                y: &m.coords[m.y_dim],
                extent: (nx, ny),
                grid: ctx.settings.show_grid,
            },
            dark,
        );
    }

    // Coastlines over longitude/latitude grids.
    if m.coastlines
        && let Some(lut) = m.geo_lut()
    {
        let half = nx as f64 / 2.0;
        let detail = if view.scale[0] * rect.width() as f64 > nx as f64 / 6.0 {
            firstlook_render::coast::Detail::Coarse
        } else {
            firstlook_render::coast::Detail::Medium
        };
        let mut stroke = super::geo_view::coast_stroke(dark);
        stroke.width *= ctx.line_scale;
        for line in firstlook_render::coast::coastlines(detail) {
            let mut run: Vec<egui::Pos2> = Vec::new();
            let mut last: Option<f64> = None;
            for p in line {
                let idx = lut.lon_index(p[0]).zip(lut.lat_index(p[1]));
                match idx {
                    Some((ix, iy)) if last.is_none_or(|l| (ix - l).abs() < half) => {
                        run.push(mp.to_screen([ix, iy]));
                        last = Some(ix);
                    }
                    Some((ix, iy)) => {
                        if run.len() > 1 {
                            painter.add(egui::Shape::line(std::mem::take(&mut run), stroke));
                        }
                        run.clear();
                        run.push(mp.to_screen([ix, iy]));
                        last = Some(ix);
                    }
                    None => {
                        if run.len() > 1 {
                            painter.add(egui::Shape::line(std::mem::take(&mut run), stroke));
                        }
                        run.clear();
                        last = None;
                    }
                }
            }
            if run.len() > 1 {
                painter.add(egui::Shape::line(run, stroke));
            }
        }
    }

    // ---- Vector arrows (an eastward/northward pair). ----
    if m.vectors.is_some() {
        let (cx, cy) = (&m.coords[m.x_dim], &m.coords[m.y_dim]);
        // +index runs east/north where the coordinate ascends.
        let (de, dn) = (
            if cx.ascending() { 1.0 } else { -1.0 },
            if cy.ascending() { 1.0 } else { -1.0 },
        );
        let locate = |p: egui::Pos2| Some(mp.to_index(p));
        let basis = |p: egui::Pos2| {
            let i = mp.to_index(p);
            let o = mp.to_screen(i);
            let e = (mp.to_screen([i[0] + de, i[1]]) - o).normalized();
            let n = (mp.to_screen([i[0], i[1] + dn]) - o).normalized();
            Some((e, n))
        };
        let tiles_at = |l: u32| tiles_in(nx, ny, l, vx, vy);
        super::vectors::draw(
            ctx,
            m,
            &painter,
            rect,
            level,
            overview,
            &overview_tiles,
            &tiles_at,
            &super::vectors::Placement {
                locate: &locate,
                basis: &basis,
            },
            dark,
        );
    }

    // ---- Markers for picked points and areas, and section lines. ----
    let no_marks = (Vec::new(), Vec::new(), Vec::new());
    let (markers, areas, transects) = if m.show_marks {
        (&m.markers, &m.areas, &m.transects)
    } else {
        (&no_marks.0, &no_marks.1, &no_marks.2)
    };
    for mk in markers {
        let c = mp.to_screen([mk.ix as f64 + 0.5, mk.iy as f64 + 0.5]);
        if rect.contains(c) {
            painter.circle(c, 5.5, mk.color, Stroke::new(2.0, Color32::WHITE));
        }
    }
    for a in areas {
        if let Some(poly) = &a.poly {
            let pts: Vec<egui::Pos2> = poly.iter().map(|q| mp.to_screen(*q)).collect();
            let mut closed = pts.clone();
            closed.push(pts[0]);
            painter.add(egui::Shape::line(closed, Stroke::new(2.0, a.color)));
            continue;
        }
        let r = Rect::from_two_pos(
            mp.to_screen([a.x.0 as f64, a.y.0 as f64]),
            mp.to_screen([a.x.1 as f64, a.y.1 as f64]),
        );
        painter.rect_stroke(r, 0.0, Stroke::new(2.0, a.color), egui::StrokeKind::Middle);
        painter.rect_filled(r, 0.0, a.color.gamma_multiply(0.12));
    }

    for t in transects {
        super::tools::paint_transect(
            &painter,
            &[mp.to_screen(t.ends[0]), mp.to_screen(t.ends[1])],
        );
    }
    {
        // Annotations: data coordinates → index space → screen.
        let (cx, cy) = (&m.coords[m.x_dim], &m.coords[m.y_dim]);
        // Longitudes may be given in either convention (−180–180 or 0–360).
        let lon = cx.dim.kind == firstlook_core::cf::AxisKind::Longitude;
        let ix = |v: f64| {
            cx.index_of(v).or_else(|| {
                lon.then(|| cx.index_of(v + 360.0).or_else(|| cx.index_of(v - 360.0)))
                    .flatten()
            })
        };
        let map = |pts: &[[f64; 2]]| -> Vec<Vec<egui::Pos2>> {
            let mut runs = vec![Vec::new()];
            for p in pts {
                match (ix(p[0]), cy.index_of(p[1])) {
                    (Some(i), Some(j)) => runs
                        .last_mut()
                        .unwrap()
                        .push(mp.to_screen([i + 0.5, j + 0.5])),
                    _ => runs.push(Vec::new()),
                }
            }
            runs.retain(|r| !r.is_empty());
            runs
        };
        for a in ctx.annotations {
            a.paint(&painter, &map);
        }
    }

    // ---- Pick and area gestures. ----
    let clamp_idx = |i: [f64; 2]| -> (usize, usize) {
        (
            i[0].clamp(0.0, nx as f64 - 1.0) as usize,
            i[1].clamp(0.0, ny as f64 - 1.0) as usize,
        )
    };
    if resp.drag_started_by(egui::PointerButton::Primary)
        && (shift || m.tool == super::tools::Tool::Box)
        && let Some(p) = resp.interact_pointer_pos()
    {
        m.area_drag = Some(mp.to_index(p));
    }
    if let (Some(start), Some(p)) = (m.area_drag, ui.input(|i| i.pointer.interact_pos())) {
        let end = mp.to_index(p);
        let (a, b) = (clamp_idx(start), clamp_idx(end));
        let (x0, x1) = (a.0.min(b.0), a.0.max(b.0) + 1);
        let (y0, y1) = (a.1.min(b.1), a.1.max(b.1) + 1);
        let r = Rect::from_two_pos(
            mp.to_screen([x0 as f64, y0 as f64]),
            mp.to_screen([x1 as f64, y1 as f64]),
        );
        painter.rect_stroke(
            r,
            0.0,
            Stroke::new(1.5, Color32::WHITE),
            egui::StrokeKind::Middle,
        );
        if resp.drag_stopped() || !ui.input(|i| i.pointer.primary_down()) {
            m.area_drag = None;
            ctx.actions.push(Action::Area {
                pane: ctx.id,
                x: (x0, x1),
                y: (y0, y1),
            });
        }
    }
    match super::tools::gestures(
        ui,
        &resp,
        m.tool,
        &mut m.draft,
        &|p| Some(mp.to_index(p)),
        &|pts, closed| {
            vec![
                super::tools::densify(pts, closed, 1)
                    .into_iter()
                    .map(|q| mp.to_screen(q))
                    .collect(),
            ]
        },
    ) {
        Some(super::tools::Gesture::Polygon(poly)) => {
            ctx.actions.push(Action::AreaPolygon { pane: ctx.id, poly })
        }
        Some(super::tools::Gesture::Line(a, b)) => {
            ctx.actions.push(Action::Transect { pane: ctx.id, a, b })
        }
        Some(super::tools::Gesture::Draw(kind, pts)) => {
            let (cx, cy) = (&m.coords[m.x_dim], &m.coords[m.y_dim]);
            if let Some(shape) = super::tools::shape_from(kind, &pts, &|q| {
                [cx.value_at(q[0] - 0.5), cy.value_at(q[1] - 0.5)]
            }) {
                ctx.actions.push(Action::AddAnnotation(shape));
            }
        }
        None => {}
    }
    // A figure panel not selected for editing only pans and zooms.
    if ctx.print && !ctx.tools && m.tool != super::tools::Tool::Pan {
        m.tool = super::tools::Tool::Pan;
        m.draft = Default::default();
    }
    let strip = if ctx.exporting && !ctx.tools {
        egui::Rect::NOTHING
    } else {
        super::tools::toolbar(
            ui,
            rect,
            ui.scope_id().with(("map_tools", ctx.id)),
            &super::tools::Tool::ALL,
            &mut m.tool,
            &mut m.draft,
        )
    };
    let at = resp.interact_pointer_pos().map(|p| mp.to_index(p));
    cell_menu(ctx, m, &resp, at, nx, ny);
    // In a figure, a click on a panel not selected yet only selects it;
    // once selected, its tools work as in View.
    if resp.clicked()
        && (!ctx.print || ctx.tools)
        && !shift
        && m.tool == super::tools::Tool::Point
        && ctx.focused
        && let Some(p) = resp.interact_pointer_pos()
        && !strip.contains(p)
    {
        let i = mp.to_index(p);
        if i[0] >= 0.0 && i[1] >= 0.0 && i[0] < nx as f64 && i[1] < ny as f64 {
            ctx.actions.push(Action::Pick {
                pane: ctx.id,
                ix: i[0] as usize,
                iy: i[1] as usize,
            });
        }
    }

    let over_bar = if !ctx.print && (m.stats.is_some() || m.shown_plane.is_some()) {
        let mut open = ctx.picker_open;
        let data_bottom = mp
            .to_screen([0.0, 0.0])
            .y
            .max(mp.to_screen([nx as f64, ny as f64]).y);
        let over = colorbar::overlay(ui, rect, data_bottom, m, ctx.colormaps, &mut open);
        ctx.picker_open = open;
        over
    } else {
        false
    };

    // ---- Hover. ----
    if let Some(pos) = resp.hover_pos()
        && !resp.dragged()
        && !over_bar
        && !egui::Popup::is_any_open(ui.ctx())
        && !ctx.exporting
    {
        let idx = mp.to_index(pos);
        if idx[0] >= 0.0 && idx[1] >= 0.0 && idx[0] < nx as f64 && idx[1] < ny as f64 {
            let (ix, iy) = (idx[0] as usize, idx[1] as usize);
            let found = value_at(ctx, &plane, level, overview, ix, iy);
            ctx.share_pointer(pointer_at(m, [idx[0] - 0.5, idx[1] - 0.5]), level_at(m));
            let f = found.map(|x| x.1).unwrap_or(1);
            let (cx, cy) = ((ix / f * f) as f64, (iy / f * f) as f64);
            let cell = Rect::from_two_pos(
                mp.to_screen([cx, cy]),
                mp.to_screen([cx + f as f64, cy + f as f64]),
            );
            if cell.width() > 3.0 {
                painter.rect_stroke(
                    cell,
                    0.0,
                    Stroke::new(1.5, Color32::WHITE),
                    egui::StrokeKind::Outside,
                );
            }
            let mut readout = hover::readout(m, ix, iy, found.map(|x| x.0));
            readout
                .coords
                .extend(overlay_readout(ctx, m, level, overview, ix, iy));
            if f > 1 {
                readout
                    .coords
                    .push(("cell".into(), format!("mean of {f}×{f}")));
            }
            if ctx.settings.show_hover_card {
                hover::card(ui, rect, pos, m, ctx.colormaps, &readout);
            }
            *ctx.hover = Some(readout);
        }
    }
    // ---- The pointer over another linked pane. ----
    if let Some(ptr) = ctx.pointer.clone()
        && let Some(fi) = pointer_index(m, &ptr.at)
    {
        let p = mp.to_screen([fi[0] + 0.5, fi[1] + 0.5]);
        let (ix, iy) = (
            (fi[0].round().max(0.0) as usize).min(nx - 1),
            (fi[1].round().max(0.0) as usize).min(ny - 1),
        );
        let v = value_at(ctx, &plane, level, overview, ix, iy).map(|x| x.0);
        pointer::crosshair(
            &painter,
            rect,
            p,
            &pointer::value_label(v, m.var.units()),
            dark,
        );
    }
    if !ctx.print {
        status_badge(ui, rect, m, !view_done);
    }
}

/// The value at source cell (`ix`, `iy`) from the finest tile loaded
/// between `level` and `overview`, with that tile's cell size.
pub(crate) fn value_at(
    ctx: &mut PaneCtx,
    plane: &PlaneKey,
    level: u32,
    overview: u32,
    ix: usize,
    iy: usize,
) -> Option<(f32, usize)> {
    for l in level..=overview {
        let t = (ix / (TILE << l), iy / (TILE << l));
        if let Some(tile) = ctx.store.get(&key(plane, l, t)) {
            return tile.value_at_source(ix, iy).map(|v| (v, tile.factor));
        }
    }
    None
}

/// The place at fractional cell index `fi` (x, y), for linked panes.
pub(crate) fn pointer_at(m: &MapPane, fi: [f64; 2]) -> pointer::At {
    let (cx, cy) = (&m.coords[m.x_dim], &m.coords[m.y_dim]);
    if m.is_geographic() {
        pointer::At::LonLat([cx.value_at(fi[0]), cy.value_at(fi[1])])
    } else {
        pointer::At::Plane([pointer::axis_at(cx, fi[0]), pointer::axis_at(cy, fi[1])])
    }
}

/// The vertical level the map shows, if it has a vertical dimension.
pub(crate) fn level_at(m: &MapPane) -> Option<pointer::AxisAt> {
    (0..m.var.ndim())
        .filter(|&d| d != m.x_dim && d != m.y_dim)
        .find(|&d| {
            matches!(
                m.cf.dims.get(d).map(|c| c.kind),
                Some(firstlook_core::cf::AxisKind::Vertical { .. })
            )
        })
        .and_then(|d| {
            Some(pointer::axis_at(
                m.coords.get(d)?,
                *m.indices.get(d)? as f64,
            ))
        })
}

/// Where `at` falls on this map's grid (fractional x, y cell index).
pub(crate) fn pointer_index(m: &MapPane, at: &pointer::At) -> Option<[f64; 2]> {
    let (cx, cy) = (&m.coords[m.x_dim], &m.coords[m.y_dim]);
    match at {
        pointer::At::LonLat([lon, lat]) if m.is_geographic() => Some([
            pointer::index_of_degrees(cx, *lon)?,
            pointer::index_of_degrees(cy, *lat)?,
        ]),
        pointer::At::Plane([x, y]) => Some([pointer::index_on(cx, x)?, pointer::index_on(cy, y)?]),
        _ => None,
    }
}

/// Color range from the limits mode and the plane's statistics. Keeps the
/// last range while a new step loads, so the colorbar does not jump.
pub fn resolve_range(m: &mut MapPane) {
    if let Some(r) = range_for(&mut m.color, m.stats, m.robust) {
        m.range = r;
    }
}

/// Color range from a limits mode and statistics (`None` without stats).
/// Keeps `color.manual` in step so switching to manual starts from here.
pub fn range_for(
    color: &mut crate::state::ColorSettings,
    stats: Option<TileStats>,
    robust: Option<(f64, f64)>,
) -> Option<(f64, f64)> {
    let st = stats?;
    let (mut lo, mut hi) = match color.limits {
        LimitsMode::Manual => color.manual,
        LimitsMode::Robust => robust.unwrap_or((st.min as f64, st.max as f64)),
        LimitsMode::Auto => (st.min as f64, st.max as f64),
    };
    if color.symmetric && color.limits != LimitsMode::Manual {
        let a = lo.abs().max(hi.abs());
        (lo, hi) = (-a, a);
    }
    if !lo.is_finite() || !hi.is_finite() {
        (lo, hi) = (0.0, 1.0);
    }
    if lo == hi {
        let d = if lo == 0.0 { 1.0 } else { lo.abs() * 0.01 };
        (lo, hi) = (lo - d, hi + d);
    }
    if color.limits != LimitsMode::Manual {
        color.manual = (lo, hi);
    }
    Some((lo, hi))
}

/// Paint id of layer `layer` (0 = base) of pane `pane`: unique per frame.
pub(crate) fn paint_id(pane: crate::panes::PaneId, layer: usize) -> u64 {
    (pane << 4) + layer as u64
}

/// Request, size up and draw the overlays of `m`: tiles at `level` come
/// from `tiles_at(level)`, `mk` places a tile in the view. Returns one paint
/// per visible overlay, in drawing order.
#[allow(clippy::too_many_arguments)]
pub(crate) fn overlay_paints(
    ctx: &mut PaneCtx,
    m: &mut MapPane,
    level: u32,
    overview: u32,
    overview_tiles: &[(usize, usize)],
    near: &[(usize, usize)],
    tiles_at: &dyn Fn(u32) -> Vec<(usize, usize)>,
    mk: &dyn Fn(&firstlook_core::tiles::Tile, &TileKey) -> Option<TileDraw>,
    geo: Option<firstlook_render::GeoDraw>,
) -> Vec<HeatmapPaint> {
    let mut paints = Vec::new();
    for k in 0..m.overlays.len() {
        if !m.overlays[k].visible {
            continue;
        }
        let Some(plane) = m.overlay_plane(&m.overlays[k]) else {
            continue;
        };
        for t in near {
            want(ctx, m.dataset, key(&plane, overview, *t), 1);
        }
        if level < overview {
            for t in tiles_at(level) {
                want(ctx, m.dataset, key(&plane, level, t), 2);
            }
        }
        let rest = if near.len() < overview_tiles.len() {
            LAZY
        } else {
            1
        };
        let mut loaded = Vec::new();
        for t in overview_tiles {
            let kk = key(&plane, overview, *t);
            match ctx.store.get(&kk) {
                Some(tile) => loaded.push(tile),
                None => want(ctx, m.dataset, kk, rest),
            }
        }
        // Statistics only when the loaded overview grows (a quarter more
        // tiles) or is complete, from a sample of the values.
        let generation = crate::tilestore::generation();
        let o = &mut m.overlays[k];
        let prev = o
            .stats_from
            .as_ref()
            .filter(|f| f.0 == plane && f.1 == overview && f.3 == generation)
            .map(|f| f.2);
        let complete = loaded.len() == overview_tiles.len();
        let changed = prev != Some(loaded.len());
        let frozen = ctx.animated && o.stats.is_some();
        if changed
            && !frozen
            && (complete || (o.stats.is_none() && worth_recomputing(prev, loaded.len())))
        {
            o.stats_from = Some((plane.clone(), overview, loaded.len(), generation));
            let (st, sample) = sample_tiles(&loaded, SAMPLE / 4);
            if st.valid > 0 {
                o.stats = Some(st);
                o.robust = quantile_range(&sample, 0.02, 0.98, SAMPLE / 4);
            }
        }
        if let Some(r) = range_for(&mut o.color, o.stats, o.robust) {
            o.range = r;
        }
        let mut draws = Vec::new();
        for l in (level..=overview).rev() {
            let tiles = if l == overview {
                overview_tiles.to_vec()
            } else {
                tiles_at(l)
            };
            for t in tiles {
                let kk = key(&plane, l, t);
                if let Some(tile) = ctx.store.get(&kk)
                    && let Some(d) = mk(&tile, &kk)
                {
                    draws.push(d);
                }
            }
        }
        if draws.is_empty() {
            continue;
        }
        let o = &m.overlays[k];
        paints.push(HeatmapPaint {
            paint_id: paint_id(ctx.id, k + 1),
            tiles: draws,
            style: HeatmapStyle {
                norm: firstlook_render::Norm {
                    kind: o.color.norm,
                    vmin: o.range.0,
                    vmax: o.range.1,
                    linthresh: o.color.linthresh,
                    levels: o.color.levels,
                },
                cmap_row: ctx.colormaps.index_of(&o.color.cmap).unwrap_or(0) as u32,
                reversed: o.color.reversed,
                smooth: o.color.smooth,
                opacity: o.color.opacity,
                nan_color: [0.0; 4],
            },
            geo: geo.clone(),
        });
    }
    paints
}

/// Overlay values at a source cell, for the hover card.
pub(crate) fn overlay_readout(
    ctx: &mut PaneCtx,
    m: &MapPane,
    level: u32,
    overview: u32,
    ix: usize,
    iy: usize,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for o in m.overlays.iter().filter(|o| o.visible) {
        let Some(plane) = m.overlay_plane(o) else {
            continue;
        };
        let mut v = None;
        for l in level..=overview {
            let t = (ix / (TILE << l), iy / (TILE << l));
            if let Some(tile) = ctx.store.get(&key(&plane, l, t)) {
                v = tile.value_at_source(ix, iy);
                break;
            }
        }
        let text = match v {
            Some(v) if v.is_finite() => {
                let n = firstlook_core::coords::format_data_value(v as f64);
                match o.var.units() {
                    Some(u) => format!("{n} {u}"),
                    None => n,
                }
            }
            Some(_) => "missing".into(),
            None => "…".into(),
        };
        out.push((o.var.display_name().to_string(), text));
    }
    out
}

pub(crate) fn status_badge(ui: &Ui, rect: Rect, m: &MapPane, loading: bool) {
    let painter = ui.painter_at(rect);
    let dark = ui.visuals().dark_mode;
    if loading || m.tiles_missing > 0 {
        let text = if loading && m.shown_plane.is_none() {
            "Loading overview…".to_string()
        } else if loading {
            "Loading step…".to_string()
        } else {
            format!("Refining · {} tiles", m.tiles_missing)
        };
        let r = Rect::from_min_size(rect.right_top() + vec2(-170.0, 10.0), vec2(160.0, 30.0));
        painter.rect_filled(r, 6.0, crate::theme::card_fill(dark));
        // How much of what the view shows is in.
        let (done, all) = (m.tiles_total.saturating_sub(m.tiles_missing), m.tiles_total);
        let bar = Rect::from_min_size(
            pos2(r.left() + 10.0, r.bottom() - 7.0),
            vec2(r.width() - 20.0, 3.0),
        );
        progress_bar(
            &painter,
            bar,
            (all > 0).then(|| done as f32 / all as f32),
            dark,
            t_now(ui),
        );
        let r = Rect::from_min_size(r.min, vec2(r.width(), 24.0));
        let t = ui.input(|i| i.time) as f32;
        let c = pos2(r.left() + 14.0, r.center().y);
        for k in 0..8 {
            let a = k as f32 / 8.0 * std::f32::consts::TAU + t * 6.0;
            let alpha = ((k as f32 / 8.0) * 220.0) as u8;
            let col = if dark {
                Color32::from_white_alpha(alpha)
            } else {
                Color32::from_black_alpha(alpha)
            };
            painter.circle_filled(c + vec2(a.cos(), a.sin()) * 6.0, 1.6, col);
        }
        painter.text(
            pos2(r.left() + 28.0, r.center().y),
            egui::Align2::LEFT_CENTER,
            text,
            egui::FontId::proportional(12.0),
            ui.visuals().text_color(),
        );
        ui.ctx().request_repaint();
    }
    if let Some(e) = &m.error {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            format!("Could not read this field:\n{e}"),
            egui::FontId::proportional(14.0),
            Color32::from_rgb(0xE0, 0x6C, 0x6C),
        );
    }
}

/// Ask for a tile (if not cached or pending).
pub(crate) fn want(ctx: &mut PaneCtx, dataset: crate::state::DatasetId, k: TileKey, priority: u32) {
    if ctx.store.want(&k) {
        ctx.requests.push(TileRequest {
            key: k,
            dataset,
            priority,
        });
    }
}

/// Priority of overview tiles away from a zoomed-in view: after what the
/// view and the read-ahead need (they serve the colour range and pans).
pub(crate) const LAZY: u32 = 1000;

/// Ask for one plane's tiles, most urgent first: the visible tiles at
/// `level` (sorted centre-out), the overview tiles `near` the view (the
/// fallback under them), the `ring` around the view, and the rest of the
/// overview. When the view shows only part of the plane, the rest of the
/// overview waits until nothing else is wanted ([`LAZY`]), so a zoomed-in
/// step costs about the visible window instead of the whole plane.
/// Returns whether the visible tiles and the whole overview are in.
#[allow(clippy::too_many_arguments)]
pub(crate) fn request_plane(
    ctx: &mut PaneCtx,
    dataset: crate::state::DatasetId,
    plane: &PlaneKey,
    overview: u32,
    overview_tiles: &[(usize, usize)],
    near: &[(usize, usize)],
    level: u32,
    visible: &[(usize, usize)],
    ring: &[(usize, usize)],
) -> (bool, bool) {
    for t in visible {
        want(ctx, dataset, key(plane, level, *t), 0);
    }
    let near_prio = if level < overview { 1 } else { 0 };
    for t in near {
        want(ctx, dataset, key(plane, overview, *t), near_prio);
    }
    for t in ring {
        want(ctx, dataset, key(plane, level, *t), 2);
    }
    let rest = if near.len() < overview_tiles.len() {
        LAZY
    } else {
        0
    };
    let mut overview_done = true;
    for t in overview_tiles {
        let k = key(plane, overview, *t);
        if !ctx.store.has(&k) {
            overview_done = false;
            want(ctx, dataset, k, rest);
        }
    }
    let view_done = visible
        .iter()
        .all(|t| ctx.store.has(&key(plane, level, *t)));
    (view_done, overview_done)
}

/// Prefetch the next `ctx.prefetch_ahead` steps of the animation
/// dimension once this one is shown (nearest first), and one step back
/// while paused; record how many consecutive next steps are fully loaded.
/// Only the tiles the view draws count (`needed`, at `level`), and the
/// read-ahead is capped at a third of the tile cache, from the sizes of
/// this step's tiles.
pub(crate) fn prefetch_next(
    ctx: &mut PaneCtx,
    m: &mut MapPane,
    plane: &PlaneKey,
    level: u32,
    needed: &[(usize, usize)],
    view_done: bool,
) {
    m.ready_ahead = 0;
    if !view_done {
        return;
    }
    let Some(d) = m.animation_dim() else { return };
    let n = m.var.dims[d].len;
    let per_step: usize = needed
        .iter()
        .map(|t| {
            ctx.store
                .get(&key(plane, level, *t))
                .map_or(TILE * TILE * 4, |t| t.bytes())
        })
        .sum();
    let fits = (ctx.store.tile_budget() / 3) / per_step.max(1);
    let ahead = ctx.prefetch_ahead.min(fits.max(1)).min(n.saturating_sub(1));
    let here = m.indices[d];
    let mut ready = true;
    for k in 1..=ahead {
        let mut next = here + k;
        if next >= n {
            if !ctx.looping || ctx.prefetch_ahead <= 1 {
                break;
            }
            next %= n;
        }
        let mut p2 = plane.clone();
        p2.fixed[d] = next;
        let prio = 2 + k as u32 * 2;
        let mut step_ready = true;
        for t in needed {
            let key = key(&p2, level, *t);
            step_ready &= ctx.store.has(&key);
            want(ctx, m.dataset, key, prio);
        }
        ready &= step_ready;
        if ready {
            m.ready_ahead = k;
        }
    }
    for k in 1..=ctx.prefetch_behind.min(n.saturating_sub(1)) {
        let prev = if here >= k {
            here - k
        } else if ctx.looping {
            here + n - k
        } else {
            break;
        };
        let mut p2 = plane.clone();
        p2.fixed[d] = prev;
        for t in needed {
            want(ctx, m.dataset, key(&p2, level, *t), 5);
        }
    }
}

/// Values sampled for the robust range.
const SAMPLE: usize = 1 << 18;

/// Merged statistics of `tiles` and an even sample of their values (about
/// `budget` of them), read in place: nothing is copied whole.
pub(crate) fn sample_tiles(
    tiles: &[std::sync::Arc<firstlook_core::tiles::Tile>],
    budget: usize,
) -> (TileStats, Vec<f32>) {
    let total: usize = tiles.iter().map(|t| t.data.len()).sum();
    let stride = total.div_ceil(budget.max(1)).max(1);
    let mut st = TileStats::default();
    let mut sample = Vec::with_capacity(total / stride + tiles.len());
    for t in tiles {
        st.merge(&t.stats);
        sample.extend(t.data.iter().step_by(stride).copied());
    }
    (st, sample)
}

/// Whether statistics from `n` tiles should replace ones from `prev`
/// (none, or a quarter more tiles): while a plane arrives tile by tile,
/// the range is recomputed a few times, not on every tile.
pub(crate) fn worth_recomputing(prev: Option<usize>, n: usize) -> bool {
    n > 0 && prev.is_none_or(|p| n > p + p / 4)
}

/// Statistics and color range. They come from the whole overview of the
/// plane once it is in. Until the first plane is shown, whatever has
/// arrived (overview and visible detail tiles) is used, so early tiles are
/// not colored against a placeholder range. While a new step loads, the
/// last range stays (a zoomed-in view shows its step long before the rest
/// of the overview arrives), and while playing it stays put altogether.
#[allow(clippy::too_many_arguments)]
pub(crate) fn update_stats(
    ctx: &mut PaneCtx,
    m: &mut MapPane,
    plane: &PlaneKey,
    overview: u32,
    overview_tiles: &[(usize, usize)],
    overview_done: bool,
    level: u32,
    visible: &[(usize, usize)],
) {
    let frozen = ctx.animated && m.stats.is_some();
    let generation = crate::tilestore::generation();
    let whole = Some((plane.clone(), overview, overview_tiles.len(), generation));
    if overview_done && !frozen && m.stats_from != whole {
        m.stats_from = whole.clone();
        let tiles: Vec<_> = overview_tiles
            .iter()
            .filter_map(|t| ctx.store.get(&key(plane, overview, *t)))
            .collect();
        set_stats(m, &tiles);
    } else if !overview_done && !frozen && m.shown_plane.is_none() {
        let mut tiles: Vec<_> = overview_tiles
            .iter()
            .filter_map(|t| ctx.store.get(&key(plane, overview, *t)))
            .collect();
        if level < overview {
            tiles.extend(
                visible
                    .iter()
                    .filter_map(|t| ctx.store.get(&key(plane, level, *t))),
            );
        }
        let prev = m
            .stats_from
            .as_ref()
            .filter(|f| f.0 == *plane && f.1 == u32::MAX && f.3 == generation)
            .map(|f| f.2);
        if worth_recomputing(prev, tiles.len()) {
            m.stats_from = Some((plane.clone(), u32::MAX, tiles.len(), generation));
            set_stats(m, &tiles);
        }
    }
    m.stats_current = overview_done && m.stats_from == whole;
    resolve_range(m);
}

fn set_stats(m: &mut MapPane, tiles: &[std::sync::Arc<firstlook_core::tiles::Tile>]) {
    let (st, sample) = sample_tiles(tiles, SAMPLE);
    if st.valid > 0 {
        m.stats = Some(st);
        m.robust = quantile_range(&sample, 0.02, 0.98, SAMPLE);
    }
}

/// Right-click menu on a map cell: values along each dimension through it.
pub(crate) fn cell_menu(
    ctx: &mut PaneCtx,
    m: &mut crate::panes::MapPane,
    resp: &egui::Response,
    at: Option<[f64; 2]>,
    nx: usize,
    ny: usize,
) {
    if ctx.print {
        return;
    }
    if resp.secondary_clicked()
        && let Some(i) = at
        && i[0] >= 0.0
        && i[1] >= 0.0
        && i[0] < nx as f64
        && i[1] < ny as f64
    {
        m.menu_at = Some((i[0] as usize, i[1] as usize));
    }
    let Some((ix, iy)) = m.menu_at else { return };
    resp.context_menu(|ui| {
        let name = |d: usize| m.var.dims[d].name.clone();
        let at = |d: usize, i: usize| {
            let c = &m.coords[d];
            super::axes::format_coord(c, c.value(i), true)
        };
        ui.label(
            egui::RichText::new(format!(
                "{} {}, {} {}",
                name(m.y_dim),
                at(m.y_dim, iy),
                name(m.x_dim),
                at(m.x_dim, ix)
            ))
            .weak()
            .small(),
        );
        let mut item = |ui: &mut egui::Ui, text: String, along: usize| {
            if ui.button(text).clicked() {
                ctx.actions.push(Action::ProfileAt {
                    pane: ctx.id,
                    along,
                    ix,
                    iy,
                });
                ui.close();
            }
        };
        // Dimensions not on the map first (time series, vertical profile).
        for d in 0..m.var.ndim() {
            if d != m.x_dim && d != m.y_dim && m.var.dims[d].len > 1 {
                item(ui, format!("Plot along {} here", name(d)), d);
            }
        }
        item(
            ui,
            format!("Plot along {} at this {}", name(m.x_dim), name(m.y_dim)),
            m.x_dim,
        );
        item(
            ui,
            format!("Plot along {} at this {}", name(m.y_dim), name(m.x_dim)),
            m.y_dim,
        );
    });
}

fn t_now(ui: &Ui) -> f32 {
    ui.input(|i| i.time) as f32
}

/// A thin loading bar: filled to `frac`, or a sliding segment when how much
/// is left is not known.
pub(crate) fn progress_bar(
    painter: &egui::Painter,
    r: Rect,
    frac: Option<f32>,
    dark: bool,
    time: f32,
) {
    let track = if dark {
        Color32::from_white_alpha(28)
    } else {
        Color32::from_black_alpha(24)
    };
    let fill = if dark {
        crate::theme::ACCENT_LIGHT
    } else {
        crate::theme::ACCENT
    };
    let round = r.height() / 2.0;
    painter.rect_filled(r, round, track);
    let part = match frac {
        Some(f) => {
            let w = r.width() * f.clamp(0.0, 1.0);
            Rect::from_min_size(r.min, vec2(w.max(r.height()), r.height()))
        }
        None => {
            let w = r.width() * 0.3;
            let x = (time * 0.8).fract() * (r.width() + w) - w;
            Rect::from_min_max(
                pos2((r.left() + x).max(r.left()), r.top()),
                pos2((r.left() + x + w).min(r.right()), r.bottom()),
            )
        }
    };
    if part.width() > 0.0 {
        painter.rect_filled(part, round, fill);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stretched_views_keep_the_finer_axis_sharp() {
        // Same scale on both axes: as before.
        assert_eq!(view_level([3.0, 3.0], 1.0), 1);
        assert_eq!(view_level([0.5, 0.5], 1.0), 0);
        // A wide section (2.5 cells per pixel along x, 0.2 along z): full
        // resolution, not 2-cell blocks 10 pixels tall along z.
        assert_eq!(view_level([2.5, 0.2], 1.0), 0);
        assert_eq!(view_level([0.2, 5.0], 2.0), 0);
        // Very stretched: at most 3 levels finer than the coarse axis needs.
        assert_eq!(view_level([64.0, 0.5], 1.0), 3);
    }

    #[test]
    fn stats_sample_every_tile_without_copying_them_all() {
        use firstlook_core::tiles::Tile;
        use std::sync::Arc;
        let plane = PlaneKey {
            source: 1,
            var: "v".into(),
            fixed: vec![],
            x_dim: 1,
            y_dim: 0,
        };
        let tile = |k: usize, v: f32| {
            let data: Vec<f32> = vec![v; TILE * TILE];
            Arc::new(Tile {
                key: key(&plane, 0, (k, 0)),
                x0: k * TILE,
                y0: 0,
                w: TILE,
                h: TILE,
                factor: 1,
                stats: TileStats {
                    min: v,
                    max: v,
                    sum: v as f64 * (TILE * TILE) as f64,
                    valid: (TILE * TILE) as u64,
                    total: (TILE * TILE) as u64,
                },
                data: data.into(),
                counts: None,
            })
        };
        let tiles: Vec<_> = (0..8).map(|k| tile(k, k as f32)).collect();
        let (st, sample) = sample_tiles(&tiles, 1000);
        assert_eq!((st.min, st.max), (0.0, 7.0));
        assert!(sample.len() <= 1000 + tiles.len());
        for k in 0..8 {
            assert!(sample.contains(&(k as f32)), "tile {k} sampled");
        }
        // Recomputed a few times while a plane arrives, not per tile.
        let mut prev = None;
        let mut times = 0;
        for n in 1..=200 {
            if worth_recomputing(prev, n) {
                prev = Some(n);
                times += 1;
            }
        }
        assert!(times < 25, "{times}");
        assert!(!worth_recomputing(None, 0));
    }

    #[test]
    fn tiles_cover_range() {
        assert_eq!(
            tiles_in(1000, 600, 0, (0.0, 1000.0), (0.0, 600.0)).len(),
            4 * 3
        );
        assert_eq!(
            tiles_in(1000, 600, 0, (300.0, 400.0), (10.0, 20.0)),
            vec![(1, 0)]
        );
        assert_eq!(
            tiles_in(1000, 600, 0, (-50.0, 10.0), (-5.0, 3.0)),
            vec![(0, 0)]
        );
        assert!(tiles_in(1000, 600, 0, (2000.0, 3000.0), (0.0, 10.0)).is_empty());
        assert_eq!(
            tiles_in(1000, 600, 3, (0.0, 1000.0), (0.0, 600.0)),
            vec![(0, 0)]
        );
    }
}
