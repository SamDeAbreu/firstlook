//! FirstLook's own file browser, for when the system's file dialog cannot
//! open: on Linux it needs a desktop portal (over D-Bus) or `zenity`, which
//! login and compute nodes reached over X forwarding often lack. Without
//! this, a Save or Open click would do nothing at all.

use crate::{FirstLookApp, NoticeKind, SaveKind};
use egui::RichText;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// A system dialog that returns sooner than this without a path did not
/// open (no one cancels that fast).
pub const TOO_QUICK: Duration = Duration::from_millis(300);

/// What the browser picks.
pub enum BrowseFor {
    /// Files to open.
    Open,
    /// A folder whose files open as one dataset.
    Folder,
    /// Where to save; `filters` are (label, extensions).
    Save {
        kind: SaveKind,
        filters: Vec<(String, Vec<String>)>,
    },
}

/// A request for the browser, from a dialog thread or the app.
pub struct Request {
    pub what: BrowseFor,
    pub title: String,
    /// The file name to start with (saving).
    pub name: String,
    /// Why the browser is shown instead of the system dialog.
    pub why: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub name: String,
    pub dir: bool,
    pub size: u64,
}

pub struct FileBrowser {
    what: BrowseFor,
    title: String,
    why: String,
    dir: PathBuf,
    dir_text: String,
    name: String,
    entries: Vec<Entry>,
    /// Which of the open filters applies (index; the last is all files).
    filter: usize,
    error: Option<String>,
    /// The file to save to exists: asked to replace it.
    replace: Option<PathBuf>,
}

/// Open-file filters: (label, extensions); empty extensions match all.
fn open_filters() -> Vec<(String, Vec<String>)> {
    let exts = |e: &[&str]| e.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    vec![
        (
            "NetCDF / HDF5".into(),
            exts(firstlook_core::open::EXTENSIONS),
        ),
        (
            "FirstLook view".into(),
            vec![crate::view::FILE_EXTENSION.to_string()],
        ),
        (
            "FirstLook figure".into(),
            vec![crate::figure::file::FIGURE_EXTENSION.to_string()],
        ),
        ("All files".into(), vec![]),
    ]
}

/// Whether the system file dialog can open here. On Linux (and other
/// non-Apple Unix) it needs a D-Bus session for the desktop portal, or
/// `zenity`. `FIRSTLOOK_FILE_DIALOG=builtin` always uses FirstLook's own.
pub fn system_dialog_available() -> bool {
    if std::env::var("FIRSTLOOK_FILE_DIALOG").as_deref() == Ok("builtin") {
        return false;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let bus = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok();
        let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
        let path = std::env::var_os("PATH").unwrap_or_default();
        let zenity = std::env::split_paths(&path).any(|d| d.join("zenity").is_file());
        zenity || session_bus(bus.as_deref(), runtime.as_deref())
    }
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    true
}

/// Whether a D-Bus session bus is reachable, from its address (or the
/// default socket in the runtime directory).
pub fn session_bus(address: Option<&str>, runtime_dir: Option<&Path>) -> bool {
    match address {
        Some(a) => a.split(';').any(|part| {
            match part.strip_prefix("unix:path=") {
                Some(p) => Path::new(p.split(',').next().unwrap_or(p)).exists(),
                // Abstract sockets, TCP and others cannot be checked here.
                None => !part.trim().is_empty(),
            }
        }),
        None => runtime_dir.is_some_and(|d| d.join("bus").exists()),
    }
}

