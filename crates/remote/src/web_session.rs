//! The browser's protocol session: a WebSocket to `firstlook serve`.
//!
//! Nothing may block in a browser, so [`Session::call`] never waits: inside
//! a resumable job (see [`firstlook_core::resume`]) it sends the request,
//! marks the job pending and fails with `Error::Pending`; the answer is
//! stored when it arrives, the job is woken, and the same call on the next
//! attempt returns it. The page has a single thread, which is why the
//! `Send`/`Sync` claims below hold.

pub use crate::common::AgentInfo;
use crate::common::remote_error;
use firstlook_core::resume::{self, CallKey};
use firstlook_core::{CancelToken, Error, Result};
use firstlook_protocol::{
    Body, Envelope, FIRSTLOOK_VERSION, MAX_FRAME, PROTOCOL_VERSION, Request, Response,
};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use web_sys::{BinaryType, CloseEvent, MessageEvent, WebSocket};
use web_time::{Duration, Instant};

type Answer = std::result::Result<Response, String>;

struct Waiting {
    key: Option<CallKey>,
    cancel: Option<CancelToken>,
    ping: Option<Instant>,
}

struct Inner {
    ws: WebSocket,
    buf: Vec<u8>,
    next_id: u64,
    by_id: HashMap<u64, Waiting>,
    by_key: HashMap<CallKey, u64>,
    done: HashMap<CallKey, Answer>,
    closed: Option<String>,
    rtt_us: u64,
    last_ping: Instant,
}

impl Inner {
    fn send(&mut self, id: u64, req: Request) -> std::result::Result<usize, String> {
        let mut out = Vec::new();
        let env = Envelope {
            id,
            body: Body::Request(req),
        };
        env.send(&mut out).map_err(|e| e.to_string())?;
        self.ws
            .send_with_u8_array(&out)
            .map_err(|e| format!("{e:?}"))?;
        Ok(out.len())
    }

    fn close(&mut self, reason: String) {
        if self.closed.is_none() {
            self.closed = Some(reason.clone());
        }
        // Wake every waiting job; they see the connection is gone.
        for (_, w) in self.by_id.drain() {
            if let Some(k) = w.key {
                self.done.insert(k, Err(reason.clone()));
                resume::wake(k.0);
            }
        }
        self.by_key.clear();
    }
}

/// A connected session (after the handshake).
pub struct Session {
    inner: Rc<Mutex<Inner>>,
    pub info: AgentInfo,
    pub bytes_in: AtomicU64,
    pub bytes_out: AtomicU64,
}

// SAFETY: wasm32 without the atomics feature has exactly one thread, so the
// `Rc` and the JavaScript objects inside are never shared across threads.
unsafe impl Send for Session {}
unsafe impl Sync for Session {}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session").field("info", &self.info).finish()
    }
}

