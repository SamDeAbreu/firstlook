//! Float arrays on the wire: byte-shuffled, then LZ4-compressed.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::sync::Arc;

/// An `f32` array that serializes compactly (lossless).
#[derive(Debug, Clone, PartialEq)]
pub struct Floats(pub Arc<[f32]>);

impl Floats {
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<Vec<f32>> for Floats {
    fn from(v: Vec<f32>) -> Self {
        Floats(v.into())
    }
}

impl From<Arc<[f32]>> for Floats {
    fn from(v: Arc<[f32]>) -> Self {
        Floats(v)
    }
}

/// Group byte k of every value together (as HDF5's shuffle filter), so the
/// slowly varying exponent and high mantissa bytes compress well.
pub fn shuffle(values: &[f32]) -> Vec<u8> {
    let n = values.len();
    let mut out = vec![0u8; n * 4];
    for (i, v) in values.iter().enumerate() {
        let b = v.to_le_bytes();
        out[i] = b[0];
        out[n + i] = b[1];
        out[2 * n + i] = b[2];
        out[3 * n + i] = b[3];
    }
    out
}

pub fn unshuffle(bytes: &[u8], n: usize) -> Option<Vec<f32>> {
    if bytes.len() != n * 4 {
        return None;
    }
    Some(
        (0..n)
            .map(|i| {
                f32::from_le_bytes([bytes[i], bytes[n + i], bytes[2 * n + i], bytes[3 * n + i]])
            })
            .collect(),
    )
}

#[derive(Serialize, Deserialize)]
struct Packed {
    n: u64,
    lz4: Vec<u8>,
}

impl Serialize for Floats {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let shuffled = shuffle(&self.0);
        Packed {
            n: self.0.len() as u64,
            lz4: lz4_flex::compress(&shuffled),
        }
        .serialize(s)
    }
}

impl<'de> Deserialize<'de> for Floats {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let p = Packed::deserialize(d)?;
        let n = usize::try_from(p.n).map_err(D::Error::custom)?;
        if n > (1 << 31) {
            return Err(D::Error::custom("array too large"));
        }
        let raw = lz4_flex::decompress(&p.lz4, n * 4).map_err(D::Error::custom)?;
        let v = unshuffle(&raw, n).ok_or_else(|| D::Error::custom("bad array length"))?;
        Ok(Floats(v.into()))
    }
}

/// Values for display as 16-bit half floats of `(v − offset) / half`,
/// where offset and half center and scale the finite values onto [−1, 1]:
/// each value comes back within 1/2048 of the data's range, the precision
/// the GPU keeps anyway. About half the bytes of [`Floats`] on the wire.
#[derive(Debug, Clone, PartialEq)]
pub struct Halves {
    pub offset: f32,
    pub half: f32,
    pub bits: Vec<u16>,
}

impl Halves {
    pub fn quantize(values: &[f32]) -> Halves {
        let (mut lo, mut hi) = (f32::INFINITY, f32::NEG_INFINITY);
        for &v in values.iter().filter(|v| v.is_finite()) {
            lo = lo.min(v);
            hi = hi.max(v);
        }
        let (offset, half) = if lo <= hi {
            let h = (hi - lo) / 2.0;
            (lo + h, if h > 0.0 { h } else { 1.0 })
        } else {
            (0.0, 1.0)
        };
        let bits = values
            .iter()
            .map(|&v| half::f16::from_f32((v - offset) / half).to_bits())
            .collect();
        Halves { offset, half, bits }
    }

    pub fn values(&self) -> Vec<f32> {
        self.bits
            .iter()
            .map(|&b| half::f16::from_bits(b).to_f32() * self.half + self.offset)
            .collect()
    }
}

#[derive(Serialize, Deserialize)]
struct PackedHalves {
    offset: f32,
    half: f32,
    n: u64,
    lz4: Vec<u8>,
}

impl Serialize for Halves {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        // Byte-shuffled as Floats: high bytes together, low bytes together.
        let n = self.bits.len();
        let mut shuffled = vec![0u8; n * 2];
        for (i, b) in self.bits.iter().enumerate() {
            let [lo, hi] = b.to_le_bytes();
            shuffled[i] = lo;
            shuffled[n + i] = hi;
        }
        PackedHalves {
            offset: self.offset,
            half: self.half,
            n: n as u64,
            lz4: lz4_flex::compress(&shuffled),
        }
        .serialize(s)
    }
}

impl<'de> Deserialize<'de> for Halves {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let p = PackedHalves::deserialize(d)?;
        let n = usize::try_from(p.n).map_err(D::Error::custom)?;
        if n > (1 << 31) {
            return Err(D::Error::custom("array too large"));
        }
        let raw = lz4_flex::decompress(&p.lz4, n * 2).map_err(D::Error::custom)?;
        if raw.len() != n * 2 {
            return Err(D::Error::custom("bad array length"));
        }
        let bits = (0..n)
            .map(|i| u16::from_le_bytes([raw[i], raw[n + i]]))
            .collect();
        Ok(Halves {
            offset: p.offset,
            half: p.half,
            bits,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halves_keep_values_within_a_2048th_of_their_range() {
        for (lo, hi) in [
            (99_000.0f32, 103_000.0),
            (1e-9, 5e-9),
            (-40.0, 30.0),
            (280.0, 280.5),
        ] {
            let mut v: Vec<f32> = (0..=1000)
                .map(|i| lo + (hi - lo) * i as f32 / 1000.0)
                .collect();
            v.push(f32::NAN);
            let h = Halves::quantize(&v);
            let bytes = postcard::to_stdvec(&h).unwrap();
            let back: Halves = postcard::from_bytes(&bytes).unwrap();
            assert_eq!(back, h);
            let w = back.values();
            assert!(w[v.len() - 1].is_nan());
            for (a, b) in v.iter().zip(&w).take(v.len() - 1) {
                assert!((a - b).abs() <= (hi - lo) / 2048.0, "{a} came back as {b}");
            }
        }
        // Nothing finite: still decodes.
        assert!(Halves::quantize(&[f32::NAN]).values()[0].is_nan());
    }
}
