//! The plot canvas: GPU heatmap with pan/zoom, axes, hover card, colorbar.

use super::{axes, colorbar, hover, line};
use crate::GridscopeApp;
use crate::state::{PlotKind, SliceData};
use egui::{Rect, Sense, Ui, pos2, vec2};
use gridscope_render::{HeatmapPaint, HeatmapStyle};

pub fn show(app: &mut GridscopeApp, ui: &mut Ui) {
    let rect = ui.available_rect_before_wrap();
    let resp = ui.allocate_rect(rect, Sense::click_and_drag());
    app.hover = None;
    let kind = app.plot.as_ref().map(|p| p.kind);
    match kind {
        Some(PlotKind::Heatmap) => heatmap(app, ui, rect, &resp),
        Some(PlotKind::Line) => line::show(app, ui, rect, &resp),
        None => {}
    }
    status_badges(app, ui, rect);
}

fn heatmap(app: &mut GridscopeApp, ui: &mut Ui, rect: Rect, resp: &egui::Response) {
    let dark = ui.visuals().dark_mode;
    let dt = ui.input(|i| i.stable_dt).min(0.1) as f64;
    let registry = app.colormaps.clone();
    let show_grid = app.settings.show_grid;
    let show_card = app.settings.show_hover_card;
    let Some(p) = &mut app.plot else { return };

    // Follow canvas resizes while the user has not panned or zoomed.
    if p.auto_fit && p.last_rect.is_some_and(|r| r.size() != rect.size()) && !p.needs_fit {
        let fit = p.fit_view(rect);
        p.view = Some(fit);
        p.target_view = Some(fit);
    }
    p.last_rect = Some(rect);
    // Fit on first draw and after axis changes; animate later refits.
    if p.needs_fit {
        p.auto_fit = true;
        let fit = p.fit_view(rect);
        if p.view.is_none() || !p.coords_loaded && p.loaded.is_none() {
            p.view = Some(fit);
        }
        p.target_view = Some(fit);
        p.needs_fit = false;
    }
    let (Some(mut view), Some(target)) = (p.view, p.target_view) else {
        return;
    };

    // Interaction.
    if resp.dragged() {
        let d = resp.drag_delta();
        let (xs, ys) = p.signs();
        view.center[0] -= xs * d.x as f64 * view.scale[0];
        view.center[1] -= ys * d.y as f64 * view.scale[1];
        p.target_view = Some(view);
        p.auto_fit = false;
    }
    if resp.double_clicked() {
        p.target_view = Some(p.fit_view(rect));
        p.auto_fit = true;
    }
    if let Some(pointer) = resp.hover_pos() {
        let (scroll, zoom) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
        let factor = (-(scroll as f64) * 0.0018).exp() / zoom as f64;
        if (factor - 1.0).abs() > 1e-6 {
            let m = p.mapping(rect).map(|mut m| {
                m.view = view;
                m
            });
            if let Some(m) = m {
                let before = m.to_index(pointer);
                let fit = p.fit_view(rect);
                let new_scale0 =
                    (view.scale[0] * factor).clamp(fit.scale[0] / 2000.0, fit.scale[0] * 4.0);
                let f = new_scale0 / view.scale[0];
                view.scale = [view.scale[0] * f, view.scale[1] * f];
                let mut m2 = m;
                m2.view = view;
                let after = m2.to_index(pointer);
                view.center[0] += before[0] - after[0];
                view.center[1] += before[1] - after[1];
                p.target_view = Some(view);
                p.auto_fit = false;
            }
        }
    }
    // Smoothly approach the target (reset / refit transitions).
    let target = p.target_view.unwrap_or(target);
    if !view.close_to(&target) {
        let t = 1.0 - (-dt * 14.0).exp();
        view = view.lerp(&target, t);
        ui.ctx().request_repaint();
    } else {
        view = target;
    }
    p.view = Some(view);

    let Some(m) = p.mapping(rect) else { return };
    let painter = ui.painter_at(rect);

    // Data.
    if let Some(l) = &p.loaded
        && let SliceData::D2(s) = &l.data
    {
        let tl = m.to_index(rect.left_top());
        let br = m.to_index(rect.right_bottom());
        let g = |v: f64, start: usize, stride: usize| ((v - start as f64) / stride as f64) as f32;
        let style = HeatmapStyle {
            norm: colorbar::norm_of(p),
            cmap_row: registry.index_of(&p.color.cmap).unwrap_or(0) as u32,
            reversed: p.color.reversed,
            smooth: p.color.smooth,
            opacity: p.color.opacity,
            nan_color: [0.0, 0.0, 0.0, 0.0],
        };
        painter.add(egui_wgpu::Callback::new_paint_callback(
            rect,
            HeatmapPaint {
                layer: p.layer_id,
                grid: s.grid.clone(),
                view_min: [
                    g(tl[0], s.xs.start, s.xs.stride),
                    g(tl[1], s.ys.start, s.ys.stride),
                ],
                view_max: [
                    g(br[0], s.xs.start, s.xs.stride),
                    g(br[1], s.ys.start, s.ys.stride),
                ],
                style,
            },
        ));
    }

    axes::draw(
        &painter,
        &m,
        &axes::AxesSpec {
            x: &p.coords[p.x_dim],
            y: &p.coords[p.y_dim],
            extent: p.extent(),
            grid: show_grid,
        },
        dark,
    );

    let over_bar = if p.loaded.is_some() {
        colorbar::overlay(ui, rect, p, &registry, &mut app.show_cmap_picker)
    } else {
        false
    };

    // Hover readout.
    if let Some(pos) = resp.hover_pos()
        && !resp.dragged()
        && !over_bar
    {
        let idx = m.to_index(pos);
        let (nx, ny) = p.extent();
        if idx[0] >= 0.0 && idx[1] >= 0.0 && idx[0] < nx as f64 && idx[1] < ny as f64 {
            let (ix, iy) = (idx[0] as usize, idx[1] as usize);
            let value = p.loaded.as_ref().and_then(|l| match &l.data {
                SliceData::D2(s) => s.value_at_source(ix, iy),
                _ => None,
            });
            // Outline the hovered cell (or block of cells when decimated).
            let (sx, sy) = match p.loaded.as_ref().map(|l| &l.data) {
                Some(SliceData::D2(s)) => (s.xs.stride, s.ys.stride),
                _ => (1, 1),
            };
            let cx = (ix / sx * sx) as f64;
            let cy = (iy / sy * sy) as f64;
            let cell = Rect::from_two_pos(
                m.to_screen([cx, cy]),
                m.to_screen([cx + sx as f64, cy + sy as f64]),
            );
            if cell.width() > 3.0 {
                painter.rect_stroke(
                    cell,
                    0.0,
                    egui::Stroke::new(1.5, egui::Color32::WHITE),
                    egui::StrokeKind::Outside,
                );
            }
            let readout = hover::readout(p, ix, iy, value);
            if show_card {
                hover::card(ui, rect, pos, p, &registry, &readout);
            }
            app.hover = Some(readout);
        }
    }
}

