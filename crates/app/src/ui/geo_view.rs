//! A map pane drawn through a map projection (or as a globe): per-pixel
//! inverse projection on the GPU, coastlines and graticule on top, and
//! hover, picking and area selection through the inverse projection.

use super::layout::PaneCtx;
use super::map_view::{
    key, overlay_paints, overlay_readout, paint_id, prefetch_next, request_plane, status_badge,
    tiles_in, update_stats,
};
use super::{colorbar, hover, pointer};
use crate::Action;
use crate::panes::{GeoView, MapPane};
use crate::tilestore::gpu_id;
use egui::{Color32, Pos2, Rect, Response, Shape, Stroke, Ui, pos2};
use firstlook_core::tiles::{TILE, level_for, tile_counts};
use firstlook_render::coast::{Detail, coastlines, graticule};
use firstlook_render::projection::tile_box;
use firstlook_render::{
    CoordLut, GeoDraw, Grid2D, HeatmapPaint, HeatmapStyle, ProjParams, TileDraw,
};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

/// Coastline stroke for dark or light canvases.
pub fn coast_stroke(dark: bool) -> Stroke {
    if dark {
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(235, 235, 235, 200))
    } else {
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(20, 20, 20, 200))
    }
}

pub(crate) fn graticule_stroke(dark: bool) -> Stroke {
    if dark {
        Stroke::new(0.7, Color32::from_rgba_unmultiplied(255, 255, 255, 45))
    } else {
        Stroke::new(0.7, Color32::from_rgba_unmultiplied(0, 0, 0, 45))
    }
}

/// Source cell under a screen point, if the point shows data.
fn index_at(
    view: &GeoView,
    rect: Rect,
    p: &ProjParams,
    lut: &CoordLut,
    s: Pos2,
) -> Option<[f64; 2]> {
    let q = view.to_plane(rect, s);
    let [lon, lat] = p.inverse(q[0], q[1])?;
    Some([lut.lon_index(lon)?, lut.lat_index(lat)?])
}

