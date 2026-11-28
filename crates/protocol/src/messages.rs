//! Requests and responses.

use crate::Floats;
use crate::frame::{FrameError, read_frame, write_frame};
use firstlook_core::analysis::DerivedSpec;
use firstlook_core::model::DatasetMeta;
use firstlook_core::model::Variable;
use firstlook_core::selection::Hyperslab;
use firstlook_core::stats::Stats;
use firstlook_core::tiles::{TileKey, TileStats};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};

/// Server-side handle of an open dataset.
pub type Handle = u32;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Request {
    Hello {
        protocol: u32,
        client_version: String,
    },
    /// Round-trip measurement; `t` is echoed back.
    Ping {
        t: u64,
    },
    /// List a directory ("" or "~" = home).
    ListDir {
        path: String,
    },
    Open {
        path: String,
    },
    Close {
        handle: Handle,
    },
    ReadF32 {
        handle: Handle,
        var: String,
        slab: Hyperslab,
    },
    ReadF64 {
        handle: Handle,
        var: String,
        slab: Hyperslab,
    },
    ReadStrings {
        handle: Handle,
        var: String,
    },
    /// A multi-resolution tile, built next to the data (CF-decoded).
    Tile {
        handle: Handle,
        var: String,
        key: TileKey,
    },
    /// Decoded values along `along` with other dims at `fixed`.
    PointSeries {
        handle: Handle,
        var: String,
        along: usize,
        fixed: Vec<usize>,
    },
    /// Area mean along `along` over a box; `weights` per row of the box.
    AreaSeries {
        handle: Handle,
        var: String,
        along: usize,
        x: (usize, usize, usize),
        y: (usize, usize, usize),
        fixed: Vec<usize>,
        weights: Option<Vec<f64>>,
    },
    /// Statistics of a (decoded) hyperslab.
    Stats {
        handle: Handle,
        var: String,
        slab: Hyperslab,
    },
    /// Stop request `id` if it is still running.
    Cancel {
        id: u64,
    },
    /// Set the agent's block cache budget.
    SetCache {
        bytes: u64,
    },
    /// Add a derived variable to an open dataset (computed on the agent).
    Define {
        handle: Handle,
        spec: DerivedSpec,
    },
    /// Remove a derived variable.
    Undefine {
        handle: Handle,
        path: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    /// Seconds since the Unix epoch.
    pub modified: Option<i64>,
    /// Looks like NetCDF/HDF5 by extension.
    pub data_file: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WireTile {
    pub x0: usize,
    pub y0: usize,
    pub w: usize,
    pub h: usize,
    pub factor: usize,
    pub data: Floats,
    pub stats: TileStats,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorKind {
    Cancelled,
    NotFound,
    BadRequest,
    Version,
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Response {
    Hello {
        protocol: u32,
        agent_version: String,
        hostname: String,
        cpus: usize,
        home: String,
        cache_bytes: u64,
        /// Slurm job id when the agent runs inside a job.
        slurm_job: Option<String>,
    },
    Pong {
        t: u64,
    },
    Dir {
        path: String,
        entries: Vec<DirEntry>,
    },
    Opened {
        handle: Handle,
        meta: DatasetMeta,
    },
    Closed,
    F32 {
        shape: Vec<usize>,
        data: Floats,
    },
    F64 {
        shape: Vec<usize>,
        data: Vec<f64>,
    },
    Strings(Vec<String>),
    Tile(WireTile),
    Series(Floats),
    Stats(Stats),
    /// Metadata of a newly defined derived variable, and of any other
    /// variables defined with it (such as a section's distance coordinate).
    Defined {
        var: Variable,
        added: Vec<Variable>,
    },
    /// Paths removed by an undefine (the variable and helpers only it used).
    Removed(Vec<String>),
    Ok,
    Error {
        kind: ErrorKind,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Body {
    Request(Request),
    Response(Response),
}

/// A message with the id that pairs a response with its request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Envelope {
    pub id: u64,
    pub body: Body,
}

impl Envelope {
    pub fn encode(&self) -> Vec<u8> {
        postcard::to_stdvec(self).unwrap_or_default()
    }

    pub fn decode(bytes: &[u8]) -> Result<Envelope, FrameError> {
        postcard::from_bytes(bytes).map_err(|e| FrameError::Corrupt(e.to_string()))
    }

    /// Write as one frame; returns bytes written.
    pub fn send(&self, w: &mut dyn Write) -> Result<usize, FrameError> {
        write_frame(w, &self.encode())
    }

    /// Read one envelope; returns it and the bytes read.
    pub fn recv(r: &mut dyn Read) -> Result<(Envelope, usize), FrameError> {
        let (payload, n) = read_frame(r)?;
        Ok((Envelope::decode(&payload)?, n))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use firstlook_core::selection::DimSlice;
    use firstlook_core::tiles::PlaneKey;

    fn roundtrip(e: &Envelope) -> Envelope {
        let mut buf = Vec::new();
        e.send(&mut buf).unwrap();
        let (back, n) = Envelope::recv(&mut buf.as_slice()).unwrap();
        assert_eq!(n, buf.len());
        back
    }

    #[test]
    fn requests_roundtrip() {
        let reqs = vec![
            Request::Hello {
                protocol: 1,
                client_version: "0.1.0".into(),
            },
            Request::ListDir {
                path: "~/data".into(),
            },
            Request::ReadF32 {
                handle: 3,
                var: "/t".into(),
                slab: Hyperslab(vec![DimSlice::index(2), DimSlice::strided(0, 100, 3)]),
            },
            Request::Tile {
                handle: 1,
                var: "/sst".into(),
                key: TileKey {
                    plane: PlaneKey {
                        source: 9,
                        var: "/sst".into(),
                        x_dim: 2,
                        y_dim: 1,
                        fixed: vec![5, 0, 0],
                    },
                    level: 3,
                    tx: 1,
                    ty: 2,
                },
            },
            Request::AreaSeries {
                handle: 1,
                var: "/v".into(),
                along: 0,
                x: (2, 0, 10),
                y: (1, 5, 9),
                fixed: vec![0, 0, 0],
                weights: Some(vec![0.5, 1.0]),
            },
            Request::Cancel { id: 77 },
        ];
        for (i, r) in reqs.into_iter().enumerate() {
            let e = Envelope {
                id: i as u64,
                body: Body::Request(r),
            };
            assert_eq!(roundtrip(&e), e);
        }
    }

    #[test]
    fn floats_compress_losslessly() {
        let v: Vec<f32> = (0..65536)
            .map(|i| 280.0 + (i as f32 * 0.01).sin() * 10.0)
            .chain([f32::NAN, f32::INFINITY, -0.0])
            .collect();
        let e = Envelope {
            id: 1,
            body: Body::Response(Response::Series(Floats::from(v.clone()))),
        };
        let mut buf = Vec::new();
        e.send(&mut buf).unwrap();
        assert!(
            buf.len() < v.len() * 4 * 3 / 4,
            "{} bytes for {} floats",
            buf.len(),
            v.len()
        );
        let (back, _) = Envelope::recv(&mut buf.as_slice()).unwrap();
        let Body::Response(Response::Series(f)) = back.body else {
            panic!()
        };
        assert_eq!(f.len(), v.len());
        for (a, b) in f.0.iter().zip(&v) {
            assert_eq!(a.to_bits(), b.to_bits());
        }
    }

    #[test]
    fn frames_detect_damage() {
        let e = Envelope {
            id: 5,
            body: Body::Response(Response::Pong { t: 9 }),
        };
        let mut buf = Vec::new();
        e.send(&mut buf).unwrap();
        // Truncated stream.
        assert!(Envelope::recv(&mut &buf[..buf.len() - 1]).is_err());
        // Clean end of stream.
        assert!(matches!(
            Envelope::recv(&mut &[][..]),
            Err(FrameError::Closed)
        ));
        // Absurd length.
        let bad = [0xff, 0xff, 0xff, 0x7f, 0];
        assert!(matches!(
            Envelope::recv(&mut &bad[..]),
            Err(FrameError::TooLarge(_))
        ));
        // Garbage payload.
        let mut g = vec![4, 0, 0, 0, 0, 0xde, 0xad, 0xbe, 0xef];
        assert!(Envelope::recv(&mut g.as_slice()).is_err());
        g[4] = 9;
        assert!(Envelope::recv(&mut g.as_slice()).is_err());
    }

    #[test]
    fn metadata_roundtrip() {
        use firstlook_core::model::*;
        let meta = DatasetMeta {
            title: "x.nc".into(),
            format: "NetCDF-4".into(),
            root: Group {
                name: "/".into(),
                path: "/".into(),
                attrs: vec![Attribute {
                    name: "title".into(),
                    value: AttrValue::Str("t".into()),
                }],
                variables: vec![Variable {
                    name: "v".into(),
                    path: "/v".into(),
                    dims: vec![Dimension {
                        name: "x".into(),
                        len: 3,
                        unlimited: true,
                    }],
                    dtype: DType::I16,
                    attrs: vec![Attribute {
                        name: "scale_factor".into(),
                        value: AttrValue::Floats(vec![0.1]),
                    }],
                    storage: Storage {
                        chunks: Some(vec![3]),
                        filters: vec!["deflate".into()],
                    },
                }],
                ..Default::default()
            },
        };
        let e = Envelope {
            id: 2,
            body: Body::Response(Response::Opened { handle: 4, meta }),
        };
        assert_eq!(roundtrip(&e), e);
    }
}