/// Loading spinner and errors in the canvas corner.
fn status_badges(app: &GridscopeApp, ui: &Ui, rect: Rect) {
    let Some(p) = &app.plot else { return };
    let painter = ui.painter_at(rect);
    let dark = ui.visuals().dark_mode;
    if let Some(pd) = &p.pending
        && pd.started.elapsed().as_millis() > 150
    {
        let r = Rect::from_min_size(rect.right_top() + vec2(-150.0, 10.0), vec2(140.0, 24.0));
        painter.rect_filled(r, 6.0, crate::theme::card_fill(dark));
        let t = ui.input(|i| i.time) as f32;
        let c = pos2(r.left() + 14.0, r.center().y);
        for k in 0..8 {
            let a = k as f32 / 8.0 * std::f32::consts::TAU + t * 6.0;
            let alpha = ((k as f32 / 8.0) * 220.0) as u8;
            painter.circle_filled(
                c + vec2(a.cos(), a.sin()) * 6.0,
                1.6,
                egui::Color32::from_white_alpha(alpha),
            );
        }
        painter.text(
            pos2(r.left() + 28.0, r.center().y),
            egui::Align2::LEFT_CENTER,
            "Loading slice…",
            egui::FontId::proportional(12.0),
            ui.visuals().text_color(),
        );
        ui.ctx().request_repaint();
    }
    if p.loaded.is_none() && p.pending.is_none() && p.error.is_none() {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "Preparing…",
            egui::FontId::proportional(14.0),
            ui.visuals().weak_text_color(),
        );
    }
    if let Some(e) = &p.error {
        painter.text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            format!("Could not read this slice:\n{e}"),
            egui::FontId::proportional(14.0),
            egui::Color32::from_rgb(0xE0, 0x6C, 0x6C),
        );
    }
}
