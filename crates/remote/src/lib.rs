//! Remote mode: talk to a `firstlook agent` over any byte stream.
//!
//! - [`session::Session`]: one connection; many requests in flight,
//!   cancellation, round-trip measurement, clean failure when the link drops.
//! - [`transport`]: child processes (local agent, `ssh`), simulated latency.
//! - [`source::RemoteHost`] / [`source::RemoteSource`]: a remote dataset
//!   that implements [`firstlook_core::DataSource`] and computes tiles and
//!   series on the agent, and survives reconnects.

pub mod launch;
pub mod session;
pub mod source;
pub mod ssh;
pub mod transport;

pub use session::{AgentInfo, Session};
pub use source::{RemoteHost, RemoteSource};