/// The entries of `dir`: folders, then files matching `exts` (any when
/// empty), each sorted by name; hidden ones left out.
pub fn list(dir: &Path, exts: &[String]) -> std::io::Result<Vec<Entry>> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir)? {
        let Ok(e) = e else { continue };
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        // Follow links: a link to a folder is a folder.
        let Ok(md) = std::fs::metadata(e.path()) else {
            continue;
        };
        let dir = md.is_dir();
        if !dir && !matches_ext(&name, exts) {
            continue;
        }
        out.push(Entry {
            name,
            dir,
            size: if dir { 0 } else { md.len() },
        });
    }
    out.sort_by(|a, b| {
        b.dir
            .cmp(&a.dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(out)
}

fn matches_ext(name: &str, exts: &[String]) -> bool {
    exts.is_empty()
        || exts.iter().any(|x| x == "*")
        || Path::new(name)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| exts.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

fn size_text(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut x = n as f64;
    let mut u = 0;
    while x >= 1000.0 && u < UNITS.len() - 1 {
        x /= 1000.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else {
        format!("{x:.1} {}", UNITS[u])
    }
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

impl FileBrowser {
    pub fn new(req: Request, start: Option<PathBuf>) -> FileBrowser {
        let dir = start
            .filter(|d| d.is_dir())
            .or_else(|| std::env::current_dir().ok())
            .or_else(home)
            .unwrap_or_else(|| PathBuf::from("/"));
        let mut b = FileBrowser {
            what: req.what,
            title: req.title,
            why: req.why,
            dir_text: String::new(),
            dir: PathBuf::new(),
            name: req.name,
            entries: vec![],
            filter: 0,
            error: None,
            replace: None,
        };
        b.go(dir);
        b
    }

    fn filters(&self) -> Vec<(String, Vec<String>)> {
        match &self.what {
            BrowseFor::Open => open_filters(),
            BrowseFor::Folder => vec![("Folders".into(), vec!["\u{0}".into()])],
            BrowseFor::Save { filters, .. } => {
                let mut f = filters.clone();
                f.push(("All files".into(), vec![]));
                f
            }
        }
    }

    fn exts(&self) -> Vec<String> {
        self.filters()
            .get(self.filter)
            .map(|f| f.1.clone())
            .unwrap_or_default()
    }

    /// Show the folder `dir`.
    fn go(&mut self, dir: PathBuf) {
        let dir = dir.canonicalize().unwrap_or(dir);
        match list(&dir, &self.exts()) {
            Ok(entries) => {
                self.entries = entries;
                self.dir_text = dir.display().to_string();
                self.dir = dir;
                self.error = None;
                self.replace = None;
            }
            Err(e) => {
                self.error = Some(format!("{}: {e}", dir.display()));
                self.dir_text = self.dir.display().to_string();
            }
        }
    }

    fn refresh(&mut self) {
        self.go(self.dir.clone());
    }
}

/// Draw the browser (when open); act on its choice.
pub fn show(app: &mut FirstLookApp, ctx: &egui::Context) {
    let Some(b) = &mut app.file_browser else {
        return;
    };
    let mut open = true;
    let mut done: Option<PathBuf> = None;
    let mut cancel = false;
    let saving = matches!(b.what, BrowseFor::Save { .. });
    let folder = matches!(b.what, BrowseFor::Folder);
    egui::Window::new(&b.title)
        .id(egui::Id::unique("firstlook_file_browser"))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .default_size([620.0, 460.0])
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            if !b.why.is_empty() {
                ui.label(RichText::new(&b.why).weak().small());
                ui.add_space(4.0);
            }
            // Where: up, home, and the folder as text (Enter goes there).
            ui.horizontal(|ui| {
                if ui.button("Up").on_hover_text("The folder above").clicked()
                    && let Some(p) = b.dir.parent()
                {
                    let p = p.to_path_buf();
                    b.go(p);
                }
                if ui.button("Home").clicked()
                    && let Some(h) = home()
                {
                    b.go(h);
                }
                let r = ui.add(
                    egui::TextEdit::singleline(&mut b.dir_text)
                        .desired_width(f32::INFINITY)
                        .hint_text("/path/to/folder"),
                );
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    let p = PathBuf::from(b.dir_text.trim());
                    if p.is_file() && !folder {
                        b.name = p
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default();
                        if let Some(parent) = p.parent() {
                            b.go(parent.to_path_buf());
                        }
                        if !saving {
                            done = Some(p);
                        }
                    } else {
                        b.go(p);
                    }
                }
            });
            let filters = b.filters();
            if !folder && filters.len() > 1 {
                ui.horizontal(|ui| {
                    ui.label("Show");
                    let before = b.filter;
                    egui::ComboBox::from_id_salt("fb_filter")
                        .selected_text(filters[b.filter.min(filters.len() - 1)].0.clone())
                        .show_ui(ui, |ui| {
                            for (i, (label, exts)) in filters.iter().enumerate() {
                                let text = if exts.is_empty() {
                                    label.clone()
                                } else {
                                    format!("{label} (.{})", exts.join(", ."))
                                };
                                ui.selectable_value(&mut b.filter, i, text);
                            }
                        });
                    if b.filter != before {
                        b.refresh();
                    }
                });
            }
            ui.separator();
            let list_h = (ui.available_height() - if saving { 90.0 } else { 60.0 }).max(120.0);
            let mut go_to: Option<PathBuf> = None;
            egui::ScrollArea::vertical()
                .max_height(list_h)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if b.entries.is_empty() {
                        ui.label(RichText::new("Nothing to show here").weak());
                    }
                    for e in &b.entries {
                        let selected = !e.dir && e.name == b.name;
                        let label = if e.dir {
                            RichText::new(format!("{}/", e.name)).strong()
                        } else {
                            RichText::new(&e.name)
                        };
                        let r = ui
                            .horizontal(|ui| {
                                let r =
                                    ui.add(egui::Button::selectable(selected, label).truncate());
                                if !e.dir {
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.label(
                                                RichText::new(size_text(e.size)).weak().small(),
                                            )
                                        },
                                    );
                                }
                                r
                            })
                            .inner;
                        let path = b.dir.join(&e.name);
                        if e.dir {
                            if r.clicked() {
                                go_to = Some(path);
                            }
                        } else {
                            if r.clicked() {
                                b.name = e.name.clone();
                                b.replace = None;
                            }
                            if r.double_clicked() && !saving {
                                done = Some(path);
                            }
                        }
                    }
                });
            if let Some(p) = go_to {
                b.go(p);
            }
            ui.separator();
            if saving {
                ui.horizontal(|ui| {
                    ui.label("File name");
                    let r = ui.add(egui::TextEdit::singleline(&mut b.name).desired_width(320.0));
                    if r.changed() {
                        b.replace = None;
                    }
                });
            }
            if let Some(e) = &b.error {
                ui.colored_label(ui.visuals().error_fg_color, RichText::new(e).small());
            }
            if let Some(p) = &b.replace {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    format!(
                        "{} exists. Press Save again to replace it.",
                        p.file_name()
                            .map(|n| n.to_string_lossy())
                            .unwrap_or_default()
                    ),
                );
            }
            ui.horizontal(|ui| {
                let label = match &b.what {
                    BrowseFor::Open => "Open",
                    BrowseFor::Folder => "Open this folder",
                    BrowseFor::Save { .. } => "Save",
                };
                let ready = folder || !b.name.trim().is_empty();
                if ui
                    .add_enabled(ready, egui::Button::new(RichText::new(label).strong()))
                    .clicked()
                {
                    if folder {
                        done = Some(b.dir.clone());
                    } else {
                        let name = b.name.trim();
                        let p = if Path::new(name).is_absolute() {
                            PathBuf::from(name)
                        } else {
                            b.dir.join(name)
                        };
                        if saving {
                            if p.is_dir() {
                                b.go(p);
                                b.name.clear();
                            } else if p.exists() && b.replace.as_ref() != Some(&p) {
                                b.replace = Some(p);
                            } else if p.parent().is_some_and(|d| !d.is_dir()) {
                                b.error = Some(format!(
                                    "No folder {}",
                                    p.parent()
                                        .map(|d| d.display().to_string())
                                        .unwrap_or_default()
                                ));
                            } else {
                                done = Some(p);
                            }
                        } else if p.is_file() {
                            done = Some(p);
                        } else {
                            b.error = Some(format!("No file {}", p.display()));
                        }
                    }
                }
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
            });
        });
    if !open || cancel {
        app.file_browser = None;
        return;
    }
    let Some(path) = done else { return };
    let Some(b) = app.file_browser.take() else {
        return;
    };
    app.last_dir = if path.is_dir() {
        Some(path.clone())
    } else {
        path.parent().map(Path::to_path_buf)
    };
    match b.what {
        BrowseFor::Open | BrowseFor::Folder => app.open_path(path),
        BrowseFor::Save { kind, .. } => app.save_to(kind, path),
    }
}

