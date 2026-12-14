//! One persistent SSH connection (russh) with every prompt routed to the UI.
//!
//! Authentication tries, in order: the SSH agent (OpenSSH agent pipe and
//! Pageant on Windows, `SSH_AUTH_SOCK` elsewhere), identity files (asking
//! for a passphrase when one is needed), then keyboard-interactive (Duo
//! MFA prompts) and password. Host keys are checked against `known_hosts`;
//! a new host asks the user, a changed key is refused.

use super::config::{HostConfig, default_identities, load_user_config, resolve};
use crate::transport::StderrLog;
use parking_lot::Mutex;
use russh::ChannelMsg;
use russh::client::{self, AuthResult, Handle, KeyboardInteractiveAuthResponse};
use russh::keys::{HashAlg, PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate};
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// Something the user must answer.
#[derive(Debug, Clone, PartialEq)]
pub enum PromptRequest {
    /// First connection to a host: trust this key? Answer `["yes"]`.
    HostKey {
        host: String,
        port: u16,
        algorithm: String,
        fingerprint: String,
    },
    Passphrase {
        key: PathBuf,
    },
    Password {
        user: String,
        host: String,
    },
    /// Keyboard-interactive (e.g. Duo): one answer per prompt.
    Interactive {
        name: String,
        instructions: String,
        prompts: Vec<(String, bool)>,
    },
}

/// The UI side of authentication. `ask` blocks until the user answers;
/// `None` means they cancelled.
pub trait Prompter: Send + Sync {
    fn ask(&self, req: PromptRequest) -> Option<Vec<String>>;
    fn status(&self, msg: &str);
}

pub(crate) fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("ssh")
            .enable_all()
            .build()
            .expect("the SSH runtime starts")
    })
}

struct Client {
    host: String,
    port: u16,
    known_hosts: Vec<PathBuf>,
    prompter: Arc<dyn Prompter>,
    changed: Arc<Mutex<Option<String>>>,
}

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let pk: PublicKey = match key {
            PublicKeyOrCertificate::PublicKey { key, .. } => key.clone(),
            PublicKeyOrCertificate::Certificate(_) => {
                *self.changed.lock() = Some(
                    "the server presented a host certificate, which FirstLook does not check yet"
                        .into(),
                );
                return Ok(false);
            }
        };
        for path in &self.known_hosts {
            match russh::keys::check_known_hosts_path(&self.host, self.port, &pk, path) {
                Ok(true) => return Ok(true),
                Ok(false) => {}
                Err(russh::keys::Error::KeyChanged { line }) => {
                    *self.changed.lock() = Some(format!(
                        "the host key of {} has CHANGED (see {} line {line}). This can mean someone is intercepting the connection. \
                         If the cluster really changed its key, remove that line and connect again.",
                        self.host,
                        path.display()
                    ));
                    return Ok(false);
                }
                Err(_) => {}
            }
        }
        let fingerprint = pk.fingerprint(HashAlg::Sha256).to_string();
        let req = PromptRequest::HostKey {
            host: self.host.clone(),
            port: self.port,
            algorithm: pk.algorithm().to_string(),
            fingerprint,
        };
        let prompter = self.prompter.clone();
        let answer = tokio::task::block_in_place(|| prompter.ask(req));
        if answer.is_some_and(|a| a.first().is_some_and(|s| s == "yes")) {
            if let Some(path) = self.known_hosts.first()
                && let Err(e) = russh::keys::known_hosts::learn_known_hosts_path(
                    &self.host, self.port, &pk, path,
                )
            {
                log::warn!("could not record the host key in {}: {e}", path.display());
            }
            Ok(true)
        } else {
            *self.changed.lock() = Some("the host key was not accepted".into());
            Ok(false)
        }
    }
}

/// A live, authenticated SSH connection.
pub struct SshConnection {
    pub config: HostConfig,
    handle: Arc<Handle<Client>>,
    /// Kept alive when connecting through a ProxyJump host.
    _jump: Option<Box<SshConnection>>,
}

impl std::fmt::Debug for SshConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SshConnection")
            .field("host", &self.config.hostname)
            .finish()
    }
}

