//! Hover readout: value, units and coordinates under the pointer, shown as
//! a card next to the pointer (Octant-style).

use super::axes::format_coord;
use crate::HoverReadout;
use crate::panes::MapPane as Plot;
use crate::theme;
use egui::{Align2, Color32, FontId, Pos2, Rect, Stroke, Ui, pos2, vec2};
use firstlook_core::coords::format_data_value;
use firstlook_render::ColormapRegistry;

pub fn readout(p: &Plot, ix: usize, iy: usize, value: Option<f32>) -> HoverReadout {
    let mut coords = Vec::new();
    for d in 0..p.var.ndim() {
        let i = if d == p.x_dim {
            ix
        } else if d == p.y_dim {
            iy
        } else {
            p.indices[d]
        };
        let c = &p.coords[d];
        coords.push((c.dim.dim.clone(), format_coord(c, c.value(i), true)));
    }
    let v = value.map(|v| v as f64).filter(|v| v.is_finite());
    HoverReadout {
        value: v,
        value_text: match value {
            None => "not loaded".into(),
            Some(_) => match v {
                Some(v) => format_data_value(v),
                None => "missing".into(),
            },
        },
        coords,
    }
}

pub fn card(
    ui: &Ui,
    canvas: Rect,
    pointer: Pos2,
    p: &Plot,
    registry: &ColormapRegistry,
    r: &HoverReadout,
) {
    let swatch = r.value.map(|v| {
        let norm = super::colorbar::norm_of(p);
        let cm = registry.get(registry.index_of(&p.color.cmap).unwrap_or(0));
        let [cr, cg, cb] = cm.sample(norm.apply(v) as f32, p.color.reversed);
        Color32::from_rgb(cr, cg, cb)
    });
    card_with(
        ui,
        canvas,
        pointer,
        p.var.display_name(),
        p.var.units().unwrap_or(""),
        swatch,
        r,
    );
}

/// The hover card: a title, the value with its color and units, and the
/// coordinates.
pub fn card_with(
    ui: &Ui,
    canvas: Rect,
    pointer: Pos2,
    title: &str,
    units: &str,
    swatch_color: Option<Color32>,
    r: &HoverReadout,
) {
    let dark = ui.visuals().dark_mode;
    let painter = ui.ctx().layer_painter(egui::LayerId::new(
        egui::Order::Tooltip,
        ui.scope_id().with("hover_card"),
    ));
    let text = ui.visuals().text_color();
    let strong = ui.visuals().strong_text_color();
    let weak = ui.visuals().weak_text_color();

    let title = painter.layout_no_wrap(title.to_string(), FontId::proportional(12.0), strong);
    let value = painter.layout_no_wrap(r.value_text.clone(), FontId::proportional(19.0), strong);
    let units = painter.layout_no_wrap(units.to_string(), FontId::proportional(15.0), weak);
    let mut coord_job = egui::text::LayoutJob::default();
    for (k, (name, val)) in r.coords.iter().enumerate() {
        if k > 0 {
            coord_job.append(
                "   ",
                0.0,
                egui::TextFormat::simple(FontId::proportional(11.5), weak),
            );
        }
        coord_job.append(
            name,
            0.0,
            egui::TextFormat::simple(FontId::proportional(11.5), weak),
        );
        coord_job.append(
            &format!(" {val}"),
            0.0,
            egui::TextFormat::simple(FontId::proportional(11.5), text),
        );
    }
    coord_job.wrap.max_width = 360.0;
    let coords = painter.layout_job(coord_job);

    let pad = 10.0;
    let swatch = 12.0;
    let row_w = swatch + 8.0 + value.size().x + 6.0 + units.size().x;
    let w = title.size().x.max(row_w).max(coords.size().x) + pad * 2.0;
    let h = pad + title.size().y + 6.0 + value.size().y + 8.0 + coords.size().y + pad;
    let mut origin = pointer + vec2(18.0, 18.0);
    if origin.x + w > canvas.right() - 4.0 {
        origin.x = pointer.x - 18.0 - w;
    }
    if origin.y + h > canvas.bottom() - 4.0 {
        origin.y = pointer.y - 18.0 - h;
    }
    // Flipped or not, it stays in the pane (in a narrow pane it may cover
    // the pointer rather than spill over the panels beside it).
    origin.x = origin
        .x
        .min(canvas.right() - 4.0 - w)
        .max(canvas.left() + 4.0);
    origin.y = origin
        .y
        .min(canvas.bottom() - 4.0 - h)
        .max(canvas.top() + 4.0);
    let card = Rect::from_min_size(origin, vec2(w, h));
    painter.rect(
        card,
        8.0,
        theme::card_fill(dark),
        Stroke::new(1.0, ui.visuals().window_stroke.color),
        egui::StrokeKind::Inside,
    );

    let mut y = card.top() + pad;
    painter.galley(pos2(card.left() + pad, y), title, strong);
    y += 18.0 + 4.0;
    let sw = Rect::from_min_size(
        pos2(card.left() + pad, y + value.size().y / 2.0 - swatch / 2.0),
        vec2(swatch, swatch),
    );
    match swatch_color {
        Some(c) => {
            painter.rect_filled(sw, 2.0, c);
        }
        None => {
            painter.rect_stroke(sw, 2.0, Stroke::new(1.0, weak), egui::StrokeKind::Inside);
        }
    }
    let vx = sw.right() + 8.0;
    let vw = value.size().x;
    painter.galley(pos2(vx, y), value, strong);
    painter.galley(pos2(vx + vw + 6.0, y + 3.0), units, weak);
    y += 26.0 + 4.0;
    painter.line_segment(
        [pos2(card.left() + pad, y), pos2(card.right() - pad, y)],
        Stroke::new(1.0, ui.visuals().window_stroke.color),
    );
    painter.galley(pos2(card.left() + pad, y + 5.0), coords, text);
    let _ = Align2::LEFT_TOP;
}
