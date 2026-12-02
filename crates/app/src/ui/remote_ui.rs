//! Remote mode UI: connect dialog, SSH prompts (host key, passphrase, Duo),
//! agent install, remote file browser, and connection status.

use crate::icons::{self, Icon};
use crate::remote::{AgentDecision, ConnState, RemoteConn, RemoteProfile};
use crate::{FirstLookApp, NoticeKind};
use egui::{Color32, RichText, Ui};
use firstlook_protocol::DirEntry;
use firstlook_remote::launch::{LaunchMode, SlurmRequest, SlurmStatus};
use firstlook_remote::ssh::client::PromptRequest;
use std::sync::Arc;

/// The remote file browser's state.
pub struct Browser {
    pub conn: u64,
    pub path: String,
    pub input: String,
    pub entries: Vec<DirEntry>,
    pub loading: bool,
    pub error: Option<String>,
    pub only_data: bool,
}

const OK: Color32 = Color32::from_rgb(0x4C, 0xB8, 0x7A);
const WARN: Color32 = Color32::from_rgb(0xE6, 0xB4, 0x50);
const BAD: Color32 = Color32::from_rgb(0xE0, 0x6C, 0x6C);

pub fn state_text(c: &RemoteConn) -> (Color32, String) {
    match c.state() {
        ConnState::Working(m) => (WARN, m),
        ConnState::NeedsAgent { .. } => (
            WARN,
            "FirstLook needs to be installed on the remote machine".into(),
        ),
        ConnState::Uploading(f) => (WARN, format!("Uploading FirstLook… {:.0}%", f * 100.0)),
        ConnState::Slurm(s) => (
            WARN,
            match s {
                SlurmStatus::Starting => "Starting the agent…".into(),
                SlurmStatus::Queued { job, reason } => match reason {
                    Some(r) => format!("Slurm job {job} is waiting for resources ({r})"),
                    None => format!("Slurm job {job} is waiting for resources…"),
                },
                SlurmStatus::Allocated { job } => {
                    format!("Slurm job {job} allocated; starting the agent…")
                }
                SlurmStatus::Failed(m) => m,
            },
        ),
        ConnState::Connected => {
            let s = c.session();
            let rtt = s
                .as_ref()
                .and_then(|s| s.rtt())
                .map(|d| format!(" · {:.0} ms", d.as_secs_f64() * 1000.0))
                .unwrap_or_default();
            let where_ = s
                .as_ref()
                .map(|s| match &s.info.slurm_job {
                    Some(j) => format!("{} (job {j})", s.info.hostname),
                    None => s.info.hostname.clone(),
                })
                .unwrap_or_default();
            (OK, format!("Connected to {where_}{rtt}"))
        }
        ConnState::Reconnecting {
            reason,
            at,
            attempt,
        } => {
            let secs = at
                .saturating_duration_since(std::time::Instant::now())
                .as_secs();
            (
                WARN,
                format!("Connection lost ({reason}); reconnecting in {secs} s (attempt {attempt})"),
            )
        }
        ConnState::Failed(m) => (BAD, m),
        ConnState::Closed => (BAD, "Disconnected".into()),
    }
}

fn dot(ui: &mut Ui, color: Color32) {
    let (r, _) = ui.allocate_exact_size(egui::vec2(10.0, 10.0), egui::Sense::hover());
    ui.painter().circle_filled(r.center(), 4.0, color);
}

/// File → Open remote…: the file browser of a connected machine, or the
/// connect dialog when there is none.
pub fn open_remote(app: &mut FirstLookApp) {
    match app
        .remotes
        .iter()
        .find(|c| matches!(c.state(), ConnState::Connected))
        .map(|c| c.id)
    {
        Some(id) => app.open_browser(id),
        None => app.show_connect = true,
    }
}

