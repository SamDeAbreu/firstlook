//! A map of a curvilinear or unstructured grid: cells drawn as polygons
//! through the pane's projection, with coastlines, graticule, hover and
//! picking.

use super::colorbar::paint_gradient;
use super::geo_view::{coast_stroke, graticule_stroke, outline};
use super::layout::PaneCtx;
use super::map_view::{paint_id, range_for};
use crate::Action;
use crate::mesh_pane::MeshPane;
use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Shape, Stroke, Ui, pos2, vec2};
use firstlook_core::coords::format_data_value;
use firstlook_render::coast::{Detail, coastlines, graticule};
use firstlook_render::{HeatmapStyle, MeshPaint, Norm};

pub fn show(ctx: &mut PaneCtx, m: &mut MeshPane, ui: &mut Ui) {
    let rect = ui.available_rect_before_wrap();
    let resp = ui.allocate_rect(rect, Sense::click_and_drag());
    if resp.clicked() || resp.drag_started() {
        ctx.actions.push(Action::Focus(ctx.id));
    }
    let dark = ui.visuals().dark_mode;
    let dt = ui.input(|i| i.stable_dt).min(0.1) as f64;
    let mut params = m.projection;

    // ---- View ----
    if (m.needs_fit && m.geom.is_some()) || m.geo_view.is_none() {
        let fit = m.fit(rect);
        if m.geo_view.is_none() || m.needs_fit {
            m.geo_view = Some(fit);
        }
        m.geo_target = Some(fit);
        m.needs_fit = m.geom.is_none();
    }
    let mut view = m.geo_view.unwrap();
    let mut target = m.geo_target.unwrap_or(view);
    // Keep what was visible in view when the pane is resized.
    if let Some(old) = m.last_size
        && old != rect.size()
        && rect.width() > 1.0
        && rect.height() > 1.0
    {
        let was_fit = m.fit(Rect::from_min_size(rect.min, old));
        if target.close_to(&was_fit) {
            // Still the automatic fit: fit the new size.
            view = m.fit(rect);
            target = view;
        } else {
            let k = ((old.x / rect.width()).max(old.y / rect.height())) as f64;
            view.scale *= k;
            target.scale *= k;
        }
    }
    m.last_size = Some(rect.size());
    m.last_rect = Some(rect);
    let before = (target, params);
    let shift = ui.input(|i| i.modifiers.shift);
    let area_mode = shift || m.tool == super::tools::Tool::Box || m.area_drag.is_some();
    if super::tools::pans(&resp, m.tool, area_mode) {
        let d = resp.drag_delta();
        if params.proj.rotates() {
            let k = view.scale.to_degrees();
            params.lon0 = (params.lon0 - d.x as f64 * k + 540.0).rem_euclid(360.0) - 180.0;
            params.lat0 = (params.lat0 + d.y as f64 * k).clamp(-90.0, 90.0);
            m.projection = params;
        } else {
            target.center[0] -= d.x as f64 * view.scale;
            target.center[1] += d.y as f64 * view.scale;
            view.center = target.center;
        }
    }
    if resp.double_clicked() {
        target = m.fit(rect);
    }
    if let Some(pointer) = resp.hover_pos() {
        let (scroll, zoom) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
        let factor = (-(scroll as f64) * 0.0018).exp() / zoom as f64;
        if (factor - 1.0).abs() > 1e-6 {
            let fit = m.fit(rect);
            let before = target.to_plane(rect, pointer);
            target.scale = (target.scale * factor).clamp(fit.scale / 5000.0, fit.scale * 3.0);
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

    // ---- Color range ----
    if let Some(r) = range_for(
        &mut m.color,
        m.stats.map(|(lo, hi)| firstlook_core::tiles::TileStats {
            min: lo,
            max: hi,
            ..Default::default()
        }),
        m.robust,
    ) {
        m.range = r;
    }

    // ---- Draw ----
    let painter = ui.painter_at(rect);
    let to_screen = |q: [f64; 2]| view.to_screen(rect, q);
    let ocean = if dark {
        Color32::from_rgb(0x1C, 0x20, 0x26)
    } else {
        Color32::from_rgb(0xE8, 0xEC, 0xF0)
    };
    let edge = outline(&params);
    if edge.len() > 2 {
        painter.add(Shape::convex_polygon(
            edge.iter().map(|q| to_screen(*q)).collect(),
            ocean,
            Stroke::NONE,
        ));
    }
    let (wmin, wmax) = view.window(rect);
    if let (Some(g), Some(v)) = (&m.geom, &m.values) {
        // Cells under a pixel: their means over coarser bins (hover and
        // the tools still use the cells).
        let px = view.scale / ui.ctx().pixels_per_point() as f64;
        let (mesh, values) = match g
            .lod_at(px)
            .and_then(|l| Some((g.lod_triangles.get(l)?, m.lod_values.as_ref()?.get(l)?)))
        {
            Some((t, lv)) => (t.clone(), lv.clone()),
            None => (g.triangles.clone(), v.clone()),
        };
        painter.add(egui_wgpu::Callback::new_paint_callback(
            rect,
            MeshPaint {
                paint_id: paint_id(ctx.id, 14),
                mesh,
                values,
                params,
                plane_min: wmin,
                plane_max: wmax,
                style: HeatmapStyle {
                    norm: Norm {
                        kind: m.color.norm,
                        vmin: m.range.0,
                        vmax: m.range.1,
                        linthresh: m.color.linthresh,
                        levels: m.color.levels,
                    },
                    cmap_row: ctx.colormaps.index_of(&m.color.cmap).unwrap_or(0) as u32,
                    reversed: m.color.reversed,
                    smooth: false,
                    opacity: m.color.opacity,
                    nan_color: [0.0; 4],
                },
            },
        ));
    }
    let span_deg = (wmax[0] - wmin[0]).to_degrees();
    let draw_lines = |lines: &[Vec<[f64; 2]>], stroke: Stroke| {
        for line in lines {
            for run in params.project_line(line.iter().copied()) {
                painter.add(Shape::line(
                    run.into_iter().map(to_screen).collect(),
                    stroke,
                ));
            }
        }
    };
    if m.graticule {
        let step = if span_deg > 120.0 {
            30.0
        } else if span_deg > 40.0 {
            10.0
        } else if span_deg > 10.0 {
            5.0
        } else {
            1.0
        };
        {
            let mut g = graticule_stroke(dark);
            g.width *= ctx.line_scale;
            draw_lines(&graticule(step), g);
        }
    }
    if m.coastlines {
        draw_lines(
            coastlines(if span_deg > 100.0 {
                Detail::Coarse
            } else {
                Detail::Medium
            }),
            {
                let mut s = coast_stroke(dark);
                s.width *= ctx.line_scale;
                s
            },
        );
    }
    let ann_map = |pts: &[[f64; 2]]| -> Vec<Vec<Pos2>> {
        super::geo_view::annotation_runs(&params, pts, &to_screen)
    };
    for a in ctx.annotations {
        a.paint(&painter, &ann_map);
    }
    if edge.len() > 2 {
        let mut pts: Vec<Pos2> = edge.iter().map(|q| to_screen(*q)).collect();
        pts.push(pts[0]);
        painter.add(Shape::line(
            pts,
            Stroke::new(1.2 * ctx.line_scale, ui.visuals().weak_text_color()),
        ));
    }
    if let Some(g) = m.geom.as_ref().filter(|_| m.show_marks) {
        for mk in &m.markers {
            let [lon, lat] = g.geometry.centers[mk.cell];
            if let Some(q) = params.forward(lon, lat) {
                painter.circle(
                    to_screen(q),
                    5.5,
                    mk.color,
                    Stroke::new(2.0, Color32::WHITE),
                );
            }
        }
    }

    // Areas and section lines taken here.
    let ll_runs = |ll: Vec<[f64; 2]>| -> Vec<Vec<Pos2>> {
        params
            .project_line(ll)
            .into_iter()
            .map(|r| r.into_iter().map(to_screen).collect())
            .collect()
    };
    // A great circle between two longitude/latitude points, sampled.
    let arc = |a: [f64; 2], b: [f64; 2]| -> Vec<[f64; 2]> {
        let n = ((firstlook_core::mesh::angle_between(a, b).to_degrees() * 2.0).ceil() as usize)
            .clamp(2, 720);
        (0..=n)
            .map(|k| firstlook_core::mesh::great_circle_at(a, b, k as f64 / n as f64))
            .collect()
    };
    if m.show_marks {
        for a in &m.areas {
            let mut ll = a.outline.clone();
            if let Some(f) = ll.first().copied() {
                ll.push(f);
            }
            for run in ll_runs(ll) {
                painter.add(Shape::line(run, Stroke::new(2.0, a.color)));
            }
        }
        for t in &m.transects {
            for run in ll_runs(arc(t.ends[0], t.ends[1])) {
                super::tools::paint_transect(&painter, &run);
            }
        }
    }

    // ---- Colorbar ----
    if m.values.is_some()
        && !ctx.print
        && let Some(i) = ctx.colormaps.index_of(&m.color.cmap)
    {
        let bar = Rect::from_min_size(
            pos2(rect.center().x - 140.0, rect.bottom() - 34.0),
            vec2(280.0, 12.0),
        );
        painter.rect_filled(
            bar.expand2(vec2(60.0, 10.0)),
            6.0,
            crate::theme::card_fill(dark),
        );
        paint_gradient(&painter, bar, ctx.colormaps.get(i), m.color.reversed);
        let text = ui.visuals().text_color();
        painter.text(
            pos2(bar.left() - 6.0, bar.center().y),
            Align2::RIGHT_CENTER,
            format_data_value(m.range.0),
            FontId::proportional(11.0),
            text,
        );
        painter.text(
            pos2(bar.right() + 6.0, bar.center().y),
            Align2::LEFT_CENTER,
            format_data_value(m.range.1),
            FontId::proportional(11.0),
            text,
        );
        let label = match m.var.units() {
            Some(u) => format!("{} ({u})", m.var.name),
            None => m.var.name.clone(),
        };
        painter.text(
            pos2(bar.center().x, bar.top() - 3.0),
            Align2::CENTER_BOTTOM,
            label,
            FontId::proportional(11.0),
            ui.visuals().weak_text_color(),
        );
    }

    // ---- Tools, hover and pick ----
    // A figure panel not selected for editing only pans and zooms.
    if ctx.print && !ctx.tools {
        m.tool = super::tools::Tool::Pan;
    }
    let strip = if ctx.exporting && !ctx.tools {
        Rect::NOTHING
    } else {
        super::tools::toolbar(
            ui,
            rect,
            ui.scope_id().with(("mesh_tools", ctx.id)),
            &super::tools::Tool::MESH,
            &mut m.tool,
            &mut m.draft,
        )
    };
    // ---- Area and line gestures (in the projection plane). ----
    if resp.drag_started_by(egui::PointerButton::Primary)
        && (shift || m.tool == super::tools::Tool::Box)
        && (!ctx.print || ctx.tools)
        && let Some(p) = resp.interact_pointer_pos()
        && !strip.contains(p)
    {
        m.area_drag = Some(view.to_plane(rect, p));
    }
    if let (Some(a), Some(p)) = (m.area_drag, ui.input(|i| i.pointer.interact_pos())) {
        let b = view.to_plane(rect, p);
        let corners = vec![a, [b[0], a[1]], b, [a[0], b[1]]];
        let r = Rect::from_two_pos(to_screen(a), to_screen(b));
        painter.rect_stroke(
            r,
            0.0,
            Stroke::new(1.5, Color32::WHITE),
            egui::StrokeKind::Middle,
        );
        if resp.drag_stopped() || !ui.input(|i| i.pointer.primary_down()) {
            m.area_drag = None;
            if r.width() > 2.0 && r.height() > 2.0 {
                ctx.actions.push(Action::MeshArea {
                    pane: ctx.id,
                    poly: corners,
                    boxed: true,
                });
            }
        }
    }
    if !ctx.print || ctx.tools {
        let tool = m.tool;
        let path = |pts: &[[f64; 2]], closed: bool| -> Vec<Vec<Pos2>> {
            // A section follows the great circle; areas are drawn in the
            // plane they are tested in.
            if tool == super::tools::Tool::Line
                && !closed
                && pts.len() == 2
                && let (Some(a), Some(b)) = (
                    params.inverse(pts[0][0], pts[0][1]),
                    params.inverse(pts[1][0], pts[1][1]),
                )
            {
                return ll_runs(arc(a, b));
            }
            vec![
                super::tools::densify(pts, closed, 1)
                    .into_iter()
                    .map(to_screen)
                    .collect(),
            ]
        };
        match super::tools::gestures(
            ui,
            &resp,
            m.tool,
            &mut m.draft,
            &|p| (!strip.contains(p)).then(|| view.to_plane(rect, p)),
            &path,
        ) {
            Some(super::tools::Gesture::Polygon(poly)) => ctx.actions.push(Action::MeshArea {
                pane: ctx.id,
                poly,
                boxed: false,
            }),
            Some(super::tools::Gesture::Line(a, b)) => {
                if let (Some(a), Some(b)) = (params.inverse(a[0], a[1]), params.inverse(b[0], b[1]))
                {
                    ctx.actions.push(Action::MeshLine { pane: ctx.id, a, b });
                }
            }
            _ => {}
        }
    }
    let cell_at = |p: Pos2| -> Option<usize> {
        let g = m.geom.as_ref()?;
        let q = view.to_plane(rect, p);
        let [lon, lat] = params.inverse(q[0], q[1])?;
        g.geometry.cell_at(lon, lat)
    };
    if resp.clicked()
        && (!ctx.print || ctx.tools)
        && m.tool == super::tools::Tool::Point
        && ctx.focused
        && let Some(p) = resp.interact_pointer_pos()
        && !strip.contains(p)
        && let Some(c) = cell_at(p)
    {
        ctx.actions.push(Action::PickCell {
            pane: ctx.id,
            cell: c,
        });
    }
    if let Some(pos) = resp.hover_pos()
        && !resp.dragged()
        && !ctx.exporting
        && let Some(c) = cell_at(pos)
        && let Some(g) = &m.geom
    {
        let v = m.values.as_ref().and_then(|v| v.data.get(c).copied());
        let q = view.to_plane(rect, pos);
        if let Some(ll) = params.inverse(q[0], q[1]) {
            ctx.share_pointer(super::pointer::At::LonLat(ll), None);
        }
        let poly: Vec<Pos2> = g
            .geometry
            .polygon(c)
            .iter()
            .filter_map(|q| params.forward(q[0] as f64, q[1] as f64).map(to_screen))
            .collect();
        if poly.len() > 2 {
            let mut closed = poly.clone();
            closed.push(poly[0]);
            painter.add(Shape::line(closed, Stroke::new(1.5, Color32::WHITE)));
        }
        let value = match v {
            Some(x) if x.is_finite() => format!(
                "{} {}",
                format_data_value(x as f64),
                m.var.units().unwrap_or("")
            ),
            Some(_) => "missing".into(),
            None => "…".into(),
        };
        let [lon, lat] = g.geometry.centers[c];
        let idx: Vec<String> = m
            .spec
            .dims
            .iter()
            .zip(g.geometry.cell_indices(c))
            .map(|(&d, i)| format!("{} {i}", m.var.dims[d].name))
            .collect();
        let lines = [
            (m.var.display_name().to_string(), true),
            (value.clone(), true),
            (
                format!(
                    "{:.3}°{}, {:.3}°{}",
                    lat.abs(),
                    if lat >= 0.0 { "N" } else { "S" },
                    lon.abs(),
                    if lon >= 0.0 { "E" } else { "W" }
                ),
                false,
            ),
            (format!("cell {}", idx.join(", ")), false),
        ];
        let w = 230.0;
        let r = Rect::from_min_size(pos + vec2(16.0, 16.0), vec2(w, 76.0));
        let r = r.translate(vec2(
            if r.right() > rect.right() {
                -w - 32.0
            } else {
                0.0
            },
            if r.bottom() > rect.bottom() {
                -110.0
            } else {
                0.0
            },
        ));
        painter.rect_filled(r, 6.0, crate::theme::card_fill(dark));
        for (k, (t, strong)) in lines.iter().enumerate() {
            painter.text(
                r.left_top() + vec2(10.0, 8.0 + 16.0 * k as f32),
                Align2::LEFT_TOP,
                t,
                FontId::proportional(if *strong { 13.0 } else { 11.5 }),
                if *strong {
                    ui.visuals().strong_text_color()
                } else {
                    ui.visuals().weak_text_color()
                },
            );
        }
        *ctx.hover = Some(crate::HoverReadout {
            value: v.map(|x| x as f64),
            value_text: value,
            coords: vec![
                ("lat".into(), format!("{lat:.3}")),
                ("lon".into(), format!("{lon:.3}")),
            ],
        });
    }

    // ---- The pointer over another linked pane. ----
    if let Some(ptr) = ctx.pointer.clone()
        && let super::pointer::At::LonLat([lon, lat]) = ptr.at
        && let Some(q) = params.forward(lon, lat)
    {
        let label = match m.geom.as_ref().and_then(|g| g.geometry.cell_at(lon, lat)) {
            Some(c) => super::pointer::value_label(
                m.values.as_ref().and_then(|v| v.data.get(c).copied()),
                m.var.units(),
            ),
            None => String::new(),
        };
        super::pointer::crosshair(&painter, rect, to_screen(q), &label, dark);
    }

    // ---- Status ----
    let msg = if let Some(e) = &m.error {
        Some((e.clone(), Color32::from_rgb(0xE0, 0x6C, 0x6C)))
    } else if m.geom.is_none() {
        ui.ctx().request_repaint();
        Some((
            format!("Reading the {}…", m.spec.kind.label()),
            ui.visuals().text_color(),
        ))
    } else if m.loading.is_some() && m.values.is_none() {
        ui.ctx().request_repaint();
        Some(("Reading values…".to_string(), ui.visuals().text_color()))
    } else {
        None
    };
    if let Some((t, c)) = msg {
        painter.text(
            rect.left_top() + vec2(12.0, 12.0),
            Align2::LEFT_TOP,
            t,
            FontId::proportional(13.0),
            c,
        );
    }
}
