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
    // percentile), so typical arrows are a fraction of the spacing. It is
    // worked out again only when more of the overview has arrived or the
    // planes change, from an even sample of each tile.
    let pairs: Vec<_> = overview_tiles
        .iter()
        .filter_map(|t| {
            let a = ctx.store.get(&key(&pu, overview, *t))?;
            let b = ctx.store.get(&key(&pv, overview, *t))?;
            (a.data.len() == b.data.len()).then_some((a, b))
        })
        .collect();
    let from = Some((pu.clone(), pv.clone(), overview, pairs.len()));
    if !pairs.is_empty() && vec.ref_from != from {
        const SAMPLE: usize = 1 << 18;
        let total: usize = pairs.iter().map(|(a, _)| a.data.len()).sum();
        let step = total.div_ceil(SAMPLE).max(1);
        let mut speeds: Vec<f32> = Vec::with_capacity(total / step + pairs.len());
        for (a, b) in &pairs {
            speeds.extend(
                a.data
                    .iter()
                    .step_by(step)
                    .zip(b.data.iter().step_by(step))
                    .map(|(u, v)| u.hypot(*v))
                    .filter(|s| s.is_finite()),
            );
        }
        let vm = m.vectors.as_mut().expect("checked");
        vm.ref_from = from;
        if !speeds.is_empty() {
            let k = ((speeds.len() - 1) as f64 * 0.9) as usize;
            let (_, q, _) = speeds.select_nth_unstable_by(k, |a, b| a.total_cmp(b));
            if *q > 0.0 {
                vm.ref_speed = Some(*q);
            }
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
    // In a figure panel, sizes are page points (as the export draws them).
    let k = ctx.page_scale;
    let spacing = vec.spacing.max(4.0) * k;
    let unit = spacing * 0.9 * vec.scale / reference;
    let streamlines = vec.streamlines;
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
    if streamlines {
        // Each cell's pair read once per frame: lines cross the same cells
        // many times.
        let mut seen: std::collections::HashMap<(usize, usize), Option<(f32, f32)>> =
            Default::default();
        let mut cell =
            |ix: usize, iy: usize| *seen.entry((ix, iy)).or_insert_with(|| value(ix, iy));
        // Screen direction (unit) and speed at a point, bilinear between the
        // four cells around it (missing ones left out).
        let mut flow = |p: Pos2| -> Option<(Vec2, f32)> {
            let idx = (place.locate)(p)?;
            if !(idx[0] >= 0.0 && idx[1] >= 0.0 && idx[0] < nx as f64 && idx[1] < ny as f64) {
                return None;
            }
            let (fx, fy) = (idx[0] - 0.5, idx[1] - 0.5);
            let (x0, y0) = (fx.floor(), fy.floor());
            let (tx, ty) = ((fx - x0) as f32, (fy - y0) as f32);
            let (mut su, mut sv, mut sw) = (0.0f32, 0.0f32, 0.0f32);
            for (dx, dy, w) in [
                (0.0, 0.0, (1.0 - tx) * (1.0 - ty)),
                (1.0, 0.0, tx * (1.0 - ty)),
                (0.0, 1.0, (1.0 - tx) * ty),
                (1.0, 1.0, tx * ty),
            ] {
                let ix = (x0 + dx).clamp(0.0, nx as f64 - 1.0) as usize;
                let iy = (y0 + dy).clamp(0.0, ny as f64 - 1.0) as usize;
                if let Some((u, v)) = cell(ix, iy)
                    && u.is_finite()
                    && v.is_finite()
                    && w > 0.0
                {
                    su += u * w;
                    sv += v * w;
                    sw += w;
                }
            }
            if sw <= 0.0 {
                return None;
            }
            let (u, v) = (su / sw, sv / sw);
            let (east, north) = (place.basis)(p)?;
            let d = east * u + north * v;
            let len = d.length();
            (len.is_finite() && len > 0.0).then(|| (d / len, u.hypot(v)))
        };
        let lines = trace(rect, spacing, &mut flow);
        for line in &lines {
            let w = (0.7 + 1.1 * (line.speed / reference).clamp(0.0, 1.5)) * k;
            painter.add(egui::Shape::line(
                line.points.clone(),
                Stroke::new(w + 1.6 * k, halo),
            ));
            painter.add(egui::Shape::line(line.points.clone(), Stroke::new(w, fg)));
            // Heads along the flow: one per few spacings (one on a short line).
            let n = line.points.len();
            let every = ((spacing * 4.0 / STEP) as usize).max(4);
            let first = if n < every { n / 2 } else { every / 2 };
            let mut at = first.max(1);
            while at + 1 < n {
                let (a, b) = (line.points[at - 1], line.points[at + 1]);
                let d = b - a;
                if d.length() > 0.0 {
                    head(
                        painter,
                        line.points[at],
                        d.normalized(),
                        3.0 * k + w * 1.5,
                        fg,
                        halo,
                    );
                }
                at += every;
            }
        }
        return;
    }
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
                painter.circle_filled(p, k, fg);
                continue;
            }
            let len = (u.hypot(v) * unit).min(spacing * 2.0);
            if len < k {
                painter.circle_filled(p, k, fg);
                continue;
            }
            let dir = d.normalized();
            arrow(
                painter,
                p - dir * len * 0.5,
                p + dir * len * 0.5,
                fg,
                halo,
                k,
            );
        }
        y += spacing;
    }
    legend(
        painter,
        rect,
        spacing * 0.9 * vec.scale,
        (k, ctx.print),
        reference,
        vec.u.units().unwrap_or(""),
        dark,
        fg,
        halo,
    );
}

