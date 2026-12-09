//! What the canvas shows before anything is plotted: a slowly turning,
//! faint globe behind the logo, "Open local" and "Open remote" cards, and
//! the recent files (local and remote).

use crate::FirstLookApp;
use crate::icons::{self, Icon};
use egui::{Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Shape, Stroke, Ui, pos2, vec2};
use std::path::PathBuf;

/// Degrees the background globe turns per second.
const SPIN_DEG_PER_S: f64 = 3.0;

pub fn show(app: &mut FirstLookApp, ui: &mut Ui) {
    let rect = ui.available_rect_before_wrap();
    globe(ui, rect);

    let w = 560.0f32.min(rect.width() - 32.0);
    let top = rect.top() + (rect.height() * 0.12).max(20.0);
    let area = Rect::from_min_size(
        pos2(rect.center().x - w / 2.0, top),
        vec2(w, rect.bottom() - top),
    );
    let mut open: Option<String> = None;
    #[allow(unused_mut)]
    let mut restore = false;
    ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
        ui.vertical_centered(|ui| {
            icons::inline(ui, Icon::Logo, 76.0, ui.visuals().strong_text_color());
            ui.add_space(8.0);
            ui.label(
                RichText::new("FirstLook")
                    .size(32.0)
                    .color(ui.visuals().strong_text_color()),
            );
            ui.label(RichText::new("Fast views of NetCDF and HDF5 data").weak());
            ui.add_space(22.0);
            if !app.datasets.is_empty() {
                ui.label("Pick a variable in the Data panel to plot it.");
                ui.add_space(12.0);
            }
            #[cfg(target_arch = "wasm32")]
            ui.label("Pick a file under Files on the server, in the Data panel.");
            #[cfg(not(target_arch = "wasm32"))]
            {
                let gap = 14.0;
                let card_w = (ui.available_width() - gap) / 2.0;
                let (row, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 104.0), Sense::hover());
                let left = Rect::from_min_size(row.min, vec2(card_w, row.height()));
                let right = Rect::from_min_size(pos2(left.right() + gap, row.top()), left.size());
                if card(
                    ui,
                    left,
                    Icon::Folder,
                    "Open local",
                    "Files on this computer",
                    "Ctrl+O",
                )
                .clicked()
                {
                    app.open_dialog(ui.ctx());
                }
                let connected = app
                    .remotes
                    .iter()
                    .any(|c| matches!(c.state(), crate::remote::ConnState::Connected));
                let (desc, hint) = if connected {
                    ("Browse the connected machine", "")
                } else {
                    ("Files on a cluster, over SSH", "data stays there")
                };
                if card(ui, right, Icon::Remote, "Open remote", desc, hint).clicked() {
                    super::remote_ui::open_remote(app);
                }
                ui.add_space(8.0);
                ui.label(
                    RichText::new("or drop .nc / .h5 files anywhere on this window")
                        .weak()
                        .small(),
                );
            }
            ui.add_space(24.0);
            #[cfg(not(target_arch = "wasm32"))]
            if app.pending_view.is_none()
                && let Some(v) = &app.last_session
            {
                let files: Vec<String> =
                    v.datasets.iter().map(|d| describe(&d.location).0).collect();
                let plots = v
                    .panes
                    .iter()
                    .filter(|p| !matches!(p, crate::view::PaneState::Empty))
                    .count();
                let what = format!(
                    "{} · {}",
                    files.join(", "),
                    match plots {
                        0 => "no plots".to_string(),
                        1 => "1 plot".to_string(),
                        n => format!("{n} plots"),
                    }
                );
                let (row, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 84.0), Sense::hover());
                if card(
                    ui,
                    row,
                    Icon::Recent,
                    "Restore last session",
                    &what,
                    "the files, plots and their settings",
                )
                .clicked()
                {
                    restore = true;
                }
                ui.add_space(16.0);
            }
            if !app.settings.recent.is_empty() {
                open = recent(ui, &app.settings.recent);
            }
        });
    });
    if let Some(p) = open {
        app.open_path(PathBuf::from(p));
    }
    if restore {
        app.restore_last_session();
    }
}

/// A card's border: stronger in light mode, where the cards are close to
/// the background.
fn card_border(v: &egui::Visuals) -> Stroke {
    if v.dark_mode {
        Stroke::new(1.0, v.widgets.noninteractive.bg_stroke.color)
    } else {
        Stroke::new(1.2, Color32::from_gray(178))
    }
}

