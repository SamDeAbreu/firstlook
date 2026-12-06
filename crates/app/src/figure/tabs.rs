//! Figure tabs: several figures open at once. The active one lives in
//! `app.figure` (and its undo history in `app.figure_history`), so the rest
//! of the editor works on it unchanged; the others wait here.

use super::file::FigureFile;
use super::ui::FigureEditor;
use crate::FirstLookApp;
use crate::undo::History;
use egui::{RichText, Ui};

pub struct FigureTab {
    pub name: String,
    /// The figure and its history while the tab is not the active one.
    stash: Option<(FigureEditor, History<FigureFile>)>,
}

impl FigureTab {
    pub fn new(name: String) -> FigureTab {
        FigureTab { name, stash: None }
    }

    /// The undo history of an inactive tab.
    pub(crate) fn history_mut(&mut self) -> Option<&mut History<FigureFile>> {
        self.stash.as_mut().map(|(_, h)| h)
    }

    /// The figure of an inactive tab.
    pub fn figure(&self) -> Option<&super::Figure> {
        self.stash.as_ref().map(|(e, _)| &e.figure)
    }
}

impl FirstLookApp {
    /// The tab names, and which one is active.
    pub(crate) fn figure_tab_names(&self) -> (Vec<String>, usize) {
        (
            self.figure_tabs.iter().map(|t| t.name.clone()).collect(),
            self.figure_tab,
        )
    }

    /// Show tab `i` (stashing the current one).
    pub(crate) fn figure_tab_switch(&mut self, i: usize) {
        if i == self.figure_tab || i >= self.figure_tabs.len() {
            return;
        }
        let current = (
            std::mem::take(&mut self.figure),
            std::mem::take(&mut self.figure_history),
        );
        self.figure_tabs[self.figure_tab].stash = Some(current);
        let (editor, history) = self.figure_tabs[i].stash.take().unwrap_or_default();
        self.figure = editor;
        self.figure.selected = None;
        self.figure.item = None;
        self.figure_history = history;
        self.figure_tab = i;
        if self.mode == crate::Mode::Figure {
            self.focused = None;
        }
    }

    /// A new, empty figure in a new tab (with the current style and page
    /// size), made the active one. Returns its index.
    pub(crate) fn figure_tab_new(&mut self) -> usize {
        let mut fresh = FigureEditor::default();
        fresh.figure.style = self.figure.figure.style.clone();
        fresh.figure.width_cm = self.figure.figure.width_cm;
        fresh.figure.height_cm = self.figure.figure.height_cm;
        let name = self.next_figure_name();
        self.figure_tabs.push(FigureTab {
            name,
            stash: Some((fresh, History::default())),
        });
        let i = self.figure_tabs.len() - 1;
        self.figure_tab_switch(i);
        i
    }

    fn next_figure_name(&self) -> String {
        (1..)
            .map(|k| format!("Figure {k}"))
            .find(|n| !self.figure_tabs.iter().any(|t| &t.name == n))
            .unwrap_or_default()
    }

    /// Close tab `i` and drop its panes. The last tab is emptied instead.
    pub(crate) fn figure_tab_close(&mut self, i: usize) {
        if i >= self.figure_tabs.len() {
            return;
        }
        if self.figure_tabs.len() == 1 {
            self.figure_clear();
            return;
        }
        if i == self.figure_tab {
            let other = if i + 1 < self.figure_tabs.len() {
                i + 1
            } else {
                i - 1
            };
            self.figure_tab_switch(other);
        }
        let tab = self.figure_tabs.remove(i);
        if self.figure_tab > i {
            self.figure_tab -= 1;
        }
        if let Some((editor, _)) = tab.stash {
            for p in editor.figure.panels {
                if let Some(e) = self.panes.remove(&p.pane) {
                    crate::cancel_pane(&e.pane);
                }
            }
        }
    }

    /// Empty the active figure (keeping its style and page).
    pub(crate) fn figure_clear(&mut self) {
        for p in std::mem::take(&mut self.figure.figure.panels) {
            if let Some(e) = self.panes.remove(&p.pane) {
                crate::cancel_pane(&e.pane);
            }
        }
        let f = &mut self.figure.figure;
        f.bars.clear();
        f.texts.clear();
        f.arrows.clear();
        self.figure.selected = None;
        self.figure.item = None;
    }

