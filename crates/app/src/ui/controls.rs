//! Right panel: controls for the focused pane.

use super::colorbar::{colormap_picker, paint_gradient};
use super::widgets::{kv, section};
use crate::DatasetId;
use crate::icons::{self, Icon};
use crate::panes::{LinePane, MapPane, Pane, PaneId, SeriesState};
use crate::scene::{OpacityCurve, SceneData, SceneKind, ScenePane};
use crate::state::{ColorSettings, LimitsMode};
use crate::{Action, FirstLookApp, PlotAs};
use egui::{RichText, Ui};
use firstlook_core::cf::AxisKind;
use firstlook_core::coords::{Coord, format_data_value};
use firstlook_render::{ColormapRegistry, NormKind, ProjParams, Projection, VolumeMode};

pub fn show(app: &mut FirstLookApp, ui: &mut Ui) {
    let Some(id) = app.focused else { return };
    let registry = app.colormaps.clone();
    let mut actions: Vec<Action> = Vec::new();
    let mut to_line = false;
    // Variables of the same file, for the overlay picker.
    let candidates: Vec<firstlook_core::Variable> = match app.panes.get(&id).map(|e| &e.pane) {
        Some(Pane::Map(m)) => app
            .dataset(m.dataset)
            .map(|d| d.meta.all_variables().cloned().collect())
            .unwrap_or_default(),
        _ => vec![],
    };
    // Whether the variable can be shown as a point cloud, and the file's
    // metadata for scene panes.
    let meta = match app.panes.get(&id).map(|e| &e.pane) {
        Some(Pane::Map(m)) => app.dataset(m.dataset).map(|d| d.meta.clone()),
        Some(Pane::Scene(s)) => app.dataset(s.dataset).map(|d| d.meta.clone()),
        _ => None,
    };
    // The planet radius of the file's derived variables (globe panes).
    let radius = match app.panes.get(&id).map(|e| &e.pane) {
        Some(Pane::Map(m)) => Some(m.dataset),
        Some(Pane::Scene(s)) => Some(s.dataset),
        Some(Pane::Mesh(m)) => Some(m.dataset),
        _ => None,
    }
    .and_then(|d| {
        app.dataset(d)
            .and_then(|ds| ds.source.radius().map(|r| (d, r)))
    });
    // A figure panel's legend is set on the page ("Legend" under the panel).
    let in_figure = app.figure.panel_of(id).is_some();
    let annotations = &mut app.annotations;
    let Some(entry) = app.panes.get_mut(&id) else {
        return;
    };
    let ann_cx = annotation_context(&entry.pane);
    // What the pane shows before the controls change it (typed limits,
    // Reset view), for linked panes to follow.
    let fitting = |p: &Pane| match p {
        Pane::Map(m) => (m.needs_fit, format!("{:?}", m.projection)),
        Pane::Mesh(m) => (m.needs_fit, format!("{:?}", m.projection)),
        _ => (false, String::new()),
    };
    let shown_before = format!("{:?}", entry.pane.shown());
    let fit_before = fitting(&entry.pane);
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        match &mut entry.pane {
        Pane::Map(m) => {
            ui.label(RichText::new(m.var.display_name()).strong().size(14.5));
            ui.label(RichText::new(&m.var.path).weak().small());
            ui.add_space(4.0);
            let points_ok = meta.as_ref().is_some_and(|meta| crate::scene::has_points(meta, &m.var));
            to_line = plot_type_map(ui, m, points_ok, id, &mut actions);
            if m.projection.is_some_and(|p| p.proj == Projection::Orthographic) {
                planet_radius(ui, radius, &mut actions);
            }
            axes(m, ui);
            map_projection(m, ui);
            dims(ui, id, &m.cf.dims.iter().map(|d| d.dim.clone()).collect::<Vec<_>>(), &m.coords, &m.free_dims(), &m.indices, &mut actions);
            color(ui, &registry, &mut m.color, m.range);
            overlays(ui, &registry, m, &candidates);
            vectors(ui, m, &candidates);
            view(m, &mut app.settings, ui, id, in_figure, &mut actions);
            map_info(m, ui);
        }
        Pane::Line(l) => line_controls(ui, id, l, in_figure, &mut actions),
        Pane::Scene(s) => scene_controls(ui, id, s, &registry, meta.as_deref(), radius, &mut actions),
        Pane::Mesh(m) => mesh_controls(ui, id, m, &registry, radius, &mut actions),
        Pane::Empty => {
            ui.label(RichText::new("Empty pane").strong());
            ui.label(RichText::new("Click a variable in the Data panel to show it here. Right-click a variable to open it in a new pane.").weak());
        }
        }
        if let Some(cx) = &ann_cx {
            crate::annotations::editor(ui, annotations, cx);
        }
    });
    if entry.pane.link_view() && !in_figure {
        let fit_after = fitting(&entry.pane);
        // Reset view (not a new projection or plot type, which refit this
        // pane by itself and leave the others where they are).
        let reset = fit_after.0 && !fit_before.0 && fit_after.1 == fit_before.1;
        let refits = fit_after.0 && !reset;
        if reset || (!refits && format!("{:?}", entry.pane.shown()) != shown_before) {
            actions.push(Action::SyncView(id, reset));
        }
    }
    if to_line && let Some(Pane::Map(m)) = app.panes.get(&id).map(|e| &e.pane) {
        let (d, p) = (m.dataset, m.var.path.clone());
        app.close_map_into_line(id, d, &p);
    }
    for a in actions {
        match a {
            Action::SetIndex { pane, dim, index } => app.set_index(pane, dim, index),
            other => app.actions.push(other),
        }
    }
}

fn plot_type_map(
    ui: &mut Ui,
    m: &mut MapPane,
    points_ok: bool,
    id: PaneId,
    actions: &mut Vec<Action>,
) -> bool {
    let globe = m
        .projection
        .is_some_and(|p| p.proj == Projection::Orthographic);
    plot_types(
        ui,
        id,
        if globe {
            PlotAs::Globe
        } else {
            PlotAs::Heatmap
        },
        Avail {
            globe: m.coords_loaded,
            volume: volume_ok(&m.var, m.x_dim, m.y_dim),
            grid: true,
            points: points_ok,
            heatmap: true,
        },
        actions,
    );
    use firstlook_core::cf::AxisKind;
    let lonlat = !m.rotated_grid
        && m.cf.dims[m.x_dim].kind == AxisKind::Longitude
        && m.cf.dims[m.y_dim].kind == AxisKind::Latitude;
    if globe && lonlat && volume_ok(&m.var, m.x_dim, m.y_dim) {
        z_levels(ui, id, false, actions, |_| {});
    }
    false
}

/// On the globe, with a third dimension: one z level as a map, or every z
/// level as a shell of layers (`extra` adds the shell's own controls).
fn z_levels(
    ui: &mut Ui,
    id: PaneId,
    shell: bool,
    actions: &mut Vec<Action>,
    extra: impl FnOnce(&mut Ui),
) {
    section(ui, "Z levels", true, |ui| {
        ui.horizontal(|ui| {
            if ui
                .selectable_label(!shell, "One z level")
                .on_hover_text("The field at one z level, painted on the globe; pick the level under Dimensions")
                .clicked()
                && shell
            {
                actions.push(Action::PlotAs(id, PlotAs::Globe));
            }
            if ui
                .selectable_label(shell, "All z levels (shell)")
                .on_hover_text("Every z level as a layer of a shell around the Earth, from the bottom (inside) to the top (outside). Crop longitude, latitude or z level to cut it open.")
                .clicked()
                && !shell
            {
                actions.push(Action::PlotAs(id, PlotAs::GlobeShell));
            }
        });
        extra(ui);
    });
}

/// A plot type button: icon, type, enabled, tooltip, why disabled.
type TypeButton = (Icon, PlotAs, bool, &'static str, &'static str);

/// Which plot types a pane can switch to.
struct Avail {
    heatmap: bool,
    globe: bool,
    volume: bool,
    /// Surface (a gridded slice).
    grid: bool,
    points: bool,
}

/// The plot types, the same for every pane: the current one highlighted,
/// any other a click away.
fn plot_types(ui: &mut Ui, id: PaneId, current: PlotAs, ok: Avail, actions: &mut Vec<Action>) {
    section(ui, "Plot type", true, |ui| {
        egui::Grid::new(("plot_types", id))
            .num_columns(3)
            .spacing([4.0, 4.0])
            .show(ui, |ui| {
                let rows: [[TypeButton; 3]; 2] = [
                    [
                        (Icon::Heatmap, PlotAs::Heatmap, ok.heatmap, "2-D slice colored by value", ""),
                        (Icon::Line, PlotAs::Line, true, "This variable as a 1-D profile in this pane", ""),
                        (Icon::Globe, PlotAs::Globe, ok.globe, "The field on a globe: drag to turn it, scroll to zoom", "Reading the coordinates…"),
                    ],
                    [
                        (Icon::Volume, PlotAs::Scene(SceneKind::Volume), ok.volume, "The 3-D field as a volume: direct rendering or intensity projections", "Volumes need a third dimension (e.g. depth or level) on a regular grid"),
                        (Icon::Surface, PlotAs::Scene(SceneKind::Surface), ok.grid, "The slice as a lit 3-D surface, height and color from the value", "Surfaces need a regular grid"),
                        (Icon::Points, PlotAs::Scene(SceneKind::Points), ok.points, "A point cloud placed by longitude/latitude (and depth) variables of the same shape", "Points need longitude/latitude (or x/y) variables with the same dimensions"),
                    ],
                ];
                for row in rows {
                    for (icon, what, enabled, tip, why) in row {
                        let label = match what {
                            PlotAs::Heatmap => "Heatmap",
                            PlotAs::Line => "Line",
                            PlotAs::Globe | PlotAs::GlobeShell => "Globe",
                            PlotAs::Scene(k) => k.label(),
                        };
                        let on = current == what;
                        let r = ui
                            .add_enabled_ui(enabled, |ui| icons::button(ui, icon, Some(label), on, tip))
                            .inner;
                        if r.clicked() && !on {
                            actions.push(Action::PlotAs(id, what));
                        }
                        r.on_disabled_hover_text(why);
                    }
                    ui.end_row();
                }
            });
    });
}

