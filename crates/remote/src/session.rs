//! A protocol session over a byte stream.

pub use crate::common::AgentInfo;
use crate::common::remote_error;
use firstlook_core::{CancelToken, Error, Result};
use firstlook_protocol::{Body, Envelope, FIRSTLOOK_VERSION, PROTOCOL_VERSION, Request, Response};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

type Waiter = Sender<std::result::Result<Response, String>>;

pub struct Session {
    writer: Mutex<Box<dyn Write + Send>>,
    pending: Mutex<HashMap<u64, Waiter>>,
    next_id: AtomicU64,
    closed: AtomicBool,
    close_reason: Mutex<Option<String>>,
    started: Instant,
    /// Smoothed round-trip time in microseconds (0 until measured).
    rtt_us: AtomicU64,
    pub bytes_in: AtomicU64,
    pub bytes_out: AtomicU64,
    pub info: AgentInfo,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("info", &self.info)
            .field("closed", &self.is_closed())
            .finish()
    }
}

impl Session {
    /// Handshake on a fresh stream and start the reader thread. Fails if the
    /// agent speaks another protocol version.
    pub fn start(
        mut reader: Box<dyn Read + Send>,
        mut writer: Box<dyn Write + Send>,
        timeout: Duration,
    ) -> Result<Arc<Session>> {
        let hello = Envelope {
            id: 0,
            body: Body::Request(Request::Hello {
                protocol: PROTOCOL_VERSION,
                client_version: FIRSTLOOK_VERSION.to_string(),
            }),
        };
        hello
            .send(&mut writer)
            .map_err(|e| Error::Disconnected(e.to_string()))?;
        // Read the reply on a helper thread so a silent stream times out.
        let (tx, rx) = channel();
        let handle = std::thread::Builder::new()
            .name("remote-hello".into())
            .spawn(move || {
                let r = match firstlook_protocol::skip_to_marker(&mut reader) {
                    Ok(noise) => {
                        if !noise.trim().is_empty() {
                            log::info!("remote shell output before the agent: {}", noise.trim());
                        }
                        Envelope::recv(&mut reader).map(|(e, _)| e)
                    }
                    Err(e) => Err(firstlook_protocol::FrameError::Corrupt(e.to_string())),
                };
                let _ = tx.send((r, reader));
            })
            .map_err(|e| Error::Other(e.to_string()))?;
        let (reply, reader) = match rx.recv_timeout(timeout) {
            Ok(x) => x,
            Err(_) => {
                return Err(Error::Disconnected(
                    "the agent did not answer (is `firstlook` installed and the same version?)"
                        .into(),
                ));
            }
        };
        let _ = handle.join();
        let env =
            reply.map_err(|e| Error::Disconnected(format!("no handshake from the agent: {e}")))?;
        let info = match env.body {
            Body::Response(Response::Hello {
                protocol,
                agent_version,
                hostname,
                cpus,
                home,
                cache_bytes,
                slurm_job,
            }) => {
                if protocol != PROTOCOL_VERSION {
                    return Err(Error::Other(format!(
                        "the FirstLook agent on the remote machine speaks protocol {protocol}, this app {PROTOCOL_VERSION}: reconnect and accept the offer to update it"
                    )));
                }
                AgentInfo {
                    version: agent_version,
                    hostname,
                    cpus,
                    home,
                    cache_bytes,
                    slurm_job,
                }
            }
            Body::Response(Response::Error { kind, message }) => {
                return Err(Error::Other(
                    if kind == firstlook_protocol::ErrorKind::Version {
                        format!(
                            "the FirstLook agent on the remote machine is a different version ({message}): reconnect and accept the offer to update it"
                        )
                    } else {
                        message
                    },
                ));
            }
            _ => {
                return Err(Error::Other(
                    "the FirstLook agent on the remote machine did not understand this app (probably a different version): reconnect and accept the offer to update it".into(),
                ));
            }
        };
        let s = Arc::new(Session {
            writer: Mutex::new(writer),
            pending: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            closed: AtomicBool::new(false),
            close_reason: Mutex::new(None),
            started: Instant::now(),
            rtt_us: AtomicU64::new(0),
            bytes_in: AtomicU64::new(0),
            bytes_out: AtomicU64::new(0),
            info,
        });
        let weak = Arc::downgrade(&s);
        std::thread::Builder::new()
            .name("remote-reader".into())
            .spawn(move || reader_loop(reader, weak))
            .map_err(|e| Error::Other(e.to_string()))?;
        Ok(s)
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }

    pub fn close_reason(&self) -> Option<String> {
        self.close_reason.lock().clone()
    }

    /// Smoothed round-trip time, once measured.
    pub fn rtt(&self) -> Option<Duration> {
        match self.rtt_us.load(Ordering::Relaxed) {
            0 => None,
            us => Some(Duration::from_micros(us)),
        }
    }

    fn fail_all(&self, reason: &str) {
        self.closed.store(true, Ordering::Relaxed);
        let mut r = self.close_reason.lock();
        if r.is_none() {
            *r = Some(reason.to_string());
        }
        for (_, w) in self.pending.lock().drain() {
            let _ = w.send(Err(reason.to_string()));
        }
    }

    fn send(&self, env: &Envelope) -> Result<()> {
        if self.is_closed() {
            return Err(Error::Disconnected(
                self.close_reason().unwrap_or_else(|| "closed".into()),
            ));
        }
        let mut w = self.writer.lock();
        match env.send(&mut *w) {
            Ok(n) => {
                self.bytes_out.fetch_add(n as u64, Ordering::Relaxed);
                Ok(())
            }
            Err(e) => {
                drop(w);
                self.fail_all(&e.to_string());
                Err(Error::Disconnected(e.to_string()))
            }
        }
    }

    /// Send a request and wait for its response. Cancelling `cancel` sends
    /// a Cancel to the agent and returns `Error::Cancelled` at once.
    pub fn call(&self, req: Request, cancel: &CancelToken) -> Result<Response> {
        self.call_progress(req, cancel, &|_| {})
    }

    /// Like [`Session::call`], for a request the agent reports progress on
    /// (`Response::Progress` replies before the answer).
    pub fn call_progress(
        &self,
        req: Request,
        cancel: &CancelToken,
        progress: &dyn Fn(f32),
    ) -> Result<Response> {
        let (id, rx) = self.start_call(req)?;
        self.wait_progress(id, &rx, cancel, progress)
    }

