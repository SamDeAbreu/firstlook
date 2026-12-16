//! "Save to new file…": a derived variable computed in full and written,
//! with its coordinates, to a new NetCDF file (see `firstlook_core::save`;
//! the data file is never changed), with a dialog, a progress window and
//! Cancel. Local datasets save here, remote ones on their machine through
//! the agent. Not in the browser.

use crate::FirstLookApp;
use crate::state::DatasetId;
use egui::{Color32, RichText};
use firstlook_core::save::SaveTarget;
#[cfg(not(target_arch = "wasm32"))]
use firstlook_core::save::SavedFile;

const WARN: Color32 = Color32::from_rgb(0xE6, 0xB4, 0x50);
const BAD: Color32 = Color32::from_rgb(0xE0, 0x6C, 0x6C);

/// The dialog asking for a name and a file before saving.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) struct SaveDialog {
    dataset: DatasetId,
    /// The derived variable.
    var: String,
    var_name: String,
    /// Its name in the new file.
    name: String,
    /// The new file (a path on the machine holding the data).
    dest: String,
    /// Whether `dest` was typed (else it follows the name).
    dest_edited: bool,
    /// Replace a file already at `dest`.
    replace: bool,
    /// Open the new file once saved.
    open_after: bool,
    target: SaveTarget,
    /// `ssh://host` for remote datasets.
    remote: Option<String>,
    bytes: u64,
}

/// A save in progress.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct SaveJob {
    name: String,
    file: String,
    remote: Option<String>,
    open_after: bool,
    cancel: firstlook_core::CancelToken,
    progress: std::sync::Arc<std::sync::atomic::AtomicU32>,
    rx: std::sync::mpsc::Receiver<Result<SavedFile, String>>,
}

/// Whether derived variables of this dataset can be saved (the menu item
/// is disabled with the reason otherwise).
pub(crate) fn can_save(source: &dyn firstlook_core::DataSource) -> Result<SaveTarget, String> {
    if cfg!(target_arch = "wasm32") {
        return Err("Saving files is only available in the desktop app".into());
    }
    source.save_target()
}

/// The last part of a path.
fn file_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

impl FirstLookApp {
    /// Open the "Save to new file" dialog for derived variable `path`.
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
        let remote = match ds.source.location() {
            firstlook_core::Location::Remote { host, .. } => Some(format!("ssh://{host}")),
            firstlook_core::Location::Local(_) => None,
        };
        self.save_dialog = Some(SaveDialog {
            dataset,
            var: path.to_string(),
            var_name: v.name.clone(),
            name: v.name.clone(),
            dest: target.default_dest(&v.name),
            dest_edited: false,
            replace: false,
            open_after: false,
            target,
            remote,
            bytes: firstlook_core::save::estimated_bytes(&v),
        });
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
        let (var, name, dest, replace) = (d.var.clone(), d.name.clone(), d.dest.clone(), d.replace);
        let (c, p) = (cancel.clone(), progress.clone());
        // Its own thread: it may take minutes, and the I/O pool stays free.
        let spawned = std::thread::Builder::new()
            .name("firstlook-save".into())
            .spawn(move || {
                let r = src
                    .save_derived(&var, &name, &dest, replace, &c, &|f| {
                        p.store(f.to_bits(), std::sync::atomic::Ordering::Relaxed)
                    })
                    .map_err(|e| match e {
                        firstlook_core::Error::Cancelled => {
                            "Saving was cancelled: no file was written".to_string()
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
            name: d.name.clone(),
            file: d.dest.clone(),
            remote: d.remote.clone(),
            open_after: d.open_after,
            cancel,
            progress,
            rx,
        });
    }

    /// A save finished: say so, and open the file if asked.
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
        let saved = match result {
            Ok(s) => s,
            Err(e) => {
                self.notify(crate::NoticeKind::Error, e);
                return;
            }
        };
        let mut msg = format!(
            "Saved {} to {}{}",
            job.name,
            saved.file,
            if saved.replaced {
                " (replacing the file there)"
            } else {
                ""
            }
        );
        if !saved.with.is_empty() {
            msg.push_str(&format!(", with {}", saved.with.join(", ")));
        }
        self.notify(crate::NoticeKind::Info, msg);
        if job.open_after {
            let path = match &job.remote {
                Some(host) => format!("{host}{}", saved.file),
                None => saved.file.clone(),
            };
            self.open_path(std::path::PathBuf::from(path));
        }
    }
}

/// Why the dialog cannot save yet, if it cannot (the save checks the rest).
fn problem(d: &SaveDialog) -> Option<String> {
    if let Err(e) = firstlook_core::save::valid_name(&d.name) {
        return Some(e);
    }
    let dest = d.dest.trim();
    if dest.is_empty() {
        return Some("Give the new file's path".into());
    }
    let absolute =
        dest.starts_with('/') || (d.remote.is_none() && std::path::Path::new(dest).is_absolute());
    if !absolute {
        return Some("Give the full path of the new file".into());
    }
    if d.remote.is_none() {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let p = std::path::Path::new(dest);
            if !p.parent().is_some_and(|f| f.is_dir()) {
                return Some("That folder does not exist".into());
            }
            if p.is_dir() {
                return Some("That is a folder: give a file name".into());
            }
            if firstlook_core::backends::netcdf::is_open(p) {
                return Some(
                    "That file is open in FirstLook: it is never replaced. Choose another".into(),
                );
            }
            if p.exists() && !d.replace {
                return Some("A file of that name exists: choose another, or replace it".into());
            }
        }
    }
    None
}

