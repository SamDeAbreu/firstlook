//! Byte-stream transports: child processes and simulated network delay.

use parking_lot::Mutex;
use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

/// Last lines a child wrote to stderr (Slurm and ssh messages).
#[derive(Debug, Clone, Default)]
pub struct StderrLog(Arc<Mutex<VecDeque<String>>>);

impl StderrLog {
    pub fn lines(&self) -> Vec<String> {
        self.0.lock().iter().cloned().collect()
    }

    pub fn last(&self) -> Option<String> {
        self.0.lock().back().cloned()
    }

    pub fn push(&self, line: String) {
        let mut q = self.0.lock();
        q.push_back(line);
        while q.len() > 200 {
            q.pop_front();
        }
    }
}

/// A child process whose stdin/stdout carry the protocol.
pub struct ChildTransport {
    pub child: Child,
    pub stdout: ChildStdout,
    pub stdin: ChildStdin,
    pub stderr: StderrLog,
}

impl ChildTransport {
    pub fn spawn(program: &str, args: &[String]) -> io::Result<ChildTransport> {
        let mut cmd = Command::new(program);
        cmd.args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // No console window flashing up for ssh.exe.
            cmd.creation_flags(0x0800_0000);
        }
        // Open data files stay with this process (see fdlimit::spawning).
        let mut child = firstlook_core::fdlimit::spawning(|| cmd.spawn())?;
        let (Some(stdout), Some(stdin), Some(stderr)) =
            (child.stdout.take(), child.stdin.take(), child.stderr.take())
        else {
            return Err(io::Error::other("child pipes unavailable"));
        };
        let log = StderrLog::default();
        let l2 = log.clone();
        std::thread::Builder::new()
            .name("child-stderr".into())
            .spawn(move || {
                use std::io::BufRead;
                for line in std::io::BufReader::new(stderr)
                    .lines()
                    .map_while(|l| l.ok())
                {
                    log::info!("remote: {line}");
                    l2.push(line);
                }
            })?;
        Ok(ChildTransport {
            child,
            stdout,
            stdin,
            stderr: log,
        })
    }
}

/// Delays bytes in both directions by `one_way` and limits throughput to
/// `bytes_per_sec`, preserving order. For tests and benchmarks.
#[derive(Debug, Clone, Copy)]
pub struct Delay {
    pub one_way: Duration,
    pub bytes_per_sec: f64,
}

/// Bytes and when they are due.
type Timed = (Instant, Vec<u8>);

/// Wrap a reader so its bytes arrive `one_way` later.
pub fn delayed_reader<R: Read + Send + 'static>(mut inner: R, d: Delay) -> Box<dyn Read + Send> {
    let (tx, rx): (Sender<Timed>, Receiver<Timed>) = channel();
    std::thread::spawn(move || {
        let mut link_free = Instant::now();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            match inner.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    let now = Instant::now();
                    let start = link_free.max(now);
                    let transfer = if d.bytes_per_sec > 0.0 {
                        Duration::from_secs_f64(n as f64 / d.bytes_per_sec)
                    } else {
                        Duration::ZERO
                    };
                    link_free = start + transfer;
                    if tx.send((link_free + d.one_way, buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
            }
        }
    });
    Box::new(DelayedRead {
        rx,
        cur: Vec::new(),
        pos: 0,
    })
}

struct DelayedRead {
    rx: Receiver<Timed>,
    cur: Vec<u8>,
    pos: usize,
}

impl Read for DelayedRead {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.cur.len() {
            match self.rx.recv() {
                Ok((due, bytes)) => {
                    let now = Instant::now();
                    if due > now {
                        std::thread::sleep(due - now);
                    }
                    self.cur = bytes;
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

/// Wrap a writer so its bytes are delivered `one_way` later.
pub fn delayed_writer<W: Write + Send + 'static>(mut inner: W, d: Delay) -> Box<dyn Write + Send> {
    let (tx, rx): (Sender<Timed>, Receiver<Timed>) = channel();
    std::thread::spawn(move || {
        for (due, bytes) in rx {
            let now = Instant::now();
            if due > now {
                std::thread::sleep(due - now);
            }
            if inner.write_all(&bytes).and_then(|_| inner.flush()).is_err() {
                break;
            }
        }
    });
    Box::new(DelayedWrite {
        tx,
        link_free: Instant::now(),
        d,
    })
}

struct DelayedWrite {
    tx: Sender<Timed>,
    link_free: Instant,
    d: Delay,
}

impl Write for DelayedWrite {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let now = Instant::now();
        let start = self.link_free.max(now);
        let transfer = if self.d.bytes_per_sec > 0.0 {
            Duration::from_secs_f64(buf.len() as f64 / self.d.bytes_per_sec)
        } else {
            Duration::ZERO
        };
        self.link_free = start + transfer;
        self.tx
            .send((self.link_free + self.d.one_way, buf.to_vec()))
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "closed"))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
