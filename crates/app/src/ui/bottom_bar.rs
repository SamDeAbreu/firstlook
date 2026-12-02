//! Bottom bar: the focused pane's timeline (Octant-style) and status.

use crate::icons::{self, Icon};
use crate::panes::Pane;
use crate::{Action, FirstLookApp};
use egui::{RichText, Ui};

pub fn show(app: &mut FirstLookApp, root: &mut Ui) {
    egui::Panel::bottom("firstlook_bottom")
        .exact_size(32.0)
        .frame(
            egui::Frame::new()
                .fill(root.visuals().panel_fill)
                .inner_margin(egui::Margin::symmetric(10, 4))
                .stroke(egui::Stroke::new(
                    1.0,
                    root.visuals().widgets.noninteractive.bg_stroke.color,
                )),
        )
        .show(root, |ui| {
            ui.horizontal_centered(|ui| {
                timeline(app, ui);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("UI {:.1} ms", app.frame_ms))
                            .weak()
                            .small(),
                    )
                    .on_hover_text("CPU time spent building the last frames (smoothed)");
                    ui.separator();
                    status(app, ui);
                });
            });
        });
}

fn timeline(app: &mut FirstLookApp, ui: &mut Ui) {
    let Some(id) = app.focused else { return };
    let info = match app.panes.get(&id).map(|e| &e.pane) {
        Some(Pane::Map(m)) => m
            .animation_dim()
            .map(|d| (d, m.indices[d], m.coords[d].clone())),
        Some(Pane::Line(l)) => l.primary().and_then(|s| {
            let free = s.free_dims();
            crate::panes::animation_dim(&s.cf, &free).map(|d| (d, s.fixed[d], s.coords[d].clone()))
        }),
        Some(Pane::Scene(s)) => crate::panes::animation_dim(&s.cf, &s.free_dims())
            .map(|d| (d, s.indices[d], s.coords[d].clone())),
        Some(Pane::Mesh(m)) => m
            .animation_dim()
            .map(|d| (d, m.indices[d], m.coords[d].clone())),
        _ => None,
    };
    let Some((d, idx, coord)) = info else {
        // No steps: the pane's name (nothing for an empty pane).
        let title = match app.panes.get(&id).map(|e| &e.pane) {
            Some(Pane::Empty) | None => String::new(),
            Some(p) => p.title(),
        };
        if !title.is_empty() {
            ui.label(RichText::new(title).weak());
        }
        return;
    };
    let n = coord.len();
    let mut set = None;
    let playing = app.playback.is_some_and(|p| p.pane == id);
    let (icon, tip) = if playing {
        (Icon::Pause, "Pause (Space)")
    } else {
        (
            Icon::Play,
            "Play through this dimension (Space). Steps advance once they are loaded; linked panes follow.",
        )
    };
    if icons::small(ui, icon, tip).clicked() {
        if app.playback.is_some() && !playing {
            app.playback = None;
        }
        app.toggle_play();
    }
    if icons::small(ui, Icon::ChevronLeft, "Previous step (Left arrow)").clicked() && idx > 0 {
        set = Some(idx - 1);
    }
    if icons::small(ui, Icon::ChevronRight, "Next step (Right arrow)").clicked() && idx + 1 < n {
        set = Some(idx + 1);
    }
    ui.label(RichText::new(&coord.dim.dim).weak());
    ui.label(
        RichText::new(coord.format_index(idx, true))
            .monospace()
            .strong(),
    );
    ui.label(
        RichText::new(format!("[{}]", coord.format_index(0, false)))
            .weak()
            .small(),
    );
    let w = (ui.available_width() - 560.0).max(80.0);
    let mut v = idx;
    ui.spacing_mut().slider_width = w;
    let r = ui.add(egui::Slider::new(&mut v, 0..=n.saturating_sub(1)).show_value(false));
    r.on_hover_text(format!(
        "Step through {} (linked panes follow)",
        coord.dim.dim
    ));
    if v != idx {
        set = Some(v);
    }
    ui.label(
        RichText::new(format!(
            "[{}]",
            coord.format_index(n.saturating_sub(1), false)
        ))
        .weak()
        .small(),
    );
    ui.label(RichText::new(format!("{}/{n}", idx + 1)).weak().small());
    ui.add(
        egui::DragValue::new(&mut app.settings.play_fps)
            .range(0.5..=30.0)
            .speed(0.1)
            .max_decimals(1)
            .suffix(" fps"),
    )
    .on_hover_text("Animation speed (steps per second)");
    let looping = app.settings.play_loop;
    if icons::button(
        ui,
        Icon::Loop,
        None,
        looping,
        "Loop back to the first step at the end",
    )
    .clicked()
    {
        app.settings.play_loop = !looping;
    }
    if playing {
        let ahead = match app.panes.get(&id).map(|e| &e.pane) {
            Some(Pane::Map(m)) => Some(m.ready_ahead),
            _ => None,
        };
        let buffering = app.playback.is_some_and(|p| p.buffering);
        if let Some(a) = ahead {
            let text = if buffering {
                "buffering…".to_string()
            } else {
                format!("{a} ahead")
            };
            ui.label(RichText::new(text).weak().small())
                .on_hover_text("Steps loaded ahead of the one shown. Playback waits rather than show a half-loaded step.");
        }
    }
    if let Some(i) = set {
        app.actions.push(Action::SetIndex {
            pane: id,
            dim: d,
            index: i,
        });
    }
}

fn status(app: &mut FirstLookApp, ui: &mut Ui) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        super::remote_ui::status(app, ui);
        ui.separator();
    }
    let tiles = app.store.pending.len();
    let series: usize = app
        .panes
        .values()
        .map(|e| match &e.pane {
            Pane::Line(l) => l
                .series
                .iter()
                .filter(|s| s.state.as_ref().and_then(|st| st.progress()).is_some())
                .count(),
            _ => 0,
        })
        .sum();
    if !app.opening.is_empty() {
        ui.spinner();
        ui.label("Opening…");
    }
    if tiles > 0 || series > 0 {
        ui.spinner();
        let mut parts = vec![];
        if tiles > 0 {
            parts.push(format!("{tiles} tiles"));
        }
        if series > 0 {
            parts.push(format!("{series} series"));
        }
        ui.label(RichText::new(format!("Reading {}", parts.join(", "))).small());
    } else if app.store.tiles_loaded > 0 {
        ui.label(
            RichText::new(format!(
                "{} tiles · {:.0} ms each",
                app.store.tiles_loaded,
                app.store.mean_tile_ms()
            ))
            .weak()
            .small(),
        )
        .on_hover_text("Tiles read so far and their mean read time");
    }
}
