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
//!   own, which roughly halves float fields losslessly. Tiles
//!   ([`PackedTile`]) use zstd, and are 16-bit over their own range above
//!   full resolution. A frame whose arrays are compressed already is not
//!   compressed again.
//!
//! The first exchange is [`Request::Hello`]; both sides refuse a different
//! [`PROTOCOL_VERSION`].

mod floats;
mod frame;
mod messages;
mod packed;

pub use floats::{Floats, Halves};
pub use frame::{FrameError, MAX_FRAME, encode_frame, read_frame, write_frame};
pub use messages::*;
pub use packed::{Codec, PackedTile, set_compressor};

/// Printed by `firstlook agent --stdio` before the first frame, so a client
/// can skip anything shell start-up files wrote to stdout.
pub const AGENT_MARKER: &[u8] = b"\n@@FIRSTLOOK-AGENT-1@@\n";

/// Read and discard bytes up to and including [`AGENT_MARKER`]; returns
/// what was skipped (for error messages). Gives up after 1 MiB.
pub fn skip_to_marker(r: &mut dyn std::io::Read) -> std::io::Result<String> {
    let mut seen: Vec<u8> = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        match r.read(&mut byte)? {
            0 => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    format!(
                        "the agent exited before starting: {}",
                        String::from_utf8_lossy(&seen).trim()
                    ),
                ));
            }
            _ => seen.push(byte[0]),
        }
        if seen.ends_with(AGENT_MARKER) {
            seen.truncate(seen.len() - AGENT_MARKER.len());
            return Ok(String::from_utf8_lossy(&seen).into_owned());
        }
        if seen.len() > 1 << 20 {
            return Err(std::io::Error::other(
                "no FirstLook agent on the other end (1 MiB of unrelated output)",
            ));
        }
    }
}

/// Protocol version. Client and agent refuse to talk across versions.
pub const PROTOCOL_VERSION: u32 = 14;

/// What `firstlook --version` prints after the program name: the release,
/// the protocol and the build (git commit), so the client can tell whether
/// an installed agent is exactly its own before starting it. An agent from
/// other code (even with the same protocol) is offered for replacement, so
/// app and agent never disagree about what a request means. Keep the
/// number in step with [`PROTOCOL_VERSION`] (a test checks).
pub const VERSION_STRING: &str = concat!(
    env!("CARGO_PKG_VERSION"),
    " protocol 14 build ",
    env!("FIRSTLOOK_BUILD")
);

/// The build (short git commit) this program was made from, or `unknown`.
pub const BUILD: &str = env!("FIRSTLOOK_BUILD");

pub use firstlook_core::VERSION as FIRSTLOOK_VERSION;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_skips_noise() {
        let mut stream: Vec<u8> = b"Welcome to Bouchet!\nmodule loaded\n".to_vec();
        stream.extend_from_slice(AGENT_MARKER);
        stream.extend_from_slice(b"FRAMES");
        let mut r = stream.as_slice();
        let skipped = skip_to_marker(&mut r).unwrap();
        assert!(skipped.contains("Welcome"));
        assert_eq!(r, b"FRAMES");
        assert!(
            skip_to_marker(&mut &b"bash: firstlook: command not found\n"[..])
                .unwrap_err()
                .to_string()
                .contains("command not found")
        );
    }
}