/// Flow-control window per channel. The server may have this many bytes
/// unacknowledged in flight, so throughput is at most window / round trip:
/// russh's default 2 MiB caps a 100 ms link at about 170 Mbit/s; 32 MiB
/// allows about 2.7 Gbit/s there.
const WINDOW_BYTES: u32 = 32 << 20;
/// Largest data packet the server may send us (russh accepts up to 256 KiB
/// packets; OpenSSH sends up to what we advertise). Fewer, larger packets
/// cost less per byte than the default 32 KiB.
const MAX_PACKET_BYTES: u32 = 128 << 10;

fn client_config() -> Arc<client::Config> {
    Arc::new(client::Config {
        keepalive_interval: Some(Duration::from_secs(20)),
        keepalive_max: 6,
        inactivity_timeout: None,
        window_size: WINDOW_BYTES,
        maximum_packet_size: MAX_PACKET_BYTES,
        // Requests are small: send them at once rather than waiting on
        // Nagle's algorithm for an acknowledgement.
        nodelay: true,
        ..Default::default()
    })
}

impl SshConnection {
    /// Connect to `target` (an `~/.ssh/config` alias, `host`, or
    /// `user@host:port`) and authenticate.
    pub fn connect(target: &str, prompter: Arc<dyn Prompter>) -> Result<SshConnection, String> {
        let blocks = load_user_config();
        let cfg = resolve(&blocks, target);
        Self::connect_with(cfg, prompter, 0)
    }

    pub fn connect_with(
        cfg: HostConfig,
        prompter: Arc<dyn Prompter>,
        depth: usize,
    ) -> Result<SshConnection, String> {
        let jump = match &cfg.proxy_jump {
            Some(j) if depth < 3 => {
                prompter.status(&format!("Connecting to jump host {j}…"));
                let first = j.split(',').next().unwrap_or(j);
                let jcfg = resolve(&load_user_config(), first);
                Some(Box::new(Self::connect_with(
                    jcfg,
                    prompter.clone(),
                    depth + 1,
                )?))
            }
            _ => None,
        };
        prompter.status(&format!("Connecting to {}…", cfg.hostname));
        let changed = Arc::new(Mutex::new(None));
        let handler = Client {
            host: cfg.hostname.clone(),
            port: cfg.port,
            known_hosts: cfg.known_hosts.clone(),
            prompter: prompter.clone(),
            changed: changed.clone(),
        };
        let rt = runtime();
        let result = rt.block_on(async {
            let connecting = async {
                match &jump {
                    Some(j) => {
                        let ch = j
                            .handle
                            .channel_open_direct_tcpip(cfg.hostname.clone(), cfg.port as u32, "127.0.0.1", 0)
                            .await
                            .map_err(|e| format!("the jump host could not reach {}:{}: {e}", cfg.hostname, cfg.port))?;
                        client::connect_stream(client_config(), ch.into_stream(), handler).await.map_err(|e| e.to_string())
                    }
                    None => client::connect(client_config(), (cfg.hostname.as_str(), cfg.port), handler).await.map_err(|e| e.to_string()),
                }
            };
            let mut handle = tokio::time::timeout(Duration::from_secs(25), connecting)
                .await
                .map_err(|_| format!("timed out connecting to {}:{} (off campus? Yale clusters need the Yale VPN)", cfg.hostname, cfg.port))??;
            authenticate(&mut handle, &cfg, prompter.as_ref()).await?;
            Ok::<_, String>(handle)
        });
        match result {
            Ok(handle) => {
                prompter.status(&format!("Connected to {}", cfg.hostname));
                Ok(SshConnection {
                    config: cfg,
                    handle: Arc::new(handle),
                    _jump: jump,
                })
            }
            Err(e) => Err(changed.lock().take().unwrap_or(e)),
        }
    }

    pub fn is_closed(&self) -> bool {
        self.handle.is_closed()
    }

