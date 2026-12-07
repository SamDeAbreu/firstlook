//! A 3-D pane: orbit camera, the offscreen scene and a colorbar.

use super::colorbar::paint_gradient;
use super::layout::PaneCtx;
use super::map_view::{paint_id, range_for};
use crate::Action;
use crate::scene::{SceneData, SceneKind, ScenePane};
use egui::{Align2, Color32, FontId, Rect, Sense, Ui, pos2, vec2};
use firstlook_core::coords::format_data_value;
use firstlook_render::{HeatmapStyle, Norm, SceneContent, ScenePaint};

pub fn show(ctx: &mut PaneCtx, s: &mut ScenePane, ui: &mut Ui) {
    let rect = ui.available_rect_before_wrap();
    let resp = ui.allocate_rect(rect, Sense::click_and_drag());
    let camera_before = s.camera;
    if resp.clicked() || resp.drag_started() {
        ctx.actions.push(Action::Focus(ctx.id));
    }
    if resp.dragged() {
        let d = resp.drag_delta();
        let alt = ui.input(|i| i.modifiers.alt);
        // Right-drag (or Alt-drag) looks around from where the camera is;
        // a plain drag orbits.
        if resp.dragged_by(egui::PointerButton::Secondary) || alt {
            s.camera.look(d.x, d.y);
        } else {
            s.camera.orbit(d.x, d.y);
        }
    }
    // WASD flies the focused 3-D pane: W/S forward and back along the view,
    // A/D sideways, Q/E down and up; Shift goes three times faster.
    if ctx.focused && !ctx.print && !ui.ctx().text_edit_focused() {
        use egui::Key;
        let (k, shift, dt) = ui.input(|i| {
            // Not while Ctrl/Cmd is held (Ctrl+S saves, Ctrl+E exports).
            let plain = !i.modifiers.command && !i.modifiers.ctrl;
            (
                // Held, or pressed and released within this frame.
                [Key::W, Key::S, Key::A, Key::D, Key::Q, Key::E]
                    .map(|k| plain && (i.key_down(k) || i.key_pressed(k))),
                i.modifiers.shift,
                // The time since the last frame (stable_dt is a prediction).
                i.unstable_dt.clamp(1.0 / 240.0, 0.1),
            )
        });
        let axis = |plus: bool, minus: bool| plus as i32 as f32 - minus as i32 as f32;
        let (fwd, right, up) = (axis(k[0], k[1]), axis(k[3], k[2]), axis(k[5], k[4]));
        if fwd != 0.0 || right != 0.0 || up != 0.0 {
            // About a third of the box per second.
            let h = s.half();
            let v = 0.7 * h[0].max(h[1]).max(h[2]) * if shift { 3.0 } else { 1.0 } * dt;
            s.camera.fly(fwd * v, right * v, up * v);
            ui.ctx().request_repaint();
        }
    }
    if resp.hovered() {
        let (scroll, zoom) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
        let f = (-scroll * 0.0018).exp() / zoom;
        if (f - 1.0).abs() > 1e-6 {
            s.camera.zoom(f);
        }
    }
    let dark = ui.visuals().dark_mode;
    let painter = ui.painter_at(rect);
    let ppp = ui.ctx().pixels_per_point();

    if let Some(r) = range_for(
        &mut s.color,
        s.stats.map(|(lo, hi)| firstlook_core::tiles::TileStats {
            min: lo,
            max: hi,
            ..Default::default()
        }),
        s.robust,
    ) {
        s.range = r;
    }
    let globe = s.globe_geom();
    if let Some(data) = &s.data {
        let content = match data {
            SceneData::Surface(g) => SceneContent::Surface { grid: g.clone() },
            SceneData::Volume(v) => SceneContent::Volume {
                vol: v.clone(),
                mode: s.mode,
                steps: s.steps,
                density: s.density,
                opacity: s.curve.lut(),
                iso: s.iso_value() as f32,
            },
            SceneData::Points {
                points, version, ..
            } => SceneContent::Points {
                points: points.clone(),
                version: *version,
                size_px: s.point_size * ppp,
            },
        };
        // Hover: the value and coordinates under the pointer.
        if !ctx.print
            && ctx.settings.show_hover_card
            && !resp.dragged()
            && let Some(ptr) = resp.hover_pos()
            && let Some(h) = firstlook_render::probe(&pick_input(s, rect, ptr, &content, globe))
        {
            let readout = readout(s, &h, globe);
            let swatch = readout.value.and_then(|v| {
                let i = ctx.colormaps.index_of(&s.color.cmap)?;
                let t = scene_norm(s).apply(v) as f32;
                let [r, g, b] = ctx.colormaps.get(i).sample(t, s.color.reversed);
                Some(egui::Color32::from_rgb(r, g, b))
            });
            super::hover::card_with(
                ui,
                rect,
                ptr,
                s.var.display_name(),
                // No units on "the Earth's surface" or "nothing drawn here".
                if readout.value.is_some() {
                    s.var.units().unwrap_or("")
                } else {
                    ""
                },
                swatch,
                &readout,
            );
            *ctx.hover = Some(readout);
        }
        // Double-click: turn around the point under the pointer.
        if resp.double_clicked()
            && let Some(ptr) = resp.interact_pointer_pos()
        {
            let hit = firstlook_render::pick(&pick_input(s, rect, ptr, &content, globe));
            if let Some(t) = hit {
                // Keep the eye where it is: only what it turns around moves.
                let eye = s.camera.eye();
                let off = [eye.x - t[0], eye.y - t[1], eye.z - t[2]];
                let len = (off[0] * off[0] + off[1] * off[1] + off[2] * off[2]).sqrt();
                s.camera.target = t;
                s.camera.distance = len.clamp(0.05, 20.0);
                s.camera.pitch = (off[1] / len.max(1e-6)).asin().clamp(-1.55, 1.55);
                s.camera.yaw = off[0].atan2(off[2]);
            }
        }
        let line = if dark {
            [0.75, 0.75, 0.78, 0.55]
        } else {
            [0.2, 0.2, 0.22, 0.55]
        };
        painter.add(egui_wgpu::Callback::new_paint_callback(
            rect,
            ScenePaint {
                paint_id: paint_id(ctx.id, 15),
                size_px: [
                    (rect.width() * ppp).round() as u32,
                    (rect.height() * ppp).round() as u32,
                ],
                camera: s.camera,
                half: s.half(),
                style: HeatmapStyle {
                    norm: Norm {
                        kind: s.color.norm,
                        vmin: s.range.0,
                        vmax: s.range.1,
                        linthresh: s.color.linthresh,
                        levels: s.color.levels,
                    },
                    cmap_row: ctx.colormaps.index_of(&s.color.cmap).unwrap_or(0) as u32,
                    reversed: s.color.reversed,
                    smooth: false,
                    opacity: s.color.opacity,
                    nan_color: [0.0; 4],
                },
                content,
                // On a grid stretched over the sphere the coastlines mean nothing.
                box_color: if s.show_box && !(globe.is_some() && s.wrapped()) {
                    line
                } else {
                    [0.0; 4]
                },
                crop: s.crop,
                solid_cuts: s.solid_cuts,
                crop_out: s.crop_out,
                globe,
            },
        ));
        // Annotations, projected through the camera (drawn on top).
        let aspect = rect.width() / rect.height().max(1.0);
        for a in ctx.annotations {
            let to_screen = |p: &[f64; 2]| -> Option<egui::Pos2> {
                let w = s.world_of(p[0], p[1], a.z)?;
                if globe.is_some() && behind_the_globe(s.camera.eye().into(), w) {
                    return None;
                }
                let n = s.camera.project(aspect, w)?;
                Some(pos2(
                    rect.center().x + n[0] * rect.width() / 2.0,
                    rect.center().y - n[1] * rect.height() / 2.0,
                ))
            };
            let map = |pts: &[[f64; 2]]| -> Vec<Vec<egui::Pos2>> {
                let mut runs = vec![Vec::new()];
                for p in pts {
                    match to_screen(p) {
                        Some(q) => runs.last_mut().unwrap().push(q),
                        None => runs.push(Vec::new()),
                    }
                }
                runs.retain(|r| !r.is_empty());
                runs
            };
            a.paint(&painter, &map);
        }
        // The globe shows its own orientation (pole up, coastlines).
        if !ctx.print && globe.is_none() {
            orientation(&painter, rect, s, dark);
        }
        // Compact colorbar.
        if !ctx.print
            && let Some(i) = ctx.colormaps.index_of(&s.color.cmap)
        {
            let bar = Rect::from_min_size(
                pos2(rect.center().x - 140.0, rect.bottom() - 34.0),
                vec2(280.0, 12.0),
            );
            let card = bar.expand2(vec2(60.0, 10.0));
            painter.rect_filled(card, 6.0, crate::theme::card_fill(dark));
            paint_gradient(&painter, bar, ctx.colormaps.get(i), s.color.reversed);
            let text = ui.visuals().text_color();
            painter.text(
                pos2(bar.left() - 6.0, bar.center().y),
                Align2::RIGHT_CENTER,
                format_data_value(s.range.0),
                FontId::proportional(11.0),
                text,
            );
            painter.text(
                pos2(bar.right() + 6.0, bar.center().y),
                Align2::LEFT_CENTER,
                format_data_value(s.range.1),
                FontId::proportional(11.0),
                text,
            );
            let label = match s.var.units() {
                Some(u) => format!("{} ({u})", s.var.name),
                None => s.var.name.clone(),
            };
            painter.text(
                pos2(bar.center().x, bar.top() - 3.0),
                Align2::CENTER_BOTTOM,
                label,
                FontId::proportional(11.0),
                ui.visuals().weak_text_color(),
            );
        }
    }
    let msg = if let Some(e) = &s.error {
        Some((e.clone(), Color32::from_rgb(0xE0, 0x6C, 0x6C)))
    } else if s.loading.is_some() {
        ui.ctx().request_repaint();
        Some((
            format!("Reading the {}…", s.kind.label().to_lowercase()),
            ui.visuals().text_color(),
        ))
    } else if s.kind == SceneKind::Points && s.points.is_none() {
        Some(("No longitude/latitude (or x/y) variables with the same dimensions to place the points.".into(), ui.visuals().weak_text_color()))
    } else {
        None
    };
    if let Some((m, c)) = msg {
        painter.text(
            rect.left_top() + vec2(12.0, 12.0),
            Align2::LEFT_TOP,
            m,
            FontId::proportional(13.0),
            c,
        );
    }
    if s.link_view && s.camera != camera_before {
        ctx.actions.push(Action::SyncCamera(ctx.id));
    }
}

