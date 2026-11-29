//! The figure editor: the page on screen, the grid, panels and insets, and
//! the page drawing shared with the export.

use super::{
    Figure, Frame, PT_PER_CM, PageMap, Panel, PanelView, Place, draw_axes, draw_colorbar, frame_of,
    has_colorbar, margins,
};
use crate::panes::{Pane, PaneId};
use crate::ui::layout::PaneCtx;
use crate::{Action, FirstLookApp};
use egui::{Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, Ui, pos2, vec2};

/// The editor's state.
#[derive(Default)]
pub struct FigureEditor {
    pub figure: Figure,
    pub selected: Option<usize>,
    /// Screen points per page point; `None` fits the page in the window.
    pub zoom: Option<f32>,
    /// An inset being moved or resized: (panel, resize, start place).
    drag: Option<(usize, bool, Place)>,
}

impl FigureEditor {
    pub fn panel_of(&self, pane: PaneId) -> Option<usize> {
        self.figure.panels.iter().position(|p| p.pane == pane)
    }

    pub fn is_figure_pane(&self, pane: PaneId) -> bool {
        self.panel_of(pane).is_some()
    }
}

/// The view a pane shows, per page point (zoom-independent).
fn capture(pane: &Pane, z: f32) -> Option<PanelView> {
    match pane {
        Pane::Map(m) if m.projection.is_none() && !m.auto_fit => m.view.map(|mut v| {
            v.scale = [v.scale[0] * z as f64, v.scale[1] * z as f64];
            PanelView::Grid(v)
        }),
        Pane::Map(m) if m.projection.is_some() => m.geo_view.map(|mut v| {
            v.scale *= z as f64;
            PanelView::Geo(v)
        }),
        _ => None,
    }
}

