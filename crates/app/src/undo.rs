//! Undo and redo (Ctrl+Z / Ctrl+Shift+Z, ⌘Z / ⇧⌘Z on macOS) for the pane
//! layout, plot settings and figure edits. View and Figure mode keep
//! separate histories.
//!
//! The history holds snapshots in the form sessions and figure files are
//! saved in. A new step is recorded once the state settles (no button held,
//! no text field being edited) and differs from the last one. Navigation is
//! left out: pan and zoom, time and level steps, and 3-D camera angles are
//! neither recorded nor undone. Undoing keeps every pane whose settings did
//! not change (no reloading) and rebuilds only the others, which keep the
//! current pan, zoom, steps and camera of the pane they replace.

use crate::panes::{Pane, PaneId};
use crate::view::{PaneState, ViewState};
use crate::{FirstLookApp, Mode};

/// Steps kept per history.
const DEPTH: usize = 100;

#[derive(Clone)]
struct Snap<T> {
    key: String,
    state: T,
}

pub struct History<T> {
    undo: Vec<Snap<T>>,
    redo: Vec<Snap<T>>,
    last: Option<Snap<T>>,
}

impl<T> Default for History<T> {
    fn default() -> Self {
        History {
            undo: vec![],
            redo: vec![],
            last: None,
        }
    }
}

impl<T: Clone> History<T> {
    /// Note the current state; a change from the last one becomes a step.
    fn observe(&mut self, key: String, state: T) {
        match &self.last {
            Some(l) if l.key == key => {}
            Some(_) => {
                let prev = self.last.replace(Snap { key, state });
                if let Some(p) = prev {
                    self.undo.push(p);
                    if self.undo.len() > DEPTH {
                        self.undo.remove(0);
                    }
                }
                self.redo.clear();
            }
            None => self.last = Some(Snap { key, state }),
        }
    }

    /// Replace the current state without making a step (after a restore).
    fn settle(&mut self, key: String, state: T) {
        self.last = Some(Snap { key, state });
    }

    /// Step back: the state to restore.
    fn back(&mut self) -> Option<T> {
        let s = self.undo.pop()?;
        if let Some(cur) = self.last.replace(s.clone()) {
            self.redo.push(cur);
        }
        Some(s.state)
    }

    /// Every state held, to change in place.
    fn each_mut(&mut self, mut f: impl FnMut(&mut T)) {
        for s in self.undo.iter_mut().chain(self.redo.iter_mut()) {
            f(&mut s.state);
        }
        if let Some(s) = &mut self.last {
            f(&mut s.state);
        }
    }

    fn forward(&mut self) -> Option<T> {
        let s = self.redo.pop()?;
        if let Some(cur) = self.last.replace(s.clone()) {
            self.undo.push(cur);
        }
        Some(s.state)
    }
}

/// Color limits only count when set by hand (the automatic ones follow the
/// data as it loads).
fn color_only(c: &mut crate::state::ColorSettings) {
    if c.limits != crate::state::LimitsMode::Manual {
        c.manual = (0.0, 0.0);
    }
}

/// A pane's state without navigation (steps, camera, line zoom).
fn settings_only(ps: &PaneState) -> PaneState {
    let mut ps = ps.clone();
    match &mut ps {
        PaneState::Map {
            color, overlays, ..
        } => {
            color_only(color);
            for o in overlays {
                color_only(&mut o.color);
            }
        }
        PaneState::Scene { color, .. } | PaneState::Mesh { color, .. } => color_only(color),
        _ => {}
    }
    match &mut ps {
        PaneState::Map { indices, .. } | PaneState::Mesh { indices, .. } => indices.clear(),
        PaneState::Line {
            x_range, series, ..
        } => {
            *x_range = None;
            for s in series {
                s.fixed.clear();
            }
        }
        PaneState::Scene {
            indices, camera, ..
        } => {
            indices.clear();
            *camera = Default::default();
        }
        PaneState::Empty => {}
    }
    ps
}

fn pane_key(ps: &PaneState) -> String {
    serde_json::to_string(&settings_only(ps)).unwrap_or_default()
}