/// Controls of a curvilinear/unstructured map.
fn mesh_controls(
    ui: &mut Ui,
    id: PaneId,
    m: &mut crate::mesh_pane::MeshPane,
    registry: &ColormapRegistry,
    radius: Option<(DatasetId, f64)>,
    actions: &mut Vec<Action>,
) {
    ui.label(RichText::new(m.var.display_name()).strong().size(14.5));
    ui.label(RichText::new(&m.var.path).weak().small());
    if let Some(g) = &m.geom {
        ui.label(
            RichText::new(format!(
                "{} · {} cells{}",
                m.spec.kind.label(),
                g.geometry.ncells,
                if g.geometry.stride.iter().any(|s| *s > 1) {
                    " (thinned to fit the GPU)"
                } else {
                    ""
                }
            ))
            .weak()
            .small(),
        );
    }
    ui.add_space(4.0);
    {
        let synth = m.spec.synth.as_ref().map(|g| g.dims());
        let globe = m.projection.proj == Projection::Orthographic;
        plot_types(
            ui,
            id,
            if globe {
                PlotAs::Globe
            } else {
                PlotAs::Heatmap
            },
            Avail {
                heatmap: true,
                globe: true,
                volume: synth.is_some_and(|(x, y)| volume_ok(&m.var, x, y)),
                grid: synth.is_some(),
                points: false,
            },
            actions,
        );
        if globe {
            planet_radius(ui, radius, actions);
        }
    }
    // A stretched grid with a third dimension can be a shell too.
    if m.spec.kind == firstlook_core::mesh::MeshKind::Wrapped
        && m.projection.proj == Projection::Orthographic
        && m.spec.synth.as_ref().is_some_and(|g| {
            let (x, y) = g.dims();
            volume_ok(&m.var, x, y)
        })
    {
        z_levels(ui, id, false, actions, |_| {});
    }
    if m.spec.synth.is_some() {
        if m.spec.kind == firstlook_core::mesh::MeshKind::Wrapped {
            ui.label(
                RichText::new("No geographic coordinates: x runs around the sphere and y from pole to pole. Positions and coastlines have no geographic meaning here.")
                    .weak()
                    .small(),
            );
        }
        ui.add_space(4.0);
    }
    section(ui, "Map", true, |ui| {
        ui.horizontal(|ui| {
            ui.label("Projection");
            let mut pick = None;
            egui::ComboBox::from_id_salt("mesh_proj")
                .width(180.0)
                .height(400.0)
                .selected_text(m.projection.proj.label())
                .show_ui(ui, |ui| {
                    for p in Projection::ALL {
                        if ui
                            .selectable_label(m.projection.proj == p, p.label())
                            .clicked()
                        {
                            pick = Some(p);
                        }
                    }
                });
            if let Some(p) = pick {
                m.projection = ProjParams {
                    lon0: m.projection.lon0,
                    ..ProjParams::new(p)
                };
                m.geo_view = None;
                m.needs_fit = true;
            }
        });
        ui.horizontal(|ui| {
            ui.label("Centre");
            let mut changed = ui
                .add(
                    egui::DragValue::new(&mut m.projection.lon0)
                        .range(-180.0..=180.0)
                        .suffix("° lon"),
                )
                .changed();
            if m.projection.proj.uses_lat0() {
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut m.projection.lat0)
                            .range(-90.0..=90.0)
                            .suffix("° lat"),
                    )
                    .changed();
            }
            if changed && !m.projection.proj.rotates() {
                m.needs_fit = true;
            }
        });
        ui.horizontal(|ui| {
            ui.checkbox(&mut m.coastlines, "Coastlines");
            ui.checkbox(&mut m.graticule, "Graticule");
        });
        link_view_box(ui, id, &mut m.link_view, "maps", actions);
        if !m.markers.is_empty() {
            ui.checkbox(&mut m.show_marks, "Show markers")
                .on_hover_text("Mark the cells whose time series are plotted");
        }
        ui.label(RichText::new("Drag to pan (or turn the globe), scroll to zoom. With the point tool (the pin in the corner), click a cell for its time series; the box and polygon tools average the cells inside, the line tool takes a section.").weak().small());
    });
    let names: Vec<String> = m.cf.dims.iter().map(|d| d.dim.clone()).collect();
    dims(
        ui,
        id,
        &names,
        &m.coords,
        &m.free_dims(),
        &m.indices,
        actions,
    );
    color(ui, registry, &mut m.color, m.range);
}

/// A third dimension longer than one is needed for a volume.
/// The planet radius the file's derived variables use (derivatives,
/// integrals and distances along longitude and latitude), in km.
fn planet_radius(ui: &mut Ui, radius: Option<(DatasetId, f64)>, actions: &mut Vec<Action>) {
    let Some((dataset, metres)) = radius else {
        return;
    };
    const EARTH: f64 = firstlook_core::analysis::EARTH_RADIUS_M;
    let key = egui::Id::unique(("planet_radius", dataset));
    let now = metres / 1000.0;
    let mut km = ui.data(|d| d.get_temp::<f64>(key)).unwrap_or(now);
    ui.horizontal(|ui| {
        ui.label("Planet radius");
        let r = ui
            .add(
                egui::DragValue::new(&mut km)
                    .range(1.0..=1.0e6)
                    .speed(10.0)
                    .max_decimals(3)
                    .suffix(" km"),
            )
            .on_hover_text("Used by this file's derived variables: derivatives, divergence, vorticity, integrals and section distances along longitude and latitude. Applies to every pane of the file. The Earth's is 6371.229 km.");
        let editing = r.dragged() || r.has_focus();
        if editing {
            ui.data_mut(|d| d.insert_temp(key, km));
        } else {
            ui.data_mut(|d| d.remove::<f64>(key));
            if (km - now).abs() > 1e-9 {
                actions.push(Action::SetRadius {
                    dataset,
                    radius: km * 1000.0,
                });
            }
        }
        if metres != EARTH
            && ui
                .small_button("Earth")
                .on_hover_text("Back to the Earth's radius, 6371.229 km")
                .clicked()
        {
            ui.data_mut(|d| d.remove::<f64>(key));
            actions.push(Action::SetRadius {
                dataset,
                radius: EARTH,
            });
        }
    });
}

fn volume_ok(v: &firstlook_core::Variable, x: usize, y: usize) -> bool {
    (0..v.ndim()).any(|d| d != x && d != y && v.dims[d].len > 1)
}

/// The "Link view" checkbox of a flat pane; turning it on takes the view
/// of the other linked panes (or leads with this one's).
fn link_view_box(ui: &mut Ui, id: PaneId, on: &mut bool, what: &str, actions: &mut Vec<Action>) {
    let hover = if what == "line plots" {
        "Pan and zoom along the x axis together with the other line plots that have Link view on (dates line up across files). Steps (time) link with the link button in the tab bar.".to_string()
    } else {
        format!(
            "Pan and zoom together with the other {what} that have Link view on: the same region by coordinates, even on different grids or projections. Steps (time) link with the link button in the tab bar."
        )
    };
    if ui.checkbox(on, "Link view").on_hover_text(hover).changed() && *on {
        actions.push(Action::AdoptView(id));
    }
}

/// Controls of a 3-D pane.
fn scene_controls(
    ui: &mut Ui,
    id: PaneId,
    s: &mut ScenePane,
    registry: &ColormapRegistry,
    meta: Option<&firstlook_core::DatasetMeta>,
    radius: Option<(DatasetId, f64)>,
    actions: &mut Vec<Action>,
) {
    let camera_before = s.camera;
    scene_controls_inner(ui, id, s, registry, meta, radius, actions);
    // Reset, Centre or typed turn-around values move linked views too.
    if s.link_view && s.camera != camera_before {
        actions.push(Action::SyncCamera(id));
    }
}

