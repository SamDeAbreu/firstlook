//! In the browser: the connection to `firstlook serve`, and its files.
//!
//! The page talks to the server it was loaded from, over a WebSocket at
//! `/TOKEN/ws`. Files open as remote datasets (computed on the server, as
//! with the SSH agent), and only the paths the server was started with can
//! be listed or opened.

use crate::{FirstLookApp, Msg, NoticeKind};
use firstlook_protocol::{DirEntry, Request, Response};
use firstlook_remote::RemoteHost;
use firstlook_remote::session::{Connection, Phase};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use web_time::Instant;

#[derive(Debug, Clone, PartialEq)]
pub enum WebStatus {
    Connecting,
    Connected,
    Failed(String),
}

pub struct WebServer {
    pub url: String,
    pub host: Arc<RemoteHost>,
    conn: Option<Connection>,
    pub status: WebStatus,
    /// The served paths (full paths).
    pub roots: Vec<DirEntry>,
    /// The directory being browsed and its entries.
    pub dir: Option<(String, Vec<DirEntry>)>,
    pub loading: bool,
    /// Open served files that are files (not directories) once.
    opened_roots: bool,
}

/// A served file's location, as shown and remembered.
pub fn url_of(host: &str, path: &str) -> PathBuf {
    PathBuf::from(format!("ssh://{host}{path}"))
}

impl WebServer {
    pub fn new(url: String, host_name: String) -> WebServer {
        WebServer {
            url,
            host: RemoteHost::new(host_name),
            conn: None,
            status: WebStatus::Connecting,
            roots: vec![],
            dir: None,
            loading: false,
            opened_roots: false,
        }
    }

    pub fn session(&self) -> Option<Arc<firstlook_remote::Session>> {
        self.host.current().filter(|s| !s.is_closed())
    }
}

impl FirstLookApp {
    /// (Re)connect to the server the page came from.
    pub(crate) fn web_connect(&mut self) {
        let Some(w) = &mut self.web else { return };
        let ctx = self.egui_ctx.clone();
        w.status = WebStatus::Connecting;
        match Connection::open(&w.url, Rc::new(move || ctx.request_repaint())) {
            Ok(c) => w.conn = Some(c),
            Err(e) => w.status = WebStatus::Failed(e.to_string()),
        }
    }

    /// Each frame: follow the handshake and keep the session ticking.
    pub(crate) fn web_tick(&mut self) {
        let Some(w) = &mut self.web else { return };
        if let Some(s) = w.session() {
            s.tick();
        }
        let phase = w.conn.as_ref().map(|c| c.phase());
        let mut back = false;
        match phase {
            Some(Phase::Ready(s)) if w.status != WebStatus::Connected => {
                if !s.is_closed() {
                    w.host.set_session(s);
                    w.status = WebStatus::Connected;
                    back = true;
                    let host = w.host.clone();
                    self.jobs.spawn(move || {
                        let r = host.call(Request::Roots, &firstlook_core::CancelToken::new());
                        Some(Msg::WebRoots(match r {
                            Ok(Response::Roots(r)) => Ok(r),
                            Ok(_) => Err("unexpected reply".into()),
                            Err(e) => Err(e.to_string()),
                        }))
                    });
                }
            }
            Some(Phase::Ready(s)) if s.is_closed() => {
                w.status = WebStatus::Failed(s.close_reason().unwrap_or_default());
            }
            Some(Phase::Failed(e)) if w.status != WebStatus::Failed(e.clone()) => {
                w.status = WebStatus::Failed(e);
            }
            _ => {}
        }
        // Reads that failed while the server was gone are tried again.
        if back {
            self.retry_failed_reads();
        }
    }

    pub(crate) fn on_web_roots(&mut self, r: Result<Vec<DirEntry>, String>) {
        let Some(w) = &mut self.web else { return };
        match r {
            Ok(roots) => {
                let first_dir = roots.iter().find(|e| e.is_dir).map(|e| e.name.clone());
                let files: Vec<String> = roots
                    .iter()
                    .filter(|e| e.data_file)
                    .map(|e| e.name.clone())
                    .collect();
                w.roots = roots;
                let first_time = !w.opened_roots;
                w.opened_roots = true;
                if let Some(d) = first_dir {
                    self.web_list(d);
                }
                // Files given to `firstlook serve` open straight away.
                if first_time {
                    for f in files {
                        self.web_open(f);
                    }
                }
            }
            Err(e) => self.notify(NoticeKind::Error, format!("The server: {e}")),
        }
    }