    /// Run a command; its stdin/stdout become blocking streams and stderr
    /// lines are collected.
    pub fn exec(&self, command: &str) -> Result<ExecStream, String> {
        let rt = runtime();
        let handle = self.handle.clone();
        let cmd = command.to_string();
        let chan = rt.block_on(async move {
            let ch = handle
                .channel_open_session()
                .await
                .map_err(|e| format!("cannot open a channel: {e}"))?;
            ch.exec(true, cmd)
                .await
                .map_err(|e| format!("cannot run the command: {e}"))?;
            Ok::<_, String>(ch)
        })?;
        let (mut read_half, write_half) = chan.split();
        let (out_tx, out_rx) = channel::<Vec<u8>>();
        let stderr = StderrLog::default();
        let exit = Arc::new(Mutex::new(None));
        let done = Arc::new(AtomicBool::new(false));
        let (e2, x2, d2) = (stderr.clone(), exit.clone(), done.clone());
        rt.spawn(async move {
            let mut partial = String::new();
            // stdout ends at EOF, but the exit status follows it: keep
            // listening until the channel closes.
            let mut out_tx = Some(out_tx);
            while let Some(msg) = read_half.wait().await {
                match msg {
                    ChannelMsg::Data { data } => {
                        if let Some(tx) = &out_tx
                            && tx.send(data.to_vec()).is_err()
                        {
                            out_tx = None;
                        }
                    }
                    ChannelMsg::ExtendedData { data, .. } => {
                        partial.push_str(&String::from_utf8_lossy(&data));
                        while let Some(i) = partial.find('\n') {
                            let line = partial[..i].trim_end_matches('\r').to_string();
                            log::info!("remote: {line}");
                            e2.push(line);
                            partial.drain(..=i);
                        }
                    }
                    ChannelMsg::ExitStatus { exit_status } => *x2.lock() = Some(exit_status as i32),
                    ChannelMsg::Eof => out_tx = None,
                    ChannelMsg::Close => break,
                    _ => {}
                }
            }
            drop(out_tx);
            if !partial.trim().is_empty() {
                e2.push(partial.trim().to_string());
            }
            d2.store(true, Ordering::Relaxed);
        });
        let (in_tx, mut in_rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
        let sent = Arc::new(AtomicU64::new(0));
        let s2 = sent.clone();
        rt.spawn(async move {
            while let Some(bytes) = in_rx.recv().await {
                let n = bytes.len() as u64;
                // Returns once the server's window has taken the bytes.
                if write_half.data_bytes(bytes).await.is_err() {
                    return;
                }
                s2.fetch_add(n, Ordering::Relaxed);
            }
            let _ = write_half.eof().await;
        });
        Ok(ExecStream {
            reader: Box::new(ChanReader {
                rx: out_rx,
                cur: Vec::new(),
                pos: 0,
            }),
            writer: Box::new(ChanWriter { tx: in_tx }),
            stderr,
            exit,
            done,
            sent,
        })
    }

    /// Run a command to completion with optional stdin; returns (exit code,
    /// stdout, stderr).
    pub fn run(
        &self,
        command: &str,
        stdin: Option<&[u8]>,
        timeout: Duration,
    ) -> Result<(i32, String, String), String> {
        let mut ex = self.exec(command)?;
        if let Some(data) = stdin {
            ex.writer.write_all(data).map_err(|e| e.to_string())?;
        }
        drop(ex.writer);
        let (tx, rx) = channel();
        let mut reader = ex.reader;
        std::thread::spawn(move || {
            let mut out = Vec::new();
            let _ = reader.read_to_end(&mut out);
            let _ = tx.send(out);
        });
        let out = rx
            .recv_timeout(timeout)
            .map_err(|_| format!("`{command}` did not finish in {} s", timeout.as_secs()))?;
        // The exit status can trail the end of output slightly.
        for _ in 0..50 {
            if ex.exit.lock().is_some() || ex.done.load(Ordering::Relaxed) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let code = ex.exit.lock().unwrap_or(-1);
        Ok((
            code,
            String::from_utf8_lossy(&out).into_owned(),
            ex.stderr.lines().join("\n"),
        ))
    }

    /// Write `data` to `remote_path` atomically (via a temporary name),
    /// creating directories and marking it executable.
    pub fn upload(
        &self,
        data: &[u8],
        remote_path: &str,
        progress: &dyn Fn(f32),
    ) -> Result<(), String> {
        let q = shell_quote(remote_path);
        let cmd = format!(
            "p={q}; mkdir -p \"$(dirname \"$p\")\" && cat > \"$p.part\" && chmod 755 \"$p.part\" && mv -f \"$p.part\" \"$p\""
        );
        let mut ex = self.exec(&cmd)?;
        let total = data.len().max(1) as f32;
        // The writer only queues bytes: progress is what SSH has sent, and
        // at most `AHEAD` bytes wait in the queue.
        const CHUNK: usize = 256 * 1024;
        const AHEAD: u64 = 4 * CHUNK as u64;
        let wait_sent = |upto: u64| -> Result<(), String> {
            loop {
                let sent = ex.sent.load(Ordering::Relaxed);
                progress(sent as f32 / total);
                if sent >= upto {
                    return Ok(());
                }
                if ex.done.load(Ordering::Relaxed) || ex.exit.lock().is_some() {
                    return Err(format!(
                        "upload interrupted: {}",
                        ex.stderr.lines().join("\n")
                    ));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let mut queued = 0u64;
        for piece in data.chunks(CHUNK) {
            wait_sent(queued.saturating_sub(AHEAD))?;
            ex.writer
                .write_all(piece)
                .map_err(|e| format!("upload interrupted: {e}"))?;
            queued += piece.len() as u64;
        }
        wait_sent(queued)?;
        drop(ex.writer);
        let mut sink = Vec::new();
        let _ = ex.reader.read_to_end(&mut sink);
        for _ in 0..500 {
            if let Some(code) = *ex.exit.lock() {
                return if code == 0 {
                    Ok(())
                } else {
                    Err(format!("upload failed: {}", ex.stderr.lines().join("\n")))
                };
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Err("upload: no exit status from the server".into())
    }
}

/// Quote for POSIX sh, expanding a leading `~/` to `$HOME`.
pub fn shell_quote(s: &str) -> String {
    if let Some(rest) = s.strip_prefix("~/") {
        return format!("\"$HOME\"/{}", shell_quote(rest));
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub struct ExecStream {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    pub stderr: StderrLog,
    pub exit: Arc<Mutex<Option<i32>>>,
    pub done: Arc<AtomicBool>,
    /// Bytes written so far that SSH has sent (`writer` only queues them).
    pub sent: Arc<AtomicU64>,
}

struct ChanReader {
    rx: Receiver<Vec<u8>>,
    cur: Vec<u8>,
    pos: usize,
}

impl Read for ChanReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.pos >= self.cur.len() {
            match self.rx.recv() {
                Ok(b) => {
                    self.cur = b;
                    self.pos = 0;
                }
                Err(_) => return Ok(0),
            }
        }
        let n = out.len().min(self.cur.len() - self.pos);
        out[..n].copy_from_slice(&self.cur[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

struct ChanWriter {
    tx: tokio::sync::mpsc::UnboundedSender<Vec<u8>>,
}

impl Write for ChanWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.tx
            .send(buf.to_vec())
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "SSH channel closed"))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

async fn rsa_hash(handle: &Handle<Client>, key_is_rsa: bool) -> Option<HashAlg> {
    if !key_is_rsa {
        return None;
    }
    handle
        .best_supported_rsa_hash()
        .await
        .ok()
        .flatten()
        .flatten()
}

enum Step {
    Done,
    /// Accepted, but the server wants another factor (e.g. Duo).
    Partial,
    Next,
}

fn step(r: AuthResult) -> Step {
    match r {
        AuthResult::Success => Step::Done,
        AuthResult::Failure {
            partial_success: true,
            ..
        } => Step::Partial,
        AuthResult::Failure { .. } => Step::Next,
    }
}

async fn try_agent(handle: &mut Handle<Client>, user: &str) -> Step {
    #[cfg(unix)]
    let agent = russh::keys::agent::client::AgentClient::connect_env()
        .await
        .ok()
        .map(|a| a.dynamic());
    #[cfg(windows)]
    let agent = match russh::keys::agent::client::AgentClient::connect_named_pipe(
        r"\\.\pipe\openssh-ssh-agent",
    )
    .await
    {
        Ok(a) => Some(a.dynamic()),
        Err(_) => russh::keys::agent::client::AgentClient::connect_pageant()
            .await
            .ok()
            .map(|a| a.dynamic()),
    };
    #[cfg(not(any(unix, windows)))]
    let agent: Option<
        russh::keys::agent::client::AgentClient<
            Box<dyn russh::keys::agent::client::AgentStream + Send + Unpin>,
        >,
    > = None;
    let Some(mut agent) = agent else {
        return Step::Next;
    };
    let Ok(ids) = agent.request_identities().await else {
        return Step::Next;
    };
    for id in ids {
        let russh::keys::agent::AgentIdentity::PublicKey { key, .. } = id else {
            continue;
        };
        let hash = rsa_hash(handle, key.algorithm().is_rsa()).await;
        match handle
            .authenticate_publickey_with(user, key, hash, &mut agent)
            .await
        {
            Ok(r) => match step(r) {
                Step::Next => continue,
                s => return s,
            },
            Err(e) => log::debug!("agent key: {e:?}"),
        }
    }
    Step::Next
}

async fn try_key_files(
    handle: &mut Handle<Client>,
    cfg: &HostConfig,
    prompter: &dyn Prompter,
) -> Step {
    let mut files = cfg.identity_files.clone();
    if !cfg.identities_only {
        for d in default_identities() {
            if !files.contains(&d) {
                files.push(d);
            }
        }
    }
    for path in files.into_iter().filter(|p| p.exists()) {
        let key = match russh::keys::load_secret_key(&path, None) {
            Ok(k) => k,
            Err(russh::keys::Error::KeyIsEncrypted) => {
                let mut loaded = None;
                for _ in 0..3 {
                    let answer = tokio::task::block_in_place(|| {
                        prompter.ask(PromptRequest::Passphrase { key: path.clone() })
                    });
                    let Some(a) = answer else { break };
                    match russh::keys::load_secret_key(&path, a.first().map(String::as_str)) {
                        Ok(k) => {
                            loaded = Some(k);
                            break;
                        }
                        Err(_) => prompter.status("Wrong passphrase"),
                    }
                }
                match loaded {
                    Some(k) => k,
                    None => continue,
                }
            }
            Err(e) => {
                log::debug!("{}: {e}", path.display());
                continue;
            }
        };
        let hash = rsa_hash(handle, key.algorithm().is_rsa()).await;
        match handle
            .authenticate_publickey(&cfg.user, PrivateKeyWithHashAlg::new(Arc::new(key), hash))
            .await
        {
            Ok(r) => match step(r) {
                Step::Next => continue,
                s => return s,
            },
            Err(e) => log::debug!("{}: {e:?}", path.display()),
        }
    }
    Step::Next
}

async fn authenticate(
    handle: &mut Handle<Client>,
    cfg: &HostConfig,
    prompter: &dyn Prompter,
) -> Result<(), String> {
    let user = cfg.user.clone();
    prompter.status(&format!("Authenticating as {user}…"));
    let mut s = if cfg.identities_only {
        Step::Next
    } else {
        try_agent(handle, &user).await
    };
    if matches!(s, Step::Next) {
        s = try_key_files(handle, cfg, prompter).await;
    }
    if matches!(s, Step::Done) {
        return Ok(());
    }
    // Second factor (Duo) or interactive login.
    prompter.status("Waiting for the second factor (Duo)…");
    for _ in 0..3 {
        let mut r = handle
            .authenticate_keyboard_interactive_start(user.clone(), None::<String>)
            .await
            .map_err(|e| e.to_string())?;
        loop {
            match r {
                KeyboardInteractiveAuthResponse::Success => return Ok(()),
                KeyboardInteractiveAuthResponse::Failure { .. } => break,
                KeyboardInteractiveAuthResponse::InfoRequest {
                    name,
                    instructions,
                    prompts,
                } => {
                    let answers = if prompts.is_empty() {
                        vec![]
                    } else {
                        let req = PromptRequest::Interactive {
                            name,
                            instructions,
                            prompts: prompts.iter().map(|p| (p.prompt.clone(), p.echo)).collect(),
                        };
                        match tokio::task::block_in_place(|| prompter.ask(req)) {
                            Some(a) => a,
                            None => return Err("authentication cancelled".into()),
                        }
                    };
                    prompter.status("Checking…");
                    r = handle
                        .authenticate_keyboard_interactive_respond(answers)
                        .await
                        .map_err(|e| e.to_string())?;
                }
            }
        }
    }
    // Plain password, where the server allows it.
    let answer = tokio::task::block_in_place(|| {
        prompter.ask(PromptRequest::Password {
            user: user.clone(),
            host: cfg.hostname.clone(),
        })
    });
    if let Some(pw) = answer.and_then(|a| a.into_iter().next())
        && let Ok(AuthResult::Success) = handle.authenticate_password(user.clone(), pw).await
    {
        return Ok(());
    }
    Err(if matches!(s, Step::Partial) {
        "your key was accepted, but the second factor (Duo) failed".to_string()
    } else {
        format!(
            "the server did not accept any key for {user}. Is your public key registered (YCRC: SSH key uploader), and is the private key in ~/.ssh or your SSH agent?"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::shell_quote;

    #[test]
    fn quoting() {
        assert_eq!(shell_quote("/data/a b.nc"), "'/data/a b.nc'");
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
        assert_eq!(
            shell_quote("~/.local/bin/firstlook"),
            "\"$HOME\"/'.local/bin/firstlook'"
        );
    }
}
