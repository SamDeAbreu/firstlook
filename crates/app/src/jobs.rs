//! Background work: a small thread pool that runs file I/O and decoding off
//! the UI thread. Results come back through a channel and wake the UI.
//!
//! In the browser there are no threads: jobs run between frames within a
//! time budget, and a job that needs an answer from the server is parked
//! and run again once the answer is in (see `firstlook_core::resume`). That
//! is why jobs must be callable more than once (`FnMut`) there.

#[cfg(target_arch = "wasm32")]
pub use web::Jobs;

#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicUsize, Ordering};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::mpsc::{Receiver, Sender, channel};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Arc, Mutex};

#[cfg(not(target_arch = "wasm32"))]
type Task<R> = Box<dyn FnOnce() -> R + Send + 'static>;

#[cfg(not(target_arch = "wasm32"))]
pub struct Jobs<R: Send + 'static> {
    task_tx: Sender<Task<Option<R>>>,
    result_rx: Receiver<R>,
    busy: Arc<AtomicUsize>,
}

#[cfg(not(target_arch = "wasm32"))]
impl<R: Send + 'static> Jobs<R> {
    pub fn new(ctx: egui::Context, threads: usize) -> Self {
        let (task_tx, task_rx) = channel::<Task<Option<R>>>();
        let (result_tx, result_rx) = channel::<R>();
        let task_rx = Arc::new(Mutex::new(task_rx));
        let busy = Arc::new(AtomicUsize::new(0));
        for i in 0..threads.max(1) {
            let task_rx = task_rx.clone();
            let result_tx = result_tx.clone();
            let ctx = ctx.clone();
            let busy = busy.clone();
            let spawned = std::thread::Builder::new()
                .name(format!("firstlook-io-{i}"))
                .spawn(move || {
                    loop {
                        let task = {
                            let rx = task_rx.lock().unwrap_or_else(|p| p.into_inner());
                            rx.recv()
                        };
                        let Ok(task) = task else { break };
                        let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(task));
                        busy.fetch_sub(1, Ordering::Relaxed);
                        match out {
                            Ok(Some(r)) => {
                                if result_tx.send(r).is_err() {
                                    break;
                                }
                            }
                            Ok(None) => {}
                            Err(_) => log::error!("background task panicked"),
                        }
                        ctx.request_repaint();
                    }
                });
            if let Err(e) = spawned {
                log::error!("cannot start I/O thread: {e}");
            }
        }
        Jobs {
            task_tx,
            result_rx,
            busy,
        }
    }

    /// Run `f` on a worker. Returning `None` sends nothing back (e.g. a
    /// cancelled read).
    pub fn spawn(&self, f: impl FnOnce() -> Option<R> + Send + 'static) {
        self.busy.fetch_add(1, Ordering::Relaxed);
        if self.task_tx.send(Box::new(f)).is_err() {
            self.busy.fetch_sub(1, Ordering::Relaxed);
            log::error!("I/O pool is gone");
        }
    }

    pub fn poll(&self) -> Vec<R> {
        self.result_rx.try_iter().collect()
    }

    pub fn busy(&self) -> usize {
        self.busy.load(Ordering::Relaxed)
    }
}

#[cfg(target_arch = "wasm32")]
mod web {
    use firstlook_core::resume;
    use std::cell::RefCell;
    use std::collections::{HashMap, VecDeque};
    use web_time::{Duration, Instant};

    type Task<R> = Box<dyn FnMut() -> Option<R> + 'static>;

    /// Time given to jobs per frame, so the page stays responsive.
    const BUDGET: Duration = Duration::from_millis(12);

    pub struct Jobs<R: 'static> {
        ready: RefCell<VecDeque<(u64, Task<R>)>>,
        parked: RefCell<HashMap<u64, Task<R>>>,
        ctx: egui::Context,
    }

    impl<R: 'static> Jobs<R> {
        pub fn new(ctx: egui::Context, _threads: usize) -> Self {
            Jobs {
                ready: RefCell::new(VecDeque::new()),
                parked: RefCell::new(HashMap::new()),
                ctx,
            }
        }

        pub fn spawn(&self, f: impl FnMut() -> Option<R> + 'static) {
            let id = resume::new_job();
            self.ready.borrow_mut().push_back((id, Box::new(f)));
            self.ctx.request_repaint();
        }

        /// Run what is ready, within the frame's budget.
        pub fn poll(&self) -> Vec<R> {
            {
                let mut parked = self.parked.borrow_mut();
                let mut ready = self.ready.borrow_mut();
                for id in resume::take_ready() {
                    match parked.remove(&id) {
                        Some(t) => ready.push_back((id, t)),
                        // Another runner's job: leave it for that one.
                        None if resume::is_live(id) => resume::wake(id),
                        None => {}
                    }
                }
            }
            let t0 = Instant::now();
            let mut out = Vec::new();
            loop {
                let Some((id, mut task)) = self.ready.borrow_mut().pop_front() else {
                    break;
                };
                let (r, pending) = resume::run(id, &mut task);
                if pending {
                    self.parked.borrow_mut().insert(id, task);
                } else {
                    resume::finish(id);
                    out.extend(r);
                }
                if t0.elapsed() > BUDGET {
                    break;
                }
            }
            if !self.ready.borrow().is_empty() {
                self.ctx.request_repaint();
            }
            out
        }

        pub fn busy(&self) -> usize {
            self.ready.borrow().len() + self.parked.borrow().len()
        }
    }
}