    pub(crate) fn web_list(&mut self, path: String) {
        let Some(w) = &mut self.web else { return };
        w.loading = true;
        let host = w.host.clone();
        self.jobs
            .spawn(move || Some(Msg::WebDir(host.list_dir(&path).map_err(|e| e.to_string()))));
    }

    pub(crate) fn on_web_dir(&mut self, r: Result<(String, Vec<DirEntry>), String>) {
        let Some(w) = &mut self.web else { return };
        w.loading = false;
        match r {
            Ok(d) => w.dir = Some(d),
            Err(e) => self.notify(NoticeKind::Error, e),
        }
    }

    /// Open a served file.
    pub(crate) fn web_open(&mut self, path: String) {
        let Some(w) = &self.web else { return };
        let url = url_of(&w.host.name, &path);
        if self.opening.contains(&url)
            || self.datasets.iter().any(|d| {
                matches!(d.source.location(), firstlook_core::Location::Remote { path: p, .. } if *p == path)
            })
        {
            return;
        }
        self.opening.push(url.clone());
        let host = w.host.clone();
        self.jobs.spawn(move || {
            let t0 = Instant::now();
            let result = host
                .open(&path)
                .map(|s| {
                    (
                        s as firstlook_core::SharedSource,
                        t0.elapsed().as_secs_f64() * 1000.0,
                    )
                })
                .map_err(|e| e.to_string());
            Some(Msg::Opened {
                path: url.clone(),
                result,
            })
        });
    }
}

/// The Data panel's list of served files.
pub fn files_ui(app: &mut FirstLookApp, ui: &mut egui::Ui) {
    let Some(w) = &app.web else { return };
    let mut list = None;
    let mut open = None;
    let mut reconnect = false;
    egui::CollapsingHeader::new(egui::RichText::new("Files on the server").strong())
        .id_salt("web_files")
        .default_open(true)
        .show(ui, |ui| {
            match &w.status {
                WebStatus::Connecting => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label("Connecting…");
                    });
                    return;
                }
                WebStatus::Failed(e) => {
                    ui.colored_label(ui.visuals().error_fg_color, e);
                    reconnect = ui.button("Reconnect").clicked();
                    return;
                }
                WebStatus::Connected => {}
            }
            let in_root = |p: &str| w.roots.iter().any(|r| r.name == p);
            // The served paths.
            for r in &w.roots {
                let label = if r.is_dir {
                    format!("📁 {}", r.name)
                } else {
                    format!("🗎 {}", r.name)
                };
                let current = w.dir.as_ref().is_some_and(|(d, _)| *d == r.name);
                if ui.selectable_label(current, label).clicked() {
                    if r.is_dir {
                        list = Some(r.name.clone());
                    } else {
                        open = Some(r.name.clone());
                    }
                }
            }
            let Some((dir, entries)) = &w.dir else { return };
            ui.separator();
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(dir).monospace().small());
                if w.loading {
                    ui.spinner();
                }
            });
            egui::ScrollArea::vertical()
                .id_salt("web_dir")
                .max_height(220.0)
                .show(ui, |ui| {
                    if !in_root(dir)
                        && let Some(parent) = dir.rsplit_once('/').map(|(p, _)| p)
                        && ui.selectable_label(false, "⬆ ..").clicked()
                    {
                        list = Some(if parent.is_empty() {
                            "/".into()
                        } else {
                            parent.into()
                        });
                    }
                    for e in entries {
                        let full = format!("{}/{}", dir.trim_end_matches('/'), e.name);
                        if e.is_dir {
                            if ui
                                .selectable_label(false, format!("📁 {}", e.name))
                                .clicked()
                            {
                                list = Some(full);
                            }
                        } else {
                            let text = egui::RichText::new(format!("🗎 {}", e.name));
                            let text = if e.data_file { text } else { text.weak() };
                            let r =
                                ui.add_enabled(e.data_file, egui::Button::selectable(false, text));
                            if r.clicked() {
                                open = Some(full);
                            }
                        }
                    }
                });
        });
    if reconnect {
        app.web_connect();
    }
    if let Some(p) = list {
        app.web_list(p);
    }
    if let Some(p) = open {
        app.web_open(p);
    }
}