fn scene_controls_inner(
    ui: &mut Ui,
    id: PaneId,
    s: &mut ScenePane,
    registry: &ColormapRegistry,
    meta: Option<&firstlook_core::DatasetMeta>,
    radius: Option<(DatasetId, f64)>,
    actions: &mut Vec<Action>,
) {
    ui.label(RichText::new(s.var.display_name()).strong().size(14.5));
    ui.label(RichText::new(&s.var.path).weak().small());
    ui.add_space(4.0);
    let points_ok = meta.is_some_and(|m| crate::scene::has_points(m, &s.var));
    let shell = s.globe && s.can_globe();
    plot_types(
        ui,
        id,
        if shell {
            PlotAs::Globe
        } else {
            PlotAs::Scene(s.kind)
        },
        Avail {
            heatmap: true,
            globe: true,
            volume: volume_ok(&s.var, s.x_dim, s.y_dim),
            grid: true,
            points: points_ok,
        },
        actions,
    );
    if s.globe {
        planet_radius(ui, radius, actions);
    }
    if shell {
        z_levels(ui, id, true, actions, |ui| {
            ui.horizontal(|ui| {
                ui.label("Shell thickness");
                let mut pct = s.shell * 100.0;
                ui.add(
                    egui::Slider::new(&mut pct, 2.0..=95.0)
                        .logarithmic(true)
                        .suffix(" %"),
                )
                .on_hover_text("The layers' total thickness as a share of the globe's radius. Real atmospheres and oceans are well under 1 % of it, so they are stretched to be seen.");
                s.shell = pct / 100.0;
            });
            ui.horizontal(|ui| {
                ui.label("Spacing");
                egui::ComboBox::from_id_salt(("z_spacing", id))
                    .selected_text(s.z_spacing.label())
                    .show_ui(ui, |ui| {
                        for z in [
                            crate::scene::ZSpacing::Even,
                            crate::scene::ZSpacing::Value,
                            crate::scene::ZSpacing::Log,
                        ] {
                            ui.add_enabled_ui(s.z_spacing_ok(z), |ui| {
                                ui.selectable_value(&mut s.z_spacing, z, z.label());
                            });
                        }
                    })
                    .response
                    .on_hover_text("How thick each z level's layer is. Even: all the same. By value: in proportion to the z coordinate (true heights or depths). By log of value: in proportion to its logarithm (log-pressure, close to height for pressure levels).");
            });
            if s.data.is_some() && s.globe_geom().is_none() {
                ui.label(
                    RichText::new(
                        "Needs longitude and latitude coordinate values (or none at all); shown as a box.",
                    )
                    .weak()
                    .small(),
                );
            }
        });
    }
    if s.kind == SceneKind::Volume {
        section(ui, "Axes", true, |ui| {
            ui.horizontal(|ui| {
                ui.label(if shell { "Z level" } else { "Vertical" });
                let cur = s.z_dim;
                egui::ComboBox::from_id_salt("scene_z")
                    .selected_text(
                        cur.map(|d| dim_label(&s.coords[d]))
                            .unwrap_or_else(|| "—".into()),
                    )
                    .show_ui(ui, |ui| {
                        for d in 0..s.var.ndim() {
                            if d != s.x_dim && d != s.y_dim && s.var.dims[d].len > 1 {
                                ui.selectable_value(&mut s.z_dim, Some(d), dim_label(&s.coords[d]));
                            }
                        }
                    });
            });
        });
    }
    let names: Vec<String> = s.cf.dims.iter().map(|d| d.dim.clone()).collect();
    dims(
        ui,
        id,
        &names,
        &s.coords,
        &s.free_dims(),
        &s.indices,
        actions,
    );
    color(ui, registry, &mut s.color, s.range);
    match s.kind {
        SceneKind::Volume => section(ui, "Volume", true, |ui| {
            egui::ComboBox::from_id_salt("vol_mode")
                .width(200.0)
                .selected_text(s.mode.label())
                .show_ui(ui, |ui| {
                    for m in VolumeMode::ALL {
                        ui.selectable_value(&mut s.mode, m, m.label());
                    }
                });
            if s.mode == VolumeMode::Iso {
                ui.horizontal(|ui| {
                    ui.label("Value");
                    let mut v = s.iso_value();
                    let (lo, hi) = (s.range.0.min(s.range.1), s.range.0.max(s.range.1));
                    let span = (hi - lo).abs().max(1e-30);
                    let r = ui.add(
                        egui::Slider::new(&mut v, lo..=hi)
                            .clamping(egui::SliderClamping::Never)
                            .step_by(0.0)
                            .max_decimals(if span < 1.0 { 6 } else { 3 })
                            .suffix(
                                s.var
                                    .units()
                                    .map(|u| format!(" {u}"))
                                    .unwrap_or_default(),
                            ),
                    )
                    .on_hover_text("The surface is drawn where the data cross this value, lit, in its color on the colorbar. Where the crop cuts in, the inside (above the value) is capped and colored by value.");
                    if r.changed() {
                        s.iso = Some(v);
                    }
                });
            }
            if s.mode == VolumeMode::Dvr {
                ui.horizontal(|ui| {
                    ui.label("Density");
                    ui.add(egui::Slider::new(&mut s.density, 0.05..=20.0).logarithmic(true));
                });
                ui.label(RichText::new("Opacity by value (drag the points)").small());
                opacity_editor(ui, registry, s);
                ui.horizontal_wrapped(|ui| {
                    for (name, c) in OpacityCurve::presets() {
                        if ui.selectable_label(s.curve == c, name).clicked() {
                            s.curve = c;
                        }
                    }
                });
            }
            ui.horizontal(|ui| {
                ui.label("Samples per ray");
                ui.add(egui::Slider::new(&mut s.steps, 32..=1024).logarithmic(true));
            });
            if shell {
                info_line(ui, s);
                return;
            }
            let by_distance = s.aspect_by_distance();
            if ui
                .checkbox(&mut s.keep_aspect, "Keep aspect ratio")
                .on_hover_text(if by_distance {
                    "Size the box by the true extents of its three axes (degrees as distances on the Earth), as the map does. Thin layers like the ocean or atmosphere need a large vertical scale to be seen."
                } else {
                    "Size the box by the number of cells along each axis (the axes' units cannot be compared as distances)."
                })
                .changed()
            {
                // True proportions start unexaggerated; back to the default box at 1.
                s.exaggeration = 1.0;
            }
            if s.keep_aspect {
                ui.label(
                    RichText::new(if by_distance {
                        "By distance (degrees as km)"
                    } else {
                        "By cells (units not comparable)"
                    })
                    .weak()
                    .small(),
                );
            }
            ui.horizontal(|ui| {
                ui.label("Vertical scale");
                let max = if s.keep_aspect { 10_000.0 } else { 8.0 };
                ui.add(egui::Slider::new(&mut s.exaggeration, 0.1..=max).logarithmic(true));
            });
            info_line(ui, s);
        }),
        SceneKind::Surface => section(ui, "Surface", true, |ui| {
            ui.horizontal(|ui| {
                ui.label("Height scale");
                ui.add(egui::Slider::new(&mut s.exaggeration, 0.1..=8.0).logarithmic(true));
            });
            info_line(ui, s);
        }),
        SceneKind::Points => section(ui, "Points", true, |ui| {
            ui.horizontal(|ui| {
                ui.label("Size");
                ui.add(egui::Slider::new(&mut s.point_size, 1.0..=20.0).suffix(" px"));
            });
            if let (Some(meta), Some(spec)) = (meta, s.points.as_mut()) {
                let peers: Vec<String> = meta
                    .all_variables()
                    .filter(|v| {
                        v.dtype.is_numeric()
                            && v.dims
                                .iter()
                                .map(|d| &d.name)
                                .eq(s.var.dims.iter().map(|d| &d.name))
                    })
                    .map(|v| v.path.clone())
                    .collect();
                egui::Grid::new("points_vars")
                    .num_columns(2)
                    .spacing([8.0, 4.0])
                    .show(ui, |ui| {
                        for (label, slot) in [("East (x)", &mut spec.x), ("North (y)", &mut spec.y)]
                        {
                            ui.label(label);
                            egui::ComboBox::from_id_salt(label)
                                .selected_text(slot.trim_start_matches('/'))
                                .show_ui(ui, |ui| {
                                    for p in &peers {
                                        ui.selectable_value(
                                            slot,
                                            p.clone(),
                                            p.trim_start_matches('/'),
                                        );
                                    }
                                });
                            ui.end_row();
                        }
                        ui.label("Up (z)");
                        egui::ComboBox::from_id_salt("pz")
                            .selected_text(
                                spec.z
                                    .as_deref()
                                    .map(|z| z.trim_start_matches('/'))
                                    .unwrap_or("—"),
                            )
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut spec.z, None, "—");
                                for p in &peers {
                                    ui.selectable_value(
                                        &mut spec.z,
                                        Some(p.clone()),
                                        p.trim_start_matches('/'),
                                    );
                                }
                            });
                        ui.end_row();
                    });
            }
            info_line(ui, s);
        }),
    }
    crop_controls(ui, id, s, actions);
    section(ui, "View", true, |ui| {
        if ui
            .checkbox(&mut s.link_view, "Link view")
            .on_hover_text("Share the camera (angle, zoom, the point turned around or flown to) with the other 3-D panes that have Link view on, e.g. two variables on the same grid. Steps (time) link with the link button in the tab bar.")
            .changed()
            && s.link_view
        {
            actions.push(Action::AdoptView(id));
        }
        if s.globe_geom().is_some() {
            // A stretched grid has no coastlines to show.
            if !s.wrapped() {
                ui.checkbox(&mut s.show_box, "Coastlines");
            }
        } else {
            ui.checkbox(&mut s.show_box, "Bounding box");
        }
        ui.label(RichText::new("Turn around").strong())
            .on_hover_text("The point the camera orbits and zooms toward, in data coordinates. Double-click the view to pick a point on the data.");
        let at = s.target_coords();
        egui::Grid::new("orbit_target")
            .num_columns(2)
            .spacing([6.0, 3.0])
            .show(ui, |ui| {
                for (k, v) in at.iter().enumerate() {
                    let Some(v) = *v else { continue };
                    ui.label(s.axis_name(k));
                    let mut x = v;
                    let span = (s.value_of(k, 1.0).unwrap_or(1.0)
                        - s.value_of(k, 0.0).unwrap_or(0.0))
                    .abs()
                    .max(1e-9);
                    if ui
                        .add(egui::DragValue::new(&mut x).speed(span / 400.0))
                        .changed()
                    {
                        s.set_target_coord(k, x);
                    }
                    ui.end_row();
                }
            });
        ui.horizontal(|ui| {
            if ui
                .button("Centre")
                .on_hover_text("Turn around the middle of the data box again")
                .clicked()
            {
                s.camera.target = [0.0; 3];
            }
            if ui.button("Reset camera").clicked() {
                s.camera = Default::default();
            }
        });
        ui.label(
            RichText::new("Drag to orbit, right-drag (or Alt-drag) to look around, scroll to zoom, double-click a point to turn around it. With the view focused, W/A/S/D fly (Q/E down and up, Shift faster).")
                .weak()
                .small(),
        );
    });
}

