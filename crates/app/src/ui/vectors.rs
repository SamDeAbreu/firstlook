//! Vector arrows on maps: an eastward/northward pair (wind, currents) drawn
//! as arrows on a regular screen grid, from the same tiles as the heatmap,
//! so they work on every projection and with remote data.

use super::layout::PaneCtx;
use super::map_view::{key, want};
use crate::panes::MapPane;
use egui::{Color32, Painter, Pos2, Rect, Stroke, Vec2, pos2, vec2};
use firstlook_core::tiles::TILE;

/// Where arrows go and which way is which on screen.
pub(crate) struct Placement<'a> {
    /// Source cell coordinates under a screen point (cell `k` spans
    /// `[k, k + 1)`), if the point shows data.
    pub locate: &'a dyn Fn(Pos2) -> Option<[f64; 2]>,
    /// Screen directions of east and north at a screen point, at any common
    /// scale: arrows take their direction from these and their length from
    /// the speed.
    pub basis: &'a dyn Fn(Pos2) -> Option<(Vec2, Vec2)>,
}

/// Request the tiles the arrows need and draw them (with a key to their
/// scale in the corner). `level` and `overview` are the heatmap's.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw(
    ctx: &mut PaneCtx,
    m: &mut MapPane,
    painter: &Painter,
    rect: Rect,
    level: u32,
    overview: u32,
    overview_tiles: &[(usize, usize)],
    tiles_at: &dyn Fn(u32) -> Vec<(usize, usize)>,
    place: &Placement,
    dark: bool,
) {
    let Some(vec) = m.vectors.as_ref().filter(|v| v.visible) else {
        return;
    };
    let (Some(pu), Some(pv)) = (m.plane_of(&vec.u), m.plane_of(&vec.v)) else {
        return;
    };
    for plane in [&pu, &pv] {
        for t in overview_tiles {
            want(ctx, m.dataset, key(plane, overview, *t), 1);
        }
        if level < overview {
            for t in tiles_at(level) {
                want(ctx, m.dataset, key(plane, level, t), 2);
            }
        }
    }
    // The reference speed: a high speed of the whole field (90th
    // percentile), so typical arrows are a fraction of the spacing.
    let mut speeds: Vec<f32> = vec![];
    for t in overview_tiles {
        if let (Some(a), Some(b)) = (
            ctx.store.get(&key(&pu, overview, *t)),
            ctx.store.get(&key(&pv, overview, *t)),
        ) && a.data.len() == b.data.len()
        {
            speeds.extend(
                a.data
                    .iter()
                    .zip(b.data.iter())
                    .map(|(u, v)| u.hypot(*v))
                    .filter(|s| s.is_finite()),
            );
        }
    }
    if !speeds.is_empty() {
        let k = ((speeds.len() - 1) as f64 * 0.9) as usize;
        let (_, q, _) = speeds.select_nth_unstable_by(k, |a, b| a.total_cmp(b));
        if *q > 0.0 {
            m.vectors.as_mut().expect("checked").ref_speed = Some(*q);
        }
    }
    let vec = m.vectors.as_ref().expect("checked");
    let Some(reference) = vec.ref_speed else {
        return;
    };
    let (nx, ny) = m.extent();
    let mut value = |ix: usize, iy: usize| -> Option<(f32, f32)> {
        for l in level..=overview {
            let t = (ix / (TILE << l), iy / (TILE << l));
            if let (Some(a), Some(b)) = (
                ctx.store.get(&key(&pu, l, t)),
                ctx.store.get(&key(&pv, l, t)),
            ) {
                return Some((a.value_at_source(ix, iy)?, b.value_at_source(ix, iy)?));
            }
        }
        None
    };
    let spacing = vec.spacing.max(8.0);
    let unit = spacing * 0.9 * vec.scale / reference;
    let (fg, halo) = if dark {
        (
            Color32::from_white_alpha(230),
            Color32::from_black_alpha(110),
        )
    } else {
        (
            Color32::from_black_alpha(220),
            Color32::from_white_alpha(140),
        )
    };
    let mut y = rect.top() + spacing * 0.5;
    while y < rect.bottom() {
        let mut x = rect.left() + spacing * 0.5;
        while x < rect.right() {
            let p = pos2(x, y);
            x += spacing;
            let Some(idx) = (place.locate)(p) else {
                continue;
            };
            let (ix, iy) = (idx[0].floor(), idx[1].floor());
            if ix < 0.0 || iy < 0.0 || ix >= nx as f64 || iy >= ny as f64 {
                continue;
            }
            let Some((u, v)) = value(ix as usize, iy as usize) else {
                continue;
            };
            if !(u.is_finite() && v.is_finite()) {
                continue;
            }
            let Some((east, north)) = (place.basis)(p) else {
                continue;
            };
            // The projected direction, at the true speed (as cartopy does).
            let d = east * u + north * v;
            if d.length().is_nan() || d.length() <= 0.0 {
                painter.circle_filled(p, 1.0, fg);
                continue;
            }
            let len = (u.hypot(v) * unit).min(spacing * 2.0);
            if len < 1.0 {
                painter.circle_filled(p, 1.0, fg);
                continue;
            }
            let dir = d.normalized();
            arrow(painter, p - dir * len * 0.5, p + dir * len * 0.5, fg, halo);
        }
        y += spacing;
    }
    legend(
        painter,
        rect,
        spacing * 0.9 * vec.scale,
        reference,
        vec.u.units().unwrap_or(""),
        dark,
        fg,
        halo,
    );
}

fn arrow(painter: &Painter, a: Pos2, b: Pos2, fg: Color32, halo: Color32) {
    let d = b - a;
    let len = d.length();
    let dir = d / len.max(1e-6);
    let head = (len * 0.35).clamp(3.0, 7.0);
    let side = vec2(-dir.y, dir.x) * head * 0.5;
    let base = b - dir * head;
    for (c, w) in [(halo, 2.6), (fg, 1.2)] {
        painter.line_segment([a, base], Stroke::new(w, c));
    }
    painter.add(egui::Shape::convex_polygon(
        vec![b, base + side, base - side],
        fg,
        Stroke::new(0.8, halo),
    ));
}

/// A reference arrow and its speed, in the lower left corner.
#[allow(clippy::too_many_arguments)]
fn legend(
    painter: &Painter,
    rect: Rect,
    len: f32,
    speed: f32,
    units: &str,
    dark: bool,
    fg: Color32,
    halo: Color32,
) {
    let text = format!(
        "{} {units}",
        firstlook_core::coords::format_data_value(speed as f64)
    );
    let galley = painter.layout_no_wrap(
        text.trim_end().to_string(),
        egui::FontId::proportional(12.0),
        fg,
    );
    let w = len.max(galley.size().x) + 20.0;
    let h = galley.size().y + 24.0;
    let r = Rect::from_min_size(
        pos2(rect.left() + 10.0, rect.bottom() - h - 60.0),
        vec2(w, h),
    );
    painter.rect_filled(r, 6.0, crate::theme::card_fill(dark));
    let y = r.top() + 10.0;
    arrow(
        painter,
        pos2(r.left() + 10.0, y),
        pos2(r.left() + 10.0 + len, y),
        fg,
        halo,
    );
    painter.galley(pos2(r.left() + 10.0, y + 7.0), galley, fg);
}
