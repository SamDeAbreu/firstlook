//! "Save into file…": a derived variable computed in full and added to the
//! file it comes from (see `firstlook_core::save`), with a dialog, a
//! progress window and Cancel. Local files are written here, remote ones
//! by the agent. Not in the browser.

use crate::FirstLookApp;
use crate::state::DatasetId;
use egui::{Color32, RichText};
use firstlook_core::save::{SaveTarget, SavedVar};

const WARN: Color32 = Color32::from_rgb(0xE6, 0xB4, 0x50);
const BAD: Color32 = Color32::from_rgb(0xE0, 0x6C, 0x6C);

/// The dialog asking for a name before saving.
pub(crate) struct SaveDialog {
    dataset: DatasetId,
    /// The derived variable.
    var: String,
    var_name: String,
    /// Its group (for the name check).
    group: String,
    name: String,
    target: SaveTarget,
    /// Why the file cannot be written, found when the dialog opened.
    unwritable: Option<String>,
    bytes: u64,
}

/// A save in progress.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct SaveJob {
    dataset: DatasetId,
    name: String,
    file: String,
    cancel: firstlook_core::CancelToken,
    progress: std::sync::Arc<std::sync::atomic::AtomicU32>,
    rx: std::sync::mpsc::Receiver<Result<SavedVar, String>>,
}

/// Whether derived variables of this dataset can be saved into its file
/// (the menu item is disabled with the reason otherwise).
pub(crate) fn can_save(source: &dyn firstlook_core::DataSource) -> Result<SaveTarget, String> {
    if cfg!(target_arch = "wasm32") {
        return Err("Saving into a file is only available in the desktop app".into());
    }
    source.save_target()
}

impl FirstLookApp {
    /// Open the "Save into file" dialog for derived variable `path`.
    pub(crate) fn open_save_derived(&mut self, dataset: DatasetId, path: &str) {
        let Some(ds) = self.dataset(dataset) else {
            return;
        };
        let Some(v) = ds.meta.variable(path).cloned() else {
            return;
        };
        let target = match can_save(ds.source.as_ref()) {
            Ok(t) => t,
            Err(e) => {
                self.notify(crate::NoticeKind::Error, e);
                return;
            }
        };
        #[cfg(not(target_arch = "wasm32"))]
        let unwritable = match ds.source.location() {
            firstlook_core::Location::Local(p) => firstlook_core::save::check_writable(p)
                .err()
                .map(|e| e.to_string()),
            // The agent checks when saving.
            firstlook_core::Location::Remote { .. } => None,
        };
        #[cfg(target_arch = "wasm32")]
        let unwritable = None;
        self.save_dialog = Some(SaveDialog {
            dataset,
            var: path.to_string(),
            var_name: v.name.clone(),
            group: firstlook_core::model::parent_path(path),
            name: v.name.clone(),
            target,
            unwritable,
            bytes: firstlook_core::save::estimated_bytes(&v),
        });
    }

    /// Why `name` cannot be used, if it cannot (checked as it is typed;
    /// the save checks the rest).
    fn save_name_problem(&self, d: &SaveDialog) -> Option<String> {
        if let Err(e) = firstlook_core::save::valid_name(&d.name) {
            return Some(e);
        }
        let meta = &self.dataset(d.dataset)?.meta;
        let path = firstlook_core::model::join_path(&d.group, &d.name);
        match meta.variable(&path) {
            Some(_) if path == d.var => None,
            Some(v) if v.attr_str(firstlook_core::analysis::DERIVED_ATTR).is_some() => {
                Some(format!(
                    "{} is another derived variable: choose another name",
                    d.name
                ))
            }
            // Left by a save that stopped: saving again completes it.
            Some(v) if v.attr_str(firstlook_core::save::INCOMPLETE_ATTR).is_some() => None,
            Some(_) => Some(format!("The file already has a variable {}", d.name)),
            None => None,
        }
    }