/// Axes in the bottom-left corner that turn with the camera: east, north and
/// up, named after the data's dimensions, so several 3-D panes can be
/// compared at a glance.
fn orientation(painter: &egui::Painter, rect: Rect, s: &ScenePane, dark: bool) {
    let r = 32.0;
    let center = pos2(rect.left() + 54.0, rect.bottom() - 54.0);
    // World: x east, y up, z south.
    let axes = [
        (
            [1.0, 0.0, 0.0],
            s.axis_name(0),
            egui::Color32::from_rgb(220, 70, 60),
        ),
        (
            [0.0, 0.0, -1.0],
            s.axis_name(1),
            egui::Color32::from_rgb(70, 170, 80),
        ),
        (
            [0.0, 1.0, 0.0],
            s.axis_name(2),
            egui::Color32::from_rgb(70, 120, 230),
        ),
    ];
    let mut drawn: Vec<([f32; 3], String, egui::Color32)> = axes
        .into_iter()
        .map(|(d, name, c)| (s.camera.view_dir(d), name, c))
        .collect();
    // Farthest first, so nearer axes draw over them.
    drawn.sort_by(|a, b| a.0[2].total_cmp(&b.0[2]));
    painter.circle_filled(
        center,
        r + 16.0,
        crate::theme::card_fill(dark).gamma_multiply(0.85),
    );
    for (v, name, color) in drawn {
        let tip = center + vec2(v[0], -v[1]) * r;
        // Axes pointing away from the viewer are drawn fainter.
        let c = if v[2] < -0.2 {
            color.gamma_multiply(0.55)
        } else {
            color
        };
        painter.line_segment([center, tip], egui::Stroke::new(2.0, c));
        painter.circle_filled(tip, 2.5, c);
        let label_at = center + vec2(v[0], -v[1]) * (r + 9.0);
        let short: String = name.chars().take(6).collect();
        painter.text(
            label_at,
            egui::Align2::CENTER_CENTER,
            short,
            egui::FontId::proportional(11.0),
            c,
        );
    }
}

