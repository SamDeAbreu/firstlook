//! Tile values on the wire, compressed with zstd.
//!
//! - **Exact** (level 0, where a value is a single cell of the file):
//!   byte-shuffled `f32` and zstd, lossless.
//! - **Means** (levels ≥ 1, where each value is the mean of 2^L × 2^L
//!   cells, shown as colour): 16-bit codes over the tile's own [min, max]
//!   (one code is NaN), the difference from the value to the left (from
//!   the value above at the start of a row), byte-shuffled, then zstd.
//!   Each value comes back within 1/131068 of the tile's range: far below
//!   what a colour or a printed readout shows. A tile with infinities is
//!   sent exact.
//!
//! Decoding is pure Rust (it runs in the browser too). The agent may
//! install a faster native compressor with [`set_compressor`].

use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

/// Codes for finite values: 0..=MAX_CODE; `NAN_CODE` is NaN.
const MAX_CODE: u16 = 65534;
const NAN_CODE: u16 = 65535;

/// How a tile's values were packed.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum Codec {
    /// Byte-shuffled `f32`, zstd.
    Exact,
    /// 16-bit codes over `[lo, hi]`, row-wise differences, byte-shuffled, zstd.
    Means { lo: f32, hi: f32 },
}

/// A tile's values, compressed (see the module docs).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PackedTile {
    pub codec: Codec,
    /// Number of values, and values per row.
    pub n: u64,
    pub w: u32,
    pub bytes: Vec<u8>,
}

type Compressor = fn(&[u8]) -> Vec<u8>;
static COMPRESSOR: OnceLock<Compressor> = OnceLock::new();

/// Use `f` (which must write a standard zstd frame) to compress tiles in
/// this process instead of the pure-Rust encoder. The first call wins.
pub fn set_compressor(f: Compressor) {
    let _ = COMPRESSOR.set(f);
}

fn compress(bytes: &[u8]) -> Vec<u8> {
    match COMPRESSOR.get() {
        Some(f) => f(bytes),
        None => {
            ruzstd::encoding::compress_to_vec(bytes, ruzstd::encoding::CompressionLevel::Fastest)
        }
    }
}

fn decompress(bytes: &[u8], len: usize) -> Result<Vec<u8>, String> {
    let mut out = vec![0u8; len];
    let n = ruzstd::decoding::FrameDecoder::new()
        .decode_all(bytes, &mut out)
        .map_err(|e| e.to_string())?;
    if n != len {
        return Err(format!("tile data has {n} bytes, expected {len}"));
    }
    Ok(out)
}

impl PackedTile {
    /// Lossless.
    pub fn exact(values: &[f32], w: usize) -> PackedTile {
        PackedTile {
            codec: Codec::Exact,
            n: values.len() as u64,
            w: w as u32,
            bytes: compress(&crate::floats::shuffle(values)),
        }
    }

    /// Means for display: 16-bit codes over the tile's range (exact when
    /// that is not possible, as for a tile holding infinities).
    pub fn means(values: &[f32], w: usize) -> PackedTile {
        let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
        for &v in values {
            if v.is_infinite() {
                return PackedTile::exact(values, w);
            }
            if !v.is_nan() {
                lo = lo.min(v);
                hi = hi.max(v);
            }
        }
        if w == 0 || lo > hi {
            // All NaN (or empty): codes are all NaN_CODE, any range does.
            (lo, hi) = (0.0, 0.0);
        }
        let scale = if hi > lo {
            MAX_CODE as f64 / (hi as f64 - lo as f64)
        } else {
            0.0
        };
        let code = |v: f32| -> u16 {
            if v.is_nan() {
                NAN_CODE
            } else {
                (((v as f64 - lo as f64) * scale).round() as i64).clamp(0, MAX_CODE as i64) as u16
            }
        };
        let n = values.len();
        let mut out = vec![0u8; n * 2];
        let mut prev = 0u16;
        for (i, &v) in values.iter().enumerate() {
            let q = code(v);
            // Predict from the left, or from above at the start of a row.
            let p = if w > 0 && i % w == 0 {
                if i >= w { code(values[i - w]) } else { 0 }
            } else {
                prev
            };
            let [a, b] = q.wrapping_sub(p).to_le_bytes();
            out[i] = a;
            out[n + i] = b;
            prev = q;
        }
        PackedTile {
            codec: Codec::Means { lo, hi },
            n: n as u64,
            w: w as u32,
            bytes: compress(&out),
        }
    }

    pub fn len(&self) -> usize {
        self.n as usize
    }

    pub fn is_empty(&self) -> bool {
        self.n == 0
    }

