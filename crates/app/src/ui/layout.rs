//! The tiled pane layout (egui_tiles). Every pane sits under a tab bar that
//! doubles as its header: drag a tab to move the pane, drop it beside or
//! into another pane; the buttons on the right link, split and close it.

use super::{line_view, map_view};
use crate::panes::{Pane, PaneEntry, PaneId};
use crate::tilestore::{TileRequest, TileStore};
use crate::{Action, HoverReadout, Settings, icons};
use egui::{RichText, Ui, WidgetText};
use egui_tiles::{Behavior, LinearDir, SimplificationOptions, TileId, Tiles, UiResponse};
use firstlook_render::ColormapRegistry;
use std::collections::HashMap;

/// What a pane's view may touch while it draws.
pub struct PaneCtx<'a> {
    pub id: PaneId,
    pub store: &'a mut TileStore,
    pub colormaps: &'a ColormapRegistry,
    pub settings: &'a Settings,
    pub requests: &'a mut Vec<TileRequest>,
    pub actions: &'a mut Vec<Action>,
    pub hover: &'a mut Option<HoverReadout>,
    pub picker_open: bool,
    /// The pane has focus (clicks on an unfocused pane only focus it).
    pub focused: bool,
    /// Steps of the animation dimension to prefetch ahead (1 unless this
    /// pane is playing or linked to the one that is).
    pub prefetch_ahead: usize,
    /// Steps to prefetch behind (1 while paused, for stepping back).
    pub prefetch_behind: usize,
    /// This pane is playing (or follows the one that is): colour limits
    /// stay put so frames do not flicker.
    pub animated: bool,
    pub looping: bool,
    /// Shapes to draw over maps and 3-D views.
    pub annotations: &'a [crate::annotations::Annotation],
    /// Drawing a frame for export: leave out tool strips, hover cards and
    /// other interactive overlays.
    pub exporting: bool,
    /// Drawing a figure panel: fill the given rectangle with data only;
    /// the figure draws the axes, labels and colorbar around it.
    pub print: bool,
    /// Multiplies line widths and marker sizes (figure panels draw them in
    /// page points, whatever the zoom).
    pub line_scale: f32,
    /// Screen points per page point in a figure panel (1 elsewhere): sizes
    /// set in points (vector spacing) follow the page.
    pub page_scale: f32,
    /// The pane follows linked steps (and moves them).
    pub linked: bool,
    /// The time the linked panes show, for the marker on time series.
    pub time_cursor: Option<firstlook_core::cf::CalDateTime>,
    /// In a figure: the panel is selected for editing, so its tools (line,
    /// box, polygon, a click for a time series) work.
    pub tools: bool,
    /// The pointer over another linked pane, to mark here.
    pub pointer: Option<super::pointer::Pointer>,
    /// Where the pointer is over this pane, for the other linked panes.
    pub pointer_out: &'a mut Option<super::pointer::Pointer>,
    /// "Link view" is on (with `linked`, what the pointer reaches).
    pub link_view: bool,
}

impl PaneCtx<'_> {
    /// Share the pointer's place with the other linked panes.
    pub(crate) fn share_pointer(
        &mut self,
        at: super::pointer::At,
        z: Option<super::pointer::AxisAt>,
    ) {
        if !self.print && !self.exporting {
            *self.pointer_out = Some(super::pointer::Pointer {
                from: self.id,
                at,
                z,
                steps: self.linked,
                view: self.link_view,
            });
        }
    }
}

/// Where each pane was drawn this frame (and on which layer), for export.
pub type PaneRects = HashMap<PaneId, (egui::Rect, egui::LayerId)>;

pub struct Shell<'a> {
    pub panes: &'a mut HashMap<PaneId, PaneEntry>,
    pub store: &'a mut TileStore,
    pub colormaps: &'a ColormapRegistry,
    pub settings: &'a Settings,
    pub requests: &'a mut Vec<TileRequest>,
    pub actions: &'a mut Vec<Action>,
    pub hover: &'a mut Option<HoverReadout>,
    pub picker: &'a mut Option<PaneId>,
    pub focused: Option<PaneId>,
    pub maximized: Option<PaneId>,
    pub annotations: &'a [crate::annotations::Annotation],
    pub exporting: bool,
    pub rects: &'a mut PaneRects,
    pub has_data: bool,
    /// The pane being animated, if any.
    pub playing: Option<PaneId>,
    pub looping: bool,
    /// Datasets read over the network (deeper prefetch while playing).
    pub remote: std::collections::HashSet<crate::state::DatasetId>,
    /// The time the linked panes show.
    pub time_cursor: Option<firstlook_core::cf::CalDateTime>,
    /// Figure tab names and the active one (for "Send to figure").
    pub figure_tabs: (Vec<String>, usize),
    /// The panes in this layout (`panes` also holds figure panels' panes).
    pub view_panes: Vec<PaneId>,
    /// The pointer over a linked pane last frame, and this frame's.
    pub pointer: Option<super::pointer::Pointer>,
    pub pointer_out: &'a mut Option<super::pointer::Pointer>,
}