/// Axis names and a centre and size for new annotations, from the view.
fn annotation_context(p: &Pane) -> Option<crate::annotations::EditorContext> {
    let mid = |c: &Coord| -> (f64, f64) {
        let n = c.len().max(1);
        let (a, b) = (c.value(0), c.value(n - 1));
        ((a + b) / 2.0, (b - a).abs().max(1e-9))
    };
    match p {
        Pane::Map(m) => {
            let (cx, sx) = mid(&m.coords[m.x_dim]);
            let (cy, sy) = mid(&m.coords[m.y_dim]);
            let z =
                m.cf.dims
                    .iter()
                    .find(|d| matches!(d.kind, firstlook_core::cf::AxisKind::Vertical { .. }))
                    .map(|d| d.dim.clone());
            Some(crate::annotations::EditorContext {
                x_name: m.var.dims[m.x_dim].name.clone(),
                y_name: m.var.dims[m.y_dim].name.clone(),
                z_name: z,
                center: [cx, cy],
                size: sx.min(sy) / 4.0,
            })
        }
        Pane::Scene(s) if s.kind != SceneKind::Points => {
            let (cx, sx) = mid(&s.coords[s.x_dim]);
            let (cy, sy) = mid(&s.coords[s.y_dim]);
            Some(crate::annotations::EditorContext {
                x_name: s.var.dims[s.x_dim].name.clone(),
                y_name: s.var.dims[s.y_dim].name.clone(),
                z_name: s.z_dim.map(|d| s.var.dims[d].name.clone()),
                center: [cx, cy],
                size: sx.min(sy) / 4.0,
            })
        }
        Pane::Scene(s) => Some(crate::annotations::EditorContext {
            x_name: s.axis_name(0),
            y_name: s.axis_name(1),
            z_name: Some(s.axis_name(2)),
            center: [0.0, 0.0],
            size: 10.0,
        }),
        Pane::Mesh(m) => Some(crate::annotations::EditorContext {
            x_name: "lon".into(),
            y_name: "lat".into(),
            z_name: None,
            center: [m.projection.lon0, m.projection.lat0],
            size: 20.0,
        }),
        _ => None,
    }
}

/// Crop box, per axis, shown in coordinate values.
fn crop_controls(ui: &mut Ui, id: PaneId, s: &mut ScenePane, actions: &mut Vec<Action>) {
    section(ui, "Crop", true, |ui| {
        let axes = if s.kind == SceneKind::Surface { 2 } else { 3 };
        egui::Grid::new("crop_grid")
            .num_columns(3)
            .spacing([6.0, 4.0])
            .show(ui, |ui| {
                for k in 0..axes {
                    let name = s.axis_name(k);
                    let dir = ["east", "north", "up"][k];
                    ui.label(RichText::new(name).strong())
                        .on_hover_text(format!("Along the box's {dir} side"));
                    let [mut lo, mut hi] = s.crop[k];
                    let show = |f: f32| {
                        s.axis_value(k, f)
                            .unwrap_or_else(|| format!("{:.0} %", f * 100.0))
                    };
                    let (tlo, thi) = (show(lo), show(hi));
                    ui.vertical(|ui| {
                        ui.spacing_mut().slider_width = 150.0;
                        ui.add(egui::Slider::new(&mut lo, 0.0..=1.0).show_value(false));
                        ui.add(egui::Slider::new(&mut hi, 0.0..=1.0).show_value(false));
                    });
                    ui.vertical(|ui| {
                        ui.label(RichText::new(tlo).small());
                        ui.label(RichText::new(thi).small());
                    });
                    // Keep the two ends apart; equal ends give a single slice.
                    // Longitude round the whole globe may run across the
                    // seam (the start after the end).
                    let wraps = k == 0 && s.globe_geom().is_some_and(|g| g.global);
                    if lo > hi && !wraps {
                        if lo != s.crop[k][0] {
                            hi = lo;
                        } else {
                            lo = hi;
                        }
                    }
                    s.crop[k] = [lo, hi];
                    ui.end_row();
                }
            });
        let on_globe = s.globe_geom().is_some();
        ui.horizontal_wrapped(|ui| {
            if ui
                .button(if on_globe { "Whole globe" } else { "Whole box" })
                .clicked()
            {
                s.crop = crate::scene::FULL_CROP;
                s.crop_out = false;
            }
            if s.kind == SceneKind::Volume {
                if ui
                    .small_button(if on_globe { "Cut a wedge" } else { "Cut a corner" })
                    .on_hover_text(if on_globe {
                        "Cut a 90° wedge of longitude out of the side facing you, showing the inside"
                    } else {
                        "Cut the eighth of the box nearest you out, showing the inside"
                    })
                    .clicked()
                {
                    s.cut_wedge();
                }
                let labels = if on_globe {
                    ["Middle z level", "Middle latitude", "Middle longitude"]
                } else {
                    ["Mid-level slice", "Mid north slice", "Mid east slice"]
                };
                for (k, label) in [(2usize, labels[0]), (1, labels[1]), (0, labels[2])] {
                    if ui
                        .small_button(label)
                        .on_hover_text(if on_globe {
                            "Crop to the middle along this axis: a sphere at one z level, a cone at one latitude or a half-plane at one longitude, colored by value"
                        } else {
                            "Crop to the box's middle along this axis, showing that cross-section"
                        })
                        .clicked()
                    {
                        s.crop = crate::scene::FULL_CROP;
                        s.crop_out = false;
                        s.crop[k] = [0.5, 0.5];
                        s.solid_cuts = true;
                    }
                }
            }
        });
        if s.kind == SceneKind::Volume && s.z_dim.is_some() {
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Open as a heatmap:").small());
                for (k, label, tip) in [
                    (
                        2usize,
                        if on_globe { "Z level" } else { "Level" },
                        "The horizontal plane at the crop's lower 'up' end",
                    ),
                    (
                        1,
                        "North–south section",
                        "The vertical plane at the crop's lower north end",
                    ),
                    (
                        0,
                        "East–west section",
                        "The vertical plane at the crop's lower east end",
                    ),
                ] {
                    let at = s.axis_value(k, s.crop[k][0]).unwrap_or_default();
                    if ui
                        .small_button(label)
                        .on_hover_text(format!("{tip} ({at})"))
                        .clicked()
                    {
                        actions.push(Action::OpenSlice { pane: id, axis: k });
                    }
                }
            });
        }
        ui.horizontal(|ui| {
            ui.selectable_value(&mut s.crop_out, false, "Keep inside")
                .on_hover_text("Show what is inside the crop");
            ui.selectable_value(&mut s.crop_out, true, "Cut out")
                .on_hover_text("Remove what is inside the crop and show the rest, to cut a wedge or a corner out");
        });
        if s.kind == SceneKind::Volume {
            ui.checkbox(&mut s.solid_cuts, "Show cut faces as solid slices")
                .on_hover_text("Where the crop cuts into the volume, color the cut surface by value, like a cross-section");
        }
    });
}

fn info_line(ui: &mut Ui, s: &ScenePane) {
    let text = match &s.data {
        Some(SceneData::Surface(g)) => format!("{} × {} grid", g.width, g.height),
        Some(SceneData::Volume(v)) => format!("{} × {} × {} voxels", v.nx, v.ny, v.nz),
        Some(SceneData::Points { points, .. }) => format!("{} points", points.len()),
        None => String::new(),
    };
    if !text.is_empty() {
        ui.label(
            RichText::new(format!("{text} (downsampled to fit the GPU when larger)"))
                .weak()
                .small(),
        );
    }
}

