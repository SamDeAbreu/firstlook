//! Figure files (`.firstlook-figure`): the page, its panels and every
//! style setting, plus the panes behind the panels in the same form view
//! links use (files by location, derived variables, plot settings). They
//! never hold data: opening one opens the files again (local or on the
//! cluster) and rebuilds the figure from them.

use super::Figure;
use crate::FirstLookApp;
use crate::panes::Pane;
use crate::view::{DatasetRef, PaneState, ViewState, location_key};
use serde::{Deserialize, Serialize};

pub const FIGURE_EXTENSION: &str = "firstlook-figure";
pub const FIGURE_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FigureFile {
    pub version: u32,
    #[serde(default)]
    pub app_version: String,
    /// Files, derived variables and one pane per panel (in panel order).
    pub view: ViewState,
    pub figure: Figure,
}

impl FigureFile {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    pub fn from_json(s: &str) -> Result<FigureFile, String> {
        let f: FigureFile =
            serde_json::from_str(s).map_err(|e| format!("not a FirstLook figure: {e}"))?;
        if f.version > FIGURE_VERSION {
            return Err(format!(
                "this figure was saved by a newer FirstLook ({}); update to open it",
                f.app_version
            ));
        }
        if f.view.panes.len() != f.figure.panels.len() {
            return Err("the figure file is damaged (panels and panes differ)".into());
        }
        Ok(f)
    }
}

/// Whether `path` names a figure file.
pub fn is_figure(path: &str) -> bool {
    path.to_ascii_lowercase()
        .ends_with(&format!(".{FIGURE_EXTENSION}"))
}

impl FirstLookApp {
    /// The figure as a file.
    pub(crate) fn capture_figure(&self) -> FigureFile {
        let mut datasets = Vec::new();
        let mut index = std::collections::HashMap::new();
        for d in &self.datasets {
            index.insert(d.id, datasets.len());
            datasets.push(DatasetRef {
                location: location_key(d.source.location()),
                derived: d.source.derived_specs(),
            });
        }
        let ds = |d: crate::state::DatasetId| index.get(&d).copied();
        let panes = self
            .figure
            .figure
            .panels
            .iter()
            .map(|p| {
                self.panes
                    .get(&p.pane)
                    .and_then(|e| Self::pane_state(e, &ds))
                    .unwrap_or(PaneState::Empty)
            })
            .collect();
        FigureFile {
            version: FIGURE_VERSION,
            app_version: firstlook_core::VERSION.to_string(),
            view: ViewState {
                version: crate::view::VIEW_VERSION,
                app_version: firstlook_core::VERSION.to_string(),
                datasets,
                panes,
                layout: None,
                focused: None,
                annotations: vec![],
            },
            figure: self.figure.figure.clone(),
        }
    }