    /// The panes shown by figure panels, in every tab.
    pub(crate) fn figure_pane_ids(&self) -> std::collections::HashSet<crate::panes::PaneId> {
        let mut ids: std::collections::HashSet<_> =
            self.figure.figure.panels.iter().map(|p| p.pane).collect();
        for t in &self.figure_tabs {
            if let Some(f) = t.figure() {
                ids.extend(f.panels.iter().map(|p| p.pane));
            }
        }
        ids
    }

    /// Whether the active figure has nothing on it.
    pub(crate) fn figure_is_empty(&self) -> bool {
        let f = &self.figure.figure;
        f.panels.is_empty() && f.texts.is_empty() && f.arrows.is_empty()
    }
}

/// The tab strip above the figure toolbar.
pub fn strip(app: &mut FirstLookApp, ui: &mut Ui) {
    let mut switch = None;
    let mut close = None;
    let mut new = false;
    let rename_id = ui.scope_id().with("figure_tab_rename");
    let renaming: Option<usize> = ui.data(|d| d.get_temp(rename_id));
    ui.horizontal(|ui| {
        ui.add_space(6.0);
        let many = app.figure_tabs.len() > 1;
        for i in 0..app.figure_tabs.len() {
            let active = i == app.figure_tab;
            if renaming == Some(i) {
                let r = ui.add(
                    egui::TextEdit::singleline(&mut app.figure_tabs[i].name).desired_width(110.0),
                );
                r.request_focus();
                if r.lost_focus() {
                    ui.data_mut(|d| d.remove::<usize>(rename_id));
                }
            } else {
                let label = if active {
                    RichText::new(&app.figure_tabs[i].name).strong()
                } else {
                    RichText::new(&app.figure_tabs[i].name)
                };
                let r = ui
                    .selectable_label(active, label)
                    .on_hover_text("Double-click to rename");
                if r.clicked() {
                    switch = Some(i);
                }
                if r.double_clicked() {
                    ui.data_mut(|d| d.insert_temp(rename_id, i));
                }
            }
            if many
                && ui
                    .small_button("×")
                    .on_hover_text(
                        "Close this figure (its panels are removed; save it first to keep it)",
                    )
                    .clicked()
            {
                close = Some(i);
            }
            ui.add_space(4.0);
        }
        if ui
            .small_button("+")
            .on_hover_text("A new figure in its own tab")
            .clicked()
        {
            new = true;
        }
    });
    if let Some(i) = switch {
        app.figure_tab_switch(i);
    }
    // Closing a figure with something on it asks first: its panels are
    // dropped, and closing cannot be undone.
    let confirm_id = ui.scope_id().with("figure_tab_close_confirm");
    if let Some(i) = close {
        let has_content = if i == app.figure_tab {
            !app.figure_is_empty()
        } else {
            app.figure_tabs[i].figure().is_some_and(|f| {
                !f.panels.is_empty() || !f.texts.is_empty() || !f.arrows.is_empty()
            })
        };
        if has_content {
            ui.data_mut(|d| d.insert_temp(confirm_id, i));
        } else {
            app.figure_tab_close(i);
        }
    }
    if let Some(i) = ui.data(|d| d.get_temp::<usize>(confirm_id)) {
        let name = app
            .figure_tabs
            .get(i)
            .map(|t| t.name.clone())
            .unwrap_or_default();
        let mut decided = None;
        egui::Window::new("Close figure")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_TOP, [0.0, 120.0])
            .show(ui.ctx(), |ui| {
                ui.label(format!(
                    "Close {name}? Its panels, text and arrows are removed, and this cannot be undone. Save it first (File → Figure → Save figure…) to keep it."
                ));
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button(RichText::new("Close figure").strong()).clicked() {
                        decided = Some(true);
                    }
                    if ui.button("Cancel").clicked() {
                        decided = Some(false);
                    }
                });
            });
        if let Some(yes) = decided {
            ui.data_mut(|d| d.remove::<usize>(confirm_id));
            if yes {
                app.figure_tab_close(i);
            }
        }
    }
    if new {
        app.figure_tab_new();
    }
}