/// The connection indicator in the bottom bar; clicking it opens the
/// connections menu (browse, reconnect, disconnect, connect another).
pub fn status(app: &mut FirstLookApp, ui: &mut Ui) {
    let (col, short, long) = match app.remotes.first() {
        None => (
            ui.visuals().weak_text_color(),
            "No remote".to_string(),
            "Not connected to a remote machine. Click to connect.".to_string(),
        ),
        Some(c) => {
            let (col, text) = state_text(c);
            let mut short = match c.state() {
                ConnState::Connected => c
                    .session()
                    .map(|s| {
                        let mut t = c.label();
                        if let Some(j) = &s.info.slurm_job {
                            t.push_str(&format!(" · job {j}"));
                        }
                        if let Some(d) = s.rtt() {
                            t.push_str(&format!(" · {:.0} ms", d.as_secs_f64() * 1000.0));
                        }
                        t
                    })
                    .unwrap_or_else(|| c.label()),
                // What it is doing now (logging in, the Slurm queue,
                // installing, reconnecting), cut to fit the bar.
                _ => {
                    let t = format!("{}: {text}", c.label());
                    if t.chars().count() > 72 {
                        format!("{}…", t.chars().take(71).collect::<String>())
                    } else {
                        t
                    }
                }
            };
            if app.remotes.len() > 1 {
                short.push_str(&format!(" +{}", app.remotes.len() - 1));
            }
            (col, short, text)
        }
    };
    // Right-to-left layout: the dot ends up left of the text.
    let resp = ui
        .add(egui::Button::new(RichText::new(short).small()).frame(false))
        .on_hover_text(format!("{long}\nClick for connection options"));
    dot(ui, col);
    let busy = app.remotes.first().is_some_and(|c| {
        matches!(
            c.state(),
            ConnState::Working(_)
                | ConnState::Uploading(_)
                | ConnState::Slurm(_)
                | ConnState::Reconnecting { .. }
        )
    });
    if busy {
        ui.add(egui::Spinner::new().size(12.0));
    }
    if app.remotes.is_empty() {
        if resp.clicked() {
            app.show_connect = true;
        }
        return;
    }
    let mut action: Option<(u64, &'static str)> = None;
    egui::Popup::menu(&resp)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_min_width(340.0);
            for c in &app.remotes {
                let (col, text) = state_text(c);
                ui.horizontal(|ui| {
                    dot(ui, col);
                    ui.label(RichText::new(c.label()).strong());
                });
                ui.label(RichText::new(text).small());
                ui.horizontal(|ui| {
                    if matches!(c.state(), ConnState::Connected) && ui.button("Browse files").clicked() {
                        action = Some((c.id, "browse"));
                    }
                    if matches!(c.state(), ConnState::Failed(_) | ConnState::Closed)
                        && ui
                            .button("Reconnect")
                            .on_hover_text("Connect again with the same settings (a new Slurm job when using srun)")
                            .clicked()
                    {
                        action = Some((c.id, "reconnect"));
                    }
                    if ui
                        .button("Disconnect")
                        .on_hover_text("Stop the agent (ends its Slurm step) and close SSH")
                        .clicked()
                    {
                        action = Some((c.id, "close"));
                    }
                });
                ui.separator();
            }
            if ui.button("Connect to another machine…").clicked() {
                action = Some((0, "new"));
            }
        });
    match action {
        Some((_, "new")) => app.show_connect = true,
        Some((id, "browse")) => app.open_browser(id),
        Some((id, "reconnect")) => app.reconnect(id),
        Some((id, "close")) => app.disconnect(id),
        _ => {}
    }
}

