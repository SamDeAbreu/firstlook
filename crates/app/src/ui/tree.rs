//! Left panel: open datasets as a searchable tree of groups and variables,
//! with a details pane (dimensions, chunking, compression, attributes).

use super::widgets::{self, badge, kv};
use crate::FirstLookApp;
use crate::icons::{self, Icon};
use crate::state::DatasetId;
use egui::{RichText, Ui};
use firstlook_core::DatasetMeta;
use firstlook_core::model::{Attribute, Group, Variable};

enum Action {
    Plot(DatasetId, String, crate::Target),
    Select(DatasetId, String),
    Close(DatasetId),
    Derive(DatasetId, String),
    RemoveDerived(DatasetId, String),
    SaveDerived(DatasetId, String),
    EditDerived(DatasetId, String),
    Overlay(DatasetId, String),
    Points(DatasetId, String),
}

pub fn show(app: &mut FirstLookApp, ui: &mut Ui) {
    ui.horizontal(|ui| {
        icons::inline(ui, Icon::Dataset, 15.0, ui.visuals().text_color());
        ui.label(RichText::new("Data").strong().size(14.0));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            #[cfg(not(target_arch = "wasm32"))]
            if icons::small(ui, Icon::Open, "Open files (Ctrl+O)").clicked() {
                app.open_dialog(ui.ctx());
            }
            derive_button(app, ui);
        });
    });
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        icons::inline(ui, Icon::Search, 14.0, ui.visuals().weak_text_color());
        ui.add(
            egui::TextEdit::singleline(&mut app.search)
                .hint_text("Search variables, attributes…")
                .desired_width(f32::INFINITY),
        )
        .on_hover_text(
            "Filter by variable name, long_name, standard_name, units or attribute value",
        );
    });
    ui.add_space(4.0);
    #[cfg(target_arch = "wasm32")]
    {
        crate::web_server::files_ui(app, ui);
        ui.add_space(4.0);
    }

    let mut action = None;
    let has_details = app.selected.is_some();
    if has_details {
        egui::Panel::bottom("firstlook_details")
            .resizable(true)
            .default_size(ui.available_height() * 0.45)
            .size_range(80.0..=ui.available_height() - 80.0)
            .frame(egui::Frame::NONE.inner_margin(egui::Margin {
                left: 0,
                right: 0,
                top: 6,
                bottom: 0,
            }))
            .show(ui, |ui| details(app, ui));
    }
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE)
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if app.datasets.is_empty() && app.opening.is_empty() {
                        ui.add_space(8.0);
                        ui.label(RichText::new("No files open.").weak());
                        ui.label(
                            RichText::new(
                                "Open a file, drop one on the window, or pick one from Recent.",
                            )
                            .weak()
                            .small(),
                        );
                    }
                    for p in &app.opening {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            // Cut short, so a long name does not widen the panel.
                            ui.add(
                                egui::Label::new(format!(
                                    "Opening {}",
                                    p.file_name()
                                        .map(|f| f.to_string_lossy())
                                        .unwrap_or_default()
                                ))
                                .truncate(),
                            );
                        });
                    }
                    let query = app.search.trim().to_lowercase();
                    let plotted = match app.focused_pane().map(|e| &e.pane) {
                        Some(crate::panes::Pane::Map(m)) => Some((m.dataset, m.var.path.clone())),
                        Some(crate::panes::Pane::Line(l)) => {
                            l.primary().map(|s| (s.dataset, s.var.path.clone()))
                        }
                        _ => None,
                    };
                    for ds in &app.datasets {
                        let remote = match ds.source.location() {
                            firstlook_core::Location::Remote { host, .. } => Some(host.clone()),
                            _ => None,
                        };
                        // Whether derived variables can be saved into the file.
                        let save = crate::save_derived::can_save(ds.source.as_ref()).map(|_| ());
                        dataset_node(
                            ui,
                            ds.id,
                            &save,
                            &ds.display_name(),
                            remote.as_deref(),
                            &ds.meta,
                            &query,
                            plotted.as_ref(),
                            app.selected.as_ref(),
                            &mut action,
                        );
                    }
                });
        });

    match action {
        Some(Action::Plot(d, v, t)) => app.plot_variable(d, &v, t),
        Some(Action::Select(d, v)) => app.selected = Some((d, v)),
        Some(Action::Derive(d, v)) => app.open_derive(d, &v),
        Some(Action::Overlay(d, v)) => app.overlay_on_focused(d, &v),
        Some(Action::Points(d, v)) => app.open_points(d, &v),
        Some(Action::RemoveDerived(d, v)) => app.remove_derived(d, &v),
        Some(Action::SaveDerived(d, v)) => app.open_save_derived(d, &v),
        Some(Action::EditDerived(d, v)) => app.open_edit_derived(d, &v),
        Some(Action::Close(d)) => app.close_dataset(d),
        None => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn dataset_node(
    ui: &mut Ui,
    id: DatasetId,
    save: &Result<(), String>,
    name: &str,
    remote: Option<&str>,
    meta: &DatasetMeta,
    query: &str,
    plotted: Option<&(DatasetId, String)>,
    selected: Option<&(DatasetId, String)>,
    action: &mut Option<Action>,
) {
    let state_id = ui.make_persistent_id(("dataset", id));
    let header_selected = selected.is_some_and(|(d, v)| *d == id && v.is_empty());
    egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), state_id, true)
        .show_header(ui, |ui| {
            let icon = if remote.is_some() { Icon::Remote } else { Icon::Dataset };
            icons::inline(ui, icon, 14.0, ui.visuals().text_color());
            // The close button and host badge take their room first, from
            // the right; a long file name is cut short (with …) to fit the
            // rest instead of running under them.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icons::small(ui, Icon::Close, "Close this file").clicked() {
                    *action = Some(Action::Close(id));
                }
                if let Some(h) = remote {
                    super::widgets::badge(ui, h, "On a remote machine: read there by the FirstLook agent; only what is on screen is sent");
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let r = ui.add(
                        egui::Button::selectable(header_selected, RichText::new(name).strong())
                            .truncate(),
                    );
                    if r.clicked() {
                        *action = Some(Action::Select(id, String::new()));
                    }
                    let title = if meta.title == name {
                        String::new()
                    } else {
                        format!("{}\n", meta.title)
                    };
                    r.on_hover_text(format!(
                        "{name}\n{title}{} · {} variables\nClick for global attributes",
                        meta.format,
                        meta.total_variables()
                    ));
                });
            });
        })
        .body(|ui| {
            if query.is_empty() {
                group_node(ui, id, save, meta, &meta.root, plotted, selected, action);
            } else {
                let mut n = 0;
                for v in meta.all_variables().filter(|v| matches(v, query)) {
                    variable_row(ui, id, save, meta, v, true, plotted, selected, action);
                    n += 1;
                }
                if n == 0 {
                    ui.label(RichText::new("No matches").weak().small());
                }
            }
        });
}