/// Drag the control points of the opacity curve over the colormap.
fn opacity_editor(ui: &mut Ui, registry: &ColormapRegistry, s: &mut ScenePane) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width().min(260.0), 70.0),
        egui::Sense::hover(),
    );
    let p = ui.painter_at(rect.expand(6.0));
    if let Some(i) = registry.index_of(&s.color.cmap) {
        let mut faint = registry.get(i).clone();
        for c in &mut faint.lut {
            for k in c.iter_mut() {
                *k = (*k as f32 * 0.55) as u8;
            }
        }
        paint_gradient(&p, rect, &faint, s.color.reversed);
    }
    let to_screen = |q: [f32; 2]| {
        egui::pos2(
            rect.left() + q[0] * rect.width(),
            rect.bottom() - q[1] * rect.height(),
        )
    };
    let pts: Vec<egui::Pos2> = s.curve.0.iter().map(|q| to_screen(*q)).collect();
    p.add(egui::Shape::line(
        pts.clone(),
        egui::Stroke::new(2.0, egui::Color32::WHITE),
    ));
    let n = s.curve.0.len();
    for (k, c) in pts.iter().enumerate() {
        let id = ui.scope_id().with(("opacity_pt", k));
        let r = ui.interact(
            egui::Rect::from_center_size(*c, egui::vec2(14.0, 14.0)),
            id,
            egui::Sense::drag(),
        );
        if r.dragged()
            && let Some(pos) = r.interact_pointer_pos()
        {
            let x = ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
            let y = ((rect.bottom() - pos.y) / rect.height()).clamp(0.0, 1.0);
            let lo = if k == 0 { 0.0 } else { s.curve.0[k - 1][0] };
            let hi = if k + 1 == n { 1.0 } else { s.curve.0[k + 1][0] };
            // Ends stay at 0 and 1; inner points stay between neighbours.
            let x = if k == 0 {
                0.0
            } else if k + 1 == n {
                1.0
            } else {
                x.clamp(lo, hi)
            };
            s.curve.0[k] = [x, y];
        }
        p.circle(
            *c,
            if r.hovered() || r.dragged() { 5.5 } else { 4.0 },
            egui::Color32::WHITE,
            egui::Stroke::new(1.0, egui::Color32::BLACK),
        );
    }
}

/// Layers drawn over the map, each with its own colormap, opacity and
/// limits.
fn overlays(
    ui: &mut Ui,
    registry: &ColormapRegistry,
    m: &mut MapPane,
    candidates: &[firstlook_core::Variable],
) {
    let n = m.overlays.len();
    section(
        ui,
        &format!("Overlays ({n}/{})", crate::panes::MAX_OVERLAYS),
        n > 0,
        |ui| {
            let mut remove = None;
            for (k, o) in m.overlays.iter_mut().enumerate() {
                ui.push_id(("overlay", k), |ui| {
                    ui.horizontal(|ui| {
                        ui.checkbox(&mut o.visible, "")
                            .on_hover_text("Show this layer");
                        ui.label(RichText::new(o.var.display_name()).strong());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if icons::small(ui, Icon::Close, "Remove this overlay").clicked() {
                                remove = Some(k);
                            }
                        });
                    });
                    ui.horizontal(|ui| {
                        let cm = registry
                            .index_of(&o.color.cmap)
                            .map(|i| registry.get(i).clone());
                        let (rect, resp) =
                            ui.allocate_exact_size(egui::vec2(120.0, 16.0), egui::Sense::click());
                        if let Some(cm) = &cm {
                            paint_gradient(ui.painter(), rect, cm, o.color.reversed);
                        }
                        let resp = resp.on_hover_text(format!("{}: click to change", o.color.cmap));
                        egui::Popup::from_toggle_button_response(&resp)
                            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                            .show(|ui| {
                                ui.set_width(270.0);
                                ui.checkbox(&mut o.color.reversed, "Reversed");
                                colormap_picker(ui, registry, &mut o.color);
                            });
                        ui.add(
                            egui::Slider::new(&mut o.color.opacity, 0.0..=1.0).show_value(false),
                        )
                        .on_hover_text("Opacity");
                    });
                    ui.horizontal(|ui| {
                        for (mode, label) in [
                            (LimitsMode::Auto, "Min–max"),
                            (LimitsMode::Robust, "2–98 %"),
                            (LimitsMode::Manual, "Manual"),
                        ] {
                            ui.selectable_value(&mut o.color.limits, mode, label);
                        }
                    });
                    if o.color.limits == LimitsMode::Manual {
                        ui.horizontal(|ui| {
                            ui.add(
                                egui::DragValue::new(&mut o.color.manual.0)
                                    .speed((o.range.1 - o.range.0).abs() * 0.005),
                            );
                            ui.label("to");
                            ui.add(
                                egui::DragValue::new(&mut o.color.manual.1)
                                    .speed((o.range.1 - o.range.0).abs() * 0.005),
                            );
                        });
                    } else {
                        ui.label(
                            RichText::new(format!(
                                "{} to {}",
                                firstlook_core::coords::format_data_value(o.range.0),
                                firstlook_core::coords::format_data_value(o.range.1)
                            ))
                            .weak()
                            .small(),
                        );
                    }
                    ui.add_space(4.0);
                });
            }
            if let Some(k) = remove {
                m.overlays.remove(k);
            }
            if m.overlays.len() < crate::panes::MAX_OVERLAYS {
                let usable: Vec<&firstlook_core::Variable> = candidates
                    .iter()
                    .filter(|v| {
                        m.overlay_compatible(v) && !m.overlays.iter().any(|o| o.var.path == v.path)
                    })
                    .collect();
                let mut add = None;
                egui::ComboBox::from_id_salt("add_overlay")
                    .width(200.0)
                    .selected_text("Add an overlay…")
                    .show_ui(ui, |ui| {
                        for v in &usable {
                            if ui
                                .selectable_label(false, v.path.trim_start_matches('/'))
                                .clicked()
                            {
                                add = Some((*v).clone());
                            }
                        }
                        if usable.is_empty() {
                            ui.label(RichText::new("No other variable on this grid").weak());
                        }
                    });
                if let Some(v) = add {
                    m.add_overlay(&v);
                }
                ui.label(RichText::new("Layers on the same x/y grid, drawn over the map; missing values stay transparent.").weak().small());
            }
        },
    );
}

/// Vector arrows from an eastward/northward pair on the map's grid.
fn vectors(ui: &mut Ui, m: &mut MapPane, candidates: &[firstlook_core::Variable]) {
    // Variables on this grid (the map's own included).
    let mut usable: Vec<&firstlook_core::Variable> = candidates
        .iter()
        .filter(|v| v.path == m.var.path || m.overlay_compatible(v))
        .collect();
    usable.sort_by(|a, b| a.path.cmp(&b.path));
    usable.dedup_by(|a, b| a.path == b.path);
    let on = m.vectors.is_some();
    section(ui, "Vectors", on, |ui| {
        let pick = |ui: &mut Ui, id: &str, label: &str, cur: &firstlook_core::Variable| {
            let mut out = None;
            ui.horizontal(|ui| {
                ui.label(label);
                egui::ComboBox::from_id_salt(id)
                    .width(150.0)
                    .selected_text(cur.path.trim_start_matches('/'))
                    .show_ui(ui, |ui| {
                        for v in &usable {
                            if ui
                                .selectable_label(
                                    v.path == cur.path,
                                    v.path.trim_start_matches('/'),
                                )
                                .clicked()
                            {
                                out = Some((*v).clone());
                            }
                        }
                    });
            });
            out
        };
        match &mut m.vectors {
            Some(vec) => {
                let mut remove = false;
                ui.horizontal(|ui| {
                    ui.checkbox(&mut vec.visible, "Show");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icons::small(ui, Icon::Close, "Remove the vectors").clicked() {
                            remove = true;
                        }
                    });
                });
                if let Some(u) = pick(ui, "vec_u", "East (u)", &vec.u) {
                    vec.u = u;
                    vec.ref_speed = None;
                }
                if let Some(v) = pick(ui, "vec_v", "North (v)", &vec.v) {
                    vec.v = v;
                    vec.ref_speed = None;
                }
                ui.horizontal(|ui| {
                    ui.label("Style");
                    ui.selectable_value(&mut vec.streamlines, false, "Arrows");
                    ui.selectable_value(&mut vec.streamlines, true, "Streamlines")
                        .on_hover_text("Lines along the flow, evenly spaced, with heads showing its direction; thicker where it is faster");
                });
                ui.horizontal(|ui| {
                    ui.label("Spacing");
                    ui.add(egui::Slider::new(&mut vec.spacing, 12.0..=96.0).suffix(" pt"))
                        .on_hover_text(if vec.streamlines {
                            "Distance between streamlines on screen"
                        } else {
                            "Distance between arrows on screen"
                        });
                });
                if !vec.streamlines {
                    ui.horizontal(|ui| {
                        ui.label("Length");
                        ui.add(egui::Slider::new(&mut vec.scale, 0.1..=10.0).logarithmic(true))
                            .on_hover_text("Arrow length relative to the automatic scale, where a high speed of the field (its 90th percentile) is as long as the spacing");
                    });
                }
                if remove {
                    m.vectors = None;
                }
            }
            None => {
                let pair = crate::panes::vector_pair(&usable, Some(&m.var.path));
                let text = match pair {
                    Some((u, v)) => format!("Add arrows: {} and {}", u.name, v.name),
                    None => "Add arrows…".to_string(),
                };
                if ui
                    .button(text)
                    .on_hover_text("Draw arrows from an eastward (u) and a northward (v) component on this grid, e.g. wind or currents. Pick the two variables after adding.")
                    .clicked()
                {
                    let (u, v) = match pair {
                        Some((u, v)) => (u.clone(), v.clone()),
                        None => (
                            usable.first().map(|v| (*v).clone()).unwrap_or_else(|| m.var.clone()),
                            usable.get(1).map(|v| (*v).clone()).unwrap_or_else(|| m.var.clone()),
                        ),
                    };
                    m.vectors = Some(crate::panes::Vectors::new(u, v));
                }
                ui.label(
                    RichText::new(
                        "Arrows or streamlines of a vector field, drawn over the map on any projection.",
                    )
                    .weak()
                    .small(),
                );
            }
        }
    });
}