/// The connect dialog.
pub fn connect_dialog(app: &mut FirstLookApp, ctx: &egui::Context) {
    if !app.show_connect {
        return;
    }
    let mut open = true;
    let mut go = false;
    let aliases = app.ssh_aliases.clone();
    let f = &mut app.connect_form;
    egui::Window::new("Connect to a remote machine")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(520.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.label("FirstLook connects over SSH, starts a small agent next to the data, and only sends what is on screen. Files stay on the remote machine.");
            ui.add_space(6.0);
            egui::Grid::new("connect").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                ui.label("Host");
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut f.target).hint_text("bouchet  or  netid@bouchet.ycrc.yale.edu").desired_width(260.0))
                        .on_hover_text("A Host from your ~/.ssh/config, or user@hostname[:port]. Your SSH keys and config are used as with the ssh command.");
                    if !aliases.is_empty() {
                        egui::ComboBox::from_id_salt("aliases").selected_text("from ~/.ssh/config").width(150.0).show_ui(ui, |ui| {
                            for a in &aliases {
                                if ui.selectable_label(f.target == *a, a).clicked() {
                                    f.target = a.clone();
                                }
                            }
                        });
                    }
                });
                ui.end_row();
            });
            ui.add_space(6.0);
            ui.label(RichText::new("Where should the agent run?").strong());
            let mode_kind = match &f.launch.mode {
                LaunchMode::Srun(_) => 0,
                LaunchMode::Attach { .. } => 1,
                LaunchMode::LoginNode => 2,
            };
            let mut kind = mode_kind;
            ui.radio_value(&mut kind, 0, "On a compute node: start a Slurm job now (recommended)");
            ui.radio_value(&mut kind, 1, "Inside a Slurm job I already have running");
            ui.radio_value(&mut kind, 2, "On the login node (small files only; login nodes are shared)");
            if kind != mode_kind {
                f.launch.mode = match kind {
                    0 => LaunchMode::Srun(SlurmRequest::default()),
                    1 => LaunchMode::Attach { job_id: String::new() },
                    _ => LaunchMode::LoginNode,
                };
            }
            ui.add_space(4.0);
            match &mut f.launch.mode {
                LaunchMode::Srun(r) => {
                    egui::Grid::new("slurm").num_columns(4).spacing([8.0, 4.0]).show(ui, |ui| {
                        ui.label("Partition");
                        ui.add_sized([110.0, 20.0], egui::TextEdit::singleline(&mut r.partition)).on_hover_text("Bouchet: devel is the public partition for interactive work (≤ 6 h, ≤ 4 CPUs, ≤ 60 GB per user)");
                        ui.label("Time");
                        ui.add_sized([110.0, 20.0], egui::TextEdit::singleline(&mut r.time)).on_hover_text("HH:MM:SS or D-HH:MM:SS. The agent stops when the job ends.");
                        ui.end_row();
                        ui.label("Memory");
                        ui.add_sized([110.0, 20.0], egui::TextEdit::singleline(&mut r.mem)).on_hover_text("e.g. 16G. The agent's cache uses part of it.");
                        ui.label("CPUs");
                        ui.add(egui::DragValue::new(&mut r.cpus).range(1..=128)).on_hover_text("More CPUs build tiles in parallel");
                        ui.end_row();
                        ui.label("Account");
                        ui.add_sized([110.0, 20.0], egui::TextEdit::singleline(&mut r.account).hint_text("default")).on_hover_text("Slurm --account; empty uses your default (ask your PI or YCRC whether jobs need one)");
                        ui.label("Other");
                        ui.add_sized([110.0, 20.0], egui::TextEdit::singleline(&mut r.extra).hint_text("e.g. --constraint=…"));
                        ui.end_row();
                    });
                    ui.label(
                        RichText::new(
                            "FirstLook runs `srun … firstlook agent` from the login node; the agent runs on the allocated node. \
                             For sessions longer than devel allows, submit scripts/bouchet/agent-job.sh with sbatch and attach to it.",
                        )
                        .weak()
                        .small(),
                    );
                }
                LaunchMode::Attach { job_id } => {
                    ui.horizontal(|ui| {
                        ui.label("Job ID");
                        ui.add(egui::TextEdit::singleline(job_id).hint_text("from `squeue --me`").desired_width(120.0));
                    });
                    ui.label(RichText::new("The agent runs as an extra step inside that job (srun --overlap), on its node and within its time limit.").weak().small());
                }
                LaunchMode::LoginNode => {
                    ui.colored_label(WARN, "Login nodes are shared: YCRC asks users not to run heavy work there. Use this for quick looks at small files.");
                }
            }
            ui.add_space(4.0);
            egui::CollapsingHeader::new("Advanced").id_salt("connect_adv").show(ui, |ui| {
                egui::Grid::new("adv").num_columns(2).spacing([10.0, 4.0]).show(ui, |ui| {
                    ui.label("Agent path");
                    ui.text_edit_singleline(&mut f.launch.agent_path).on_hover_text("Where FirstLook is (or will be) installed on the remote machine; no root needed");
                    ui.end_row();
                    ui.label("Agent cache (MB)");
                    ui.add(egui::DragValue::new(&mut f.launch.cache_mb).range(128..=262144));
                    ui.end_row();
                    ui.label("Linux binary to upload");
                    ui.add(egui::TextEdit::singleline(&mut f.agent_binary).hint_text("auto: firstlook-linux-x86_64 next to this app"));
                    ui.end_row();
                });
            });
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let ok = !f.target.trim().is_empty() && !matches!(&f.launch.mode, LaunchMode::Attach { job_id } if job_id.trim().is_empty());
                if ui.add_enabled(ok, egui::Button::new(RichText::new("Connect").strong())).clicked() {
                    go = true;
                }
                ui.label(RichText::new("You may be asked for your key passphrase and a Duo approval.").weak().small());
            });
        });
    if go {
        let profile = app.connect_form.clone();
        app.show_connect = false;
        app.connect_remote(profile);
    } else if !open {
        app.show_connect = false;
    }
}

