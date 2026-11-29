//! Remote mode: talk to a `firstlook agent` over any byte stream.
//!
//! - [`session::Session`]: one connection; many requests in flight,
//!   cancellation, round-trip measurement, clean failure when the link drops.
//! - [`transport`]: child processes (local agent, `ssh`), simulated latency.
//! - [`source::RemoteHost`] / [`source::RemoteSource`]: a remote dataset
//!   that implements [`firstlook_core::DataSource`] and computes tiles and
//!   series on the agent, and survives reconnects.

mod common;
#[cfg(not(target_arch = "wasm32"))]
pub mod launch;
#[cfg(not(target_arch = "wasm32"))]
pub mod session;
/// In the browser: a WebSocket to `firstlook serve`.
#[cfg(target_arch = "wasm32")]
#[path = "web_session.rs"]
pub mod session;
pub mod source;
#[cfg(not(target_arch = "wasm32"))]
pub mod ssh;
#[cfg(not(target_arch = "wasm32"))]
pub mod transport;

pub use session::{AgentInfo, Session};
pub use source::{RemoteHost, RemoteSource};