fn arrow(painter: &Painter, a: Pos2, b: Pos2, fg: Color32, halo: Color32, k: f32) {
    let d = b - a;
    let len = d.length();
    let dir = d / len.max(1e-6);
    let head = (len * 0.35).clamp(3.0 * k, 7.0 * k);
    let side = vec2(-dir.y, dir.x) * head * 0.5;
    let base = b - dir * head;
    for (c, w) in [(halo, 2.6), (fg, 1.2)] {
        painter.line_segment([a, base], Stroke::new(w * k, c));
    }
    painter.add(egui::Shape::convex_polygon(
        vec![b, base + side, base - side],
        fg,
        Stroke::new(0.8 * k, halo),
    ));
}

/// A reference arrow and its speed, in the lower left corner.
#[allow(clippy::too_many_arguments)]
fn legend(
    painter: &Painter,
    rect: Rect,
    len: f32,
    (k, print): (f32, bool),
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
        egui::FontId::proportional(if print { 7.0 * k } else { 12.0 }),
        fg,
    );
    let pad = if print { 3.0 * k } else { 10.0 };
    let w = len.max(galley.size().x) + 2.0 * pad;
    let h = galley.size().y + 1.4 * pad + (0.7 * pad).max(4.0 * k);
    // Above the floating colorbar on screen; in the corner on a figure.
    let lift = if print { 4.0 * k } else { 60.0 };
    let r = Rect::from_min_size(
        pos2(rect.left() + pad, rect.bottom() - h - lift),
        vec2(w, h),
    );
    painter.rect_filled(r, 2.0 * pad / 3.0, crate::theme::card_fill(dark));
    let y = r.top() + pad;
    arrow(
        painter,
        pos2(r.left() + pad, y),
        pos2(r.left() + pad + len, y),
        fg,
        halo,
        k,
    );
    painter.galley(
        pos2(r.left() + pad, y + (0.7 * pad).max(4.0 * k)),
        galley,
        fg,
    );
}

/// Step along a streamline, in screen points.
const STEP: f32 = 2.0;

pub(crate) struct Streamline {
    /// In the direction of the flow.
    pub points: Vec<Pos2>,
    /// Mean speed along the line.
    pub speed: f32,
}

/// Points of finished lines, bucketed by `size` squares of the pane.
struct Buckets {
    origin: Pos2,
    size: f32,
    nx: usize,
    ny: usize,
    cells: Vec<Vec<(Pos2, i32)>>,
}

impl Buckets {
    fn new(rect: Rect, size: f32) -> Buckets {
        let nx = (rect.width() / size).ceil().max(1.0) as usize + 1;
        let ny = (rect.height() / size).ceil().max(1.0) as usize + 1;
        Buckets {
            origin: rect.min,
            size,
            nx,
            ny,
            cells: vec![vec![]; nx * ny],
        }
    }

    fn at(&self, p: Pos2) -> Option<(usize, usize)> {
        let (x, y) = (
            (p.x - self.origin.x) / self.size,
            (p.y - self.origin.y) / self.size,
        );
        (x >= 0.0 && y >= 0.0 && (x as usize) < self.nx && (y as usize) < self.ny)
            .then_some((x as usize, y as usize))
    }

    fn insert(&mut self, p: Pos2, tag: i32) -> Option<usize> {
        let (x, y) = self.at(p)?;
        let i = y * self.nx + x;
        self.cells[i].push((p, tag));
        Some(i)
    }

    /// A point closer than `dist` (at most `size`) whose tag `skip` rejects
    /// is not counted.
    fn near(&self, p: Pos2, dist: f32, skip: &dyn Fn(i32) -> bool) -> bool {
        let Some((x, y)) = self.at(p) else {
            return false;
        };
        let d2 = dist * dist;
        for j in y.saturating_sub(1)..(y + 2).min(self.ny) {
            for i in x.saturating_sub(1)..(x + 2).min(self.nx) {
                if self.cells[j * self.nx + i]
                    .iter()
                    .any(|(q, t)| !skip(*t) && (*q - p).length_sq() < d2)
                {
                    return true;
                }
            }
        }
        false
    }
}

