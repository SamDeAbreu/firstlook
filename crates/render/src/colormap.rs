//! Colormaps sampled from their original sources (see `scripts/gen_colormaps.py`
//! and `assets/colormaps/LICENSES.md`).

use serde::{Deserialize, Serialize};

const ASSET: &[u8] = include_bytes!("../assets/colormaps.bin");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ColormapKind {
    Sequential,
    Diverging,
    Cyclic,
    Qualitative,
    Misc,
}

impl ColormapKind {
    fn from_byte(b: u8) -> Self {
        match b {
            0 => Self::Sequential,
            1 => Self::Diverging,
            2 => Self::Cyclic,
            3 => Self::Qualitative,
            _ => Self::Misc,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Sequential => "Sequential",
            Self::Diverging => "Diverging",
            Self::Cyclic => "Cyclic",
            Self::Qualitative => "Qualitative",
            Self::Misc => "Miscellaneous",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Colormap {
    pub name: String,
    pub family: String,
    pub license: String,
    pub kind: ColormapKind,
    /// 256 sRGB colors.
    pub lut: Vec<[u8; 3]>,
}

impl Colormap {
    /// Color at `t` in [0, 1] (linear interpolation between entries).
    pub fn sample(&self, t: f32, reversed: bool) -> [u8; 3] {
        let t = if t.is_nan() { 0.0 } else { t.clamp(0.0, 1.0) };
        let t = if reversed { 1.0 - t } else { t };
        let x = t * (self.lut.len() - 1) as f32;
        let i = (x.floor() as usize).min(self.lut.len() - 2);
        let f = x - i as f32;
        let (a, b) = (self.lut[i], self.lut[i + 1]);
        let mix = |p: u8, q: u8| (p as f32 + (q as f32 - p as f32) * f).round() as u8;
        [mix(a[0], b[0]), mix(a[1], b[1]), mix(a[2], b[2])]
    }
}

/// All built-in (and later, custom) colormaps, in a fixed order whose index
/// is the row in the GPU atlas.
#[derive(Debug, Clone)]
pub struct ColormapRegistry {
    maps: Vec<Colormap>,
}

impl Default for ColormapRegistry {
    fn default() -> Self {
        Self::builtin()
    }
}

impl ColormapRegistry {
    pub fn builtin() -> Self {
        Self {
            maps: parse(ASSET).unwrap_or_else(|e| {
                log::error!("colormap asset: {e}");
                vec![fallback_gray()]
            }),
        }
    }

    pub fn len(&self) -> usize {
        self.maps.len()
    }

    pub fn is_empty(&self) -> bool {
        self.maps.is_empty()
    }

    pub fn all(&self) -> &[Colormap] {
        &self.maps
    }

    pub fn get(&self, index: usize) -> &Colormap {
        &self.maps[index.min(self.maps.len() - 1)]
    }

    pub fn index_of(&self, name: &str) -> Option<usize> {
        self.maps
            .iter()
            .position(|m| m.name.eq_ignore_ascii_case(name))
    }

    /// RGBA8 atlas: one 256-texel row per map.
    pub fn atlas_rgba(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.maps.len() * 256 * 4);
        for m in &self.maps {
            for c in &m.lut {
                out.extend_from_slice(&[c[0], c[1], c[2], 255]);
            }
        }
        out
    }
}

fn fallback_gray() -> Colormap {
    Colormap {
        name: "gray".into(),
        family: "builtin".into(),
        license: "CC0-1.0".into(),
        kind: ColormapKind::Sequential,
        lut: (0..256).map(|i| [i as u8; 3]).collect(),
    }
}

fn parse(mut b: &[u8]) -> Result<Vec<Colormap>, String> {
    fn take<'a>(b: &mut &'a [u8], n: usize) -> Result<&'a [u8], String> {
        if b.len() < n {
            return Err("truncated".into());
        }
        let (h, t) = b.split_at(n);
        *b = t;
        Ok(h)
    }
    fn string(b: &mut &[u8]) -> Result<String, String> {
        let n = take(b, 1)?[0] as usize;
        Ok(String::from_utf8_lossy(take(b, n)?).into_owned())
    }
    if take(&mut b, 4)? != b"GSCM" {
        return Err("bad magic".into());
    }
    let hdr = take(&mut b, 4)?;
    let count = u16::from_le_bytes([hdr[2], hdr[3]]) as usize;
    let mut maps = Vec::with_capacity(count);
    for _ in 0..count {
        let name = string(&mut b)?;
        let family = string(&mut b)?;
        let license = string(&mut b)?;
        let kind = ColormapKind::from_byte(take(&mut b, 1)?[0]);
        let lut = take(&mut b, 768)?
            .chunks(3)
            .map(|c| [c[0], c[1], c[2]])
            .collect();
        maps.push(Colormap {
            name,
            family,
            license,
            kind,
            lut,
        });
    }
    Ok(maps)
}

#[cfg(test)]
mod tests {

    #[test]
    fn more_than_200_unique_maps_of_every_kind() {
        let r = ColormapRegistry::builtin();
        assert!(r.len() > 200, "{}", r.len());
        let mut names: Vec<String> = r.all().iter().map(|m| m.name.to_lowercase()).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), r.len(), "duplicate names");
        for k in [
            ColormapKind::Sequential,
            ColormapKind::Diverging,
            ColormapKind::Cyclic,
            ColormapKind::Qualitative,
            ColormapKind::Misc,
        ] {
            assert!(r.all().iter().any(|m| m.kind == k), "{k:?}");
        }
        for n in [
            "viridis",
            "balance",
            "batlow",
            "RdBu",
            "CET_L20",
            "rainforest",
        ] {
            assert!(r.index_of(n).is_some(), "{n}");
        }
        assert!(
            r.all()
                .iter()
                .all(|m| !m.license.is_empty() && m.lut.len() == 256)
        );
    }

    use super::*;

    #[test]
    fn builtin_parses() {
        let r = ColormapRegistry::builtin();
        assert!(r.len() >= 10);
        let v = r.get(r.index_of("viridis").unwrap());
        assert_eq!(v.lut.len(), 256);
        // viridis starts dark purple and ends yellow.
        assert_eq!(v.sample(0.0, false), [68, 1, 84]);
        assert_eq!(v.sample(1.0, false), [253, 231, 37]);
        assert_eq!(v.sample(0.0, true), [253, 231, 37]);
        assert_eq!(r.atlas_rgba().len(), r.len() * 1024);
        assert!(r.all().iter().all(|m| !m.license.is_empty()));
    }
}