/// What a View-mode step compares: panes, layout and annotations (files
/// and focus are not steps).
fn view_key(v: &ViewState) -> String {
    let panes: Vec<PaneState> = v.panes.iter().map(settings_only).collect();
    serde_json::to_string(&(&panes, &v.layout, &v.annotations)).unwrap_or_default()
}

fn figure_key(f: &crate::figure::file::FigureFile) -> String {
    let panes: Vec<PaneState> = f.view.panes.iter().map(settings_only).collect();
    serde_json::to_string(&(&panes, &f.figure)).unwrap_or_default()
}

/// Same kind of plot of the same variable: navigation carries over.
fn same_plot(a: &Pane, b: &Pane) -> bool {
    match (a, b) {
        (Pane::Map(x), Pane::Map(y)) => x.dataset == y.dataset && x.var.path == y.var.path,
        (Pane::Scene(x), Pane::Scene(y)) => x.dataset == y.dataset && x.var.path == y.var.path,
        (Pane::Mesh(x), Pane::Mesh(y)) => x.dataset == y.dataset && x.var.path == y.var.path,
        (Pane::Line(_), Pane::Line(_)) => true,
        _ => false,
    }
}

/// Copy pan, zoom, steps and camera from a pane being replaced.
fn carry_navigation(from: &Pane, to: &mut Pane) {
    match (from, to) {
        (Pane::Map(a), Pane::Map(b)) => {
            if a.indices.len() == b.indices.len() {
                b.indices = a.indices.clone();
            }
            if a.view.is_some() && a.x_dim == b.x_dim && a.y_dim == b.y_dim {
                b.view = a.view;
                b.target_view = a.target_view;
                b.auto_fit = a.auto_fit;
                b.needs_fit = false;
                b.keep_view = true;
            }
            b.geo_view = a.geo_view;
            b.geo_target = a.geo_target;
        }
        (Pane::Scene(a), Pane::Scene(b)) => {
            if a.indices.len() == b.indices.len() {
                b.indices = a.indices.clone();
            }
            b.camera = a.camera;
        }
        (Pane::Mesh(a), Pane::Mesh(b)) => {
            if a.indices.len() == b.indices.len() {
                b.indices = a.indices.clone();
            }
            b.geo_view = a.geo_view;
            b.geo_target = a.geo_target;
        }
        (Pane::Line(a), Pane::Line(b)) => {
            b.x_range = a.x_range;
            // Series that are still there keep their ids, so the points and
            // boxes marking them on maps stay.
            let mut taken = vec![false; a.series.len()];
            for s in &mut b.series {
                let key = s.key();
                if let Some(j) =
                    (0..a.series.len()).find(|&j| !taken[j] && a.series[j].key() == key)
                {
                    taken[j] = true;
                    s.id = a.series[j].id;
                }
            }
        }
        _ => {}
    }
}

impl FirstLookApp {
    /// Record a step if the state has settled and changed. Called once per
    /// frame, after the actions are applied.
    pub(crate) fn observe_history(&mut self, ctx: &egui::Context) {
        let busy = ctx.input(|i| i.pointer.any_down())
            || ctx.text_edit_focused()
            || self.pending_view.is_some()
            || self.exporting;
        if busy {
            return;
        }
        // At most a few times a second: snapshots are small but not free.
        let now = ctx.input(|i| i.time);
        if now - self.history_checked < 0.25 {
            return;
        }
        self.history_checked = now;
        match self.mode {
            Mode::View => {
                let (v, _) = self.capture_view_with_ids();
                let key = view_key(&v);
                self.view_history.observe(key, v);
            }
            Mode::Figure => {
                let f = self.capture_figure();
                let key = figure_key(&f);
                self.figure_history.observe(key, f);
            }
        }
    }

