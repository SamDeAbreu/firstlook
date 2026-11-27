//! Gridscope's data protocol (milestone 3).
//!
//! The protocol carries metadata, slices, decimated tiles, statistics and
//! directory listings between a client and a data server (in-process, the
//! `gridscope agent --stdio` process over SSH, or a WebSocket). It is
//! defined here so the crate boundary exists from the start; messages and
//! framing arrive in milestone 3.

/// Protocol version. Client and agent refuse to talk across versions.
pub const PROTOCOL_VERSION: u32 = 0;

pub use gridscope_core::VERSION as GRIDSCOPE_VERSION;