impl Shell<'_> {
    /// Whether pane `p` is linked (so linked panes follow its steps).
    fn panes_linked_to(&self, p: PaneId) -> bool {
        self.panes.get(&p).is_some_and(|e| e.linked)
    }
}

impl Behavior<PaneId> for Shell<'_> {
    fn pane_ui(&mut self, ui: &mut Ui, _tile: TileId, id: &mut PaneId) -> UiResponse {
        let id = *id;
        let single = self.view_panes.len() == 1;
        let Some(entry) = self.panes.get(&id) else {
            return UiResponse::None;
        };
        let animated = self
            .playing
            .is_some_and(|p| p == id || (entry.linked && self.panes_linked_to(p)));
        let prefetch_ahead = match (&entry.pane, animated) {
            (Pane::Map(m), true) if self.remote.contains(&m.dataset) => crate::PREFETCH_REMOTE,
            (_, true) => crate::PREFETCH_LOCAL,
            _ => 1,
        };
        let looping = self.looping;
        let linked = entry.linked;
        let link_view = entry.pane.link_view();
        let pointer = self
            .pointer
            .clone()
            .filter(|p| !self.exporting && p.reaches(id, linked, link_view));
        let Some(entry) = self.panes.get_mut(&id) else {
            return UiResponse::None;
        };
        let mut ctx = PaneCtx {
            id,
            store: self.store,
            colormaps: self.colormaps,
            settings: self.settings,
            requests: self.requests,
            actions: self.actions,
            hover: self.hover,
            picker_open: *self.picker == Some(id),
            focused: self.focused == Some(id) || single,
            prefetch_ahead,
            prefetch_behind: usize::from(!animated),
            animated,
            looping,
            annotations: self.annotations,
            exporting: self.exporting,
            print: false,
            line_scale: 1.0,
            page_scale: 1.0,
            linked,
            time_cursor: self.time_cursor,
            tools: false,
            pointer,
            pointer_out: self.pointer_out,
            link_view,
        };
        self.rects.insert(id, (ui.max_rect(), ui.layer_id()));
        let bg = crate::theme::canvas_bg(ui.visuals().dark_mode);
        ui.painter().rect_filled(ui.max_rect(), 0.0, bg);
        match &mut entry.pane {
            Pane::Map(m) => map_view::show(&mut ctx, m, ui),
            Pane::Line(l) => line_view::show(&mut ctx, l, ui),
            Pane::Scene(sc) => super::scene_view::show(&mut ctx, sc, ui),
            Pane::Mesh(me) => super::mesh_view::show(&mut ctx, me, ui),
            Pane::Empty => {
                let rect = ui.available_rect_before_wrap();
                let resp = ui.allocate_rect(rect, egui::Sense::click());
                if resp.clicked() {
                    ctx.actions.push(Action::Focus(id));
                }
                let msg = if self.has_data {
                    "Empty pane\nClick a variable in the Data panel to show it here."
                } else {
                    "Empty pane\nOpen a file to start."
                };
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    msg,
                    egui::FontId::proportional(14.0),
                    ui.visuals().weak_text_color(),
                );
            }
        }
        let open = ctx.picker_open;
        if open {
            *self.picker = Some(id);
        } else if *self.picker == Some(id) {
            *self.picker = None;
        }
        // Outline the focused pane when there is more than one.
        if self.focused == Some(id) && self.view_panes.len() > 1 && !self.exporting {
            ui.painter().rect_stroke(
                ui.max_rect().shrink(1.0),
                0.0,
                egui::Stroke::new(1.5, crate::theme::ACCENT_LIGHT.gamma_multiply(0.8)),
                egui::StrokeKind::Inside,
            );
        }
        UiResponse::None
    }

    fn tab_title_for_pane(&mut self, id: &PaneId) -> WidgetText {
        let title = self
            .panes
            .get(id)
            .map(|e| e.pane.title())
            .unwrap_or_default();
        // "linked" only means something with another linked pane in view.
        let linked = self.panes.get(id).is_some_and(|e| e.linked)
            && self
                .view_panes
                .iter()
                .any(|&o| o != *id && self.panes.get(&o).is_some_and(|e| e.linked));
        let text = if linked {
            format!("{title}  ·  linked")
        } else {
            title
        };
        RichText::new(text).size(12.5).into()
    }

    fn on_tab_button(
        &mut self,
        tiles: &mut Tiles<PaneId>,
        tile_id: TileId,
        resp: egui::Response,
    ) -> egui::Response {
        if (resp.clicked() || resp.drag_started())
            && let Some(id) = tiles.get_pane(&tile_id)
        {
            self.actions.push(Action::Focus(*id));
        }
        resp
    }

    fn top_bar_right_ui(
        &mut self,
        tiles: &Tiles<PaneId>,
        ui: &mut Ui,
        _tile: TileId,
        tabs: &egui_tiles::Tabs,
        _scroll: &mut f32,
    ) {
        let Some(active) = tabs.active.and_then(|t| tiles.get_pane(&t)).copied() else {
            return;
        };
        if self.exporting {
            return;
        }
        ui.add_space(4.0);
        if icons::small(ui, icons::Icon::Close, "Close this pane").clicked() {
            self.actions.push(Action::Close(active));
        }
        let max = self.maximized == Some(active);
        let (icon, tip) = if max {
            (icons::Icon::Restore, "Show all panes again (Ctrl+M or Esc)")
        } else {
            (
                icons::Icon::Maximize,
                "Maximize: show only this pane (Ctrl+M)",
            )
        };
        if icons::small(ui, icon, tip).clicked() {
            self.actions.push(Action::Maximize(active));
        }
        let send = icons::small(
            ui,
            icons::Icon::Figure,
            "Send to figure: add a copy of this pane to a figure (Figure mode, in the top bar)",
        );
        egui::Popup::menu(&send).show(|ui| {
            ui.set_min_width(180.0);
            ui.label(egui::RichText::new("Add a copy to").weak().small());
            let (names, current) = &self.figure_tabs;
            for (i, name) in names.iter().enumerate() {
                let label = if i == *current {
                    format!("{name} (current)")
                } else {
                    name.clone()
                };
                if ui.button(label).clicked() {
                    self.actions.push(Action::SendToFigure(active, Some(i)));
                    ui.close();
                }
            }
            ui.separator();
            if ui.button("New figure").clicked() {
                self.actions.push(Action::SendToFigure(active, None));
                ui.close();
            }
        });
        let has_plot = self
            .panes
            .get(&active)
            .is_some_and(|e| !matches!(e.pane, crate::panes::Pane::Empty));
        if has_plot
            && icons::small(
                ui,
                icons::Icon::Code,
                "Copy as Python: code that reads what this pane shows (the same variable, steps and region) with netCDF4 and plots it with matplotlib",
            )
            .clicked()
        {
            self.actions.push(Action::CopyPython(active));
        }
        if icons::small(ui, icons::Icon::SplitDown, "Split: new pane below").clicked() {
            self.actions.push(Action::Split {
                pane: active,
                dir: LinearDir::Vertical,
            });
        }
        if icons::small(ui, icons::Icon::SplitRight, "Split: new pane to the right").clicked() {
            self.actions.push(Action::Split {
                pane: active,
                dir: LinearDir::Horizontal,
            });
        }
        let linked = self.panes.get(&active).is_some_and(|e| e.linked);
        let r = icons::small(
            ui,
            icons::Icon::Link,
            if linked {
                "Linked: stepping time or level here steps every linked pane (click to unlink)"
            } else {
                "Not linked: this pane steps on its own (click to link)"
            },
        );
        if linked {
            ui.painter().rect_stroke(
                r.rect,
                4.0,
                egui::Stroke::new(1.0, crate::theme::ACCENT_LIGHT),
                egui::StrokeKind::Inside,
            );
        }
        if r.clicked() {
            self.actions.push(Action::ToggleLink(active));
        }
    }

    fn is_tab_closable(&self, _tiles: &Tiles<PaneId>, _tile: TileId) -> bool {
        false
    }

    fn tab_bar_height(&self, _style: &egui::Style) -> f32 {
        26.0
    }

    fn gap_width(&self, _style: &egui::Style) -> f32 {
        3.0
    }

    fn min_size(&self) -> f32 {
        120.0
    }

    fn simplification_options(&self) -> SimplificationOptions {
        SimplificationOptions {
            all_panes_must_have_tabs: true,
            ..SimplificationOptions::default()
        }
    }
}

