//! Length-prefixed frames on a byte stream.

use std::io::{self, Read, Write};

/// Largest frame accepted (256 MiB): guards against corrupt streams.
pub const MAX_FRAME: usize = 256 << 20;
const FLAG_LZ4: u8 = 1;
/// Payloads above this size are tried with LZ4.
const COMPRESS_OVER: usize = 2048;

#[derive(Debug)]
pub enum FrameError {
    Io(io::Error),
    TooLarge(usize),
    Corrupt(String),
    /// The other side closed the stream cleanly.
    Closed,
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrameError::Io(e) => write!(f, "{e}"),
            FrameError::TooLarge(n) => write!(f, "frame of {n} bytes exceeds the limit"),
            FrameError::Corrupt(m) => write!(f, "corrupt frame: {m}"),
            FrameError::Closed => write!(f, "connection closed"),
        }
    }
}

impl std::error::Error for FrameError {}

impl From<io::Error> for FrameError {
    fn from(e: io::Error) -> Self {
        if e.kind() == io::ErrorKind::UnexpectedEof {
            FrameError::Closed
        } else {
            FrameError::Io(e)
        }
    }
}

/// Write one frame (compressing it when that helps) and flush.
pub fn write_frame(w: &mut dyn Write, payload: &[u8]) -> Result<usize, FrameError> {
    let frame = encode_frame(payload, true, MAX_FRAME)?;
    w.write_all(&frame)?;
    w.flush()?;
    Ok(frame.len())
}

/// A whole frame (header and body) for `payload`, LZ4-compressed when
/// `compress` and that helps; `TooLarge` if the body exceeds `limit`.
/// Nothing is written, so a frame too large leaves the stream intact.
pub fn encode_frame(payload: &[u8], compress: bool, limit: usize) -> Result<Vec<u8>, FrameError> {
    let lz4 = if compress && payload.len() > COMPRESS_OVER {
        let c = lz4_flex::compress_prepend_size(payload);
        (c.len() + 64 < payload.len()).then_some(c)
    } else {
        None
    };
    let (flag, body) = match &lz4 {
        Some(c) => (FLAG_LZ4, c.as_slice()),
        None => (0, payload),
    };
    if body.len() > limit.min(MAX_FRAME) {
        return Err(FrameError::TooLarge(body.len()));
    }
    let mut frame = Vec::with_capacity(5 + body.len());
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.push(flag);
    frame.extend_from_slice(body);
    Ok(frame)
}

/// Read one frame; returns the payload and the bytes read from the stream.
pub fn read_frame(r: &mut dyn Read) -> Result<(Vec<u8>, usize), FrameError> {
    let mut head = [0u8; 5];
    // A clean close between frames is `Closed`, not an error.
    let mut got = 0;
    while got < head.len() {
        match r.read(&mut head[got..]) {
            Ok(0) if got == 0 => return Err(FrameError::Closed),
            Ok(0) => {
                return Err(FrameError::Corrupt(
                    "stream ended inside a frame header".into(),
                ));
            }
            Ok(n) => got += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    let len = u32::from_le_bytes([head[0], head[1], head[2], head[3]]) as usize;
    if len > MAX_FRAME {
        return Err(FrameError::TooLarge(len));
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    let payload = match head[4] {
        0 => body,
        FLAG_LZ4 => lz4_flex::decompress_size_prepended(&body)
            .map_err(|e| FrameError::Corrupt(e.to_string()))?,
        f => return Err(FrameError::Corrupt(format!("unknown flags {f}"))),
    };
    Ok((payload, 5 + len))
}
