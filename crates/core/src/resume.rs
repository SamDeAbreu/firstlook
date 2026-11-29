//! Resumable jobs, for the browser, where nothing may block waiting for
//! the network.
//!
//! The app's background jobs call data sources synchronously. In the
//! browser they run on the page's only thread, so a call that needs an
//! answer from the server cannot wait for it. Instead it sends the request,
//! marks the running job as pending and fails with [`Error::Pending`]; the
//! job runner throws the job's result away and runs the job again once the
//! answer has arrived. Answers are kept per job, keyed by the request and
//! how many identical requests came before it in the same attempt, so on
//! the next run the calls already answered return at once and the job gets
//! further, even if it now skips a call it made before.
//!
//! Everything here is a no-op outside a job (and on native targets, where
//! jobs run on threads and calls block).
//!
//! [`Error::Pending`]: crate::Error::Pending

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

thread_local! {
    static JOB: Cell<Option<u64>> = const { Cell::new(None) };
    static SEEN: RefCell<HashMap<u64, u32>> = RefCell::new(HashMap::new());
    static PENDING: Cell<bool> = const { Cell::new(false) };
    static LIVE: RefCell<std::collections::HashSet<u64>> = RefCell::new(Default::default());
    static READY: RefCell<Vec<u64>> = const { RefCell::new(Vec::new()) };
    static NEXT: Cell<u64> = const { Cell::new(1) };
}

/// A new job id, unique on this thread (across every job runner).
pub fn new_job() -> u64 {
    NEXT.with(|n| {
        let id = n.get();
        n.set(id + 1);
        id
    })
}

/// Identifies one call of a job: the job, the request's hash and how many
/// identical requests the attempt made before.
pub type CallKey = (u64, u64, u32);

/// Run `f` as (one attempt of) job `job`. Returns its result and whether
/// it ended waiting for an answer.
pub fn run<R>(job: u64, f: impl FnOnce() -> R) -> (R, bool) {
    LIVE.with(|l| l.borrow_mut().insert(job));
    JOB.with(|j| j.set(Some(job)));
    SEEN.with(|s| s.borrow_mut().clear());
    PENDING.with(|p| p.set(false));
    let r = f();
    JOB.with(|j| j.set(None));
    (r, PENDING.with(|p| p.replace(false)))
}

/// The key of a call with request hash `hash` in the running job, or
/// `None` outside a job.
pub fn call_key(hash: u64) -> Option<CallKey> {
    let job = JOB.with(|j| j.get())?;
    let n = SEEN.with(|s| {
        let mut s = s.borrow_mut();
        let n = s.entry(hash).or_insert(0);
        *n += 1;
        *n - 1
    });
    Some((job, hash, n))
}

/// The running job must wait for an answer.
pub fn mark_pending() {
    PENDING.with(|p| p.set(true));
}

/// Job `job` is over: its stored answers can go.
pub fn finish(job: u64) {
    LIVE.with(|l| l.borrow_mut().remove(&job));
}

/// Whether job `job` may still ask for its stored answers.
pub fn is_live(job: u64) -> bool {
    LIVE.with(|l| l.borrow().contains(&job))
}

/// An answer for job `job` arrived: run it again.
pub fn wake(job: u64) {
    READY.with(|r| r.borrow_mut().push(job));
}

/// Jobs woken since the last call.
pub fn take_ready() -> Vec<u64> {
    READY.with(|r| std::mem::take(&mut *r.borrow_mut()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_calls_are_counted_per_attempt() {
        let ((a, b, c), pending) = run(7, || (call_key(5), call_key(9), call_key(5)));
        assert_eq!(a, Some((7, 5, 0)));
        assert_eq!(b, Some((7, 9, 0)));
        assert_eq!(c, Some((7, 5, 1)));
        assert!(!pending);
        let (_, pending) = run(7, || {
            assert_eq!(call_key(5), Some((7, 5, 0)));
            mark_pending();
        });
        assert!(pending);
        assert_eq!(call_key(5), None);
    }
}
