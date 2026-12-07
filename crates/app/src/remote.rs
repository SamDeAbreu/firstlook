//! Remote connections: SSH → agent (installed or updated on request) →
//! protocol session, with prompts shown in the UI and automatic reconnects.

use firstlook_remote::launch::{self, LaunchMode, LaunchOptions, Probe, SlurmStatus};
use firstlook_remote::ssh::client::{PromptRequest, Prompter, SshConnection};
use firstlook_remote::transport::StderrLog;
use firstlook_remote::{RemoteHost, Session};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

/// A saved connection: what the user typed in the connect dialog.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RemoteProfile {
    pub target: String,
    pub launch: LaunchOptions,
    /// Linux agent binary to upload (empty: look next to this program).
    pub agent_binary: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ConnState {
    Working(String),
    /// The agent is missing or a different version: upload?
    NeedsAgent {
        probe: Probe,
        binary: Option<PathBuf>,
    },
    Uploading(f32),
    Slurm(SlurmStatus),
    Connected,
    /// Lost, retrying at the given time.
    Reconnecting {
        reason: String,
        at: Instant,
        attempt: u32,
    },
    Failed(String),
    Closed,
}

/// What the user decided about installing the agent.
pub enum AgentDecision {
    Upload(PathBuf),
    Cancel,
}

/// The pending question for the UI, and where to send the answer.
pub struct PendingPrompt {
    pub req: PromptRequest,
    pub answers: Vec<String>,
    reply: Sender<Option<Vec<String>>>,
}

impl PendingPrompt {
    pub fn answer(self, a: Option<Vec<String>>) {
        let _ = self.reply.send(a);
    }
}

/// Routes SSH prompts to the UI.
pub struct UiPrompter {
    pub pending: Mutex<Option<PendingPrompt>>,
    state: Arc<Mutex<ConnState>>,
    ctx: egui::Context,
}

impl Prompter for UiPrompter {
    fn ask(&self, req: PromptRequest) -> Option<Vec<String>> {
        let (tx, rx) = channel();
        let n = match &req {
            PromptRequest::Interactive { prompts, .. } => prompts.len(),
            _ => 1,
        };
        *self.pending.lock() = Some(PendingPrompt {
            req,
            answers: vec![String::new(); n],
            reply: tx,
        });
        self.ctx.request_repaint();
        // Duo pushes can take a while; give the user minutes.
        let r = rx.recv_timeout(Duration::from_secs(600)).ok().flatten();
        *self.pending.lock() = None;
        r
    }

    fn status(&self, msg: &str) {
        *self.state.lock() = ConnState::Working(msg.to_string());
        self.ctx.request_repaint();
    }
}

pub struct RemoteConn {
    pub id: u64,
    pub profile: RemoteProfile,
    pub host: Arc<RemoteHost>,
    pub state: Arc<Mutex<ConnState>>,
    pub prompter: Arc<UiPrompter>,
    pub decision: Mutex<Option<Sender<AgentDecision>>>,
    pub stderr: Arc<Mutex<Option<StderrLog>>>,
    ssh: Arc<Mutex<Option<Arc<SshConnection>>>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    /// Paths to open once connected (from ssh:// URLs or Recent).
    pub queued: Mutex<Vec<String>>,
}

impl RemoteConn {
    pub fn state(&self) -> ConnState {
        self.state.lock().clone()
    }

    pub fn session(&self) -> Option<Arc<Session>> {
        self.host.current().filter(|s| !s.is_closed())
    }

    pub fn label(&self) -> String {
        self.profile.target.clone()
    }

    pub fn close(&self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(p) = self.prompter.pending.lock().take() {
            p.answer(None);
        }
        if let Some(d) = self.decision.lock().take() {
            let _ = d.send(AgentDecision::Cancel);
        }
        *self.ssh.lock() = None;
        *self.state.lock() = ConnState::Closed;
    }
}

/// Where the Linux agent binary is: the profile's path, a file named
/// `firstlook-linux-x86_64` next to this program, or this program itself
/// when it already is a Linux x86-64 build.
pub fn find_agent_binary(profile: &RemoteProfile) -> Option<PathBuf> {
    if !profile.agent_binary.trim().is_empty() {
        let p = PathBuf::from(profile.agent_binary.trim());
        return p.exists().then_some(p);
    }
    let exe = std::env::current_exe().ok()?;
    let sibling = exe.parent()?.join("firstlook-linux-x86_64");
    if sibling.exists() {
        return Some(sibling);
    }
    (cfg!(all(target_os = "linux", target_arch = "x86_64"))).then_some(exe)
}

