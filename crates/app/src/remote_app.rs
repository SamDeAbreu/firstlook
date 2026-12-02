//! The app's remote-mode actions: connect, reconnect, browse, open.

use crate::remote::{self, ConnState, RemoteProfile, parse_ssh_url};
use crate::ui::remote_ui::Browser;
use crate::{FirstLookApp, Msg, NoticeKind};
use std::path::PathBuf;
use web_time::Instant;

impl FirstLookApp {
    /// Connect with a profile (from the dialog, Recent, or an ssh:// URL).
    pub(crate) fn connect_remote(&mut self, profile: RemoteProfile) {
        // Remember it (most recent first).
        self.settings
            .remote_profiles
            .retain(|p| p.target != profile.target);
        self.settings.remote_profiles.insert(0, profile.clone());
        self.settings.remote_profiles.truncate(8);
        self.connect_form = profile.clone();
        if let Some(old) = self
            .remotes
            .iter()
            .find(|c| c.profile.target == profile.target)
            .cloned()
        {
            old.close();
            self.remotes.retain(|c| c.id != old.id);
            // Keep the host so open remote datasets reattach.
            let id = self.next_conn;
            self.next_conn += 1;
            let c = remote::connect(id, profile, self.egui_ctx.clone(), Some(old.host.clone()));
            c.queued.lock().extend(old.queued.lock().drain(..));
            self.remotes.push(c);
            return;
        }
        let id = self.next_conn;
        self.next_conn += 1;
        self.remotes
            .push(remote::connect(id, profile, self.egui_ctx.clone(), None));
    }

    pub(crate) fn reconnect(&mut self, id: u64) {
        if let Some(c) = self.remotes.iter().find(|c| c.id == id) {
            let p = c.profile.clone();
            self.connect_remote(p);
        }
    }

    pub(crate) fn disconnect(&mut self, id: u64) {
        if let Some(c) = self.remotes.iter().find(|c| c.id == id).cloned() {
            c.close();
            let target = c.profile.target.clone();
            let ids: Vec<u64> = self
                .datasets
                .iter()
                .filter(|d| matches!(d.source.location(), firstlook_core::Location::Remote { host, .. } if *host == target))
                .map(|d| d.id)
                .collect();
            for d in ids {
                self.close_dataset(d);
            }
        }
        self.remotes.retain(|c| c.id != id);
        if self.browser.as_ref().is_some_and(|b| b.conn == id) {
            self.browser = None;
        }
    }

    pub(crate) fn open_browser(&mut self, id: u64) {
        let start = self
            .browser
            .as_ref()
            .filter(|b| b.conn == id)
            .map(|b| b.path.clone())
            .unwrap_or_default();
        self.browser = Some(Browser {
            conn: id,
            path: start.clone(),
            input: start.clone(),
            entries: vec![],
            loading: true,
            error: None,
            only_data: false,
        });
        self.list_remote_dir(id, start);
    }

    pub(crate) fn list_remote_dir(&mut self, id: u64, path: String) {
        let Some(c) = self.remotes.iter().find(|c| c.id == id).cloned() else {
            return;
        };
        if let Some(b) = &mut self.browser {
            b.loading = true;
            b.error = None;
        }
        self.jobs.spawn(move || {
            Some(Msg::Dir {
                conn: id,
                result: c.host.list_dir(&path).map_err(|e| e.to_string()),
            })
        });
    }

    pub(crate) fn on_dir(
        &mut self,
        conn: u64,
        result: Result<(String, Vec<firstlook_protocol::DirEntry>), String>,
    ) {
        let Some(b) = &mut self.browser else { return };
        if b.conn != conn {
            return;
        }
        b.loading = false;
        match result {
            Ok((path, entries)) => {
                b.input = path.clone();
                b.path = path;
                b.entries = entries;
                b.error = None;
            }
            Err(e) => b.error = Some(e),
        }
    }