impl FirstLookApp {
    /// Show FirstLook's file browser for `req`.
    pub(crate) fn browse(&mut self, req: Request) {
        if !req.why.is_empty() {
            log::info!("file browser: {}", req.why);
        }
        self.file_browser = Some(FileBrowser::new(req, self.last_dir.clone()));
    }

    /// A dialog thread found the system dialog did not open.
    pub(crate) fn browse_instead(&mut self, req: Request) {
        if self.file_browser.is_some() {
            self.notify(NoticeKind::Info, req.why);
            return;
        }
        self.browse(req);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_session_bus() {
        let dir = std::env::temp_dir().join(format!("fl-bus-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!session_bus(None, None));
        assert!(!session_bus(None, Some(&dir)));
        let sock = dir.join("bus");
        std::fs::write(&sock, b"").unwrap();
        assert!(session_bus(None, Some(&dir)));
        let addr = format!("unix:path={},guid=abc", sock.display());
        assert!(session_bus(Some(&addr), None));
        assert!(!session_bus(Some("unix:path=/no/such/bus"), Some(&dir)));
        assert!(session_bus(Some("unix:abstract=/tmp/dbus-x"), None));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn lists_folders_first_and_filters_files() {
        let dir = std::env::temp_dir().join(format!("fl-list-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("runs")).unwrap();
        for f in ["b.nc", "A.NC", "notes.txt", ".hidden.nc"] {
            std::fs::write(dir.join(f), b"x").unwrap();
        }
        let nc = vec!["nc".to_string()];
        let names: Vec<String> = list(&dir, &nc)
            .unwrap()
            .into_iter()
            .map(|e| e.name)
            .collect();
        assert_eq!(names, ["runs", "A.NC", "b.nc"]);
        assert_eq!(list(&dir, &[]).unwrap().len(), 4);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sizes_read_well() {
        assert_eq!(size_text(512), "512 B");
        assert_eq!(size_text(1_500_000), "1.5 MB");
    }
}