fn set_projection(m: &mut MapPane, p: Option<ProjParams>) {
    m.projection = p;
    m.geo_view = None;
    m.geo_target = None;
    m.needs_fit = true;
}

/// Projection, centre, coastlines and graticule (longitude/latitude grids).
fn map_projection(m: &mut MapPane, ui: &mut Ui) {
    if !m.is_geographic() {
        return;
    }
    section(ui, "Map", true, |ui| {
        let current = m.projection;
        let label = current.map(|p| p.proj.label()).unwrap_or("None (grid)");
        egui::Grid::new("map_grid")
            .num_columns(2)
            .spacing([8.0, 4.0])
            .show(ui, |ui| {
                ui.label("Projection");
                let mut pick: Option<Option<Projection>> = None;
                egui::ComboBox::from_id_salt("projection")
                    .width(180.0)
                    .height(400.0)
                    .selected_text(label)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(current.is_none(), "None (grid)")
                            .on_hover_text(
                                "The grid in its own index space, with axes in coordinate values",
                            )
                            .clicked()
                        {
                            pick = Some(None);
                        }
                        for p in Projection::ALL {
                            if ui
                                .selectable_label(current.is_some_and(|c| c.proj == p), p.label())
                                .clicked()
                            {
                                pick = Some(Some(p));
                            }
                        }
                    });
                if let Some(p) = pick {
                    let keep_lon = current.map(|c| c.lon0).unwrap_or(0.0);
                    set_projection(
                        m,
                        p.map(|p| ProjParams {
                            lon0: keep_lon,
                            ..ProjParams::new(p)
                        }),
                    );
                }
                ui.end_row();
                if let Some(mut p) = m.projection {
                    ui.label("Centre");
                    ui.horizontal(|ui| {
                        let mut changed = ui
                            .add(
                                egui::DragValue::new(&mut p.lon0)
                                    .range(-180.0..=180.0)
                                    .speed(1.0)
                                    .suffix("° lon"),
                            )
                            .changed();
                        if p.proj.uses_lat0() {
                            changed |= ui
                                .add(
                                    egui::DragValue::new(&mut p.lat0)
                                        .range(-90.0..=90.0)
                                        .speed(1.0)
                                        .suffix("° lat"),
                                )
                                .changed();
                        }
                        if changed {
                            m.projection = Some(p);
                            if !p.proj.rotates() {
                                m.needs_fit = true;
                            }
                        }
                    });
                    ui.end_row();
                }
            });
        ui.horizontal(|ui| {
            ui.checkbox(&mut m.coastlines, "Coastlines");
            if m.projection.is_some() {
                ui.checkbox(&mut m.graticule, "Graticule");
            }
        });
        if !m.markers.is_empty() || !m.areas.is_empty() || !m.transects.is_empty() {
            ui.checkbox(&mut m.show_marks, "Show slice lines and markers")
                .on_hover_text(
                    "Draw where slices, sections, time series and area means were taken",
                );
        }
        if m.projection.is_some_and(|p| p.proj.rotates()) {
            ui.label(
                RichText::new("Drag to turn the globe, scroll to zoom, double-click to reset.")
                    .weak()
                    .small(),
            );
        }
    });
}

fn dim_label(c: &Coord) -> String {
    let tag = c.dim.kind.letter();
    if tag.is_empty() {
        format!("{} ({})", c.dim.dim, c.dim.len)
    } else {
        format!("{} ({}) · {tag}", c.dim.dim, c.dim.len)
    }
}

fn axes(m: &mut MapPane, ui: &mut Ui) {
    let n = m.var.ndim();
    section(ui, "Axes", true, |ui| {
        let candidates: Vec<usize> = (0..n).filter(|&d| m.var.dims[d].len > 1).collect();
        egui::Grid::new("axes_grid")
            .num_columns(2)
            .spacing([8.0, 4.0])
            .show(ui, |ui| {
                for (label, which) in [("X (horizontal)", 0), ("Y (vertical)", 1)] {
                    ui.label(label);
                    let cur = if which == 0 { m.x_dim } else { m.y_dim };
                    let mut pick = cur;
                    egui::ComboBox::from_id_salt(("axis", which))
                        .selected_text(dim_label(&m.coords[cur]))
                        .width(170.0)
                        .show_ui(ui, |ui| {
                            for &d in &candidates {
                                ui.selectable_value(&mut pick, d, dim_label(&m.coords[d]));
                            }
                        })
                        .response
                        .on_hover_text("Dimension drawn along this screen axis");
                    if pick != cur {
                        let other = if which == 0 {
                            &mut m.y_dim
                        } else {
                            &mut m.x_dim
                        };
                        if *other == pick {
                            *other = cur;
                        }
                        if which == 0 {
                            m.x_dim = pick;
                        } else {
                            m.y_dim = pick;
                        }
                        m.lock_aspect = m.cf.dims[m.x_dim].kind == AxisKind::Longitude
                            && m.cf.dims[m.y_dim].kind == AxisKind::Latitude;
                        m.needs_fit = true;
                        m.shown_plane = None;
                        m.markers.clear();
                        m.areas.clear();
                    }
                    ui.end_row();
                }
            });
        if icons::button(
            ui,
            Icon::Swap,
            Some("Swap X and Y"),
            false,
            "Transpose the view",
        )
        .clicked()
        {
            std::mem::swap(&mut m.x_dim, &mut m.y_dim);
            m.needs_fit = true;
            m.shown_plane = None;
            m.markers.clear();
            m.areas.clear();
        }
    });
}

/// Sliders for free dimensions; changes go through linking.
fn dims(
    ui: &mut Ui,
    pane: PaneId,
    names: &[String],
    coords: &[Coord],
    free: &[usize],
    indices: &[usize],
    actions: &mut Vec<Action>,
) {
    if free.is_empty() {
        return;
    }
    section(ui, "Dimensions", true, |ui| {
        for &d in free {
            let c = &coords[d];
            let n = c.len();
            let idx = indices[d];
            ui.horizontal(|ui| {
                ui.label(RichText::new(&names[d]).strong());
                if !c.dim.kind.letter().is_empty() {
                    super::widgets::badge(
                        ui,
                        c.dim.kind.letter(),
                        match c.dim.kind {
                            AxisKind::Time => "Time axis",
                            AxisKind::Vertical { .. } => "Vertical axis",
                            _ => "Horizontal axis",
                        },
                    );
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(format!("{} / {}", idx + 1, n)).weak().small());
                });
            });
            if n <= 1 {
                ui.label(RichText::new(c.format_index(0, true)).weak());
                continue;
            }
            ui.horizontal(|ui| {
                if icons::small(ui, Icon::ChevronLeft, "Previous").clicked() && idx > 0 {
                    actions.push(Action::SetIndex {
                        pane,
                        dim: d,
                        index: idx - 1,
                    });
                }
                let mut v = idx;
                ui.spacing_mut().slider_width = (ui.available_width() - 30.0).max(60.0);
                let r = ui.add(egui::Slider::new(&mut v, 0..=n - 1).show_value(false));
                r.on_hover_text(format!("{} (index {idx})", c.format_index(idx, true)));
                if v != idx {
                    actions.push(Action::SetIndex {
                        pane,
                        dim: d,
                        index: v,
                    });
                }
                if icons::small(ui, Icon::ChevronRight, "Next").clicked() && idx + 1 < n {
                    actions.push(Action::SetIndex {
                        pane,
                        dim: d,
                        index: idx + 1,
                    });
                }
            });
            ui.label(
                RichText::new(c.format_index(idx, true)).color(ui.visuals().strong_text_color()),
            )
            .on_hover_text(c.dim.label());
            ui.add_space(4.0);
        }
    });
}