/// SSH prompts and the agent-install question, as modal windows.
pub fn prompts(app: &mut FirstLookApp, ctx: &egui::Context) {
    let conns: Vec<Arc<RemoteConn>> = app.remotes.clone();
    for c in conns {
        prompt_window(&c, ctx);
        if let ConnState::NeedsAgent { probe, binary } = c.state() {
            let mut decision = None;
            egui::Window::new(format!("Install FirstLook on {}", c.label()))
                .id(egui::Id::unique(("install", c.id)))
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    match &probe.version {
                        None => ui.label(format!("FirstLook is not installed at {} on {}.", c.profile.launch.agent_path, c.label())),
                        Some(v) => ui.label(format!("{} has FirstLook {v}; this app is {}. They must match, so the agent there needs updating.", c.label(), firstlook_protocol::VERSION_STRING)),
                    };
                    match &binary {
                        Some(p) => {
                            let size = std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
                            ui.label(format!("Upload {} ({:.0} MB) to {}? No root access is needed.", p.display(), size as f64 / 1e6, c.profile.launch.agent_path));
                            ui.horizontal(|ui| {
                                if ui.button(RichText::new("Upload and continue").strong()).clicked() {
                                    decision = Some(AgentDecision::Upload(p.clone()));
                                }
                                if ui.button("Cancel").clicked() {
                                    decision = Some(AgentDecision::Cancel);
                                }
                            });
                        }
                        None => {
                            ui.colored_label(WARN, "No Linux build of FirstLook was found next to this app.");
                            ui.label("Download firstlook-linux-x86_64 from the FirstLook release that matches this version, put it next to this app (or set its path under Advanced in the connect dialog), and connect again. Or install it on the cluster yourself in ~/.local/bin.");
                            if ui.button("Close").clicked() {
                                decision = Some(AgentDecision::Cancel);
                            }
                        }
                    }
                });
            if let Some(d) = decision
                && let Some(tx) = c.decision.lock().take()
            {
                let _ = tx.send(d);
            }
        }
    }
}