    /// A variable was renamed (a derived variable edited): steps showing it
    /// show it under its new name, rather than an empty pane.
    pub(crate) fn rename_in_history(&mut self, location: &str, old: &str, new: &str) {
        self.view_history
            .each_mut(|v| v.rename_var(location, old, new));
        self.figure_history
            .each_mut(|f| f.view.rename_var(location, old, new));
        // Figures in other tabs keep histories of their own.
        for t in &mut self.figure_tabs {
            if let Some(h) = t.history_mut() {
                h.each_mut(|f| f.view.rename_var(location, old, new));
            }
        }
    }

    pub(crate) fn undo(&mut self) {
        self.step_history(true);
    }

    pub(crate) fn redo(&mut self) {
        self.step_history(false);
    }

    fn step_history(&mut self, back: bool) {
        // A pending change is a step of its own first.
        self.history_checked = f64::NEG_INFINITY;
        match self.mode {
            Mode::View => {
                let (v, _) = self.capture_view_with_ids();
                let key = view_key(&v);
                self.view_history.observe(key, v);
                let h = &mut self.view_history;
                let Some(state) = (if back { h.back() } else { h.forward() }) else {
                    return;
                };
                self.restore_view(state);
                // What the rebuilt panes report is the state now.
                let (v, _) = self.capture_view_with_ids();
                let key = view_key(&v);
                self.view_history.settle(key, v);
            }
            Mode::Figure => {
                let f = self.capture_figure();
                let key = figure_key(&f);
                self.figure_history.observe(key, f);
                let h = &mut self.figure_history;
                let Some(state) = (if back { h.back() } else { h.forward() }) else {
                    return;
                };
                self.restore_figure(state);
                let f = self.capture_figure();
                let key = figure_key(&f);
                self.figure_history.settle(key, f);
            }
        }
    }

    /// The open datasets for a snapshot's file list (all must be open).
    fn snapshot_datasets(
        &mut self,
        datasets: &[crate::view::DatasetRef],
    ) -> Option<Vec<crate::state::DatasetId>> {
        let ids: Option<Vec<_>> = datasets
            .iter()
            .map(|d| {
                self.datasets
                    .iter()
                    .find(|x| crate::view::location_key(x.source.location()) == d.location)
                    .map(|x| x.id)
            })
            .collect();
        if ids.is_none() {
            self.notify(
                crate::NoticeKind::Error,
                "Cannot undo that far: a file it used has been closed.".to_string(),
            );
        }
        ids
    }

    /// Rebuild panes for `target`, keeping unchanged ones. `current` are
    /// the panes in use with their states.
    fn rebuild_panes(
        &mut self,
        target: &[PaneState],
        current: &[(PaneId, PaneState)],
        ids: &[crate::state::DatasetId],
    ) -> Vec<PaneId> {
        let mut used = vec![false; current.len()];
        let mut out = Vec::with_capacity(target.len());
        let mut fresh = vec![];
        for ps in target {
            let key = pane_key(ps);
            let same = current
                .iter()
                .enumerate()
                .position(|(j, (_, c))| !used[j] && pane_key(c) == key);
            match same {
                Some(j) => {
                    used[j] = true;
                    out.push(current[j].0);
                }
                None => {
                    let id = self.instantiate_pane(ps, ids);
                    fresh.push(id);
                    out.push(id);
                }
            }
        }
        // New panes take the navigation of a replaced one of the same plot.
        for id in &fresh {
            let Some(new) = self.panes.get(id).map(|e| &e.pane) else {
                continue;
            };
            let old = current.iter().enumerate().find(|(j, (pid, _))| {
                !used[*j] && self.panes.get(pid).is_some_and(|e| same_plot(&e.pane, new))
            });
            if let Some((j, (pid, _))) = old {
                used[j] = true;
                let from = self.panes.remove(pid);
                if let (Some(from), Some(to)) = (from, self.panes.get_mut(id)) {
                    carry_navigation(&from.pane, &mut to.pane);
                    crate::cancel_pane(&from.pane);
                }
            }
            self.load_map_coords(*id);
        }
        for (j, (pid, _)) in current.iter().enumerate() {
            if !used[j]
                && let Some(e) = self.panes.remove(pid)
            {
                crate::cancel_pane(&e.pane);
            }
        }
        out
    }