/// Start connecting in the background.
pub fn connect(
    id: u64,
    profile: RemoteProfile,
    ctx: egui::Context,
    host: Option<Arc<RemoteHost>>,
) -> Arc<RemoteConn> {
    let state = Arc::new(Mutex::new(ConnState::Working(format!(
        "Connecting to {}…",
        profile.target
    ))));
    let prompter = Arc::new(UiPrompter {
        pending: Mutex::new(None),
        state: state.clone(),
        ctx: ctx.clone(),
    });
    let conn = Arc::new(RemoteConn {
        id,
        host: host.unwrap_or_else(|| RemoteHost::new(profile.target.clone())),
        profile,
        state,
        prompter,
        decision: Mutex::new(None),
        stderr: Arc::new(Mutex::new(None)),
        ssh: Arc::new(Mutex::new(None)),
        stop: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        queued: Mutex::new(vec![]),
    });
    let c = conn.clone();
    let spawned = std::thread::Builder::new()
        .name(format!("remote-{}", c.profile.target))
        .spawn(move || run(c, ctx));
    if let Err(e) = spawned {
        *conn.state.lock() = ConnState::Failed(e.to_string());
    }
    conn
}

fn set(c: &RemoteConn, s: ConnState, ctx: &egui::Context) {
    *c.state.lock() = s;
    ctx.request_repaint();
}

fn stopped(c: &RemoteConn) -> bool {
    c.stop.load(std::sync::atomic::Ordering::Relaxed)
}

/// Connect, then keep the connection alive (ping, reconnect).
fn run(c: Arc<RemoteConn>, ctx: egui::Context) {
    let mut attempt = 0u32;
    loop {
        if stopped(&c) {
            return;
        }
        match establish(&c, &ctx) {
            Ok(()) => {
                set(&c, ConnState::Connected, &ctx);
                // Keep-alive and latency.
                let reason = loop {
                    if stopped(&c) {
                        return;
                    }
                    let Some(s) = c.host.current() else {
                        break "not connected".to_string();
                    };
                    if s.is_closed() {
                        break s.close_reason().unwrap_or_else(|| "connection lost".into());
                    }
                    if let Err(e) = s.ping() {
                        break e.to_string();
                    }
                    ctx.request_repaint();
                    for _ in 0..25 {
                        if stopped(&c) || s.is_closed() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(200));
                    }
                };
                // Why did it stop? A Slurm time limit needs the user.
                let lines = c
                    .stderr
                    .lock()
                    .as_ref()
                    .map(|l| l.lines())
                    .unwrap_or_default();
                if let Some(why) = launch::explain_disconnect(&lines) {
                    set(&c, ConnState::Failed(why), &ctx);
                    return;
                }
                // The agent's own last words, when it crashed or was killed.
                let reason = match launch::agent_exit_reason(&lines) {
                    Some(why) => format!("{reason}: {why}"),
                    None => reason,
                };
                log::warn!("{}: {reason}", c.profile.target);
                for l in lines.iter().rev().take(10).rev() {
                    log::warn!("{}: agent: {l}", c.profile.target);
                }
                attempt = 1;
                retry(&c, &ctx, reason, attempt);
            }
            Err(e) if stopped(&c) => {
                log::info!("{}: {e}", c.profile.target);
                return;
            }
            // Lost connections keep retrying (network blips, VPN reconnects).
            Err(e) if attempt > 0 && attempt < 8 && !e.contains("cancelled") => {
                attempt += 1;
                retry(&c, &ctx, e, attempt);
            }
            Err(e) => {
                set(&c, ConnState::Failed(e), &ctx);
                return;
            }
        }
    }
}

fn retry(c: &RemoteConn, ctx: &egui::Context, reason: String, attempt: u32) {
    let wait = Duration::from_secs((1u64 << attempt.min(5)).min(30));
    set(
        c,
        ConnState::Reconnecting {
            reason,
            at: Instant::now() + wait,
            attempt,
        },
        ctx,
    );
    sleep_unless_stopped(c, wait);
}