fn color(ui: &mut Ui, registry: &ColormapRegistry, c: &mut ColorSettings, range: (f64, f64)) {
    let registry = registry.clone();
    section(ui, "Color", true, |ui| {
        ui.horizontal(|ui| {
            ui.label("Colormap");
            let idx = registry.index_of(&c.cmap).unwrap_or(0);
            let cm = registry.get(idx);
            let (rect, resp) = ui.allocate_exact_size(
                egui::vec2(ui.available_width() - 4.0, 20.0),
                egui::Sense::click(),
            );
            paint_gradient(ui.painter(), rect, cm, c.reversed);
            ui.painter().text(
                rect.left_center() + egui::vec2(6.0, 0.0),
                egui::Align2::LEFT_CENTER,
                &cm.name,
                egui::FontId::proportional(12.0),
                egui::Color32::WHITE,
            );
            if resp.hovered() {
                ui.painter().rect_stroke(
                    rect,
                    3.0,
                    ui.visuals().widgets.hovered.fg_stroke,
                    egui::StrokeKind::Outside,
                );
            }
            let resp = resp.on_hover_text(format!(
                "{} · {} ({})\nClick to choose another colormap",
                cm.name,
                cm.family,
                cm.kind.label()
            ));
            egui::Popup::from_toggle_button_response(&resp)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    ui.set_width(260.0);
                    colormap_picker(ui, &registry, c);
                });
        });
        ui.checkbox(&mut c.reversed, "Reverse colormap")
            .on_hover_text("Flip the colormap end to end");

        ui.horizontal(|ui| {
            ui.label("Scale");
            egui::ComboBox::from_id_salt("norm")
                .selected_text(c.norm.label())
                .show_ui(ui, |ui| {
                    for k in [NormKind::Linear, NormKind::Log, NormKind::SymLog] {
                        ui.selectable_value(&mut c.norm, k, k.label());
                    }
                })
                .response
                .on_hover_text("How values map to colors. Log ignores values ≤ 0; symmetric log handles both signs.");
        });
        if c.norm == NormKind::SymLog {
            ui.horizontal(|ui| {
                ui.label("Linear within ±");
                ui.add(
                    egui::DragValue::new(&mut c.linthresh)
                        .speed(0.01)
                        .range(1e-12..=f64::MAX),
                )
                .on_hover_text("Symmetric log is linear inside this band around zero");
            });
        }

        ui.horizontal(|ui| {
            ui.label("Limits");
            ui.selectable_value(&mut c.limits, LimitsMode::Auto, "Min–max")
                .on_hover_text("Full range of the current slice");
            ui.selectable_value(&mut c.limits, LimitsMode::Robust, "2–98 %")
                .on_hover_text("Ignore the most extreme 2 % at each end");
            ui.selectable_value(&mut c.limits, LimitsMode::Manual, "Manual")
                .on_hover_text("Fixed limits that stay put while you step through slices");
        });
        ui.horizontal(|ui| {
            let (mut lo, mut hi) = if c.limits == LimitsMode::Manual {
                c.manual
            } else {
                range
            };
            let speed = ((hi - lo).abs() / 300.0).max(1e-9);
            let a = ui
                .add(
                    egui::DragValue::new(&mut lo)
                        .speed(speed)
                        .custom_formatter(|v, _| format_data_value(v)),
                )
                .on_hover_text("Lower color limit (drag or type)");
            ui.label("to");
            let b = ui
                .add(
                    egui::DragValue::new(&mut hi)
                        .speed(speed)
                        .custom_formatter(|v, _| format_data_value(v)),
                )
                .on_hover_text("Upper color limit (drag or type)");
            if a.changed() || b.changed() {
                c.limits = LimitsMode::Manual;
                c.manual = (lo, hi);
            }
        });
        ui.checkbox(&mut c.symmetric, "Center on zero")
            .on_hover_text(
                "Make the limits symmetric about zero (for anomalies and diverging colormaps)",
            );
        ui.horizontal(|ui| {
            let mut discrete = c.levels > 0;
            if ui
                .checkbox(&mut discrete, "Discrete levels")
                .on_hover_text("Quantize colors into bands")
                .changed()
            {
                c.levels = if discrete { 10 } else { 0 };
            }
            if discrete {
                ui.add(egui::DragValue::new(&mut c.levels).range(2..=64));
            }
        });
        ui.checkbox(&mut c.smooth, "Smooth (bilinear)")
            .on_hover_text("Interpolate between cell centers instead of drawing cells as blocks");
        ui.horizontal(|ui| {
            ui.label("Opacity");
            ui.add(egui::Slider::new(&mut c.opacity, 0.0..=1.0).show_value(true));
        });
    });
}

fn view(
    m: &mut MapPane,
    s: &mut crate::Settings,
    ui: &mut Ui,
    id: PaneId,
    in_figure: bool,
    actions: &mut Vec<Action>,
) {
    section(ui, "View", true, |ui| {
        if !in_figure {
            link_view_box(ui, id, &mut m.link_view, "maps", actions);
        }
        if ui
            .checkbox(&mut m.lock_aspect, "Keep aspect ratio")
            .on_hover_text(
                "Draw cells with their true coordinate proportions (on for lon/lat grids)",
            )
            .changed()
        {
            m.needs_fit = true;
        }
        ui.checkbox(&mut s.show_grid, "Grid lines")
            .on_hover_text("Faint lines at the axis ticks");
        map_limits(m, ui);
        ui.checkbox(&mut s.show_hover_card, "Hover card")
            .on_hover_text("Show the value under the pointer");
        if icons::button(
            ui,
            Icon::Reset,
            Some("Reset view"),
            false,
            "Fit the whole field (R, or double-click the plot)",
        )
        .clicked()
        {
            m.needs_fit = true;
        }
        ui.label(
            RichText::new(
                "The tools in the map's corner: the pin plots the time series at a clicked point; the others average a box or polygon, draw a section line, or add annotations. Right-click a point for profiles through it.",
            )
            .weak()
            .small(),
        );
        if (!m.markers.is_empty() || !m.areas.is_empty())
            && ui
                .small_button("Clear markers")
                .on_hover_text("Remove point and area markers from this map (their series stay)")
                .clicked()
        {
            m.markers.clear();
            m.areas.clear();
        }
    });
}

fn map_info(m: &MapPane, ui: &mut Ui) {
    section(ui, "Data and resolution", false, |ui| {
        egui::Grid::new("stats")
            .num_columns(2)
            .spacing([10.0, 2.0])
            .show(ui, |ui| {
                let units = m.var.units().unwrap_or("");
                if let Some(st) = &m.stats {
                    kv(
                        ui,
                        "Minimum",
                        format!("{} {units}", format_data_value(st.min as f64)),
                    );
                    kv(
                        ui,
                        "Maximum",
                        format!("{} {units}", format_data_value(st.max as f64)),
                    );
                    kv(
                        ui,
                        "Mean",
                        format!("{} {units}", format_data_value(st.mean())),
                    );
                    let pct = if st.total > 0 {
                        100.0 * st.valid as f64 / st.total as f64
                    } else {
                        0.0
                    };
                    kv(
                        ui,
                        "Valid",
                        format!("{} of {} ({pct:.1} %)", st.valid, st.total),
                    );
                } else {
                    kv(ui, "Statistics", "loading…");
                }
                let (nx, ny) = m.extent();
                kv(ui, "Plane", format!("{nx} × {ny} cells"));
                let f = 1usize << m.level;
                kv(
                    ui,
                    "Detail",
                    if f == 1 {
                        "full resolution".to_string()
                    } else {
                        format!(
                            "level {} (each value is the mean of {f}×{f} cells)",
                            m.level
                        )
                    },
                );
                kv(ui, "Overview", format!("level {}", m.overview_level));
            });
    });
}

fn line_controls(
    ui: &mut Ui,
    id: PaneId,
    l: &mut LinePane,
    in_figure: bool,
    actions: &mut Vec<Action>,
) {
    ui.label(RichText::new("Line plot").strong().size(14.5));
    ui.add_space(4.0);
    // Back to a map or 3-D view of the first series' variable.
    if !in_figure && let Some(s) = l.primary() {
        let v = &s.var;
        let n = v.ndim();
        let two_d = v.dims.iter().filter(|d| d.len > 1).count() >= 2;
        plot_types(
            ui,
            id,
            PlotAs::Line,
            Avail {
                heatmap: two_d,
                globe: two_d,
                volume: n >= 3 && volume_ok(v, n - 1, n - 2),
                grid: two_d,
                points: false,
            },
            actions,
        );
    }
    if !in_figure {
        link_view_box(ui, id, &mut l.link_view, "line plots", actions);
    }
    line_axes(ui, id, l, in_figure);
    section(ui, "Series", true, |ui| {
        if l.series.is_empty() {
            ui.label(RichText::new("Use a map's point tool (the pin) to add the time series at a point, the box or polygon tool for an area mean, right-click a map point for a profile, or right-click a variable → Add as a line series.").weak());
        }
        for s in &mut l.series {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                ui.painter().rect_filled(r.shrink(1.0), 3.0, s.color);
                ui.checkbox(&mut s.visible, "")
                    .on_hover_text("Show or hide");
                ui.add(egui::Label::new(&s.label).truncate())
                    .on_hover_text(format!("{} ({})", s.label, s.var.path));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if icons::small(ui, Icon::Close, "Remove this series").clicked() {
                        actions.push(Action::RemoveSeries {
                            pane: id,
                            series: s.id,
                        });
                    }
                    match &s.state {
                        Some(SeriesState::Loading {
                            cancel, progress, ..
                        }) => {
                            let f =
                                f32::from_bits(progress.load(std::sync::atomic::Ordering::Relaxed));
                            if ui.small_button("Cancel").clicked() {
                                cancel.cancel();
                            }
                            ui.add(
                                egui::ProgressBar::new(f)
                                    .desired_width(60.0)
                                    .show_percentage(),
                            );
                            ui.ctx().request_repaint();
                        }
                        Some(SeriesState::Ready { ms, .. }) => {
                            ui.label(RichText::new(format!("{ms:.0} ms")).weak().small())
                                .on_hover_text("Read time");
                        }
                        Some(SeriesState::Failed { error, .. }) => {
                            ui.colored_label(egui::Color32::from_rgb(0xE0, 0x6C, 0x6C), "failed")
                                .on_hover_text(error);
                        }
                        None => {}
                    }
                });
            });
        }
        if l.series.len() > 1 && ui.small_button("Remove all").clicked() {
            for s in &l.series {
                actions.push(Action::RemoveSeries {
                    pane: id,
                    series: s.id,
                });
            }
        }
    });
    // The profile series' "along" dimension and sliders.
    let Some(idx) = l.series.iter().position(|s| s.follows_steps()) else {
        return;
    };
    let s = &mut l.series[idx];
    section(ui, "Profile", true, |ui| {
        ui.horizontal(|ui| {
            ui.label("Along");
            let mut pick = s.along;
            egui::ComboBox::from_id_salt("line_along")
                .selected_text(dim_label(&s.coords[s.along]))
                .width(170.0)
                .show_ui(ui, |ui| {
                    for (d, c) in s.coords.iter().enumerate().take(s.var.ndim()) {
                        ui.selectable_value(&mut pick, d, dim_label(c));
                    }
                })
                .response
                .on_hover_text("Dimension along the horizontal axis");
            if pick != s.along {
                s.along = pick;
                l.x_range = None;
            }
        });
    });
    let s = &l.series[idx];
    let names: Vec<String> = s.cf.dims.iter().map(|d| d.dim.clone()).collect();
    dims(ui, id, &names, &s.coords, &s.free_dims(), &s.fixed, actions);
}