    /// Start saving what the dialog describes.
    #[cfg(not(target_arch = "wasm32"))]
    fn start_save(&mut self, d: &SaveDialog) {
        let Some(ds) = self.dataset(d.dataset) else {
            return;
        };
        let src = ds.source.clone();
        let cancel = firstlook_core::CancelToken::new();
        let progress = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0f32.to_bits()));
        let (tx, rx) = std::sync::mpsc::channel();
        let (var, name) = (d.var.clone(), d.name.clone());
        let (c, p) = (cancel.clone(), progress.clone());
        // Its own thread: it may take minutes, and the I/O pool stays free.
        let spawned = std::thread::Builder::new()
            .name("firstlook-save".into())
            .spawn(move || {
                let r = src
                    .save_derived(&var, &name, &c, &|f| {
                        p.store(f.to_bits(), std::sync::atomic::Ordering::Relaxed)
                    })
                    .map_err(|e| match e {
                        firstlook_core::Error::Cancelled => {
                            "Saving was cancelled; the file was not changed".to_string()
                        }
                        e => e.to_string(),
                    });
                let _ = tx.send(r);
            });
        if let Err(e) = spawned {
            self.notify(crate::NoticeKind::Error, format!("Could not save: {e}"));
            return;
        }
        self.save_job = Some(SaveJob {
            dataset: d.dataset,
            name: d.name.clone(),
            file: d.target.file.clone(),
            cancel,
            progress,
            rx,
        });
    }

    /// A save finished: show the stored variable and follow renames.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn poll_save(&mut self) {
        let Some(job) = &self.save_job else { return };
        let result = match job.rx.try_recv() {
            Ok(r) => r,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Err("the save stopped unexpectedly".to_string())
            }
        };
        let Some(job) = self.save_job.take() else {
            return;
        };
        self.on_saved(job.dataset, &job.name, &job.file, result);
    }

    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(crate) fn on_saved(
        &mut self,
        dataset: DatasetId,
        name: &str,
        file: &str,
        result: Result<SavedVar, String>,
    ) {
        // Metadata changes even after a failed write (an incomplete
        // variable may now be in the file).
        self.refresh_meta(dataset);
        let saved = match result {
            Ok(s) => s,
            Err(e) => {
                self.notify(crate::NoticeKind::Error, e);
                return;
            }
        };
        let Some(ds) = self.dataset(dataset) else {
            return;
        };
        let uid = ds.source.uid();
        let loc = crate::view::location_key(ds.source.location());
        // A derived variable renamed so the stored one could take its name:
        // panes, history and the selection follow it, and tiles cached
        // under the old path go (it is the file's now).
        let old: Vec<String> = saved.renamed.iter().map(|(o, _)| o.clone()).collect();
        if !old.is_empty() {
            self.store.drop_vars(uid, &old);
            for (o, n) in &saved.renamed {
                self.rename_in_history(&loc, o, n);
            }
            let renamed = saved.renamed.clone();
            self.rebuild_panes_of(dataset, &old, &|p: &str| {
                renamed
                    .iter()
                    .find(|(o, _)| o == p)
                    .map(|(_, n)| n.clone())
                    .unwrap_or_else(|| p.to_string())
            });
            if let Some((d, p)) = &mut self.selected
                && *d == dataset
                && let Some((_, n)) = saved.renamed.iter().find(|(o, _)| o == p)
            {
                *p = n.clone();
            }
        }
        let file_name = file.rsplit(['/', '\\']).next().unwrap_or(file);
        let mut msg = format!("Saved {name} into {file_name}");
        let added: Vec<&str> = saved.dims.iter().map(|(d, _)| d.as_str()).collect();
        if !added.is_empty() {
            msg.push_str(&format!(
                ", with the new dimension{} {}",
                if added.len() == 1 { "" } else { "s" },
                added.join(", ")
            ));
        }
        if !saved.dropped.is_empty() {
            msg.push_str(&format!(
                " (without its length-1 {})",
                saved.dropped.join(", ")
            ));
        }
        if let Some((_, n)) = saved.renamed.first() {
            msg.push_str(&format!(
                ". The derived variable is now {}",
                n.rsplit('/').next().unwrap_or(n)
            ));
        }
        self.notify(crate::NoticeKind::Info, msg);
    }
}