/// On the globe: whether `w` is on the far side, behind the sphere through
/// it (the Earth and the layer it lies on), as seen from `eye`.
fn behind_the_globe(eye: [f32; 3], w: [f32; 3]) -> bool {
    let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let d = sub(w, eye);
    let len = dot(d, d).sqrt();
    if len < 1e-6 {
        return false;
    }
    let d = [d[0] / len, d[1] / len, d[2] / len];
    // A sphere just inside the point's own radius.
    let r = dot(w, w).sqrt() * 0.995;
    let b = dot(eye, d);
    let c = dot(eye, eye) - r * r;
    let disc = b * b - c;
    if disc <= 0.0 {
        return false;
    }
    let t = -b - disc.sqrt();
    t > 0.0 && t < len
}

fn scene_norm(s: &ScenePane) -> Norm {
    Norm {
        kind: s.color.norm,
        vmin: s.range.0,
        vmax: s.range.1,
        linthresh: s.color.linthresh,
        levels: s.color.levels,
    }
}

/// The ray through screen point `ptr` of the view in `rect`.
fn pick_input<'a>(
    s: &ScenePane,
    rect: Rect,
    ptr: egui::Pos2,
    content: &'a SceneContent,
    globe: Option<firstlook_render::GlobeGeom>,
) -> firstlook_render::PickInput<'a> {
    firstlook_render::PickInput {
        camera: s.camera,
        aspect: rect.width() / rect.height().max(1.0),
        ndc: [
            (ptr.x - rect.center().x) / (rect.width() / 2.0),
            (rect.center().y - ptr.y) / (rect.height() / 2.0),
        ],
        half: s.half(),
        crop: s.crop,
        crop_out: s.crop_out,
        norm: scene_norm(s),
        reversed: s.color.reversed,
        content,
        globe,
    }
}