    fn restore_view(&mut self, state: ViewState) {
        let Some(ids) = self.snapshot_datasets(&state.datasets) else {
            return;
        };
        let (_, order) = self.capture_view_with_ids();
        let mut current = vec![];
        {
            let index: std::collections::HashMap<_, _> =
                ids.iter().enumerate().map(|(i, d)| (*d, i)).collect();
            let ds = |d: crate::state::DatasetId| index.get(&d).copied();
            for id in &order {
                if let Some(e) = self.panes.get(id) {
                    let ps = Self::pane_state(e, &ds).unwrap_or(PaneState::Empty);
                    current.push((*id, ps));
                }
            }
        }
        self.maximized = None;
        let pane_ids = self.rebuild_panes(&state.panes, &current, &ids);
        let mut tiles = egui_tiles::Tiles::default();
        let root = match &state.layout {
            Some(n) => crate::view::build_layout(&mut tiles, n, &pane_ids),
            None => {
                let kids: Vec<_> = pane_ids.iter().map(|p| tiles.insert_pane(*p)).collect();
                tiles.insert_horizontal_tile(kids)
            }
        };
        self.tree = egui_tiles::Tree::new(egui::Id::unique("firstlook_panes_undo"), root, tiles);
        if !self.focused.is_some_and(|f| pane_ids.contains(&f)) {
            self.focused = state
                .focused
                .and_then(|i| pane_ids.get(i).copied())
                .or(pane_ids.first().copied());
        }
        self.annotations = state.annotations;
    }

    fn restore_figure(&mut self, file: crate::figure::file::FigureFile) {
        let Some(ids) = self.snapshot_datasets(&file.view.datasets) else {
            return;
        };
        let current: Vec<(PaneId, PaneState)> = {
            let index: std::collections::HashMap<_, _> =
                ids.iter().enumerate().map(|(i, d)| (*d, i)).collect();
            let ds = |d: crate::state::DatasetId| index.get(&d).copied();
            self.figure
                .figure
                .panels
                .iter()
                .filter_map(|p| {
                    let e = self.panes.get(&p.pane)?;
                    Some((p.pane, Self::pane_state(e, &ds).unwrap_or(PaneState::Empty)))
                })
                .collect()
        };
        let pane_ids = self.rebuild_panes(&file.view.panes, &current, &ids);
        let mut figure = file.figure;
        for (panel, id) in figure.panels.iter_mut().zip(&pane_ids) {
            panel.pane = *id;
            if let Some(e) = self.panes.get_mut(id) {
                e.linked = false;
            }
        }
        let n = figure.panels.len();
        self.figure.figure = figure;
        if self.figure.selected.is_some_and(|s| s >= n) {
            self.figure.selected = None;
        }
        self.figure.item = None;
        self.focused = self
            .figure
            .selected
            .and_then(|s| self.figure.figure.panels.get(s))
            .map(|p| p.pane);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_back_and_forward() {
        let mut h: History<u32> = History::default();
        h.observe("a".into(), 1);
        h.observe("a".into(), 1);
        h.observe("b".into(), 2);
        h.observe("c".into(), 3);
        assert_eq!(h.back(), Some(2));
        assert_eq!(h.back(), Some(1));
        assert_eq!(h.back(), None);
        assert_eq!(h.forward(), Some(2));
        // A new change drops what could be redone.
        h.observe("d".into(), 4);
        assert_eq!(h.forward(), None);
        assert_eq!(h.back(), Some(2));
    }

    #[test]
    fn navigation_is_not_a_step() {
        let a = PaneState::Line {
            series: vec![],
            linked: true,
            x_range: Some((0.0, 1.0)),
            y_range: None,
            swap: false,
            hide_legend: false,
            link_view: false,
        };
        let mut b = a.clone();
        if let PaneState::Line { x_range, .. } = &mut b {
            *x_range = Some((5.0, 9.0));
        }
        assert_eq!(pane_key(&a), pane_key(&b));
        if let PaneState::Line { swap, .. } = &mut b {
            *swap = true;
        }
        assert_ne!(pane_key(&a), pane_key(&b));
    }
}
