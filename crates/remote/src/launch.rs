//! Starting the agent on a remote machine: checking the installed version,
//! uploading the binary, and launching it on a compute node through Slurm.

use crate::session::Session;
use crate::ssh::client::{ExecStream, SshConnection, shell_quote};
use crate::transport::StderrLog;
use firstlook_core::{Error, Result};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use std::time::Duration;

/// Where the agent is installed on the remote machine.
pub const DEFAULT_AGENT_PATH: &str = "~/.local/bin/firstlook";

/// Where the agent runs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum LaunchMode {
    /// New Slurm allocation with `srun` (the default on clusters).
    Srun(SlurmRequest),
    /// Inside a job you already have running (`srun --jobid=N --overlap`).
    Attach { job_id: String },
    /// Directly on the machine you log in to. On clusters, only for small
    /// files: login nodes are shared.
    LoginNode,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SlurmRequest {
    pub partition: String,
    /// `HH:MM:SS` or `D-HH:MM:SS`.
    pub time: String,
    /// e.g. `16G`.
    pub mem: String,
    pub cpus: u32,
    /// `--account` (empty = your default Slurm account).
    pub account: String,
    /// Extra `srun` options, passed through as typed.
    pub extra: String,
}

impl Default for SlurmRequest {
    /// Bouchet's `devel` partition is the one public partition that allows
    /// interactive jobs (YCRC docs: Job Scheduling → Interactive Jobs;
    /// limits 6 h, 4 CPUs and 60 GiB per user).
    fn default() -> Self {
        SlurmRequest {
            partition: "devel".into(),
            time: "04:00:00".into(),
            mem: "16G".into(),
            cpus: 4,
            account: String::new(),
            extra: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LaunchOptions {
    pub mode: LaunchMode,
    pub agent_path: String,
    /// Agent block cache in MiB.
    pub cache_mb: usize,
}

impl Default for LaunchOptions {
    fn default() -> Self {
        LaunchOptions {
            mode: LaunchMode::Srun(SlurmRequest::default()),
            agent_path: DEFAULT_AGENT_PATH.into(),
            cache_mb: 4096,
        }
    }
}

fn clean(s: &str) -> String {
    // Only characters that are safe unquoted in these option values.
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric() || "-_:.,=+@/".contains(*c))
        .collect()
}

/// The shell command that starts the agent.
pub fn agent_command(o: &LaunchOptions) -> String {
    let agent = format!(
        "{} agent --stdio --cache-mb {}",
        shell_quote(&o.agent_path),
        o.cache_mb
    );
    let inner = match &o.mode {
        LaunchMode::LoginNode => format!("exec {agent}"),
        LaunchMode::Attach { job_id } => format!(
            "exec srun --jobid={} --overlap --unbuffered --ntasks=1 {agent}",
            clean(job_id)
        ),
        LaunchMode::Srun(r) => {
            let mut cmd = format!(
                "exec srun --job-name=firstlook --unbuffered --nodes=1 --ntasks=1 --partition={} --time={} --mem={} --cpus-per-task={}",
                clean(&r.partition),
                clean(&r.time),
                clean(&r.mem),
                r.cpus.max(1)
            );
            if !r.account.trim().is_empty() {
                cmd.push_str(&format!(" --account={}", clean(&r.account)));
            }
            for extra in r.extra.split_whitespace() {
                cmd.push(' ');
                cmd.push_str(&clean(extra));
            }
            format!("{cmd} {agent}")
        }
    };
    // A login shell finds `srun` and modules the way a terminal does; any
    // output from start-up files is skipped by the client (agent marker).
    format!("bash -lc {}", shell_quote(&inner))
}

/// What is installed on the remote side.
#[derive(Debug, Clone, PartialEq)]
pub struct Probe {
    pub arch: String,
    pub os: String,
    /// `firstlook --version` output after the name (release and protocol),
    /// if installed.
    pub version: Option<String>,
    pub has_slurm: bool,
}

impl Probe {
    /// Same release and protocol as this client. Agents from before the
    /// protocol was printed (`firstlook 0.1.0`) count as out of date.
    pub fn up_to_date(&self) -> bool {
        self.version.as_deref() == Some(firstlook_protocol::VERSION_STRING)
    }
}

pub fn probe(ssh: &SshConnection, agent_path: &str) -> Result<Probe> {
    let cmd = format!(
        "uname -s; uname -m; {} --version 2>/dev/null || echo none; command -v srun >/dev/null 2>&1 && echo slurm || echo noslurm",
        shell_quote(agent_path)
    );
    let (_, out, err) = ssh
        .run(
            &format!("bash -lc {}", shell_quote(&cmd)),
            None,
            Duration::from_secs(30),
        )
        .map_err(Error::Other)?;
    parse_probe(&out).ok_or_else(|| {
        Error::Other(format!(
            "unexpected reply while checking the remote machine: {out} {err}"
        ))
    })
}

fn parse_probe(out: &str) -> Option<Probe> {
    // Login shells can print banners first: read the last 4 lines.
    let lines: Vec<&str> = out
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.len() < 4 {
        return None;
    }
    let l = &lines[lines.len() - 4..];
    let version = l[2]
        .strip_prefix("firstlook ")
        .map(|v| v.trim().to_string());
    Some(Probe {
        os: l[0].to_string(),
        arch: l[1].to_string(),
        version,
        has_slurm: l[3] == "slurm",
    })
}

/// Upload the agent binary to `agent_path`.
pub fn upload(
    ssh: &SshConnection,
    binary: &[u8],
    agent_path: &str,
    progress: &dyn Fn(f32),
) -> Result<()> {
    if binary.len() < 4 || &binary[..4] != b"\x7fELF" {
        return Err(Error::Other(
            "the file to upload is not a Linux executable".into(),
        ));
    }
    ssh.upload(binary, agent_path, progress)
        .map_err(Error::Other)
}

/// What Slurm is doing with our request, from `srun`'s messages.
#[derive(Debug, Clone, PartialEq)]
pub enum SlurmStatus {
    Starting,
    Queued { job: String, reason: Option<String> },
    Allocated { job: String },
    Failed(String),
}

pub fn slurm_status(lines: &[String]) -> SlurmStatus {
    let mut status = SlurmStatus::Starting;
    for l in lines {
        let lower = l.to_lowercase();
        if lower.contains("error") && (lower.starts_with("srun:") || lower.contains("slurm")) {
            let msg = l
                .trim_start_matches("srun:")
                .trim()
                .trim_start_matches("error:")
                .trim();
            return SlurmStatus::Failed(explain_slurm_error(msg));
        }
        if let Some(job) = job_id(l) {
            if lower.contains("queued") || lower.contains("pending") {
                let reason = l.split("Reason:").nth(1).map(|r| r.trim().to_string());
                status = SlurmStatus::Queued { job, reason };
            } else if lower.contains("allocated") {
                status = SlurmStatus::Allocated { job };
            }
        }
    }
    status
}

fn job_id(line: &str) -> Option<String> {
    let lower = line.to_lowercase();
    let i = lower.find("job ")?;
    let rest = &line[i + 4..];
    let id: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    (!id.is_empty()).then_some(id)
}

fn explain_slurm_error(msg: &str) -> String {
    let m = msg.to_lowercase();
    if m.contains("invalid partition") {
        format!("Slurm does not know that partition: {msg}")
    } else if m.contains("time limit") {
        format!("The requested time exceeds the partition's limit: {msg}")
    } else if m.contains("memory") {
        format!("The requested memory is not available: {msg}")
    } else if m.contains("account") || m.contains("association") {
        format!(
            "Slurm refused the account: {msg}. Check your groups with `slurm_checkup.sh` (Bouchet) or leave Account empty."
        )
    } else if m.contains("job") && (m.contains("not found") || m.contains("invalid job")) {
        format!("That job is not running: {msg}")
    } else {
        format!("Slurm: {msg}")
    }
}

/// Why a running agent stopped, from its stderr (e.g. the job's time ran out).
pub fn explain_disconnect(lines: &[String]) -> Option<String> {
    for l in lines.iter().rev() {
        let u = l.to_uppercase();
        if u.contains("DUE TO TIME LIMIT") {
            return Some(
                "The Slurm allocation ran out of time. Start a new session to continue.".into(),
            );
        }
        if u.contains("CANCELLED") {
            return Some("The Slurm job was cancelled.".into());
        }
        if u.contains("PREEMPT") {
            return Some("The Slurm job was preempted.".into());
        }
        if u.contains("NODE FAIL") || u.contains("NODE_FAIL") {
            return Some("The compute node failed.".into());
        }
    }
    None
}

/// Why the agent itself stopped, from its last stderr lines (its own crash
/// message, or the kernel's or Slurm's when it was killed), if it says.
pub fn agent_exit_reason(lines: &[String]) -> Option<String> {
    for l in lines.iter().rev().take(40) {
        let low = l.to_lowercase();
        if low.contains("overflowed its stack") {
            return Some("the agent crashed (stack overflow)".into());
        }
        if low.contains("panicked at") {
            return Some(format!("the agent crashed: {}", l.trim()));
        }
        if low.contains("oom")
            || low.contains("out of memory")
            || low.contains("memory allocation of")
        {
            return Some(
                "the agent ran out of memory (ask Slurm for more with --mem, or lower the agent cache)".into(),
            );
        }
        if low.contains("segmentation fault") {
            return Some("the agent crashed (segmentation fault)".into());
        }
        if low.ends_with("killed") || low.contains(" killed ") {
            return Some(format!(
                "the agent was killed, often for using too much memory: {}",
                l.trim()
            ));
        }
    }
    None
}

/// A started agent: the protocol session plus its SSH channel's stderr.
pub struct Launched {
    pub session: Arc<Session>,
    pub stderr: StderrLog,
}

/// Start the agent and complete the protocol handshake. `on_status` sees
/// Slurm progress while waiting for an allocation; `timeout` bounds the
/// whole wait (allocations can queue).
pub fn start(
    ssh: &SshConnection,
    o: &LaunchOptions,
    timeout: Duration,
    on_status: &dyn Fn(SlurmStatus),
) -> Result<Launched> {
    let ExecStream {
        reader,
        writer,
        stderr,
        ..
    } = ssh.exec(&agent_command(o)).map_err(Error::Other)?;
    let log = stderr.clone();
    let watching = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let (tx, rx) = std::sync::mpsc::channel();
    let w2 = watching.clone();
    let l2 = log.clone();
    std::thread::spawn(move || {
        let mut last = SlurmStatus::Starting;
        while w2.load(std::sync::atomic::Ordering::Relaxed) {
            let s = slurm_status(&l2.lines());
            if s != last {
                last = s.clone();
                if tx.send(s).is_err() {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    });
    let (stx, srx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = stx.send(Session::start(reader, writer, timeout));
    });
    let result = loop {
        while let Ok(s) = rx.try_recv() {
            if let SlurmStatus::Failed(m) = &s {
                watching.store(false, std::sync::atomic::Ordering::Relaxed);
                return Err(Error::Other(m.clone()));
            }
            on_status(s);
        }
        match srx.recv_timeout(Duration::from_millis(100)) {
            Ok(r) => break r,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(_) => break Err(Error::Disconnected("the agent launcher stopped".into())),
        }
    };
    watching.store(false, std::sync::atomic::Ordering::Relaxed);
    match result {
        Ok(session) => Ok(Launched {
            session,
            stderr: log,
        }),
        Err(e) => {
            let lines = log.lines();
            match slurm_status(&lines) {
                SlurmStatus::Failed(m) => Err(Error::Other(m)),
                _ => {
                    let tail = lines
                        .iter()
                        .rev()
                        .take(4)
                        .rev()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("\n");
                    if tail.is_empty() {
                        Err(e)
                    } else {
                        Err(Error::Other(format!("{e}\n{tail}")))
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands() {
        let o = LaunchOptions::default();
        let c = agent_command(&o);
        assert!(c.starts_with("bash -lc "));
        assert!(
            c.contains("--partition=devel")
                && c.contains("--cpus-per-task=4")
                && c.contains("--unbuffered")
        );
        assert!(c.contains("agent --stdio --cache-mb 4096"));
        let a = agent_command(&LaunchOptions {
            mode: LaunchMode::Attach {
                job_id: "123; rm -rf ~".into(),
            },
            ..o.clone()
        });
        assert!(a.contains("--jobid=123rm-rf"), "{a}");
        assert!(!a.contains(';') || a.matches(';').count() == 0, "{a}");
        let l = agent_command(&LaunchOptions {
            mode: LaunchMode::LoginNode,
            ..o
        });
        assert!(!l.contains("srun"));
    }

    #[test]
    fn probe_output() {
        let p = parse_probe("Welcome!\nLinux\nx86_64\nfirstlook 0.1.0\nslurm\n").unwrap();
        assert_eq!(
            (
                p.os.as_str(),
                p.arch.as_str(),
                p.version.as_deref(),
                p.has_slurm
            ),
            ("Linux", "x86_64", Some("0.1.0"), true)
        );
        // An agent that does not print its protocol is out of date.
        assert!(!p.up_to_date());
        let cur = format!(
            "Linux\nx86_64\nfirstlook {}\nslurm\n",
            firstlook_protocol::VERSION_STRING
        );
        assert!(parse_probe(&cur).unwrap().up_to_date());
        let p = parse_probe("Linux\naarch64\nnone\nnoslurm\n").unwrap();
        assert!(p.version.is_none() && !p.has_slurm);
        assert!(parse_probe("garbage").is_none());
    }

    #[test]
    fn agent_exit_reasons() {
        let l = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(
            agent_exit_reason(&l(&[
                "[INFO] serving",
                "thread 'agent-worker-1' panicked at crates/core/src/x.rs:1:2:"
            ]))
            .unwrap()
            .contains("crashed")
        );
        assert!(
            agent_exit_reason(&l(&[
                "slurmstepd: error: Detected 1 oom_kill event in StepId=1.0"
            ]))
            .unwrap()
            .contains("memory")
        );
        assert!(
            agent_exit_reason(&l(&["bash: line 1: 1234 Killed  firstlook agent --stdio"]))
                .unwrap()
                .contains("killed")
        );
        assert!(agent_exit_reason(&l(&["[INFO] agent: serving"])).is_none());
    }

    #[test]
    fn slurm_messages() {
        let l = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            slurm_status(&l(&["srun: job 4242 queued and waiting for resources"])),
            SlurmStatus::Queued {
                job: "4242".into(),
                reason: None
            }
        );
        assert_eq!(
            slurm_status(&l(&[
                "srun: job 4242 queued and waiting for resources",
                "srun: job 4242 has been allocated resources"
            ])),
            SlurmStatus::Allocated { job: "4242".into() }
        );
        assert!(
            matches!(slurm_status(&l(&["srun: error: Unable to allocate resources: Invalid partition name specified"])), SlurmStatus::Failed(m) if m.contains("partition"))
        );
        assert_eq!(
            explain_disconnect(&l(&["slurmstepd: error: *** STEP 4242.0 ON n1 CANCELLED AT 2026-11-27T10:00:00 DUE TO TIME LIMIT ***"])).as_deref(),
            Some("The Slurm allocation ran out of time. Start a new session to continue.")
        );
    }
}
