//! Time the read a volume pane makes: one time step of a 4-D variable,
//! strided so each side is at most 256 and the total at most 12 M voxels.
//! Usage: cargo run --release -p firstlook-core --example volread FILE VAR [T] [STEPS]
//! (STEPS > 1 reads that many time steps from T in one call.)
use firstlook_core::{CancelToken, DimSlice, Hyperslab, open::open_path};
use std::time::Instant;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let src = open_path(std::path::Path::new(&a[1])).unwrap();
    let meta = src.metadata();
    let var = meta.variable(&format!("/{}", a[2])).unwrap().clone();
    let t: usize = a.get(3).map(|s| s.parse().unwrap()).unwrap_or(0);
    let steps: usize = a.get(4).map(|s| s.parse().unwrap()).unwrap_or(1);
    let shape = var.shape();
    let drawn = [shape.len() - 1, shape.len() - 2, shape.len() - 3];
    let mut stride: Vec<usize> = drawn
        .iter()
        .map(|&d| shape[d].div_ceil(256).max(1))
        .collect();
    while drawn
        .iter()
        .zip(&stride)
        .map(|(&d, &s)| shape[d].div_ceil(s))
        .product::<usize>()
        > 12_000_000
    {
        let k = (0..3).max_by_key(|&k| shape[drawn[k]] / stride[k]).unwrap();
        stride[k] += 1;
    }
    let slab = Hyperslab(
        (0..shape.len())
            .map(|d| match drawn.iter().position(|&x| x == d) {
                Some(k) => DimSlice {
                    start: 0,
                    count: shape[d].div_ceil(stride[k]),
                    stride: stride[k],
                },
                None if d == 0 => DimSlice {
                    start: t,
                    count: steps,
                    stride: 1,
                },
                None => DimSlice::index(t),
            })
            .collect(),
    );
    let t0 = Instant::now();
    let arr = src.read_f32(&var.path, &slab, &CancelToken::new()).unwrap();
    let dt = t0.elapsed();
    let sum: f64 = arr.data.iter().map(|&v| v as f64).sum();
    println!(
        "{:<12} {:>8.2} s  {:?} -> {:?}  (checksum {:.3e})",
        std::path::Path::new(&a[1])
            .file_stem()
            .unwrap()
            .to_string_lossy(),
        dt.as_secs_f64(),
        shape,
        arr.shape,
        sum
    );
}