    /// Open a file on a connected remote machine.
    pub(crate) fn open_remote(&mut self, id: u64, path: String) {
        let Some(c) = self.remotes.iter().find(|c| c.id == id).cloned() else {
            return;
        };
        let url = PathBuf::from(format!(
            "ssh://{}{}",
            c.profile.target,
            if path.starts_with('/') {
                path.clone()
            } else {
                format!("/{path}")
            }
        ));
        if self.opening.contains(&url) {
            return;
        }
        if self.datasets.iter().any(|d| matches!(d.source.location(), firstlook_core::Location::Remote { host, path: p } if *host == c.profile.target && *p == path)) {
            return;
        }
        self.opening.push(url.clone());
        self.jobs.spawn(move || {
            let t0 = Instant::now();
            let result = c
                .host
                .open(&path)
                .map(|s| {
                    (
                        s as firstlook_core::SharedSource,
                        t0.elapsed().as_secs_f64() * 1000.0,
                    )
                })
                .map_err(|e| e.to_string());
            Some(Msg::Opened { path: url, result })
        });
    }

    /// `ssh://host/path`: open on an existing connection, or connect first.
    pub(crate) fn open_ssh_url(&mut self, url: &str) {
        let Some((target, path)) = parse_ssh_url(url) else {
            self.notify(NoticeKind::Error, format!("Not an ssh:// URL: {url}"));
            return;
        };
        if let Some(c) = self
            .remotes
            .iter()
            .find(|c| c.profile.target == target)
            .cloned()
        {
            if matches!(c.state(), ConnState::Connected) {
                self.open_remote(c.id, path);
            } else {
                c.queued.lock().push(path);
            }
            return;
        }
        let known = self
            .settings
            .remote_profiles
            .iter()
            .any(|p| p.target == target);
        let profile = crate::ui::remote_ui::profile_for(self, &target);
        if known {
            // Used before: connect straight away with the same settings.
            self.connect_remote(profile);
            if let Some(c) = self.remotes.last() {
                c.queued.lock().push(path);
            }
        } else {
            // First time: let the user check the Slurm settings first.
            self.connect_form = profile;
            self.pending_remote_open = Some((target, path));
            self.show_connect = true;
        }
    }

    /// Each frame: open files queued for connections that just came up.
    pub(crate) fn remote_tick(&mut self) {
        // A connection that came back: read again what failed while it was
        // down (and clear the "agent closed connection" messages).
        let up: std::collections::HashSet<u64> = self
            .remotes
            .iter()
            .filter(|c| matches!(c.state(), ConnState::Connected))
            .map(|c| c.id)
            .collect();
        let back = up
            .iter()
            .any(|id| !self.connected.contains(id) && self.browsed.contains(id));
        self.connected = up;
        if back {
            self.retry_failed_reads();
        }
        if let Some((target, path)) = self.pending_remote_open.clone()
            && let Some(c) = self.remotes.iter().find(|c| c.profile.target == target)
        {
            c.queued.lock().push(path);
            self.pending_remote_open = None;
        }
        let ready: Vec<(u64, Vec<String>)> = self
            .remotes
            .iter()
            .filter(|c| matches!(c.state(), ConnState::Connected))
            .map(|c| (c.id, c.queued.lock().drain(..).collect()))
            .filter(|(_, v): &(u64, Vec<String>)| !v.is_empty())
            .collect();
        for (id, paths) in ready {
            for p in paths {
                self.open_remote(id, p);
            }
        }
        // Open the browser the first time a connection comes up with nothing to open.
        let fresh: Vec<u64> = self
            .remotes
            .iter()
            .filter(|c| matches!(c.state(), ConnState::Connected) && !self.browsed.contains(&c.id))
            .map(|c| c.id)
            .collect();
        for id in fresh {
            self.browsed.push(id);
            let has_files = self.datasets.iter().any(|d| d.source.is_remote());
            if self.browser.is_none() && !has_files {
                self.open_browser(id);
            }
        }
        if self.remotes.iter().any(|c| {
            !matches!(
                c.state(),
                ConnState::Connected | ConnState::Closed | ConnState::Failed(_)
            )
        }) {
            self.egui_ctx
                .request_repaint_after(std::time::Duration::from_millis(250));
        }
    }
}
