//! Bottom bar: the animation-dimension timeline (Octant-style) and status.

use crate::FirstLookApp;
use crate::icons::{self, Icon};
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
    let Some(p) = &app.plot else {
        ui.label(RichText::new("No plot").weak());
        return;
    };
    let Some(d) = p.animation_dim() else {
        ui.label(RichText::new(p.title()).weak());
        return;
    };
    let n = p.var.dims[d].len;
    let idx = p.indices[d];
    let coord = &p.coords[d];
    let label = coord.format_index(idx, true);
    let first = coord.format_index(0, false);
    let last = coord.format_index(n - 1, false);
    let dim = coord.dim.dim.clone();
    let mut step = 0i64;
    let mut set = None;
    if icons::small(ui, Icon::ChevronLeft, "Previous step (Left arrow)").clicked() {
        step = -1;
    }
    if icons::small(ui, Icon::ChevronRight, "Next step (Right arrow)").clicked() {
        step = 1;
    }
    ui.label(RichText::new(&dim).weak());
    ui.label(RichText::new(label).monospace().strong());
    ui.label(RichText::new(format!("[{first}]")).weak().small());
    let w = (ui.available_width() - 330.0).max(80.0);
    let mut v = idx;
    ui.spacing_mut().slider_width = w;
    let r = ui.add(egui::Slider::new(&mut v, 0..=n.saturating_sub(1)).show_value(false));
    r.on_hover_text(format!(
        "Step through {dim} (playback arrives in milestone 4)"
    ));
    if v != idx {
        set = Some(v);
    }
    ui.label(RichText::new(format!("[{last}]")).weak().small());
    ui.label(RichText::new(format!("{}/{n}", idx + 1)).weak().small());
    if step != 0 {
        app.step_dim(d, step);
    }
    if let (Some(v), Some(p)) = (set, &mut app.plot) {
        p.indices[d] = v;
    }
}

fn status(app: &mut FirstLookApp, ui: &mut Ui) {
    let Some(p) = &mut app.plot else {
        if !app.opening.is_empty() {
            ui.spinner();
            ui.label("Opening…");
        }
        return;
    };
    if let Some(pd) = &p.pending {
        if ui
            .small_button("Cancel")
            .on_hover_text("Stop reading this slice")
            .clicked()
        {
            pd.cancel.cancel();
            p.pending = None;
            return;
        }
        ui.label(format!(
            "Reading {}… {:.1} s",
            p.var.name,
            pd.started.elapsed().as_secs_f32()
        ));
        ui.spinner();
    } else if let Some(l) = &p.loaded {
        ui.label(
            RichText::new(format!("{} · read in {:.0} ms", p.var.name, l.read_ms))
                .weak()
                .small(),
        );
    }
}