/// Put `new` beside `target_pane` in direction `dir`, and give every pane in
/// that row (or column) the same share: a new pane takes room from all of
/// them, not only from the one it was split from.
pub fn split_even(
    tree: &mut egui_tiles::Tree<PaneId>,
    target_pane: PaneId,
    new: PaneId,
    dir: LinearDir,
) {
    split(tree, target_pane, new, dir, 0.5);
    let Some(new_tile) = tree.tiles.find_pane(&new) else {
        return;
    };
    // `split` made a two-pane container; when its parent runs the same way,
    // put both in the parent instead (as the layout's own clean-up would).
    let Some(pair) = tree.tiles.parent_of(new_tile) else {
        return;
    };
    let Some(egui_tiles::Tile::Container(egui_tiles::Container::Linear(l))) = tree.tiles.get(pair)
    else {
        return;
    };
    let kids = l.children.clone();
    let mut row = pair;
    if let Some(up) = tree.tiles.parent_of(pair)
        && let Some(egui_tiles::Tile::Container(egui_tiles::Container::Linear(p))) =
            tree.tiles.get_mut(up)
        && p.dir == dir
        && let Some(at) = p.children.iter().position(|c| *c == pair)
    {
        p.children.splice(at..=at, kids.iter().copied());
        p.shares.retain(|t| t != pair);
        tree.tiles.remove(pair);
        row = up;
    }
    if let Some(egui_tiles::Tile::Container(egui_tiles::Container::Linear(l))) =
        tree.tiles.get_mut(row)
    {
        for c in l.children.clone() {
            l.shares.set_share(c, 1.0);
        }
    }
}

