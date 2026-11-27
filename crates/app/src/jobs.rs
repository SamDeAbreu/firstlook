//! Background work: a small thread pool that runs file I/O and decoding off
//! the UI thread. Results come back through a channel and wake the UI.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

type Task<R> = Box<dyn FnOnce() -> R + Send + 'static>;

pub struct Jobs<R: Send + 'static> {
    task_tx: Sender<Task<Option<R>>>,
    result_rx: Receiver<R>,
    busy: Arc<AtomicUsize>,
}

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