/// Show a panel's saved view at zoom `z` in `rect`.
fn restore(pane: &mut Pane, view: Option<PanelView>, z: f32, rect: Rect) {
    match (pane, view) {
        (Pane::Map(m), Some(PanelView::Grid(mut v))) if m.projection.is_none() => {
            v.scale = [v.scale[0] / z as f64, v.scale[1] / z as f64];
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

/// The data rectangle of a panel (screen), given its frame kind.
pub fn data_rect(fig: &Figure, panel: &Panel, pane: &Pane, map: PageMap) -> Rect {
    let prect = map.rect(fig.panel_rect(panel));
    let frame = frame_of(pane);
    let cb = panel.colorbar && has_colorbar(pane);
    let [l, r, t, b] = margins(&fig.style, frame, cb);
    Rect::from_min_max(
        prect.min + vec2(l, t) * map.z,
        prect.max - vec2(r, b) * map.z,
    )
}

/// Draw the page: white paper, every panel's data, axes and colorbars.
/// Returns each panel's rectangle on screen. `editing` draws placeholders
/// for empty cells and keeps panel views in sync with the screen.
pub fn draw_page(
    app: &mut FirstLookApp,
    ui: &mut Ui,
    map: PageMap,
    editing: bool,
) -> Vec<(usize, Rect)> {
    let fig = app.figure.figure.clone();
    let z = map.z;
    let page = map.rect(Rect::from_min_size(Pos2::ZERO, fig.page()));
    let painter = ui.painter().with_clip_rect(page.intersect(ui.clip_rect()));
    painter.rect_filled(page, 0.0, Color32::WHITE);
    let mut out = Vec::new();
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
        out.push((i, prect));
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
        let data = data_rect(&fig, panel, &entry.pane, map);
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
            looping: false,
            annotations,
            exporting: true,
            print: true,
            // Coastlines 0.55 pt, series 0.9 pt on paper.
            line_scale: z * 0.55,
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
            if let Some(p) = figure.figure.panels.get_mut(i) {
                p.view = v;
            }
        }
        // Axes and colorbars, drawn on the page around the data.
        let deco = painter.with_clip_rect(prect.expand(2.0 * z).intersect(painter.clip_rect()));
        let style = &fig.style;
        let mut framed = data;
        match &entry.pane {
            Pane::Map(m) if m.projection.is_none() => {
                if let Some(mp) = m.mapping(data) {
                    let (nx, ny) = m.extent();
                    let ext = Rect::from_two_pos(
                        mp.to_screen([0.0, 0.0]),
                        mp.to_screen([nx as f64, ny as f64]),
                    );
                    let vis = ext.intersect(data);
                    if vis.is_positive() {
                        framed = vis;
                        let ix = (
                            mp.to_index(vis.left_center())[0],
                            mp.to_index(vis.right_center())[0],
                        );
                        let iy = (
                            mp.to_index(vis.center_top())[1],
                            mp.to_index(vis.center_bottom())[1],
                        );
                        let n =
                            |len: f32| ((len / z) / (style.tick_pt * 4.5)).clamp(2.0, 9.0) as usize;
                        let xt = crate::ui::axes::axis_ticks(
                            &m.coords[m.x_dim],
                            ix.0,
                            ix.1,
                            n(vis.width()),
                            |s| mp.x_to_screen(s),
                        );
                        let yt = crate::ui::axes::axis_ticks(
                            &m.coords[m.y_dim],
                            iy.0,
                            iy.1,
                            n(vis.height()),
                            |s| mp.y_to_screen(s),
                        );
                        draw_axes(
                            &deco,
                            vis,
                            style,
                            z,
                            &xt,
                            &yt,
                            &m.coords[m.x_dim].dim.label(),
                            &m.coords[m.y_dim].dim.label(),
                        );
                    }
                }
            }
            Pane::Line(l) => {
                if let Some(ax) = &l.drawn {
                    let n = |len: f32| ((len / z) / (style.tick_pt * 7.0)).clamp(2.0, 8.0) as usize;
                    let sx = |x: f64| {
                        data.left() + ((x - ax.x.0) / (ax.x.1 - ax.x.0)) as f32 * data.width()
                    };
                    let sy = |y: f64| {
                        data.bottom() - ((y - ax.y.0) / (ax.y.1 - ax.y.0)) as f32 * data.height()
                    };
                    let xs = match &ax.time {
                        Some(t) => crate::ui::axes::time_ticks(t, ax.x.0, ax.x.1, n(data.width())),
                        None => crate::ui::axes::nice_ticks(ax.x.0, ax.x.1, n(data.width())),
                    };
                    let step = xs
                        .windows(2)
                        .map(|w| w[1] - w[0])
                        .next()
                        .unwrap_or(ax.x.1 - ax.x.0);
                    let xt: Vec<(f32, String)> = xs
                        .iter()
                        .filter(|x| (ax.x.0..=ax.x.1).contains(*x))
                        .map(|x| {
                            (
                                sx(*x),
                                crate::ui::line_view::format_x(ax.time.as_ref(), *x, step),
                            )
                        })
                        .collect();
                    let ys = crate::ui::axes::nice_ticks(ax.y.0, ax.y.1, n(data.height()));
                    let yl = crate::ui::axes::format_ticks(&ys);
                    let yt: Vec<(f32, String)> = ys
                        .iter()
                        .zip(yl)
                        .filter(|(y, _)| (ax.y.0..=ax.y.1).contains(*y))
                        .map(|(y, l)| (sy(*y), l))
                        .collect();
                    draw_axes(&deco, data, style, z, &xt, &yt, &ax.x_label, &ax.y_label);
                }
            }
            _ => {}
        }
        if panel.colorbar
            && let Some((cmap, reversed, norm, label)) = colorbar_of(&entry.pane)
            && let Some(ci) = colormaps.index_of(&cmap)
        {
            draw_colorbar(
                &deco,
                framed,
                style,
                z,
                colormaps.get(ci),
                reversed,
                &norm,
                &label,
            );
        }
    }
    out
}

/// What a pane's colorbar shows: colormap, reversed, normalization, label.
fn colorbar_of(p: &Pane) -> Option<(String, bool, firstlook_render::Norm, String)> {
    let (c, range, var) = match p {
        Pane::Map(m) => (&m.color, m.range, &m.var),
        Pane::Mesh(m) => (&m.color, m.range, &m.var),
        Pane::Scene(s) => (&s.color, s.range, &s.var),
        _ => return None,
    };
    let norm = firstlook_render::Norm {
        kind: c.norm,
        vmin: range.0,
        vmax: range.1,
        linthresh: c.linthresh,
        levels: c.levels,
    };
    let label = match var.units() {
        Some(u) => format!("{} [{u}]", var.attr_str("long_name").unwrap_or(&var.name)),
        None => var.attr_str("long_name").unwrap_or(&var.name).to_string(),
    };
    Some((c.cmap.clone(), c.reversed, norm, label))
}

/// The central area in Figure mode.
pub fn show(app: &mut FirstLookApp, ui: &mut Ui) {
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
            let panels = draw_page(app, ui, map, true);
            interact(app, ui, map, &panels);
            grid_overlay(app, ui, map);
        });
}