/// Put `new` beside `target` (a pane tile or its tab group) in direction `dir`.
pub fn split(
    tree: &mut egui_tiles::Tree<PaneId>,
    target_pane: PaneId,
    new: PaneId,
    dir: LinearDir,
    fraction: f32,
) {
    let Some(pane_tile) = tree.tiles.find_pane(&target_pane) else {
        // No anchor: put the pane beside the whole layout (or make it the root).
        let id = tree.tiles.insert_pane(new);
        tree.root = Some(match tree.root {
            Some(old) => tree.tiles.insert_container(egui_tiles::Linear::new_binary(
                dir,
                [old, id],
                fraction,
            )),
            None => id,
        });
        return;
    };
    // Split next to the tab group holding the pane, not inside it.
    let target = match tree.tiles.parent_of(pane_tile) {
        Some(p)
            if matches!(
                tree.tiles.get(p),
                Some(egui_tiles::Tile::Container(egui_tiles::Container::Tabs(_)))
            ) =>
        {
            p
        }
        _ => pane_tile,
    };
    let new_tile = tree.tiles.insert_pane(new);
    let parent = tree.tiles.parent_of(target);
    let lin = tree.tiles.insert_container(egui_tiles::Linear::new_binary(
        dir,
        [target, new_tile],
        fraction,
    ));
    match parent {
        None => tree.root = Some(lin),
        Some(p) => {
            if let Some(egui_tiles::Tile::Container(c)) = tree.tiles.get_mut(p) {
                match c {
                    egui_tiles::Container::Linear(l) => {
                        for ch in l.children.iter_mut() {
                            if *ch == target {
                                *ch = lin;
                            }
                        }
                        l.shares.replace_with(target, lin);
                    }
                    egui_tiles::Container::Tabs(t) => {
                        for ch in t.children.iter_mut() {
                            if *ch == target {
                                *ch = lin;
                            }
                        }
                        if t.active == Some(target) {
                            t.active = Some(lin);
                        }
                    }
                    other => {
                        other.retain(|ch| ch != target);
                        other.add_child(lin);
                    }
                }
            }
        }
    }
}

/// Hide every tile that does not hold `pane`, and make it the active tab of
/// its group, so it fills the canvas.
pub fn maximize(tree: &mut egui_tiles::Tree<PaneId>, pane: PaneId) {
    let Some(target) = tree.tiles.find_pane(&pane) else {
        return;
    };
    activate(tree, pane);
    let mut keep = std::collections::HashSet::new();
    let mut t = Some(target);
    while let Some(id) = t {
        keep.insert(id);
        t = tree.tiles.parent_of(id);
    }
    let all: Vec<egui_tiles::TileId> = tree.tiles.tile_ids().collect();
    for id in all {
        if !keep.contains(&id) {
            tree.tiles.set_visible(id, false);
        }
    }
}