/// A large clickable card with an icon, a title and a line or two of text.
#[cfg(not(target_arch = "wasm32"))]
fn card(
    ui: &mut Ui,
    rect: Rect,
    icon: Icon,
    title: &str,
    desc: &str,
    hint: &str,
) -> egui::Response {
    let resp = ui.interact(rect, ui.scope_id().with(title), Sense::click());
    let v = ui.visuals();
    let hot = resp.hovered();
    let accent = if v.dark_mode {
        crate::theme::ACCENT_LIGHT
    } else {
        crate::theme::ACCENT
    };
    let fill = if hot {
        v.widgets.hovered.weak_bg_fill
    } else {
        v.widgets.inactive.weak_bg_fill
    };
    let stroke = if hot {
        Stroke::new(1.5, accent)
    } else {
        card_border(v)
    };
    let p = ui.painter();
    p.rect(rect, 10.0, fill, stroke, egui::StrokeKind::Inside);
    let pad = 18.0;
    let icon_r = Rect::from_center_size(
        pos2(rect.left() + pad + 18.0, rect.center().y),
        vec2(36.0, 36.0),
    );
    p.circle_filled(
        icon_r.center(),
        24.0,
        accent.gamma_multiply(if hot { 0.28 } else { 0.18 }),
    );
    icons::paint(
        p,
        icon_r.shrink(6.0),
        icon,
        if hot { accent } else { v.strong_text_color() },
    );
    let x = icon_r.right() + 18.0;
    let width = (rect.right() - pad - x).max(10.0);
    // One line each, cut with "…" when too long for the card.
    let line = |text: &str, size: f32, color: Color32| {
        let mut job = egui::text::LayoutJob::simple_singleline(
            text.to_owned(),
            FontId::proportional(size),
            color,
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width(width);
        ui.fonts_mut(|f| f.layout_job(job))
    };
    let mut rows = vec![
        line(title, 18.0, v.strong_text_color()),
        line(desc, 12.5, v.text_color()),
    ];
    if !hint.is_empty() {
        rows.push(line(hint, 11.0, v.weak_text_color()));
    }
    // The block of lines, centred in the card.
    let gap = 4.0;
    let total: f32 = rows.iter().map(|g| g.size().y).sum::<f32>() + gap * (rows.len() - 1) as f32;
    let mut y = rect.center().y - total / 2.0;
    for g in rows {
        let h = g.size().y;
        p.galley(pos2(x, y), g, Color32::PLACEHOLDER);
        y += h + gap;
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Where a recent entry lives: its file name, and the folder or host.
fn describe(p: &str) -> (String, String, Option<String>) {
    let (host, path) = match p.strip_prefix("ssh://") {
        Some(rest) => match rest.find('/') {
            Some(i) => {
                let target = &rest[..i];
                let host = target.rsplit('@').next().unwrap_or(target);
                let host = host.split(':').next().unwrap_or(host);
                (Some(host.to_string()), &rest[i..])
            }
            None => (Some(rest.to_string()), "/"),
        },
        None => (None, p),
    };
    let path_ = std::path::Path::new(path);
    let name = path_
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string());
    let folder = path_
        .parent()
        .map(|d| d.display().to_string())
        .unwrap_or_default();
    (name, folder, host)
}

/// The recent files as rows of one card; returns the one clicked.
fn recent(ui: &mut Ui, recent: &[String]) -> Option<String> {
    let mut open = None;
    ui.horizontal(|ui| {
        icons::inline(ui, Icon::Recent, 14.0, ui.visuals().weak_text_color());
        ui.label(RichText::new("Recent").strong());
    });
    ui.add_space(4.0);
    let v = ui.visuals().clone();
    let row_h = 40.0;
    let rows: Vec<&String> = recent.iter().take(6).collect();
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width(), row_h * rows.len() as f32),
        Sense::hover(),
    );
    ui.painter().rect(
        rect,
        10.0,
        v.widgets.inactive.weak_bg_fill,
        card_border(&v),
        egui::StrokeKind::Inside,
    );
    for (i, p) in rows.iter().enumerate() {
        let r = Rect::from_min_size(
            pos2(rect.left(), rect.top() + i as f32 * row_h),
            vec2(rect.width(), row_h),
        );
        let resp = ui
            .interact(r, ui.scope_id().with(("recent", i)), Sense::click())
            .on_hover_text(p.as_str())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let painter = ui.painter();
        if resp.hovered() {
            painter.rect_filled(r.shrink(2.0), 8.0, v.widgets.hovered.weak_bg_fill);
        }
        if i > 0 {
            painter.hline(
                r.left() + 12.0..=r.right() - 12.0,
                r.top(),
                Stroke::new(1.0, v.widgets.noninteractive.bg_stroke.color),
            );
        }
        let (name, folder, host) = describe(p);
        let icon = if host.is_some() {
            Icon::Remote
        } else {
            Icon::Dataset
        };
        icons::paint(
            painter,
            Rect::from_center_size(pos2(r.left() + 22.0, r.center().y), vec2(16.0, 16.0)),
            icon,
            v.weak_text_color(),
        );
        // The badge on the right: "local", or the host name.
        let badge = host.clone().unwrap_or_else(|| "local".into());
        let galley = painter.layout_no_wrap(
            badge,
            FontId::proportional(11.0),
            if host.is_some() {
                Color32::WHITE
            } else {
                v.text_color()
            },
        );
        let bw = galley.size().x + 14.0;
        let badge_r = Rect::from_center_size(
            pos2(r.right() - 14.0 - bw / 2.0, r.center().y),
            vec2(bw, 18.0),
        );
        let badge_fill = if host.is_some() {
            crate::theme::ACCENT
        } else {
            v.widgets.noninteractive.bg_stroke.color
        };
        painter.rect_filled(badge_r, 9.0, badge_fill);
        painter.galley(
            badge_r.center() - galley.size() / 2.0,
            galley,
            Color32::WHITE,
        );
        // The name and its folder, cut to the room left of the badge.
        let x = r.left() + 40.0;
        let room = (badge_r.left() - 10.0 - x).max(40.0);
        let clip = painter.with_clip_rect(Rect::from_min_max(
            pos2(x, r.top()),
            pos2(x + room, r.bottom()),
        ));
        clip.text(
            pos2(x, r.center().y - 8.0),
            Align2::LEFT_CENTER,
            name,
            FontId::proportional(13.5),
            v.strong_text_color(),
        );
        clip.text(
            pos2(x, r.center().y + 9.0),
            Align2::LEFT_CENTER,
            folder,
            FontId::proportional(11.0),
            v.weak_text_color(),
        );
        if resp.clicked() {
            open = Some((*p).clone());
        }
    }
    open
}