/// Evenly spaced streamlines over `rect` (after Jobard and Lefer): seeds on
/// a grid start lines at least `sep` from others, and a line stops at half
/// that from another (or from itself, a loop), where the flow ends, or at
/// the edge. `flow` gives the unit screen direction and the speed.
pub(crate) fn trace(
    rect: Rect,
    sep: f32,
    flow: &mut dyn FnMut(Pos2) -> Option<(Vec2, f32)>,
) -> Vec<Streamline> {
    let test = sep * 0.5;
    let mut done = Buckets::new(rect, sep);
    let mut own = Buckets::new(rect, sep);
    let mut out = vec![];
    let max_steps = ((rect.width() + rect.height()) * 2.0 / STEP) as i32;
    // Steps apart before a line may count itself as too close (a loop).
    let gap = (test * 3.0 / STEP) as i32;
    let seed_step = sep * 0.5;
    let mut sy = rect.top() + seed_step * 0.5;
    while sy < rect.bottom() {
        let mut sx = rect.left() + seed_step * 0.5;
        while sx < rect.right() {
            let seed = pos2(sx, sy);
            sx += seed_step;
            if done.near(seed, sep, &|_| false) {
                continue;
            }
            let Some((_, s0)) = flow(seed) else {
                continue;
            };
            let mut touched = vec![];
            touched.extend(own.insert(seed, 0));
            let mut halves: [Vec<Pos2>; 2] = [vec![], vec![]];
            let (mut speed, mut count) = (s0, 1usize);
            for (h, sign) in [(0usize, 1.0f32), (1, -1.0)] {
                let mut p = seed;
                for k in 1..=max_steps {
                    let Some((d1, _)) = flow(p) else { break };
                    let mid = p + d1 * (sign * STEP * 0.5);
                    let Some((d2, s)) = flow(mid) else { break };
                    let q = p + d2 * (sign * STEP);
                    let tag = if sign > 0.0 { k } else { -k };
                    if !rect.contains(q)
                        || done.near(q, test, &|_| false)
                        || own.near(q, test * 0.9, &|t| (t - tag).abs() <= gap)
                    {
                        break;
                    }
                    touched.extend(own.insert(q, tag));
                    halves[h].push(q);
                    speed += s;
                    count += 1;
                    p = q;
                }
            }
            for i in touched {
                own.cells[i].clear();
            }
            let [fwd, back] = halves;
            if (fwd.len() + back.len()) as f32 * STEP < sep * 0.5 {
                continue;
            }
            let mut points: Vec<Pos2> = back.into_iter().rev().collect();
            points.push(seed);
            points.extend(fwd);
            for p in &points {
                done.insert(*p, 0);
            }
            out.push(Streamline {
                points,
                speed: speed / count as f32,
            });
        }
        sy += seed_step;
    }
    out
}

fn head(painter: &Painter, at: Pos2, dir: Vec2, size: f32, fg: Color32, halo: Color32) {
    let side = vec2(-dir.y, dir.x) * size * 0.55;
    let tip = at + dir * size * 0.6;
    let base = at - dir * size * 0.4;
    painter.add(egui::Shape::convex_polygon(
        vec![tip, base + side, base - side],
        fg,
        Stroke::new(0.8, halo),
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A solid-body vortex: lines are closed rings that do not cross, and
    /// none comes much closer than half the spacing to another.
    #[test]
    fn streamlines_are_spaced_and_follow_the_flow() {
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 300.0));
        let c = rect.center();
        let mut flow = |p: Pos2| {
            let r = p - c;
            let d = vec2(-r.y, r.x);
            (d.length() > 1e-3).then(|| (d.normalized(), r.length()))
        };
        let sep = 30.0;
        let lines = trace(rect, sep, &mut flow);
        assert!(lines.len() > 5, "{} lines", lines.len());
        for l in &lines {
            // Each stays at about one radius (the flow is circular).
            let r0 = (l.points[0] - c).length();
            for p in &l.points {
                assert!(
                    ((*p - c).length() - r0).abs() < 2.0,
                    "a line left its circle"
                );
            }
        }
        // No line comes within half the spacing of another (less a step).
        for (i, a) in lines.iter().enumerate() {
            for b in &lines[i + 1..] {
                let d = a
                    .points
                    .iter()
                    .flat_map(|p| b.points.iter().map(move |q| (*p - *q).length()))
                    .fold(f32::MAX, f32::min);
                assert!(d > sep * 0.5 - STEP, "lines {d} apart");
            }
        }
        // The rings fill the pane: about one per spacing out to the corner.
        let mut radii: Vec<i32> = lines
            .iter()
            .map(|l| ((l.points[0] - c).length() / sep).round() as i32)
            .collect();
        radii.sort();
        radii.dedup();
        assert!(radii.len() >= 7, "{radii:?}");
        // Uniform flow: straight parallel lines spanning the pane.
        let mut east = |_: Pos2| Some((vec2(1.0, 0.0), 1.0));
        let lines = trace(rect, sep, &mut east);
        assert!(
            lines.len() >= 8 && lines.len() <= 12,
            "{} lines",
            lines.len()
        );
        for l in &lines {
            assert!(l.points.last().unwrap().x > l.points[0].x + 380.0);
            assert!(l.points.iter().all(|p| (p.y - l.points[0].y).abs() < 1e-3));
        }
    }
}