fn hash_of(req: &Request) -> u64 {
    use std::hash::{Hash, Hasher};
    let bytes = Envelope {
        id: 0,
        body: Body::Request(req.clone()),
    }
    .encode();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

impl Session {
    pub fn is_closed(&self) -> bool {
        self.inner.lock().closed.is_some()
    }

    pub fn close_reason(&self) -> Option<String> {
        self.inner.lock().closed.clone()
    }

    pub fn rtt(&self) -> Option<Duration> {
        match self.inner.lock().rtt_us {
            0 => None,
            us => Some(Duration::from_micros(us)),
        }
    }

    pub fn in_flight(&self) -> usize {
        self.inner.lock().by_id.len()
    }

    /// Inside a job: the stored answer to this call, or send it and fail
    /// with `Error::Pending`. Outside a job: send it without waiting.
    pub fn call(&self, req: Request, cancel: &CancelToken) -> Result<Response> {
        let mut g = self.inner.lock();
        if let Some(r) = &g.closed {
            return Err(Error::Disconnected(r.clone()));
        }
        let key = resume::call_key(hash_of(&req));
        if let Some(k) = key {
            if let Some(a) = g.done.get(&k) {
                return match a.clone() {
                    Ok(Response::Error { kind, message }) => Err(remote_error(kind, message)),
                    Ok(r) => Ok(r),
                    Err(e) if e == "cancelled" => Err(Error::Cancelled),
                    Err(e) => Err(Error::Disconnected(e)),
                };
            }
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            if g.by_key.contains_key(&k) {
                resume::mark_pending();
                return Err(Error::Pending);
            }
        }
        let id = g.next_id;
        g.next_id += 1;
        match g.send(id, req) {
            Ok(n) => {
                self.bytes_out.fetch_add(n as u64, Ordering::Relaxed);
            }
            Err(e) => {
                g.close(e.clone());
                return Err(Error::Disconnected(e));
            }
        }
        g.by_id.insert(
            id,
            Waiting {
                key,
                cancel: key.map(|_| cancel.clone()),
                ping: None,
            },
        );
        if let Some(k) = key {
            g.by_key.insert(k, id);
            resume::mark_pending();
        }
        Err(Error::Pending)
    }

    /// Every request at once, the responses in order: like [`Session::call`]
    /// (`Error::Pending` until all have arrived). `_in_flight` is for the
    /// native session's signature: here nothing waits anyway.
    pub fn call_all(
        &self,
        reqs: Vec<Request>,
        _in_flight: usize,
        cancel: &CancelToken,
    ) -> Result<Vec<Response>> {
        let mut out = Vec::with_capacity(reqs.len());
        let mut pending = false;
        for r in reqs {
            match self.call(r, cancel) {
                Ok(x) => out.push(x),
                Err(Error::Pending) => pending = true,
                Err(e) => return Err(e),
            }
        }
        if pending {
            Err(Error::Pending)
        } else {
            Ok(out)
        }
    }

    /// Send without waiting for (or keeping) the answer.
    pub fn send_only(&self, req: Request) {
        let mut g = self.inner.lock();
        if g.closed.is_none() {
            let id = g.next_id;
            g.next_id += 1;
            let _ = g.send(id, req);
        }
    }

    /// Each frame: cancel requests nobody wants, drop answers of finished
    /// jobs, and measure the round trip every few seconds.
    pub fn tick(&self) {
        let mut g = self.inner.lock();
        if g.closed.is_some() {
            return;
        }
        let cancelled: Vec<u64> = g
            .by_id
            .iter()
            .filter(|(_, w)| w.cancel.as_ref().is_some_and(|c| c.is_cancelled()))
            .map(|(id, _)| *id)
            .collect();
        for id in cancelled {
            if let Some(w) = g.by_id.remove(&id) {
                let _ = g.send(0, Request::Cancel { id });
                if let Some(k) = w.key {
                    g.by_key.remove(&k);
                    g.done.insert(k, Err("cancelled".into()));
                    resume::wake(k.0);
                }
            }
        }
        g.done.retain(|k, _| resume::is_live(k.0));
        if g.last_ping.elapsed() > Duration::from_secs(5) {
            g.last_ping = Instant::now();
            let id = g.next_id;
            g.next_id += 1;
            if g.send(id, Request::Ping { t: 0 }).is_ok() {
                g.by_id.insert(
                    id,
                    Waiting {
                        key: None,
                        cancel: None,
                        ping: Some(Instant::now()),
                    },
                );
            }
        }
    }
}

/// Where a connection is.
#[derive(Clone)]
pub enum Phase {
    Connecting,
    Ready(Arc<Session>),
    Failed(String),
}

/// A WebSocket being opened, then the session on it.
pub struct Connection {
    phase: Rc<Mutex<Phase>>,
    _handlers: Vec<Closure<dyn FnMut(JsValue)>>,
}

// SAFETY: as for `Session`: one thread.
unsafe impl Send for Connection {}
unsafe impl Sync for Connection {}

impl Connection {
    pub fn phase(&self) -> Phase {
        self.phase.lock().clone()
    }

    /// Open `url` (ws:// or wss://) and say hello. `wake` runs whenever
    /// something arrives (request a repaint there).
    pub fn open(url: &str, wake: Rc<dyn Fn()>) -> Result<Connection> {
        let ws = WebSocket::new(url).map_err(|e| Error::Disconnected(format!("{e:?}")))?;
        ws.set_binary_type(BinaryType::Arraybuffer);
        let inner = Rc::new(Mutex::new(Inner {
            ws: ws.clone(),
            buf: Vec::new(),
            next_id: 1,
            by_id: HashMap::new(),
            by_key: HashMap::new(),
            done: HashMap::new(),
            closed: None,
            rtt_us: 0,
            last_ping: Instant::now(),
        }));
        let phase = Rc::new(Mutex::new(Phase::Connecting));
        let session: Rc<Mutex<Option<Arc<Session>>>> = Rc::new(Mutex::new(None));

        let on_open = {
            let inner = inner.clone();
            Closure::<dyn FnMut(JsValue)>::new(move |_| {
                let _ = inner.lock().send(
                    0,
                    Request::Hello {
                        protocol: PROTOCOL_VERSION,
                        client_version: FIRSTLOOK_VERSION.to_string(),
                    },
                );
            })
        };
        let on_message = {
            let inner = inner.clone();
            let phase = phase.clone();
            let session = session.clone();
            let wake = wake.clone();
            Closure::<dyn FnMut(JsValue)>::new(move |ev: JsValue| {
                let Ok(ev) = ev.dyn_into::<MessageEvent>() else {
                    return;
                };
                let Ok(ab) = ev.data().dyn_into::<js_sys::ArrayBuffer>() else {
                    return;
                };
                let bytes = js_sys::Uint8Array::new(&ab).to_vec();
                if let Some(s) = &*session.lock() {
                    s.bytes_in.fetch_add(bytes.len() as u64, Ordering::Relaxed);
                }
                inner.lock().buf.extend_from_slice(&bytes);
                for env in take_frames(&inner) {
                    match env {
                        Ok(env) => receive(env, &inner, &phase, &session),
                        Err(e) => {
                            inner.lock().close(e.clone());
                            *phase.lock() = Phase::Failed(e);
                        }
                    }
                }
                wake();
            })
        };
        let on_close = {
            let inner = inner.clone();
            let phase = phase.clone();
            let wake = wake.clone();
            Closure::<dyn FnMut(JsValue)>::new(move |ev: JsValue| {
                let reason = match ev.dyn_into::<CloseEvent>() {
                    Ok(c) if !c.reason().is_empty() => c.reason(),
                    Ok(c) if c.code() == 1006 => {
                        "the connection to the server was lost (is `firstlook serve` still running, and the SSH tunnel up?)".to_string()
                    }
                    _ => "the server closed the connection".to_string(),
                };
                inner.lock().close(reason.clone());
                let mut p = phase.lock();
                if matches!(*p, Phase::Connecting) {
                    *p = Phase::Failed(reason);
                }
                wake();
            })
        };
        ws.set_onopen(Some(on_open.as_ref().unchecked_ref()));
        ws.set_onmessage(Some(on_message.as_ref().unchecked_ref()));
        ws.set_onclose(Some(on_close.as_ref().unchecked_ref()));
        Ok(Connection {
            phase,
            _handlers: vec![on_open, on_message, on_close],
        })
    }
}

/// Complete frames at the front of the buffer.
fn take_frames(inner: &Rc<Mutex<Inner>>) -> Vec<std::result::Result<Envelope, String>> {
    let mut out = Vec::new();
    let mut g = inner.lock();
    loop {
        if g.buf.len() < 5 {
            break;
        }
        let len = u32::from_le_bytes([g.buf[0], g.buf[1], g.buf[2], g.buf[3]]) as usize;
        if len > MAX_FRAME {
            out.push(Err(format!("frame of {len} bytes exceeds the limit")));
            g.buf.clear();
            break;
        }
        if g.buf.len() < 5 + len {
            break;
        }
        let rest = g.buf.split_off(5 + len);
        let whole = std::mem::replace(&mut g.buf, rest);
        out.push(match Envelope::recv_lenient(&mut std::io::Cursor::new(whole)) {
            Ok((Ok(e), _)) => Ok(e),
            // A reply this app cannot read (the server is newer): fail that
            // request only.
            Ok((Err(u), _)) => match u.id {
                Some(id) => Ok(Envelope {
                    id,
                    body: firstlook_protocol::Body::Response(firstlook_protocol::Response::Error {
                        kind: firstlook_protocol::ErrorKind::Version,
                        message: "the FirstLook server sent a reply this page cannot read (a different version): reload the page".into(),
                    }),
                }),
                None => continue,
            },
            Err(e) => Err(e.to_string()),
        });
    }
    out
}

fn receive(
    env: Envelope,
    inner: &Rc<Mutex<Inner>>,
    phase: &Rc<Mutex<Phase>>,
    session: &Rc<Mutex<Option<Arc<Session>>>>,
) {
    let Body::Response(resp) = env.body else {
        return;
    };
    if env.id == 0 {
        // The handshake.
        let next = match resp {
            Response::Hello {
                protocol,
                agent_version,
                hostname,
                cpus,
                home,
                cache_bytes,
                slurm_job,
            } if protocol == PROTOCOL_VERSION => {
                let s = Arc::new(Session {
                    inner: inner.clone(),
                    info: AgentInfo {
                        version: agent_version,
                        hostname,
                        cpus,
                        home,
                        cache_bytes,
                        slurm_job,
                    },
                    bytes_in: AtomicU64::new(0),
                    bytes_out: AtomicU64::new(0),
                });
                *session.lock() = Some(s.clone());
                Phase::Ready(s)
            }
            Response::Hello { protocol, .. } => Phase::Failed(format!(
                "the server speaks protocol {protocol}, this page {PROTOCOL_VERSION}: reload the page"
            )),
            Response::Error { message, .. } => Phase::Failed(message),
            _ => Phase::Failed("unexpected handshake reply".into()),
        };
        *phase.lock() = next;
        return;
    }
    let mut g = inner.lock();
    let Some(w) = g.by_id.remove(&env.id) else {
        return;
    };
    if let Some(t0) = w.ping {
        let us = t0.elapsed().as_micros().max(1) as u64;
        g.rtt_us = if g.rtt_us == 0 {
            us
        } else {
            (g.rtt_us * 3 + us) / 4
        };
        return;
    }
    if let Some(k) = w.key {
        g.by_key.remove(&k);
        if resume::is_live(k.0) {
            g.done.insert(k, Ok(resp));
            resume::wake(k.0);
        }
    }
}