/// A faint orthographic globe (graticule and coastlines) turning slowly
/// behind the page.
fn globe(ui: &Ui, rect: Rect) {
    let dark = ui.visuals().dark_mode;
    let t = ui.input(|i| i.time);
    let lon0 = (-60.0 + t * SPIN_DEG_PER_S).to_radians();
    let lat0 = 18f64.to_radians();
    let radius = (rect.width().min(rect.height()) * 0.46) as f64;
    let center = pos2(rect.center().x, rect.center().y + rect.height() * 0.06);
    let (s0, c0) = lat0.sin_cos();
    // Lon/lat (degrees) → screen, or None on the far side.
    let project = |lon: f64, lat: f64| -> Option<Pos2> {
        let (lon, lat) = (lon.to_radians(), lat.to_radians());
        let (sl, cl) = lat.sin_cos();
        let d = lon - lon0;
        let cosc = s0 * sl + c0 * cl * d.cos();
        if cosc < 0.0 {
            return None;
        }
        let x = cl * d.sin();
        let y = c0 * sl - s0 * cl * d.cos();
        Some(pos2(
            center.x + (radius * x) as f32,
            center.y - (radius * y) as f32,
        ))
    };
    let base = if dark {
        Color32::from_rgb(0x6F, 0xB4, 0xDC)
    } else {
        crate::theme::ACCENT
    };
    let painter = ui.painter().with_clip_rect(rect);
    // A soft disc and rim.
    painter.circle_filled(
        center,
        radius as f32,
        base.gamma_multiply(if dark { 0.035 } else { 0.03 }),
    );
    painter.circle_stroke(
        center,
        radius as f32,
        Stroke::new(1.2, base.gamma_multiply(0.16)),
    );
    let grid = Stroke::new(0.8, base.gamma_multiply(if dark { 0.07 } else { 0.08 }));
    let coast = Stroke::new(1.0, base.gamma_multiply(if dark { 0.12 } else { 0.14 }));
    let line = |pts: &mut dyn Iterator<Item = Option<Pos2>>, stroke: Stroke| {
        let mut run: Vec<Pos2> = Vec::new();
        for q in pts {
            match q {
                Some(q) => run.push(q),
                None => {
                    if run.len() > 1 {
                        painter.add(Shape::line(std::mem::take(&mut run), stroke));
                    }
                    run.clear();
                }
            }
        }
        if run.len() > 1 {
            painter.add(Shape::line(run, stroke));
        }
    };
    for k in -2..=2 {
        let lat = k as f64 * 30.0;
        line(
            &mut (0..=180).map(|i| project(i as f64 * 2.0 - 180.0, lat)),
            grid,
        );
    }
    for k in 0..12 {
        let lon = k as f64 * 30.0 - 180.0;
        line(
            &mut (0..=90).map(|i| project(lon, i as f64 * 2.0 - 90.0)),
            grid,
        );
    }
    for pl in firstlook_render::coast::coastlines(firstlook_render::coast::Detail::Coarse) {
        line(&mut pl.iter().map(|p| project(p[0], p[1])), coast);
    }
    // Keep turning, at a modest frame rate.
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(50));
}

#[cfg(test)]
mod tests {
    use super::describe;

    #[test]
    fn recent_entries() {
        let (n, f, h) = describe("/data/run/ersst.nc");
        assert_eq!((n.as_str(), f.as_str(), h), ("ersst.nc", "/data/run", None));
        let (n, f, h) = describe("ssh://me@cluster.example.edu:2222/scratch/me/out.nc");
        assert_eq!(
            (n.as_str(), f.as_str(), h.as_deref()),
            ("out.nc", "/scratch/me", Some("cluster.example.edu"))
        );
    }
}