/// Show every tile again.
pub fn restore(tree: &mut egui_tiles::Tree<PaneId>) {
    let all: Vec<egui_tiles::TileId> = tree.tiles.tile_ids().collect();
    for id in all {
        tree.tiles.set_visible(id, true);
    }
}

/// Remove a pane's tile from the layout.
pub fn remove(tree: &mut egui_tiles::Tree<PaneId>, pane: PaneId) {
    if let Some(t) = tree.tiles.find_pane(&pane) {
        tree.remove_recursively(t);
    }
}

/// Show `pane` as the active tab of its group (after focusing it elsewhere).
pub fn activate(tree: &mut egui_tiles::Tree<PaneId>, pane: PaneId) {
    let Some(t) = tree.tiles.find_pane(&pane) else {
        return;
    };
    if let Some(p) = tree.tiles.parent_of(t)
        && let Some(egui_tiles::Tile::Container(egui_tiles::Container::Tabs(tabs))) =
            tree.tiles.get_mut(p)
    {
        tabs.active = Some(t);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn panes_in(tree: &egui_tiles::Tree<PaneId>) -> Vec<PaneId> {
        let mut v: Vec<PaneId> = tree
            .tiles
            .tiles()
            .filter_map(|t| match t {
                egui_tiles::Tile::Pane(p) => Some(*p),
                _ => None,
            })
            .collect();
        v.sort();
        v
    }

    #[test]
    fn split_keeps_every_pane() {
        let mut tree = egui_tiles::Tree::empty(egui::Id::unique("t"));
        tree.root = Some(tree.tiles.insert_pane(1));
        split(&mut tree, 1, 2, LinearDir::Horizontal, 0.5);
        split(&mut tree, 2, 3, LinearDir::Vertical, 0.5);
        // An anchor that is not in the tree puts the pane beside everything.
        split(&mut tree, 99, 4, LinearDir::Horizontal, 0.5);
        assert_eq!(panes_in(&tree), vec![1, 2, 3, 4]);
        remove(&mut tree, 2);
        assert_eq!(panes_in(&tree), vec![1, 3, 4]);
        assert!(tree.tiles.find_pane(&3).is_some());
    }

    #[test]
    fn split_buttons_share_the_row_evenly() {
        let mut tree = egui_tiles::Tree::empty(egui::Id::unique("t"));
        tree.root = Some(tree.tiles.insert_pane(1));
        let shares = |tree: &egui_tiles::Tree<PaneId>, pane: PaneId| {
            let t = tree.tiles.find_pane(&pane).unwrap();
            let Some(egui_tiles::Tile::Container(egui_tiles::Container::Linear(l))) =
                tree.tiles.get(tree.tiles.parent_of(t).unwrap())
            else {
                panic!("not in a row")
            };
            (
                l.dir,
                l.children.len(),
                l.shares.iter().map(|(_, s)| *s).collect::<Vec<_>>(),
            )
        };
        // Three panes side by side, then a fourth from the middle one: all
        // four in one row, the same width.
        split_even(&mut tree, 1, 2, LinearDir::Horizontal);
        split_even(&mut tree, 2, 3, LinearDir::Horizontal);
        split_even(&mut tree, 2, 4, LinearDir::Horizontal);
        let (dir, n, s) = shares(&tree, 4);
        assert_eq!((dir, n), (LinearDir::Horizontal, 4));
        assert!(s.iter().all(|x| (x - s[0]).abs() < 1e-6), "{s:?}");
        let row: Vec<PaneId> = {
            let Some(egui_tiles::Tile::Container(egui_tiles::Container::Linear(l))) =
                tree.tiles.get(tree.root.unwrap())
            else {
                panic!()
            };
            l.children
                .iter()
                .map(|c| match tree.tiles.get(*c) {
                    Some(egui_tiles::Tile::Pane(p)) => *p,
                    _ => 0,
                })
                .collect()
        };
        assert_eq!(row, vec![1, 2, 4, 3]);
        // Below one of them: that column is split in two, the row kept.
        split_even(&mut tree, 3, 5, LinearDir::Vertical);
        let (dir, n, s) = shares(&tree, 5);
        assert_eq!((dir, n), (LinearDir::Vertical, 2));
        assert!((s[0] - s[1]).abs() < 1e-6);
        assert_eq!(shares(&tree, 1).1, 4);
        assert_eq!(panes_in(&tree), vec![1, 2, 3, 4, 5]);
    }
}