    /// The values.
    pub fn values(&self) -> Result<Vec<f32>, String> {
        let n = usize::try_from(self.n).map_err(|e| e.to_string())?;
        if n > (1 << 31) {
            return Err("tile too large".into());
        }
        match self.codec {
            Codec::Exact => {
                let raw = decompress(&self.bytes, n * 4)?;
                crate::floats::unshuffle(&raw, n).ok_or_else(|| "bad tile length".into())
            }
            Codec::Means { lo, hi } => {
                let w = self.w as usize;
                if w == 0 && n > 0 {
                    return Err("tile without a width".into());
                }
                let raw = decompress(&self.bytes, n * 2)?;
                let step = (hi as f64 - lo as f64) / MAX_CODE as f64;
                let mut codes = vec![0u16; n];
                let mut prev = 0u16;
                for i in 0..n {
                    let d = u16::from_le_bytes([raw[i], raw[n + i]]);
                    let p = if i % w == 0 {
                        if i >= w { codes[i - w] } else { 0 }
                    } else {
                        prev
                    };
                    let q = p.wrapping_add(d);
                    codes[i] = q;
                    prev = q;
                }
                Ok(codes
                    .into_iter()
                    .map(|q| match q {
                        NAN_CODE => f32::NAN,
                        MAX_CODE => hi,
                        q => (lo as f64 + q as f64 * step) as f32,
                    })
                    .collect())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(w: usize, h: usize, lo: f32, hi: f32) -> Vec<f32> {
        (0..w * h)
            .map(|i| {
                let (x, y) = ((i % w) as f32, (i / w) as f32);
                let s = ((x * 0.05).sin() * (y * 0.03).cos() + 1.0) / 2.0;
                lo + (hi - lo) * s
            })
            .collect()
    }

    #[test]
    fn exact_tiles_are_lossless() {
        let mut v = field(256, 200, 270.0, 310.0);
        v[7] = f32::NAN;
        v[8] = f32::INFINITY;
        v[9] = -0.0;
        let p = PackedTile::exact(&v, 256);
        assert!(p.bytes.len() < v.len() * 4);
        let back = p.values().unwrap();
        assert_eq!(back.len(), v.len());
        for (a, b) in v.iter().zip(&back) {
            assert_eq!(a.to_bits(), b.to_bits());
        }
    }

    #[test]
    fn means_keep_values_within_a_131068th_of_the_tile_range() {
        for (lo, hi) in [
            (99_000.0f32, 103_000.0),
            (1e-9, 5e-9),
            (-40.0, 30.0),
            (5.0, 5.0),
        ] {
            let (w, h) = (256, 129);
            let mut v = field(w, h, lo, hi);
            for i in (0..v.len()).step_by(97) {
                v[i] = f32::NAN;
            }
            let p = PackedTile::means(&v, w);
            assert!(matches!(p.codec, Codec::Means { .. }));
            // Through the wire format.
            let bytes = postcard::to_stdvec(&p).unwrap();
            assert!(bytes.len() < v.len() * 2, "{} bytes", bytes.len());
            let p: PackedTile = postcard::from_bytes(&bytes).unwrap();
            let back = p.values().unwrap();
            let tol = (hi - lo) as f64 / 131068.0 * 1.01 + (hi.abs() as f64) * 1e-7;
            for (a, b) in v.iter().zip(&back) {
                if a.is_nan() {
                    assert!(b.is_nan());
                } else {
                    assert!((*a as f64 - *b as f64).abs() <= tol, "{a} came back as {b}");
                }
            }
            // The extremes come back exactly.
            let max = v
                .iter()
                .copied()
                .filter(|x| !x.is_nan())
                .fold(f32::MIN, f32::max);
            assert!(back.contains(&max));
        }
    }

    #[test]
    fn odd_tiles_still_decode() {
        // All NaN, empty, a single column, and infinities (sent exact).
        assert!(
            PackedTile::means(&[f32::NAN; 6], 2)
                .values()
                .unwrap()
                .iter()
                .all(|v| v.is_nan())
        );
        assert!(PackedTile::means(&[], 0).values().unwrap().is_empty());
        let col = [1.0, 2.0, 3.0, f32::NAN];
        let back = PackedTile::means(&col, 1).values().unwrap();
        assert_eq!(&back[..3], &[1.0, 2.0, 3.0]);
        let inf = [1.0, f32::NEG_INFINITY, 2.0];
        let p = PackedTile::means(&inf, 3);
        assert_eq!(p.codec, Codec::Exact);
        assert_eq!(p.values().unwrap(), inf);
        // Damage is an error, not a panic.
        let mut bad = PackedTile::means(&col, 1);
        bad.n = 1000;
        assert!(bad.values().is_err());
    }
}