/// Click to select; empty cells; inset dragging; the selection outline.
fn interact(app: &mut FirstLookApp, ui: &mut Ui, map: PageMap, panels: &[(usize, Rect)]) {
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
            let hovered = resp.hovered();
            ui.painter().rect_stroke(
                rect,
                2.0,
                Stroke::new(1.0, Color32::from_gray(if hovered { 120 } else { 190 })),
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
        let id = app.add_pane(Pane::Empty);
        app.figure.figure.panels.push(Panel {
            pane: id,
            place: Place::Cell {
                row: r,
                col: c,
                rows: 1,
                cols: 1,
            },
            colorbar: true,
            view: None,
        });
        select(app, app.figure.figure.panels.len() - 1);
    }
    // Panels: a click selects (insets first: they are on top).
    let ptr = ui.input(|i| i.pointer.interact_pos());
    let pressed = ui.input(|i| i.pointer.primary_pressed());
    if pressed && let Some(p) = ptr {
        let hit = panels
            .iter()
            .rev()
            .find(|(_, r)| r.contains(p))
            .map(|(i, _)| *i);
        if let Some(i) = hit {
            select(app, i);
        }
    }
    // The selected panel: outline, and handles for insets.
    let Some(sel) = app.figure.selected else {
        return;
    };
    let Some((_, rect)) = panels.iter().find(|(i, _)| *i == sel).copied() else {
        return;
    };
    let accent = crate::theme::ACCENT;
    ui.painter().rect_stroke(
        rect.expand(2.0),
        2.0,
        Stroke::new(1.5, accent),
        egui::StrokeKind::Outside,
    );
    let place = app.figure.figure.panels[sel].place;
    if let Place::Inset { .. } = place {
        // Move by the top strip; resize by the bottom-right corner.
        let strip = Rect::from_min_size(rect.min - vec2(0.0, 14.0), vec2(rect.width(), 12.0));
        let corner = Rect::from_center_size(rect.max, vec2(12.0, 12.0));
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
        for (resp, resize) in [(mv, false), (rs, true)] {
            if resp.drag_started() {
                app.figure.drag = Some((sel, resize, place));
            }
            if resp.dragged()
                && let Some((i, resize, _)) = app.figure.drag
                && i == sel
                && let Place::Inset { x, y, w, h } = &mut app.figure.figure.panels[sel].place
            {
                let d = resp.drag_delta() / map.z / PT_PER_CM;
                if resize {
                    *w = (*w + d.x).max(0.5);
                    *h = (*h + d.y).max(0.5);
                } else {
                    *x += d.x;
                    *y += d.y;
                }
            }
            if resp.drag_stopped() {
                app.figure.drag = None;
            }
        }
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
    if let Some(p) = app.figure.figure.panels.get(i) {
        app.actions.push(Action::Focus(p.pane));
    }
}

/// The bar above the page: page size, grid, zoom, export.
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
            f.rows.resize(nr, 1.0);
            f.cols.resize(nc, 1.0);
            f.clamp_places();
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
            let id = app.add_pane(Pane::Empty);
            let f = &mut app.figure.figure;
            let (w, h) = (f.width_cm * 0.3, f.height_cm * 0.35);
            f.panels.push(Panel {
                pane: id,
                place: Place::Inset {
                    x: f.width_cm - w - 1.0,
                    y: 0.8,
                    w,
                    h,
                },
                colorbar: false,
                view: None,
            });
            let n = app.figure.figure.panels.len() - 1;
            select(app, n);
        }
        ui.separator();
        let fit = app.figure.zoom.is_none();
        if ui.selectable_label(fit, "Fit").clicked() {
            app.figure.zoom = None;
        }
        if ui
            .selectable_label(app.figure.zoom == Some(1.0), "100 %")
            .on_hover_text("1 page point = 1 screen point")
            .clicked()
        {
            app.figure.zoom = Some(1.0);
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            ui.separator();
            if ui
                .button(RichText::new("Export figure…").strong())
                .clicked()
            {
                super::render::open_dialog(app);
            }
        }
    });
    ui.add_space(2.0);
}