fn prompt_window(c: &RemoteConn, ctx: &egui::Context) {
    let mut guard = c.prompter.pending.lock();
    let Some(p) = guard.as_mut() else { return };
    let mut submit = false;
    let mut cancel = false;
    let title = match &p.req {
        PromptRequest::HostKey { .. } => "New host key",
        PromptRequest::Passphrase { .. } => "Key passphrase",
        PromptRequest::Password { .. } => "Password",
        PromptRequest::Interactive { .. } => "Authentication",
    };
    egui::Window::new(format!("{title} · {}", c.label()))
        .id(egui::Id::unique(("prompt", c.id)))
        .collapsible(false)
        .resizable(false)
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.set_max_width(460.0);
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            match &p.req {
                PromptRequest::HostKey { host, port, algorithm, fingerprint } => {
                    ui.label(format!("This is the first connection to {host}:{port}. Its {algorithm} key fingerprint is:"));
                    ui.label(RichText::new(fingerprint).monospace().strong());
                    ui.label(RichText::new("Compare it with the fingerprint your cluster publishes. Trusting it records it in ~/.ssh/known_hosts.").weak().small());
                    ui.horizontal(|ui| {
                        if ui.button(RichText::new("Trust and connect").strong()).clicked() {
                            p.answers = vec!["yes".into()];
                            submit = true;
                        }
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }
                    });
                }
                PromptRequest::Passphrase { key } => {
                    ui.label(format!("Passphrase for {}", key.display()));
                    let r = ui.add(egui::TextEdit::singleline(&mut p.answers[0]).password(true).desired_width(300.0));
                    r.request_focus();
                    buttons(ui, enter, &mut submit, &mut cancel);
                }
                PromptRequest::Password { user, host } => {
                    ui.label(format!("Password for {user}@{host}"));
                    let r = ui.add(egui::TextEdit::singleline(&mut p.answers[0]).password(true).desired_width(300.0));
                    r.request_focus();
                    buttons(ui, enter, &mut submit, &mut cancel);
                }
                PromptRequest::Interactive { name, instructions, prompts } => {
                    if !name.trim().is_empty() {
                        ui.label(RichText::new(name).strong());
                    }
                    if !instructions.trim().is_empty() {
                        ui.label(instructions.trim());
                    }
                    let duo = instructions.to_lowercase().contains("duo") || prompts.iter().any(|(q, _)| q.to_lowercase().contains("passcode or option"));
                    for (i, (q, echo)) in prompts.iter().enumerate() {
                        ui.label(q.trim());
                        let r = ui.add(egui::TextEdit::singleline(&mut p.answers[i]).password(!*echo).desired_width(300.0));
                        if i == 0 {
                            r.request_focus();
                        }
                    }
                    if duo {
                        ui.horizontal(|ui| {
                            if ui.button(RichText::new("Send Duo Push").strong()).on_hover_text("Answers \"1\": approve the request on your phone").clicked() {
                                p.answers[0] = "1".into();
                                submit = true;
                            }
                            ui.label(RichText::new("or type a passcode above").weak().small());
                        });
                    }
                    buttons(ui, enter, &mut submit, &mut cancel);
                }
            }
        });
    if (submit || cancel)
        && let Some(p) = guard.take()
    {
        let answers = p.answers.clone();
        p.answer(if submit { Some(answers) } else { None });
    }
}

fn buttons(ui: &mut Ui, enter: bool, submit: &mut bool, cancel: &mut bool) {
    ui.horizontal(|ui| {
        if ui.button(RichText::new("Continue").strong()).clicked() || enter {
            *submit = true;
        }
        if ui.button("Cancel").clicked() {
            *cancel = true;
        }
    });
}

