//! Time derived-variable overviews against the plain variable, with the file
//! in the OS page cache and a fresh block cache per run (best of 3).
//! Usage: cargo run --release -p firstlook-core --example derivtime FILE VAR LEVEL [WORKERS] [ONLY]
//! (ONLY: run the cases whose label contains it)
use firstlook_core::analysis::{DerivedSource, DerivedSpec, Method, Op, Step};
use firstlook_core::tiles::{PlaneKey, TileKey, get_tile, new_block_cache, tile_counts};
use firstlook_core::{CancelToken, DataSource, Variable, open::open_path};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

fn keys(src: &dyn DataSource, var: &Variable, level: u32) -> Vec<TileKey> {
    let shape = var.shape();
    let n = shape.len();
    let (ntx, nty) = tile_counts(shape[n - 1], shape[n - 2], level);
    let plane = PlaneKey {
        source: src.uid(),
        var: var.path.clone(),
        x_dim: n - 1,
        y_dim: n - 2,
        fixed: vec![0; n],
    };
    (0..nty)
        .flat_map(|ty| (0..ntx).map(move |tx| (tx, ty)))
        .map(|(tx, ty)| TileKey {
            plane: plane.clone(),
            level,
            tx,
            ty,
        })
        .collect()
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let path = std::path::Path::new(&a[1]);
    let _ = std::fs::read(path);
    let base = open_path(path).unwrap();
    let name = &a[2];
    let level: u32 = a[3].parse().unwrap();
    let workers: usize = a.get(4).map(|s| s.parse().unwrap()).unwrap_or(4);
    let var = base
        .metadata()
        .variable(&format!("/{name}"))
        .unwrap()
        .clone();
    let n = var.dims.len();
    let x = var.dims[n - 1].name.clone();
    let t = var.dims[0].name.clone();
    let expr = |e: &str| Op::Expr {
        src: e.into(),
        units: None,
        align: vec![],
        accuracy: 2,
        axes: Default::default(),
    };
    let cases: Vec<(&str, Option<Op>)> = vec![
        ("plain", None),
        (
            "∂/∂x (operator)",
            Some(Op::Derivative {
                var: var.path.clone(),
                steps: vec![Step {
                    dim: x.clone(),
                    order: 1,
                }],
                method: Method::FiniteDifference,
                accuracy: 2,
            }),
        ),
        ("ddx(v) (expression)", Some(expr(&format!("ddx({name})")))),
        (
            "v * 2 + 1 (expression)",
            Some(expr(&format!("{name} * 2 + 1"))),
        ),
        (
            "anomaly over time",
            Some(Op::Anomaly {
                var: var.path.clone(),
                dim: t,
                range: None,
            }),
        ),
    ];
    let only = a.get(5).cloned().unwrap_or_default();
    let cancel = CancelToken::new();
    for (label, op) in cases.into_iter().filter(|(l, _)| l.contains(only.as_str())) {
        let mut best = f64::INFINITY;
        for _ in 0..3 {
            let blocks = new_block_cache(2 << 30);
            let src: Arc<dyn DataSource> =
                Arc::new(DerivedSource::new(base.clone(), blocks.clone(), None));
            let v = match &op {
                None => var.clone(),
                Some(op) => src
                    .define(&DerivedSpec {
                        name: String::new(),
                        op: op.clone(),
                    })
                    .unwrap(),
            };
            let ks = keys(src.as_ref(), &v, level);
            let next = AtomicUsize::new(0);
            let t0 = Instant::now();
            std::thread::scope(|s| {
                for _ in 0..workers {
                    s.spawn(|| {
                        while let Some(k) = ks.get(next.fetch_add(1, Ordering::Relaxed)) {
                            get_tile(src.as_ref(), &blocks, &v, k, &cancel).unwrap();
                        }
                    });
                }
            });
            best = best.min(t0.elapsed().as_secs_f64() * 1e3);
        }
        println!("{label:28} {best:8.1} ms");
    }
}