    /// Send every request, keeping at most `in_flight` waiting at a time
    /// (so the agent works on the next while this one travels), and return
    /// the responses in order. The first failure cancels the rest.
    pub fn call_all(
        &self,
        reqs: Vec<Request>,
        in_flight: usize,
        cancel: &CancelToken,
    ) -> Result<Vec<Response>> {
        let mut out = Vec::with_capacity(reqs.len());
        let mut waiting = std::collections::VecDeque::new();
        let mut reqs = reqs.into_iter();
        let result = 'run: loop {
            while waiting.len() < in_flight.max(1) {
                let Some(r) = reqs.next() else { break };
                match self.start_call(r) {
                    Ok(w) => waiting.push_back(w),
                    Err(e) => break 'run Err(e),
                }
            }
            let Some((id, rx)) = waiting.pop_front() else {
                break Ok(out);
            };
            match self.wait(id, &rx, cancel) {
                Ok(r) => out.push(r),
                Err(e) => break Err(e),
            }
        };
        for (id, _) in waiting {
            self.abandon(id);
        }
        result
    }

    fn start_call(
        &self,
        req: Request,
    ) -> Result<(u64, Receiver<std::result::Result<Response, String>>)> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx): (Waiter, Receiver<_>) = channel();
        self.pending.lock().insert(id, tx);
        if let Err(e) = self.send(&Envelope {
            id,
            body: Body::Request(req),
        }) {
            self.pending.lock().remove(&id);
            return Err(e);
        }
        Ok((id, rx))
    }

    /// Stop waiting for request `id` and tell the agent to drop it.
    fn abandon(&self, id: u64) {
        if self.pending.lock().remove(&id).is_some() {
            let _ = self.send(&Envelope {
                id: 0,
                body: Body::Request(Request::Cancel { id }),
            });
        }
    }

    fn wait(
        &self,
        id: u64,
        rx: &Receiver<std::result::Result<Response, String>>,
        cancel: &CancelToken,
    ) -> Result<Response> {
        self.wait_progress(id, rx, cancel, &|_| {})
    }

    fn wait_progress(
        &self,
        id: u64,
        rx: &Receiver<std::result::Result<Response, String>>,
        cancel: &CancelToken,
        progress: &dyn Fn(f32),
    ) -> Result<Response> {
        loop {
            match rx.recv_timeout(Duration::from_millis(20)) {
                Ok(Ok(Response::Progress(f))) => progress(f),
                Ok(Ok(Response::Error { kind, message })) => {
                    return Err(remote_error(kind, message));
                }
                Ok(Ok(r)) => return Ok(r),
                Ok(Err(reason)) => return Err(Error::Disconnected(reason)),
                Err(RecvTimeoutError::Timeout) => {
                    if cancel.is_cancelled() {
                        self.abandon(id);
                        return Err(Error::Cancelled);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(Error::Disconnected(self.close_reason().unwrap_or_default()));
                }
            }
        }
    }

    /// Measure the round trip once and fold it into the smoothed value.
    pub fn ping(&self) -> Result<Duration> {
        let t0 = Instant::now();
        let t = self.started.elapsed().as_micros() as u64;
        match self.call(Request::Ping { t }, &CancelToken::new())? {
            Response::Pong { .. } => {
                let d = t0.elapsed();
                let us = d.as_micros().max(1) as u64;
                let old = self.rtt_us.load(Ordering::Relaxed);
                let new = if old == 0 { us } else { (old * 3 + us) / 4 };
                self.rtt_us.store(new, Ordering::Relaxed);
                Ok(d)
            }
            _ => Err(Error::Other("unexpected ping reply".into())),
        }
    }

    /// Requests waiting for a response.
    pub fn in_flight(&self) -> usize {
        self.pending.lock().len()
    }
}

fn reader_loop(mut reader: Box<dyn Read + Send>, session: std::sync::Weak<Session>) {
    loop {
        let r = Envelope::recv_lenient(&mut reader);
        let Some(s) = session.upgrade() else { return };
        match r {
            // A reply this app cannot read (the agent is newer): fail that
            // request only.
            Ok((Err(u), n)) => {
                s.bytes_in.fetch_add(n as u64, Ordering::Relaxed);
                log::warn!("unreadable reply from the agent: {}", u.reason);
                if let Some(w) = u.id.and_then(|id| s.pending.lock().remove(&id)) {
                    let _ = w.send(Ok(Response::Error {
                        kind: firstlook_protocol::ErrorKind::Version,
                        message: "the FirstLook agent on the remote machine sent a reply this app cannot read (a different version): reconnect and accept the offer to update it".into(),
                    }));
                }
            }
            Ok((Ok(env), n)) => {
                s.bytes_in.fetch_add(n as u64, Ordering::Relaxed);
                if let Body::Response(resp) = env.body {
                    // Progress leaves the request waiting for its answer.
                    let mut pending = s.pending.lock();
                    let w = if matches!(resp, Response::Progress(_)) {
                        pending.get(&env.id).cloned()
                    } else {
                        pending.remove(&env.id)
                    };
                    drop(pending);
                    if let Some(w) = w {
                        let _ = w.send(Ok(resp));
                    }
                }
            }
            Err(e) => {
                s.fail_all(&match e {
                    firstlook_protocol::FrameError::Closed => {
                        "the agent closed the connection".to_string()
                    }
                    other => other.to_string(),
                });
                return;
            }
        }
    }
}