fn is_coordinate(meta: &DatasetMeta, v: &Variable) -> bool {
    (v.ndim() == 1 && v.dims[0].name == v.name)
        || meta.all_variables().any(|o| {
            o.attr_str("bounds") == Some(v.name.as_str())
                || o.attr_str("coordinates")
                    .is_some_and(|c| c.split_whitespace().any(|n| n == v.name))
        })
}

#[allow(clippy::too_many_arguments)]
fn group_node(
    ui: &mut Ui,
    id: DatasetId,
    save: &Result<(), String>,
    meta: &DatasetMeta,
    g: &Group,
    plotted: Option<&(DatasetId, String)>,
    selected: Option<&(DatasetId, String)>,
    action: &mut Option<Action>,
) {
    let (coords, data): (Vec<&Variable>, Vec<&Variable>) =
        g.variables.iter().partition(|v| is_coordinate(meta, v));
    for v in &data {
        variable_row(ui, id, save, meta, v, false, plotted, selected, action);
    }
    if !coords.is_empty() {
        let cid = ui.make_persistent_id(("coords", id, &g.path));
        egui::collapsing_header::CollapsingState::load_with_default_open(
            ui.ctx(),
            cid,
            data.is_empty(),
        )
        .show_header(ui, |ui| {
            ui.label(RichText::new(format!("Coordinates ({})", coords.len())).weak());
        })
        .body(|ui| {
            for v in &coords {
                variable_row(ui, id, save, meta, v, false, plotted, selected, action);
            }
        });
    }
    for sub in &g.groups {
        let gid = ui.make_persistent_id(("group", id, &sub.path));
        egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), gid, true)
            .show_header(ui, |ui| {
                icons::inline(ui, Icon::Folder, 13.0, ui.visuals().weak_text_color());
                let r = ui.label(RichText::new(&sub.name).strong());
                r.on_hover_text(format!("Group {}", sub.path));
            })
            .body(|ui| group_node(ui, id, save, meta, sub, plotted, selected, action));
    }
}