/// Draw the dialog and the progress window.
pub(crate) fn show(app: &mut FirstLookApp, ctx: &egui::Context) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        app.poll_save();
        progress(app, ctx);
    }
    let Some(mut d) = app.save_dialog.take() else {
        return;
    };
    let problem = d.unwritable.clone().or_else(|| app.save_name_problem(&d));
    let completing = app.dataset(d.dataset).is_some_and(|ds| {
        ds.meta
            .variable(&firstlook_core::model::join_path(&d.group, &d.name))
            .is_some_and(|v| v.attr_str(firstlook_core::save::INCOMPLETE_ATTR).is_some())
    });
    #[cfg(not(target_arch = "wasm32"))]
    let busy = app.save_job.is_some();
    #[cfg(target_arch = "wasm32")]
    let busy = true;
    let mut open = true;
    let mut go = false;
    let mut cancel = false;
    egui::Window::new("Save into file")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(460.0)
        .anchor(egui::Align2::CENTER_TOP, [0.0, 60.0])
        .show(ctx, |ui| {
            ui.label(format!(
                "Compute all of {} and add it to its file as a stored variable.",
                d.var_name
            ));
            ui.add_space(4.0);
            egui::Grid::new("save_derived_grid")
                .num_columns(2)
                .spacing([10.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Name");
                    ui.add(egui::TextEdit::singleline(&mut d.name).desired_width(260.0))
                        .on_hover_text("The variable's name in the file");
                    ui.end_row();
                    ui.label("File");
                    ui.add(egui::Label::new(RichText::new(&d.target.file).monospace()).wrap())
                        .on_hover_text("Where it is added (this file is changed)");
                    ui.end_row();
                    ui.label("Size");
                    ui.label(format!(
                        "about {} uncompressed (32-bit floats), computed in pieces",
                        crate::ui::widgets::bytes(d.bytes)
                    ));
                    ui.end_row();
                });
            ui.add_space(6.0);
            ui.label(
                RichText::new(
                    "This changes the original file. Make a backup first if it matters. Other programs that have the file open (another FirstLook, Python, ncview) may fail or read wrong values while it is written: close them first.",
                )
                .color(WARN),
            );
            if d.target.classic {
                ui.label(
                    RichText::new(
                        "This is a NetCDF-3 file: adding a variable can rewrite the whole file, which takes long for a big one.",
                    )
                    .color(WARN),
                );
            }
            if d.name == d.var_name {
                ui.label(
                    RichText::new(format!(
                        "The derived variable keeps its definition, renamed {}_derived.",
                        d.var_name
                    ))
                    .weak(),
                );
            }
            if completing {
                ui.label(
                    RichText::new(format!(
                        "The file has a {} left incomplete by a save that stopped: saving writes all its values.",
                        d.name
                    ))
                    .color(WARN),
                );
            }
            ui.label(
                RichText::new(
                    "If saving stops part-way, the file keeps the variable, marked firstlook_incomplete; saving again under its name completes it (NetCDF cannot delete variables).",
                )
                .weak()
                .small(),
            );
            if let Some(p) = &problem {
                ui.colored_label(BAD, p);
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let ok = ui
                    .add_enabled(problem.is_none() && !busy, egui::Button::new("Save"))
                    .on_disabled_hover_text(if busy {
                        "Another save is running".to_string()
                    } else {
                        problem.clone().unwrap_or_default()
                    });
                go = ok.clicked();
                cancel = ui.button("Cancel").clicked();
            });
        });
    if go {
        #[cfg(not(target_arch = "wasm32"))]
        app.start_save(&d);
        return;
    }
    if open && !cancel {
        app.save_dialog = Some(d);
    }
}

/// While saving: how far it is, and Cancel.
#[cfg(not(target_arch = "wasm32"))]
fn progress(app: &mut FirstLookApp, ctx: &egui::Context) {
    let Some(job) = &app.save_job else { return };
    if app.exporting {
        return;
    }
    let f = f32::from_bits(job.progress.load(std::sync::atomic::Ordering::Relaxed));
    egui::Window::new("Saving into file")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::LEFT_BOTTOM, [16.0, -48.0])
        .show(ctx, |ui| {
            let file = job.file.rsplit(['/', '\\']).next().unwrap_or(&job.file);
            ui.label(format!(
                "{} {} into {file}",
                if f < firstlook_core::save::COMPUTE_SHARE {
                    "Computing"
                } else {
                    "Writing"
                },
                job.name
            ));
            ui.add(
                egui::ProgressBar::new(f)
                    .desired_width(240.0)
                    .show_percentage(),
            );
            if job.cancel.is_cancelled() {
                ui.label(RichText::new("Stopping…").weak());
            } else if ui
                .button("Cancel")
                .on_hover_text("Stop. Before writing starts, the file is left as it was")
                .clicked()
            {
                job.cancel.cancel();
            }
        });
    ctx.request_repaint_after(std::time::Duration::from_millis(100));
}