fn sleep_unless_stopped(c: &RemoteConn, d: Duration) {
    let end = Instant::now() + d;
    while Instant::now() < end && !stopped(c) {
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn establish(c: &Arc<RemoteConn>, ctx: &egui::Context) -> Result<(), String> {
    // Reuse a live SSH connection (e.g. after the agent alone died).
    let existing = c.ssh.lock().clone().filter(|s| !s.is_closed());
    let ssh = match existing {
        Some(s) => s,
        None => {
            let s = Arc::new(SshConnection::connect(
                &c.profile.target,
                c.prompter.clone(),
            )?);
            *c.ssh.lock() = Some(s.clone());
            s
        }
    };
    let opts = &c.profile.launch;
    set(
        c,
        ConnState::Working("Checking FirstLook on the remote machine…".into()),
        ctx,
    );
    let probe = launch::probe(&ssh, &opts.agent_path).map_err(|e| e.to_string())?;
    if probe.os != "Linux" || probe.arch != "x86_64" {
        return Err(format!(
            "the remote machine is {} {}; the FirstLook agent is built for Linux x86_64",
            probe.os, probe.arch
        ));
    }
    if matches!(opts.mode, LaunchMode::Srun(_) | LaunchMode::Attach { .. }) && !probe.has_slurm {
        return Err("Slurm (`srun`) was not found on the remote machine. Choose \"Login node\" in the connect dialog.".into());
    }
    if !probe.up_to_date() {
        let (tx, rx): (Sender<AgentDecision>, Receiver<AgentDecision>) = channel();
        *c.decision.lock() = Some(tx);
        set(
            c,
            ConnState::NeedsAgent {
                probe: probe.clone(),
                binary: find_agent_binary(&c.profile),
            },
            ctx,
        );
        match rx.recv() {
            Ok(AgentDecision::Upload(path)) => {
                let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
                set(c, ConnState::Uploading(0.0), ctx);
                let st = c.state.clone();
                let ctx2 = ctx.clone();
                launch::upload(&ssh, &bytes, &opts.agent_path, &|f| {
                    *st.lock() = ConnState::Uploading(f);
                    ctx2.request_repaint();
                })
                .map_err(|e| e.to_string())?;
                let again = launch::probe(&ssh, &opts.agent_path).map_err(|e| e.to_string())?;
                if !again.up_to_date() {
                    return Err(format!(
                        "the uploaded agent reports version {:?}, this app is {}",
                        again.version,
                        firstlook_core::VERSION
                    ));
                }
            }
            _ => return Err("connection cancelled".into()),
        }
    }
    set(c, ConnState::Slurm(SlurmStatus::Starting), ctx);
    let st = c.state.clone();
    let ctx2 = ctx.clone();
    let launched = launch::start(&ssh, opts, Duration::from_secs(3600), &|s| {
        *st.lock() = ConnState::Slurm(s);
        ctx2.request_repaint();
    })
    .map_err(|e| e.to_string())?;
    *c.stderr.lock() = Some(launched.stderr);
    c.host.set_session(launched.session);
    Ok(())
}

/// Parse `ssh://[user@]host[:port]/path` into (target, path).
pub fn parse_ssh_url(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("ssh://")?;
    let (target, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    // `ssh://host/~/data/x.nc` means a path relative to home.
    let path = path
        .strip_prefix("/~")
        .map(|p| format!("~{p}"))
        .unwrap_or_else(|| path.to_string());
    (!target.is_empty()).then(|| (target.to_string(), path))
}

#[cfg(test)]
mod tests {
    use super::parse_ssh_url;

    #[test]
    fn urls() {
        assert_eq!(
            parse_ssh_url("ssh://bouchet/nfs/roberts/project/x.nc"),
            Some(("bouchet".into(), "/nfs/roberts/project/x.nc".into()))
        );
        assert_eq!(
            parse_ssh_url("ssh://ab123@bouchet.ycrc.yale.edu:22/~/data/y.nc"),
            Some((
                "ab123@bouchet.ycrc.yale.edu:22".into(),
                "~/data/y.nc".into()
            ))
        );
        assert_eq!(
            parse_ssh_url("ssh://bouchet"),
            Some(("bouchet".into(), "/".into()))
        );
        assert_eq!(parse_ssh_url("/local/file.nc"), None);
    }
}
