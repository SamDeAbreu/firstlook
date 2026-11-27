//! FirstLook's data protocol.
//!
//! A client (the desktop app, or the browser) talks to a data server (the
//! `firstlook agent` process next to the files, or an in-process server)
//! over any ordered byte stream: SSH stdio, a WebSocket, a pipe.
//!
//! - **Frames**: `u32` little-endian length, one flag byte, payload. Flag bit
//!   0 marks an LZ4-compressed payload.
//! - **Payload**: an [`Envelope`] encoded with `postcard`: a request id and a
//!   [`Request`] or [`Response`]. Ids let many requests be in flight at once;
//!   responses may arrive in any order, and [`Request::Cancel`] stops one.
//! - **Arrays** ([`Floats`]) are byte-shuffled and LZ4-compressed on their
//!   own, which roughly halves float fields losslessly.
//!
//! The first exchange is [`Request::Hello`]; both sides refuse a different
//! [`PROTOCOL_VERSION`].

mod floats;
mod frame;
mod messages;

pub use floats::Floats;
pub use frame::{FrameError, MAX_FRAME, read_frame, write_frame};
pub use messages::*;

/// Protocol version. Client and agent refuse to talk across versions.
pub const PROTOCOL_VERSION: u32 = 1;

pub use firstlook_core::VERSION as FIRSTLOOK_VERSION;