/// A typed axis range: two fields in coordinate values (dates on a time
/// axis). Enter or leaving a field applies; a first value larger than the
/// second flips the axis. Returns the new range when it changes
/// (`Some(None)` = automatic again).
pub(crate) fn range_fields(
    ui: &mut Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    name: &str,
    shown: (f64, f64),
    set: Option<(f64, f64)>,
    time: Option<&firstlook_core::cf::CfTime>,
) -> Option<Option<(f64, f64)>> {
    let fmt = |v: f64| -> String {
        match time.and_then(|t| t.decode(v)) {
            Some(d) => d.format(
                d.natural_resolution()
                    .min(firstlook_core::cf::TimeResolution::Minute),
            ),
            None => firstlook_core::coords::format_number(
                v,
                ((shown.1 - shown.0).abs() / 1000.0).max(1e-12),
            ),
        }
    };
    let parse = |text: &str| -> Option<f64> {
        let text = text.trim();
        match time {
            Some(t) => {
                // Dates only (a bare number such as 2023 is a year).
                let epoch = firstlook_core::cf::CfTime::parse(
                    &format!("seconds since {text}"),
                    Some(t.calendar.name()),
                )?;
                Some(t.encode(&epoch.decode(0.0)?))
            }
            None => text.parse::<f64>().ok(),
        }
    };
    let id = ui.scope_id().with(("range_fields", salt));
    let mut buf: [String; 2] = ui
        .data(|d| d.get_temp::<[String; 2]>(id))
        .unwrap_or_else(|| [fmt(shown.0), fmt(shown.1)]);
    let mut out = None;
    ui.label(name);
    ui.horizontal(|ui| {
        let w = if time.is_some() { 112.0 } else { 70.0 };
        let r0 = ui.add(egui::TextEdit::singleline(&mut buf[0]).desired_width(w));
        ui.label("to");
        let r1 = ui.add(egui::TextEdit::singleline(&mut buf[1]).desired_width(w));
        let editing = r0.has_focus() || r1.has_focus();
        let done = r0.lost_focus() || r1.lost_focus();
        if done {
            if let (Some(a), Some(b)) = (parse(&buf[0]), parse(&buf[1]))
                && a != b
                && a.is_finite()
                && b.is_finite()
            {
                out = Some(Some((a, b)));
            }
            ui.data_mut(|d| d.remove::<[String; 2]>(id));
        } else if editing {
            ui.data_mut(|d| d.insert_temp(id, buf.clone()));
        } else {
            ui.data_mut(|d| d.remove::<[String; 2]>(id));
        }
        let auto = set.is_none();
        if ui
            .add_enabled(!auto, egui::Button::new(RichText::new("auto").small()))
            .on_hover_text("Fit the data again")
            .clicked()
        {
            out = Some(None);
        }
    });
    ui.end_row();
    out
}

/// Swap the axes and type the limits of a line plot.
fn line_axes(ui: &mut Ui, id: PaneId, l: &mut LinePane, in_figure: bool) {
    section(ui, "Axes", true, |ui| {
        if ui
            .checkbox(&mut l.swap, "Swap axes")
            .on_hover_text("Put the coordinate (time, depth, level…) on the vertical axis and the values across, e.g. for vertical profiles")
            .changed()
        {
            l.x_range = None;
        }
        if !in_figure {
            ui.checkbox(&mut l.legend, "Legend")
                .on_hover_text("Show the names of the series on the plot");
        }
        let time = super::line_view::axis_time(l);
        // What is on screen now (the last frame's ranges).
        let coord = l.shown.map(|s| s.0).unwrap_or((0.0, 1.0));
        let value = l.shown.map(|s| s.1).unwrap_or((0.0, 1.0));
        let coord_name = l
            .series
            .iter()
            .find(|s| s.visible)
            .map(|s| s.x_coord().dim.dim.clone())
            .unwrap_or_else(|| "coordinate".into());
        let (x_is_coord, xn, yn) = if l.swap {
            (false, "x (values)".to_string(), format!("y ({coord_name})"))
        } else {
            (true, format!("x ({coord_name})"), "y (values)".to_string())
        };
        egui::Grid::new(("line_limits", id))
            .num_columns(2)
            .spacing([6.0, 4.0])
            .show(ui, |ui| {
                for (name, is_coord) in [(xn, x_is_coord), (yn, !x_is_coord)] {
                    let (shown, set) = if is_coord {
                        (coord, l.x_range)
                    } else {
                        (value, l.y_range)
                    };
                    let t = if is_coord { time.as_ref() } else { None };
                    if let Some(v) = range_fields(ui, (id, is_coord), &name, shown, set, t) {
                        if is_coord {
                            l.x_range = v;
                        } else {
                            l.y_range = v;
                        }
                    }
                }
            });
        ui.label(
            RichText::new("Type a number (or a date on a time axis) and press Enter. A first value above the second flips the axis.")
                .weak()
                .small(),
        );
    });
}

/// Type the visible x and y ranges of a (flat) map in coordinate values.
fn map_limits(m: &mut MapPane, ui: &mut Ui) {
    if m.projection.is_some() || !m.coords_loaded {
        return;
    }
    let (Some(view), Some(rect)) = (m.view, m.last_rect) else {
        return;
    };
    let (w, h) = (rect.width().max(1.0) as f64, rect.height().max(1.0) as f64);
    let half = [view.scale[0] * w / 2.0, view.scale[1] * h / 2.0];
    let (cx, cy) = (m.coords[m.x_dim].clone(), m.coords[m.y_dim].clone());
    // Index positions are cell edges: coordinate values sit at i + 0.5.
    let at = |c: &Coord, pos: f64| c.value_at(pos - 0.5);
    let shown = [
        (
            at(&cx, view.center[0] - half[0]),
            at(&cx, view.center[0] + half[0]),
        ),
        (
            at(&cy, view.center[1] - half[1]),
            at(&cy, view.center[1] + half[1]),
        ),
    ];
    let order = |r: (f64, f64)| (r.0.min(r.1), r.0.max(r.1));
    let mut new = None;
    egui::Grid::new("map_limits")
        .num_columns(2)
        .spacing([6.0, 4.0])
        .show(ui, |ui| {
            for (k, c) in [&cx, &cy].into_iter().enumerate() {
                let name = format!("{} ({})", ["x", "y"][k], c.dim.dim);
                let set = (!m.auto_fit).then_some(order(shown[k]));
                if let Some(v) = range_fields(
                    ui,
                    ("map", k),
                    &name,
                    order(shown[k]),
                    set,
                    c.dim.time.as_ref(),
                ) {
                    new = Some((k, v));
                }
            }
        });
    let Some((k, v)) = new else { return };
    m.view_typed = true;
    let Some((a, b)) = v else {
        m.needs_fit = true;
        return;
    };
    let c = if k == 0 { &cx } else { &cy };
    let (Some(pa), Some(pb)) = (c.index_of(a), c.index_of(b)) else {
        return;
    };
    // Keep the other axis as it is; the typed one spans its new range.
    let mut ranges = [
        (view.center[0] - half[0], view.center[0] + half[0]),
        (view.center[1] - half[1], view.center[1] + half[1]),
    ];
    ranges[k] = (pa + 0.5, pb + 0.5);
    let span = |r: (f64, f64)| (r.1 - r.0).abs().max(1e-9);
    let scale = if m.lock_aspect {
        // The typed axis is exact; the other follows to keep the aspect.
        let ux = cx.step().abs().max(1e-12);
        let uy = cy.step().abs().max(1e-12);
        let kk = if k == 0 {
            span(ranges[0]) * ux / w
        } else {
            span(ranges[1]) * uy / h
        };
        [kk / ux, kk / uy]
    } else {
        [span(ranges[0]) / w, span(ranges[1]) / h]
    };
    let v = crate::state::View {
        center: [
            (ranges[0].0 + ranges[0].1) / 2.0,
            (ranges[1].0 + ranges[1].1) / 2.0,
        ],
        scale,
    };
    m.view = Some(v);
    m.target_view = Some(v);
    m.auto_fit = false;
}
