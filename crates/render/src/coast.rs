//! Coastlines from Natural Earth (public domain), at 1:110m for world views
//! and 1:50m when zoomed in. See `scripts/gen_coastlines.py`.

use std::sync::OnceLock;

const COAST_110M: &[u8] = include_bytes!("../assets/coast_110m.bin");
const COAST_50M: &[u8] = include_bytes!("../assets/coast_50m.bin");

/// A polyline of (lon, lat) points in degrees.
pub type Polyline = Vec<[f64; 2]>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detail {
    /// 1:110 million: a few thousand points.
    Coarse,
    /// 1:50 million: about 60 000 points.
    Medium,
}

/// Coastlines at `detail`, parsed once.
pub fn coastlines(detail: Detail) -> &'static [Polyline] {
    static COARSE: OnceLock<Vec<Polyline>> = OnceLock::new();
    static MEDIUM: OnceLock<Vec<Polyline>> = OnceLock::new();
    match detail {
        Detail::Coarse => COARSE.get_or_init(|| parse(COAST_110M)),
        Detail::Medium => MEDIUM.get_or_init(|| parse(COAST_50M)),
    }
}

fn parse(b: &[u8]) -> Vec<Polyline> {
    let u32_at = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap()) as usize;
    let i16_at = |i: usize| i16::from_le_bytes(b[i..i + 2].try_into().unwrap()) as f64 / 100.0;
    if b.len() < 8 || &b[..4] != b"FLCL" {
        log::error!("coastline asset is damaged");
        return vec![];
    }
    let n = u32_at(4);
    let mut i = 8;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        if i + 4 > b.len() {
            break;
        }
        let m = u32_at(i);
        i += 4;
        if i + 4 * m > b.len() {
            break;
        }
        out.push(
            (0..m)
                .map(|k| [i16_at(i + 4 * k), i16_at(i + 4 * k + 2)])
                .collect(),
        );
        i += 4 * m;
    }
    out
}

/// Lines of a graticule every `step` degrees, sampled every degree.
pub fn graticule(step: f64) -> Vec<Polyline> {
    let mut out = Vec::new();
    let mut lon = -180.0;
    while lon < 180.0 {
        out.push((-90..=90).map(|lat| [lon, lat as f64]).collect());
        lon += step;
    }
    let mut lat = -90.0 + step;
    while lat < 90.0 {
        out.push((-180..=180).map(|l| [l as f64, lat]).collect());
        lat += step;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coastlines_parse() {
        let c = coastlines(Detail::Coarse);
        let m = coastlines(Detail::Medium);
        assert!(c.len() > 100 && m.len() > 1000);
        let pts: usize = m.iter().map(Vec::len).sum();
        assert!(pts > 50_000);
        assert!(
            m.iter()
                .flatten()
                .all(|p| p[0].abs() <= 180.0 && p[1].abs() <= 90.0)
        );
    }
}