/// The selected panel's placement, at the top of the right panel.
pub fn panel_controls(app: &mut FirstLookApp, ui: &mut Ui) {
    let Some(sel) = app.figure.selected else {
        ui.label(RichText::new("Click a panel on the page to edit it.").weak());
        return;
    };
    let (nr, nc) = (app.figure.figure.rows.len(), app.figure.figure.cols.len());
    let mut remove = false;
    let mut to_inset = None;
    let Some(p) = app.figure.figure.panels.get_mut(sel) else {
        return;
    };
    ui.label(RichText::new(format!("Panel {}", sel + 1)).strong());
    match &mut p.place {
        Place::Cell {
            row,
            col,
            rows,
            cols,
        } => {
            egui::Grid::new("fig_place").num_columns(4).show(ui, |ui| {
                ui.label("Row");
                ui.add(
                    egui::DragValue::new(row)
                        .range(0..=nr - 1)
                        .custom_formatter(|v, _| format!("{}", v as usize + 1))
                        .custom_parser(|s| s.parse::<f64>().ok().map(|v| v - 1.0)),
                );
                ui.label("spans");
                ui.add(egui::DragValue::new(rows).range(1..=nr - *row));
                ui.end_row();
                ui.label("Column");
                ui.add(
                    egui::DragValue::new(col)
                        .range(0..=nc - 1)
                        .custom_formatter(|v, _| format!("{}", v as usize + 1))
                        .custom_parser(|s| s.parse::<f64>().ok().map(|v| v - 1.0)),
                );
                ui.label("spans");
                ui.add(egui::DragValue::new(cols).range(1..=nc - *col));
                ui.end_row();
            });
            *rows = (*rows).clamp(1, nr - *row);
            *cols = (*cols).clamp(1, nc - *col);
            if ui.small_button("Make it an inset").clicked() {
                to_inset = Some(());
            }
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
    ui.checkbox(&mut p.colorbar, "Colorbar");
    if p.view.is_some() && ui.small_button("Reset zoom").clicked() {
        p.view = None;
        let pane = p.pane;
        if let Some(Pane::Map(m)) = app.panes.get_mut(&pane).map(|e| &mut e.pane) {
            m.needs_fit = true;
            m.auto_fit = true;
        }
    }
    if ui.button("Remove panel").clicked() {
        remove = true;
    }
    if let Some(()) = to_inset {
        let f = &mut app.figure.figure;
        let r = f.panel_rect(&f.panels[sel]);
        f.panels[sel].place = Place::Inset {
            x: r.left() / PT_PER_CM + 0.5,
            y: r.top() / PT_PER_CM + 0.5,
            w: r.width() / PT_PER_CM * 0.5,
            h: r.height() / PT_PER_CM * 0.5,
        };
    }
    if remove {
        let p = app.figure.figure.panels.remove(sel);
        app.figure.selected = None;
        if let Some(e) = app.panes.remove(&p.pane) {
            crate::cancel_pane(&e.pane);
        }
    }
    ui.separator();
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
        }
        self.load_map_coords(new);
        let (row, col) = self.figure.figure.free_cell();
        self.figure.figure.panels.push(Panel {
            pane: new,
            place: Place::Cell {
                row,
                col,
                rows: 1,
                cols: 1,
            },
            colorbar: true,
            view: None,
        });
        self.figure.selected = Some(self.figure.figure.panels.len() - 1);
        self.notify(
            crate::NoticeKind::Info,
            format!(
                "Added to the figure as panel {} (Figure mode, top bar).",
                self.figure.figure.panels.len()
            ),
        );
    }
}