/// The hover card's contents for what is under the pointer.
fn readout(
    s: &ScenePane,
    h: &firstlook_render::Probe,
    globe: Option<firstlook_render::GlobeGeom>,
) -> crate::HoverReadout {
    let mut at = s.coords_at(h.pos);
    // On the globe, nothing drawn in front: the pointer is on the Earth.
    let r = (h.pos[0] * h.pos[0] + h.pos[1] * h.pos[1] + h.pos[2] * h.pos[2]).sqrt();
    let on_earth = h.value.is_none() && globe.is_some_and(|g| r <= g.r_in * 1.001);
    if on_earth {
        at[2] = None;
    }
    let mut coords = Vec::new();
    // The drawn axes: x and y, and the vertical where there is one.
    let axes = match s.kind {
        SceneKind::Surface => 2,
        _ => 3,
    };
    for (k, v) in at.iter().enumerate().take(axes) {
        let Some(v) = *v else { continue };
        let dim = match k {
            0 => Some(s.x_dim),
            1 => Some(s.y_dim),
            _ => s.z_dim,
        };
        let text = match dim.and_then(|d| s.coords.get(d)) {
            Some(c) if s.points.is_none() => super::axes::format_coord(c, v, true),
            _ => format_data_value(v),
        };
        coords.push((s.axis_name(k), text));
    }
    // The other dimensions at their current step (time, …).
    if s.points.is_none() {
        for d in s.free_dims() {
            if let (Some(c), Some(&i)) = (s.coords.get(d), s.indices.get(d)) {
                coords.push((
                    c.dim.dim.clone(),
                    super::axes::format_coord(c, c.value(i), true),
                ));
            }
        }
    }
    let value = h.value.map(|v| v as f64).filter(|v| v.is_finite());
    crate::HoverReadout {
        value,
        value_text: match value {
            Some(v) => format_data_value(v),
            None if on_earth && s.wrapped() => "inside the shell".into(),
            None if on_earth => "the Earth's surface".into(),
            None => "nothing drawn here".into(),
        },
        coords,
    }
}

#[cfg(test)]
mod tests {
    use super::behind_the_globe;

    #[test]
    fn annotations_on_the_far_side_of_the_globe_are_hidden() {
        let eye = [0.0, 0.0, 3.0];
        // Facing the eye: seen; on the far side: hidden.
        assert!(!behind_the_globe(eye, [0.0, 0.0, 0.6]));
        assert!(behind_the_globe(eye, [0.0, 0.0, -0.6]));
        // Near the edge, still on the near side: seen.
        assert!(!behind_the_globe(eye, [0.59, 0.0, 0.1]));
        assert!(behind_the_globe(eye, [0.59, 0.0, -0.1]));
    }
}