/// Whether a local file exists at the dialog's path (remote: unknown).
fn exists(d: &SaveDialog) -> bool {
    #[cfg(not(target_arch = "wasm32"))]
    if d.remote.is_none() {
        return std::path::Path::new(d.dest.trim()).is_file();
    }
    let _ = d;
    false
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
    #[cfg(not(target_arch = "wasm32"))]
    let busy = app.save_job.is_some();
    #[cfg(target_arch = "wasm32")]
    let busy = true;
    let mut open = true;
    let mut go = false;
    let mut cancel = false;
    egui::Window::new("Save to new file")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(500.0)
        .anchor(egui::Align2::CENTER_TOP, [0.0, 60.0])
        .show(ctx, |ui| {
            ui.label(format!(
                "Compute all of {} and write it, with its coordinates, to a new NetCDF file. The data file is not changed.",
                d.var_name
            ));
            ui.add_space(4.0);
            egui::Grid::new("save_derived_grid")
                .num_columns(2)
                .spacing([10.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Name");
                    let r = ui
                        .add(egui::TextEdit::singleline(&mut d.name).desired_width(320.0))
                        .on_hover_text("The variable's name in the new file");
                    if r.changed() && !d.dest_edited {
                        d.dest = d.target.default_dest(d.name.trim());
                    }
                    ui.end_row();
                    ui.label("File");
                    let r = ui
                        .add(
                            egui::TextEdit::singleline(&mut d.dest)
                                .desired_width(320.0)
                                .font(egui::TextStyle::Monospace),
                        )
                        .on_hover_text(match &d.remote {
                            Some(h) => format!("The new file's full path on {h}"),
                            None => "The new file's full path".to_string(),
                        });
                    if r.changed() {
                        d.dest_edited = true;
                    }
                    ui.end_row();
                    ui.label("Size");
                    ui.label(format!(
                        "about {} uncompressed (32-bit floats), computed in pieces",
                        crate::ui::widgets::bytes(d.bytes)
                    ));
                    ui.end_row();
                });
            ui.add_space(4.0);
            let there = exists(&d);
            if d.remote.is_some() || there {
                ui.checkbox(&mut d.replace, "Replace the file if one has that name")
                    .on_hover_text(
                        "The old file is replaced only once the new one is complete. A file open in FirstLook is never replaced",
                    );
                if there && d.replace {
                    ui.label(
                        RichText::new(format!(
                            "{} exists and will be replaced.",
                            file_name(d.dest.trim())
                        ))
                        .color(WARN),
                    );
                }
            }
            ui.checkbox(&mut d.open_after, "Open the new file when saved");
            ui.label(
                RichText::new(
                    "It is written under a temporary name and named only once complete: if saving stops, nothing is left under that name.",
                )
                .weak()
                .small(),
            );
            let problem = problem(&d);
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
        d.name = d.name.trim().to_string();
        d.dest = d.dest.trim().to_string();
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
    egui::Window::new("Saving to new file")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::LEFT_BOTTOM, [16.0, -48.0])
        .show(ctx, |ui| {
            ui.label(format!("Saving {} to {}", job.name, file_name(&job.file)));
            ui.add(
                egui::ProgressBar::new(f)
                    .desired_width(240.0)
                    .show_percentage(),
            );
            if job.cancel.is_cancelled() {
                ui.label(RichText::new("Stopping…").weak());
            } else if ui
                .button("Cancel")
                .on_hover_text("Stop: no file is written")
                .clicked()
            {
                job.cancel.cancel();
            }
        });
    ctx.request_repaint_after(std::time::Duration::from_millis(100));
}