/// The remote file browser window.
pub fn browser(app: &mut FirstLookApp, ctx: &egui::Context) {
    let Some(b) = &mut app.browser else { return };
    let Some(conn) = app.remotes.iter().find(|c| c.id == b.conn).cloned() else {
        app.browser = None;
        return;
    };
    let mut open = true;
    let mut go_to: Option<String> = None;
    let mut open_file: Option<String> = None;
    egui::Window::new(format!("Files on {}", conn.label()))
        .id(egui::Id::unique("remote_browser"))
        .open(&mut open)
        .default_size([620.0, 520.0])
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                if icons::small(ui, Icon::ChevronLeft, "Parent directory").clicked() {
                    let parent = std::path::Path::new(&b.path)
                        .parent()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "/".into());
                    go_to = Some(parent);
                }
                if ui
                    .small_button("Home")
                    .on_hover_text("Your home directory")
                    .clicked()
                {
                    go_to = Some(String::new());
                }
                let r = ui.add(
                    egui::TextEdit::singleline(&mut b.input)
                        .desired_width(ui.available_width() - 10.0),
                );
                if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    go_to = Some(b.input.trim().to_string());
                }
            });
            ui.horizontal(|ui| {
                ui.checkbox(&mut b.only_data, "Only NetCDF/HDF5 files");
                if b.loading {
                    ui.spinner();
                }
            });
            if let Some(e) = &b.error {
                ui.colored_label(BAD, e);
            }
            ui.separator();
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    egui::Grid::new("dir")
                        .num_columns(3)
                        .striped(true)
                        .spacing([12.0, 3.0])
                        .show(ui, |ui| {
                            for e in b
                                .entries
                                .iter()
                                .filter(|e| e.is_dir || !b.only_data || e.data_file)
                            {
                                let icon = if e.is_dir {
                                    Icon::Folder
                                } else {
                                    Icon::Dataset
                                };
                                let full = if b.path.ends_with('/') {
                                    format!("{}{}", b.path, e.name)
                                } else {
                                    format!("{}/{}", b.path, e.name)
                                };
                                ui.horizontal(|ui| {
                                    icons::inline(ui, icon, 13.0, ui.visuals().text_color());
                                    let text = if e.data_file {
                                        RichText::new(&e.name).strong()
                                    } else {
                                        RichText::new(&e.name)
                                    };
                                    let r = ui.add(egui::Button::selectable(false, text));
                                    if r.clicked() {
                                        if e.is_dir {
                                            go_to = Some(full.clone());
                                        } else {
                                            open_file = Some(full.clone());
                                        }
                                    }
                                    if e.data_file {
                                        r.on_hover_text("Click to open");
                                    }
                                });
                                ui.label(
                                    RichText::new(if e.is_dir {
                                        String::new()
                                    } else {
                                        super::widgets::bytes(e.size)
                                    })
                                    .weak()
                                    .small(),
                                );
                                ui.label(
                                    RichText::new(e.modified.map(fmt_time).unwrap_or_default())
                                        .weak()
                                        .small(),
                                );
                                ui.end_row();
                            }
                        });
                });
        });
    if !open {
        app.browser = None;
        return;
    }
    if let Some(p) = go_to {
        app.list_remote_dir(conn.id, p);
    }
    if let Some(p) = open_file {
        app.open_remote(conn.id, p);
        app.notify(NoticeKind::Info, "Opening on the remote machine…");
    }
}

fn fmt_time(secs: i64) -> String {
    use firstlook_core::cf::CfTime;
    CfTime::parse("seconds since 1970-01-01", None)
        .and_then(|t| t.decode(secs as f64))
        .map(|d| d.format(firstlook_core::cf::TimeResolution::Minute))
        .unwrap_or_default()
}

/// A default profile for a host typed elsewhere (ssh:// URL).
pub fn profile_for(app: &FirstLookApp, target: &str) -> RemoteProfile {
    app.settings
        .remote_profiles
        .iter()
        .find(|p| p.target == target)
        .cloned()
        .unwrap_or_else(|| RemoteProfile {
            target: target.to_string(),
            ..app.connect_form.clone()
        })
}
