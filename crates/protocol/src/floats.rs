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