fn matches(v: &Variable, q: &str) -> bool {
    let hit = |s: &str| s.to_lowercase().contains(q);
    hit(&v.path)
        || v.attrs
            .iter()
            .any(|a| hit(&a.name) || a.value.as_str().is_some_and(hit))
}

/// "+ Derive" for the selected variable, or the one in the focused pane.
fn derive_button(app: &mut FirstLookApp, ui: &mut Ui) {
    let target = app
        .selected
        .clone()
        .filter(|(_, p)| !p.is_empty())
        .or_else(|| match app.focused_pane().map(|e| &e.pane) {
            Some(crate::panes::Pane::Map(m)) => Some((m.dataset, m.var.path.clone())),
            _ => None,
        })
        .filter(|(d, p)| {
            app.dataset(*d)
                .and_then(|ds| {
                    ds.meta
                        .variable(p)
                        .map(|v| v.dtype.is_numeric() && v.ndim() > 0)
                })
                .unwrap_or(false)
        });
    let tip = match &target {
        Some((_, p)) => format!(
            "Derive a new variable from {}: any expression of variables (sqrt(u**2 + v**2), tas − mean(tas, time), …), derivatives, vector operators, means, differences, unit conversions. Or right-click any variable.",
            p.trim_start_matches('/')
        ),
        None => "Select a variable to derive from, or right-click one".to_string(),
    };
    let resp = ui.add_enabled_ui(target.is_some(), |ui| {
        ui.add(egui::Button::new(RichText::new("+ Derive").small()).selected(app.derive.is_some()))
            .on_hover_text(&tip)
    });
    if resp.inner.clicked()
        && let Some((d, p)) = target
    {
        app.open_derive(d, &p);
    }
    resp.response.on_disabled_hover_text(tip);
}