pub fn show(
    ctx: &mut PaneCtx,
    m: &mut MapPane,
    ui: &mut Ui,
    rect: Rect,
    resp: &Response,
    params: ProjParams,
    lut: Arc<CoordLut>,
) {
    let dark = ui.visuals().dark_mode;
    let dt = ui.input(|i| i.stable_dt).min(0.1) as f64;
    let ppp = ui.ctx().pixels_per_point() as f64;
    let shift = ui.input(|i| i.modifiers.shift);
    let mut params = params;

    // ---- View: fit, follow resizes, pan or rotate, zoom, animate. ----
    // Until the user pans or zooms, the map refits when the pane changes
    // size (a split, a side panel), as the unprojected map does.
    if m.auto_fit
        && m.last_rect.is_some_and(|r| r.size() != rect.size())
        && !m.needs_fit
        && m.geo_view.is_some()
    {
        let fit = m.geo_fit(rect, &params);
        m.geo_view = Some(fit);
        m.geo_target = Some(fit);
    }
    m.last_rect = Some(rect);
    if m.needs_fit || m.geo_view.is_none() {
        m.auto_fit = true;
        let fit = m.geo_fit(rect, &params);
        if m.geo_view.is_none() {
            m.geo_view = Some(fit);
        }
        m.geo_target = Some(fit);
        m.needs_fit = false;
    }
    let mut view = m.geo_view.unwrap();
    let mut target = m.geo_target.unwrap_or(view);
    let before = (target, params);
    let area_mode = shift || m.tool == super::tools::Tool::Box || m.area_drag.is_some();
    if super::tools::pans(resp, m.tool, area_mode) {
        let d = resp.drag_delta();
        if params.proj.rotates() {
            // Turn the globe: a point under the pointer follows it.
            let k = view.scale.to_degrees();
            params.lon0 = (params.lon0 - d.x as f64 * k + 540.0).rem_euclid(360.0) - 180.0;
            params.lat0 = (params.lat0 + d.y as f64 * k).clamp(-90.0, 90.0);
            m.projection = Some(params);
        } else {
            target.center[0] -= d.x as f64 * view.scale;
            target.center[1] += d.y as f64 * view.scale;
            view.center = target.center;
            m.auto_fit = false;
        }
    }
    if resp.double_clicked() {
        target = m.geo_fit(rect, &params);
        m.auto_fit = true;
    }
    if let Some(pointer) = resp.hover_pos() {
        let (scroll, zoom) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
        let factor = (-(scroll as f64) * 0.0018).exp() / zoom as f64;
        if (factor - 1.0).abs() > 1e-6 {
            let fit = m.geo_fit(rect, &params);
            let before = target.to_plane(rect, pointer);
            target.scale = (target.scale * factor).clamp(fit.scale / 2000.0, fit.scale * 2.0);
            m.auto_fit = false;
            if !params.proj.rotates() {
                let after = target.to_plane(rect, pointer);
                target.center[0] += before[0] - after[0];
                target.center[1] += before[1] - after[1];
            }
        }
    }
    if !view.close_to(&target) {
        view = view.lerp(&target, 1.0 - (-dt * 14.0).exp());
        ui.ctx().request_repaint();
    } else {
        view = target;
    }
    m.geo_view = Some(view);
    m.geo_target = Some(target);
    // Linked panes follow a pan, turn, zoom or reset made here.
    if m.link_view && (target, params) != before {
        ctx.actions
            .push(Action::SyncView(ctx.id, resp.double_clicked()));
    }

    // ---- Levels and the tiles under the visible part of the map. ----
    let (nx, ny) = m.extent();
    // Sample the pane: source cells under a grid of points give the visible
    // tiles and the local density of cells per pixel.
    const N: usize = 24;
    let mut samples: Vec<Option<[f64; 2]>> = Vec::with_capacity((N + 1) * (N + 1));
    for j in 0..=N {
        for i in 0..=N {
            let s = pos2(
                rect.left() + rect.width() * i as f32 / N as f32,
                rect.top() + rect.height() * j as f32 / N as f32,
            );
            samples.push(index_at(&view, rect, &params, &lut, s));
        }
    }
    let step_px = (rect.width() as f64 / N as f64).max(1.0) * ppp;
    let mut density: Vec<f64> = Vec::new();
    for j in 0..=N {
        for i in 0..N {
            if let (Some(a), Some(b)) = (samples[j * (N + 1) + i], samples[j * (N + 1) + i + 1]) {
                let dx = (a[0] - b[0]).abs();
                if dx < nx as f64 / 2.0 {
                    density.push(dx.hypot(a[1] - b[1]) / step_px);
                }
            }
        }
    }
    density.sort_by(f64::total_cmp);
    // The overview: the whole grid at about one cell per pixel of the pane.
    let overview = level_for(
        (nx as f64 / (rect.width() as f64 * ppp)).max(ny as f64 / (rect.height() as f64 * ppp)),
    );
    let level = density
        .get(density.len() / 2)
        .map(|&d| level_for(d))
        .unwrap_or(overview)
        .min(overview);
    m.level = level;
    m.overview_level = overview;
    let plane = m.plane();
    let periodic_x = lut.lon_span >= 359.0;
    // Tiles under the sampled points, per level (each level has its own
    // tile indices).
    let tiles_at = |l: u32| visible_tiles(&samples, nx, ny, l, periodic_x);
    let visible = tiles_at(level);
    let near = tiles_at(overview);
    let overview_tiles = tiles_in(nx, ny, overview, (0.0, nx as f64), (0.0, ny as f64));
    let (view_done, overview_done) = request_plane(
        ctx,
        m.dataset,
        &plane,
        overview,
        &overview_tiles,
        &near,
        level,
        &visible,
        &[],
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

    // ---- Draw tiles through the projection, each in the part of the
    // pane it can reach (tiles on the far side are left out). ----
    let (wmin, wmax) = view.window(rect);
    // Boxes by tile origin and cell size (the same for every step and layer).
    type Boxes = HashMap<(usize, usize, usize), Option<[f32; 4]>>;
    let boxes: std::cell::RefCell<Boxes> = Default::default();
    let place = |tile: &firstlook_core::tiles::Tile, k: &firstlook_core::tiles::TileKey| {
        let f = tile.factor;
        let b = *boxes
            .borrow_mut()
            .entry((tile.x0, tile.y0, f))
            .or_insert_with(|| {
                let x1 = (tile.x0 + tile.w * f).min(nx);
                let y1 = (tile.y0 + tile.h * f).min(ny);
                tile_box(
                    &params,
                    &lut,
                    (wmin, wmax),
                    (tile.x0 as f64, x1 as f64),
                    (tile.y0 as f64, y1 as f64),
                )
            });
        let b = b?;
        let f = f as f64;
        Some(TileDraw {
            grid: Grid2D {
                width: tile.w as u32,
                height: tile.h as u32,
                data: tile.data.clone(),
                version: gpu_id(k),
            },
            view_min: [b[0], b[1]],
            view_max: [b[2], b[3]],
            clip_max: [
                ((nx - tile.x0) as f64 / f) as f32,
                ((ny - tile.y0) as f64 / f) as f32,
            ],
            origin: [tile.x0 as f32, tile.y0 as f32],
            factor: f as f32,
        })
    };
    let mut draws = Vec::new();
    let mut planes = vec![];
    if !view_done && let Some(prev) = m.shown_plane.clone().filter(|p| *p != plane) {
        planes.push(prev);
    }
    planes.push(plane.clone());
    let mut missing = 0;
    let mut total = 0;
    for p in &planes {
        for l in (level..=overview).rev() {
            let tiles = if l == overview {
                overview_tiles.clone()
            } else if l == level {
                visible.clone()
            } else {
                tiles_at(l)
            };
            for t in tiles {
                let k = key(p, l, t);
                if l == level && p == &plane {
                    total += 1;
                }
                match ctx.store.get(&k) {
                    Some(tile) => draws.extend(place(&tile, &k)),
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
    let painter = ui.painter_at(rect);
    // The globe's disc (or the map's outline) under the data, so missing
    // values and the far side read as "no data", not as the canvas.
    let outline = outline(&params);
    let to_screen = |q: [f64; 2]| view.to_screen(rect, q);
    let ocean = if dark {
        Color32::from_rgb(0x1C, 0x20, 0x26)
    } else {
        Color32::from_rgb(0xE8, 0xEC, 0xF0)
    };
    if outline.len() > 2 {
        painter.add(Shape::convex_polygon(
            outline.iter().map(|q| to_screen(*q)).collect(),
            ocean,
            Stroke::NONE,
        ));
    }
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
                geo: Some(GeoDraw {
                    params,
                    plane_min: wmin,
                    plane_max: wmax,
                    lut: lut.clone(),
                }),
            },
        ));
    }

    if !m.overlays.is_empty() {
        let at_level = |l: u32| {
            if l == overview {
                overview_tiles.clone()
            } else {
                tiles_at(l)
            }
        };
        let geo = GeoDraw {
            params,
            plane_min: wmin,
            plane_max: wmax,
            lut: lut.clone(),
        };
        for p in overlay_paints(
            ctx,
            m,
            level,
            overview,
            &overview_tiles,
            &near,
            &at_level,
            &place,
            Some(geo),
        ) {
            painter.add(egui_wgpu::Callback::new_paint_callback(rect, p));
        }
    }

    // ---- Graticule, coastlines and the map's edge. ----
    let draw_lines = |lines: &[Vec<[f64; 2]>], stroke: Stroke| {
        for line in lines {
            for run in params.project_line(line.iter().copied()) {
                let pts: Vec<Pos2> = run.into_iter().map(to_screen).collect();
                painter.add(Shape::line(pts, stroke));
            }
        }
    };
    // Visible span in degrees, roughly, for the level of detail.
    let span_deg = (wmax[0] - wmin[0]).to_degrees();
    if m.graticule {
        let step = if span_deg > 120.0 {
            30.0
        } else if span_deg > 40.0 {
            10.0
        } else {
            5.0
        };
        {
            let mut g = graticule_stroke(dark);
            g.width *= ctx.line_scale;
            draw_lines(&graticule(step), g);
        }
    }
    if m.coastlines {
        let detail = if span_deg > 100.0 {
            Detail::Coarse
        } else {
            Detail::Medium
        };
        let mut stroke = coast_stroke(dark);
        stroke.width *= ctx.line_scale;
        draw_lines(coastlines(detail), stroke);
    }
    if outline.len() > 2 {
        let mut pts: Vec<Pos2> = outline.iter().map(|q| to_screen(*q)).collect();
        pts.push(pts[0]);
        painter.add(Shape::line(
            pts,
            Stroke::new(1.2 * ctx.line_scale, ui.visuals().weak_text_color()),
        ));
    }

    // ---- Vector arrows (an eastward/northward pair). ----
    if m.vectors.is_some() {
        let locate = |s: Pos2| index_at(&view, rect, &params, &lut, s);
        let basis = |s: Pos2| {
            let q = view.to_plane(rect, s);
            let [lon, lat] = params.inverse(q[0], q[1])?;
            let o = to_screen(params.forward(lon, lat)?);
            // Screen displacement per degree of arc east and north (the
            // projection's Jacobian), so foreshortening near a globe's limb
            // bends the arrows the right way.
            let d = 0.05;
            let coslat = lat.to_radians().cos().max(1e-6) as f32;
            let e = (to_screen(params.forward(lon + d, lat)?) - o) / (d as f32 * coslat);
            // Step towards the equator near the poles, then flip back.
            let (dl, sign) = if lat > 89.0 { (-d, -1.0) } else { (d, 1.0) };
            let n = (to_screen(params.forward(lon, lat + dl)?) - o) * sign / d as f32;
            (e.is_finite() && n.is_finite()).then_some((e, n))
        };
        let at_level = |l: u32| {
            if l == overview {
                overview_tiles.clone()
            } else {
                tiles_at(l)
            }
        };
        super::vectors::draw(
            ctx,
            m,
            &painter,
            rect,
            level,
            overview,
            &overview_tiles,
            &at_level,
            &super::vectors::Placement {
                locate: &locate,
                basis: &basis,
            },
            dark,
        );
    }

    // ---- Markers for picked points and areas. ----
    let cell_lonlat = |ix: f64, iy: f64| -> Option<[f64; 2]> {
        Some([
            m.coords[m.x_dim].value_at(ix - 0.5),
            m.coords[m.y_dim].value_at(iy - 0.5),
        ])
    };
    let no_marks = (Vec::new(), Vec::new(), Vec::new());
    let (markers, areas, transects) = if m.show_marks {
        (&m.markers, &m.areas, &m.transects)
    } else {
        (&no_marks.0, &no_marks.1, &no_marks.2)
    };
    for mk in markers {
        if let Some([lon, lat]) = cell_lonlat(mk.ix as f64 + 0.5, mk.iy as f64 + 0.5)
            && let Some(q) = params.forward(lon, lat)
        {
            painter.circle(
                to_screen(q),
                5.5,
                mk.color,
                Stroke::new(2.0, Color32::WHITE),
            );
        }
    }
    let box_outline = |x: (f64, f64), y: (f64, f64)| -> Vec<Vec<Pos2>> {
        // The box edges in longitude/latitude, sampled so they bend with
        // the projection.
        let mut pts = Vec::new();
        let n = 24;
        for k in 0..=n {
            pts.push((x.0 + (x.1 - x.0) * k as f64 / n as f64, y.0));
        }
        for k in 0..=n {
            pts.push((x.1, y.0 + (y.1 - y.0) * k as f64 / n as f64));
        }
        for k in 0..=n {
            pts.push((x.1 - (x.1 - x.0) * k as f64 / n as f64, y.1));
        }
        for k in 0..=n {
            pts.push((x.0, y.1 - (y.1 - y.0) * k as f64 / n as f64));
        }
        let ll: Vec<[f64; 2]> = pts
            .into_iter()
            .filter_map(|(a, b)| cell_lonlat(a, b))
            .collect();
        params
            .project_line(ll)
            .into_iter()
            .map(|r| r.into_iter().map(to_screen).collect())
            .collect()
    };
    // An index-space polyline, sampled and projected.
    let idx_path = |pts: &[[f64; 2]], closed: bool| -> Vec<Vec<Pos2>> {
        let ll: Vec<[f64; 2]> = super::tools::densify(pts, closed, 16)
            .into_iter()
            .filter_map(|q| cell_lonlat(q[0], q[1]))
            .collect();
        params
            .project_line(ll)
            .into_iter()
            .map(|r| r.into_iter().map(to_screen).collect())
            .collect()
    };
    for a in areas {
        let runs = match &a.poly {
            Some(p) => idx_path(p, true),
            None => box_outline((a.x.0 as f64, a.x.1 as f64), (a.y.0 as f64, a.y.1 as f64)),
        };
        for run in runs {
            painter.add(Shape::line(run, Stroke::new(2.0, a.color)));
        }
    }

    for t in transects {
        for run in idx_path(&t.ends[..], false) {
            super::tools::paint_transect(&painter, &run);
        }
    }
    // Annotations: data coordinates are longitude/latitude here.
    let geo_map =
        |pts: &[[f64; 2]]| -> Vec<Vec<Pos2>> { annotation_runs(&params, pts, &to_screen) };
    for a in ctx.annotations {
        a.paint(&painter, &geo_map);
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
        m.area_drag = index_at(&view, rect, &params, &lut, p);
    }
    if let (Some(start), Some(p)) = (m.area_drag, ui.input(|i| i.pointer.interact_pos())) {
        let end = index_at(&view, rect, &params, &lut, p);
        if let Some(end) = end {
            let (a, b) = (clamp_idx(start), clamp_idx(end));
            let (x0, x1) = (a.0.min(b.0), a.0.max(b.0) + 1);
            let (y0, y1) = (a.1.min(b.1), a.1.max(b.1) + 1);
            for run in box_outline((x0 as f64, x1 as f64), (y0 as f64, y1 as f64)) {
                painter.add(Shape::line(run, Stroke::new(1.5, Color32::WHITE)));
            }
            if resp.drag_stopped() || !ui.input(|i| i.pointer.primary_down()) {
                m.area_drag = None;
                ctx.actions.push(Action::Area {
                    pane: ctx.id,
                    x: (x0, x1),
                    y: (y0, y1),
                });
            }
        } else if resp.drag_stopped() || !ui.input(|i| i.pointer.primary_down()) {
            m.area_drag = None;
        }
    }
    match super::tools::gestures(
        ui,
        resp,
        m.tool,
        &mut m.draft,
        &|p| index_at(&view, rect, &params, &lut, p),
        &idx_path,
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
    let strip = if ctx.exporting {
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
    let at = resp
        .interact_pointer_pos()
        .and_then(|p| index_at(&view, rect, &params, &lut, p));
    super::map_view::cell_menu(ctx, m, resp, at, nx, ny);
    // In a figure (print) a click selects the panel and nothing else.
    if resp.clicked()
        && !ctx.print
        && !shift
        && m.tool == super::tools::Tool::Point
        && ctx.focused
        && let Some(p) = resp.interact_pointer_pos()
        && !strip.contains(p)
        && let Some(i) = index_at(&view, rect, &params, &lut, p)
        && i[0] >= 0.0
        && i[1] >= 0.0
        && i[0] < nx as f64
        && i[1] < ny as f64
    {
        ctx.actions.push(Action::Pick {
            pane: ctx.id,
            ix: i[0] as usize,
            iy: i[1] as usize,
        });
    }

    let over_bar = if !ctx.print && (m.stats.is_some() || m.shown_plane.is_some()) {
        let mut open = ctx.picker_open;
        let data_bottom = to_screen([0.0, wmin[1].max(params.extent()[1])]).y;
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
        && let Some(idx) = index_at(&view, rect, &params, &lut, pos)
        && idx[0] >= 0.0
        && idx[1] >= 0.0
        && idx[0] < nx as f64
        && idx[1] < ny as f64
    {
        let (ix, iy) = (idx[0] as usize, idx[1] as usize);
        let found = super::map_view::value_at(ctx, &plane, level, overview, ix, iy);
        let q = view.to_plane(rect, pos);
        if let Some(ll) = params.inverse(q[0], q[1]) {
            ctx.share_pointer(pointer::At::LonLat(ll), super::map_view::level_at(m));
        }
        let mut readout = hover::readout(m, ix, iy, found.map(|x| x.0));
        readout
            .coords
            .extend(overlay_readout(ctx, m, level, overview, ix, iy));
        if let Some((_, f)) = found
            && f > 1
        {
            readout
                .coords
                .push(("cell".into(), format!("mean of {f}×{f}")));
        }
        if ctx.settings.show_hover_card {
            hover::card(ui, rect, pos, m, ctx.colormaps, &readout);
        }
        *ctx.hover = Some(readout);
    }
    // ---- The pointer over another linked pane. ----
    if let Some(ptr) = ctx.pointer.clone()
        && let pointer::At::LonLat([lon, lat]) = ptr.at
        && let Some(q) = params.forward(lon, lat)
    {
        let p = to_screen(q);
        // Off this grid: the place is marked without a value.
        let label = match index_at(&view, rect, &params, &lut, p)
            .filter(|i| i[0] >= 0.0 && i[1] >= 0.0 && i[0] < nx as f64 && i[1] < ny as f64)
        {
            Some(i) => {
                let v = super::map_view::value_at(
                    ctx,
                    &plane,
                    level,
                    overview,
                    i[0] as usize,
                    i[1] as usize,
                );
                pointer::value_label(v.map(|x| x.0), m.var.units())
            }
            None => String::new(),
        };
        pointer::crosshair(&painter, rect, p, &label, dark);
    }
    if !ctx.print {
        status_badge(ui, rect, m, !view_done);
    }
}

/// Tiles of `level` under the sampled source cells, with their
/// neighbours (wrapping in x on a periodic grid).
pub(crate) fn visible_tiles(
    samples: &[Option<[f64; 2]>],
    nx: usize,
    ny: usize,
    level: u32,
    periodic_x: bool,
) -> Vec<(usize, usize)> {
    let span = (TILE << level) as f64;
    let (ntx, nty) = tile_counts(nx, ny, level);
    let mut visible: BTreeSet<(usize, usize)> = BTreeSet::new();
    for s in samples.iter().flatten() {
        let (tx, ty) = ((s[0] / span) as isize, (s[1] / span) as isize);
        for dy in -1..=1isize {
            for dx in -1..=1isize {
                let (mut x, y) = (tx + dx, ty + dy);
                if periodic_x {
                    x = x.rem_euclid(ntx as isize);
                }
                if x >= 0 && y >= 0 && (x as usize) < ntx && (y as usize) < nty {
                    visible.insert((x as usize, y as usize));
                }
            }
        }
    }
    visible.into_iter().collect()
}

/// The map's edge in plane coordinates: the globe's horizon, the polar
/// views' equator, or the frame of a world map.
pub(crate) fn outline(p: &ProjParams) -> Vec<[f64; 2]> {
    use firstlook_render::Projection as P;
    let circle = |r: f64| -> Vec<[f64; 2]> {
        (0..180)
            .map(|k| {
                let a = k as f64 / 180.0 * std::f64::consts::TAU;
                [r * a.cos(), r * a.sin()]
            })
            .collect()
    };
    match p.proj {
        P::Orthographic => circle(1.0),
        P::LambertAzimuthal | P::NorthPolarStereo | P::SouthPolarStereo => circle(2.0 - 1e-9),
        _ => {
            // Trace the frame: east edge up, north edge west, west edge down,
            // south edge east, just inside the antimeridian.
            let e = 179.999;
            let mut pts = Vec::new();
            let lat_max = if p.proj == P::Mercator {
                firstlook_render::projection::MERCATOR_MAX_LAT
            } else {
                90.0
            };
            for k in 0..=90 {
                let lat = -lat_max + 2.0 * lat_max * k as f64 / 90.0;
                pts.extend(p.forward(p.lon0 + e, lat));
            }
            for k in 0..=90 {
                let lat = lat_max - 2.0 * lat_max * k as f64 / 90.0;
                pts.extend(p.forward(p.lon0 - e, lat));
            }
            pts
        }
    }
}

/// Longitude/latitude points of an annotation, projected to the screen
/// (a single point is placed if visible).
pub(crate) fn annotation_runs(
    params: &ProjParams,
    pts: &[[f64; 2]],
    to_screen: &dyn Fn([f64; 2]) -> Pos2,
) -> Vec<Vec<Pos2>> {
    if pts.len() == 1 {
        return params
            .forward(pts[0][0], pts[0][1])
            .map(|q| vec![vec![to_screen(q)]])
            .unwrap_or_default();
    }
    params
        .project_line(pts.iter().copied())
        .into_iter()
        .map(|r| r.into_iter().map(to_screen).collect())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_tiles_use_each_levels_own_indices() {
        // One sampled cell, far from the origin.
        let samples = vec![Some([1300.0, 700.0]), None];
        let (nx, ny) = (4096, 2048);
        // Level 0: 256-cell tiles, the tile (5, 2) and its neighbours.
        let l0 = visible_tiles(&samples, nx, ny, 0, false);
        assert!(l0.contains(&(5, 2)) && l0.len() == 9);
        // Level 2: 1024-cell tiles: (1, 0) holds the cell, not (5, 2).
        let l2 = visible_tiles(&samples, nx, ny, 2, false);
        assert!(l2.contains(&(1, 0)));
        assert!(!l2.contains(&(5, 2)));
        assert!(l2.iter().all(|t| t.0 < 4 && t.1 < 2));
        // Wrapping in longitude at the grid's west edge.
        let w = visible_tiles(&[Some([10.0, 10.0])], nx, ny, 0, true);
        assert!(w.contains(&(15, 0)) && w.contains(&(1, 1)));
    }
}