    /// Open a figure file's text: open its files, then rebuild it.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(crate) fn open_figure_text(&mut self, text: &str) {
        match FigureFile::from_json(text) {
            Ok(f) => {
                self.apply_view(f.view);
                if let Some(p) = &mut self.pending_view {
                    p.figure = Some(Box::new(f.figure));
                }
                self.notify(crate::NoticeKind::Info, "Opening the figure…".to_string());
            }
            Err(e) => self.notify(crate::NoticeKind::Error, e),
        }
    }

    /// The files are open: make the panes and show the figure.
    pub(crate) fn finish_figure(
        &mut self,
        mut figure: Figure,
        panes: Vec<PaneState>,
        ids: &[crate::state::DatasetId],
    ) {
        // The figure opens in the current tab if it is empty, else in a new
        // one.
        if !self.figure_is_empty() {
            self.figure_tab_new();
        }
        for p in std::mem::take(&mut self.figure.figure.panels) {
            if let Some(e) = self.panes.remove(&p.pane) {
                crate::cancel_pane(&e.pane);
            }
        }
        for (panel, ps) in figure.panels.iter_mut().zip(&panes) {
            let id = self.instantiate_pane(ps, ids);
            if let Some(e) = self.panes.get_mut(&id) {
                e.linked = false;
                e.pane.set_link_view(false);
            }
            self.load_map_coords(id);
            panel.pane = id;
        }
        self.figure.figure = figure;
        self.figure.selected = None;
        self.figure.item = None;
        self.mode = crate::Mode::Figure;
        self.focused = self.figure.figure.panels.first().map(|p| p.pane);
        let empty = self
            .figure
            .figure
            .panels
            .iter()
            .filter(|p| matches!(self.panes.get(&p.pane).map(|e| &e.pane), Some(Pane::Empty)))
            .count();
        let note = if empty > 0 {
            format!("Figure opened; {empty} panel(s) could not be rebuilt and are empty.")
        } else {
            "Figure opened.".to_string()
        };
        self.notify(crate::NoticeKind::Info, note);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::figure::{FigText, Panel, Place, SharedBar};

    fn sample() -> FigureFile {
        let mut figure = Figure::default();
        figure.panels.push(Panel {
            title: "Surface temperature".into(),
            x_label: Some("Longitude".into()),
            x_step: Some(30.0),
            ..Panel::at(
                0,
                Place::Cell {
                    row: 0,
                    col: 0,
                    rows: 1,
                    cols: 1,
                },
            )
        });
        figure.panels.push(Panel::at(
            0,
            Place::Inset {
                x: 10.0,
                y: 1.0,
                w: 4.0,
                h: 3.0,
            },
        ));
        figure.bars.push(SharedBar {
            panels: vec![0, 1],
            below: true,
            label: Some("K".into()),
        });
        figure.texts.push(FigText {
            text: "El Niño".into(),
            ..Default::default()
        });
        figure.style.font = crate::figure::FontKind::Serif;
        FigureFile {
            version: FIGURE_VERSION,
            app_version: "test".into(),
            view: ViewState {
                version: crate::view::VIEW_VERSION,
                app_version: "test".into(),
                datasets: vec![],
                panes: vec![PaneState::Empty, PaneState::Empty],
                layout: None,
                focused: None,
                annotations: vec![],
            },
            figure,
        }
    }

    #[test]
    fn figure_files_round_trip() {
        let f = sample();
        let back = FigureFile::from_json(&f.to_json()).unwrap();
        assert_eq!(back.figure.panels.len(), 2);
        assert_eq!(back.figure.panels[0].title, "Surface temperature");
        assert_eq!(back.figure.panels[0].x_step, Some(30.0));
        assert_eq!(
            back.figure.panels[1].place,
            Place::Inset {
                x: 10.0,
                y: 1.0,
                w: 4.0,
                h: 3.0
            }
        );
        assert_eq!(back.figure.bars[0].panels, vec![0, 1]);
        assert_eq!(back.figure.texts[0].text, "El Niño");
        assert_eq!(back.figure.style, f.figure.style);
    }

    #[test]
    fn damaged_or_newer_files_are_refused() {
        let mut f = sample();
        f.view.panes.pop();
        assert!(
            FigureFile::from_json(&f.to_json())
                .unwrap_err()
                .contains("damaged")
        );
        let mut f = sample();
        f.version = FIGURE_VERSION + 1;
        assert!(
            FigureFile::from_json(&f.to_json())
                .unwrap_err()
                .contains("newer")
        );
        assert!(FigureFile::from_json("{}").is_err());
    }

    #[test]
    fn older_files_fill_in_defaults() {
        // A figure without the newer fields still opens.
        let json = r#"{"version":1,"view":{"version":1,"datasets":[],"panes":[],"layout":null},
            "figure":{"width_cm":8.5,"height_cm":6.0,"panels":[]}}"#;
        let f = FigureFile::from_json(json).unwrap();
        assert_eq!(f.figure.width_cm, 8.5);
        assert_eq!(f.figure.dpi, 600);
        assert_eq!(f.figure.style, crate::figure::FigStyle::default());
    }

    #[test]
    fn figure_paths() {
        assert!(is_figure("/a/b/Fig1.firstlook-figure"));
        assert!(!is_figure("/a/b/view.firstlook"));
    }
}