#[allow(clippy::too_many_arguments)]
fn variable_row(
    ui: &mut Ui,
    id: DatasetId,
    save: &Result<(), String>,
    meta: &DatasetMeta,
    v: &Variable,
    show_path: bool,
    plotted: Option<&(DatasetId, String)>,
    selected: Option<&(DatasetId, String)>,
    action: &mut Option<Action>,
) {
    let is_plotted = plotted.is_some_and(|(d, p)| *d == id && *p == v.path);
    let is_selected = selected.is_some_and(|(d, p)| *d == id && *p == v.path);
    let dims = v
        .dims
        .iter()
        .map(|d| d.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let name = if show_path {
        v.path.trim_start_matches('/').to_string()
    } else {
        v.name.clone()
    };
    let derived = v.attr_str(firstlook_core::analysis::DERIVED_ATTR).is_some();
    let mut job = egui::text::LayoutJob::default();
    let strong = ui.visuals().strong_text_color();
    let weak = ui.visuals().weak_text_color();
    let font = egui::TextStyle::Body.resolve(ui.style());
    let small = egui::FontId::proportional(font.size - 1.5);
    if derived {
        job.append(
            "∂ ",
            0.0,
            egui::TextFormat::simple(
                font.clone(),
                if ui.visuals().dark_mode {
                    crate::theme::ACCENT_LIGHT
                } else {
                    crate::theme::ACCENT
                },
            ),
        );
    }
    job.append(
        &name,
        0.0,
        egui::TextFormat::simple(
            font.clone(),
            if v.dtype.is_numeric() { strong } else { weak },
        ),
    );
    if !dims.is_empty() {
        job.append(
            &format!("  ({dims})"),
            0.0,
            egui::TextFormat::simple(small.clone(), weak),
        );
    }
    if let Some(u) = v.units() {
        job.append(
            &format!("  {u}"),
            0.0,
            egui::TextFormat::simple(small, weak),
        );
    }
    let resp = ui.add(
        egui::Button::selectable(is_plotted || is_selected, job)
            .wrap_mode(egui::TextWrapMode::Truncate),
    );
    if resp.clicked() {
        *action = Some(if v.dtype.is_numeric() && v.ndim() > 0 {
            Action::Plot(id, v.path.clone(), crate::Target::Focused)
        } else {
            Action::Select(id, v.path.clone())
        });
    }
    let plottable = v.dtype.is_numeric() && v.ndim() > 0;
    resp.context_menu(|ui| {
        if !plottable {
            ui.label(RichText::new("Not plottable").weak());
            return;
        }
        let path = v.path.clone();
        if ui.button("Show in the focused pane").clicked() {
            *action = Some(Action::Plot(id, path.clone(), crate::Target::Focused));
        }
        if ui.button("Open in a new pane to the right").clicked() {
            *action = Some(Action::Plot(
                id,
                path.clone(),
                crate::Target::NewPane(egui_tiles::LinearDir::Horizontal),
            ));
        }
        if ui.button("Open in a new pane below").clicked() {
            *action = Some(Action::Plot(
                id,
                path.clone(),
                crate::Target::NewPane(egui_tiles::LinearDir::Vertical),
            ));
        }
        if ui.button("Add as a line series").clicked() {
            *action = Some(Action::Plot(id, path.clone(), crate::Target::AddSeries));
        }
        if ui
            .button("Add as an overlay on the focused map")
            .on_hover_text("Draw it over the focused map (same grid), with its own colormap and opacity")
            .clicked()
        {
            *action = Some(Action::Overlay(id, path.clone()));
        }
        if crate::scene::has_points(meta, v)
            && ui
                .button("Open as a point cloud")
                .on_hover_text("Place the values in 3-D by their longitude/latitude (and depth) variables")
                .clicked()
        {
            *action = Some(Action::Points(id, path.clone()));
        }
        ui.separator();
        if ui
            .button(format!("Derive from {}…", v.name))
            .on_hover_text("An expression, derivatives, gradient, divergence, vorticity, curl, mean, anomaly, difference, units")
            .clicked()
        {
            *action = Some(Action::Derive(id, path.clone()));
        }
        if derived
            && ui
                .button(format!("Edit {}…", v.name))
                .on_hover_text("Change its definition; panes and variables that use it follow")
                .clicked()
        {
            *action = Some(Action::EditDerived(id, path.clone()));
        }
        if derived && !firstlook_core::save::is_companion(v) {
            let r = ui
                .add_enabled(save.is_ok(), egui::Button::new("Save to new file…"))
                .on_hover_text(
                    "Compute all of it and write it, with its coordinates, to a new NetCDF file (the data file is not changed)",
                );
            if let Err(why) = save {
                r.clone().on_disabled_hover_text(why);
            }
            if r.clicked() {
                *action = Some(Action::SaveDerived(id, path.clone()));
            }
        }
        if derived && ui.button("Remove this derived variable").clicked() {
            *action = Some(Action::RemoveDerived(id, path));
        }
    });
    resp.on_hover_ui(|ui| {
        ui.label(RichText::new(v.display_name()).strong());
        ui.label(format!(
            "{} {}  [{}]",
            v.dtype.name(),
            v.path,
            v.shape()
                .iter()
                .map(|n| n.to_string())
                .collect::<Vec<_>>()
                .join(" × ")
        ));
        if let Some(d) = v.attr_str(firstlook_core::analysis::DERIVED_ATTR) {
            ui.label(format!("Derived: {d}"));
        }
        if v.dtype.is_numeric() && v.ndim() > 0 {
            ui.label(RichText::new("Click to plot · right-click to derive and more").weak());
        }
    });
}

fn details(app: &mut FirstLookApp, ui: &mut Ui) {
    let Some((id, path)) = app.selected.clone() else {
        return;
    };
    let Some(ds) = app.dataset(id) else { return };
    let meta = ds.meta.clone();
    let open_ms = ds.open_ms;
    let location = ds.source.location().display();
    let can_save = crate::save_derived::can_save(ds.source.as_ref());
    ui.separator();
    egui::ScrollArea::vertical()
        .id_salt("details_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if path.is_empty() {
                ui.label(RichText::new(&meta.title).strong().size(14.0));
                egui::Grid::new("ds_grid")
                    .num_columns(2)
                    .spacing([10.0, 3.0])
                    .show(ui, |ui| {
                        kv(ui, "Location", location.as_str());
                        kv(ui, "Format", meta.format.as_str());
                        kv(ui, "Variables", meta.total_variables().to_string());
                        kv(ui, "Opened in", format!("{open_ms:.1} ms"));
                    });
                widgets::section(ui, "Dimensions", true, |ui| {
                    egui::Grid::new("ds_dims")
                        .num_columns(2)
                        .spacing([10.0, 2.0])
                        .show(ui, |ui| {
                            for g in meta.root.walk() {
                                for d in &g.dims {
                                    let name = if g.path == "/" {
                                        d.name.clone()
                                    } else {
                                        format!("{}/{}", g.path, d.name)
                                    };
                                    kv(
                                        ui,
                                        &name,
                                        format!(
                                            "{}{}",
                                            d.len,
                                            if d.unlimited { " (unlimited)" } else { "" }
                                        ),
                                    );
                                }
                            }
                        });
                });
                widgets::section(ui, "Global attributes", true, |ui| {
                    attrs(ui, "gattrs", &meta.root.attrs)
                });
                return;
            }
            let Some(v) = meta.variable(&path) else {
                return;
            };
            let mut edit = false;
            let mut save = false;
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(&v.name).strong().size(14.0));
                badge(ui, v.dtype.name(), "Storage type");
                if v.attr_str(firstlook_core::analysis::DERIVED_ATTR).is_some() {
                    edit = ui
                        .small_button("Edit…")
                        .on_hover_text("Change this derived variable's definition")
                        .clicked();
                }
                if v.attr_str(firstlook_core::analysis::DERIVED_ATTR).is_some()
                    && !firstlook_core::save::is_companion(v)
                {
                    let r = ui
                        .add_enabled(can_save.is_ok(), egui::Button::new("Save to new file…").small())
                        .on_hover_text("Compute all of it and write it, with its coordinates, to a new NetCDF file (the data file is not changed)");
                    if let Err(why) = &can_save {
                        r.clone().on_disabled_hover_text(why);
                    }
                    save = r.clicked();
                }
            });
            if edit {
                app.open_edit_derived(id, &path);
            }
            if save {
                app.open_save_derived(id, &path);
            }
            if let Some(ln) = v.attr_str("long_name") {
                ui.label(RichText::new(ln).weak());
            }
            egui::Grid::new("var_grid")
                .num_columns(2)
                .spacing([10.0, 3.0])
                .show(ui, |ui| {
                    kv(ui, "Path", v.path.as_str());
                    let dims = v
                        .dims
                        .iter()
                        .map(|d| format!("{} = {}", d.name, d.len))
                        .collect::<Vec<_>>()
                        .join(", ");
                    kv(
                        ui,
                        "Dimensions",
                        if dims.is_empty() {
                            "scalar".to_string()
                        } else {
                            dims
                        },
                    );
                    if let Some(u) = v.units() {
                        kv(ui, "Units", u);
                    }
                    if let Some(n) = v.nbytes() {
                        kv(ui, "Size", format!("{} uncompressed", widgets::bytes(n)));
                    }
                    let chunks = match &v.storage.chunks {
                        Some(c) => c
                            .iter()
                            .map(|n| n.to_string())
                            .collect::<Vec<_>>()
                            .join(" × "),
                        None => "contiguous".into(),
                    };
                    kv(ui, "Chunks", chunks);
                    kv(
                        ui,
                        "Filters",
                        if v.storage.filters.is_empty() {
                            "none".to_string()
                        } else {
                            v.storage.filters.join(", ")
                        },
                    );
                });
            widgets::section(ui, "Attributes", true, |ui| attrs(ui, "vattrs", &v.attrs));
        });
}

fn attrs(ui: &mut Ui, salt: &str, attrs: &[Attribute]) {
    if attrs.is_empty() {
        ui.label(RichText::new("none").weak());
        return;
    }
    egui::Grid::new(salt)
        .num_columns(2)
        .spacing([10.0, 3.0])
        .striped(true)
        .show(ui, |ui| {
            for a in attrs {
                let mut text = a.value.display();
                if text.len() > 600 {
                    text.truncate(600);
                    text.push('…');
                }
                kv(ui, &a.name, text);
            }
        });
}
