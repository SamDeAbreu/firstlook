//! Time `mesh::load` on a file: `mesh_load FILE VAR [MAX_CELLS [DUMP]]`.
use firstlook_core::{CancelToken, DataSource};
use std::io::Write;
use std::time::Instant;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let src = firstlook_core::backends::netcdf::NetcdfSource::open(std::path::Path::new(&a[1]))
        .expect("open");
    let meta = src.metadata();
    let var = meta.variable(&a[2]).expect("variable").clone();
    let spec = firstlook_core::mesh::detect(&meta, &var).expect("a mesh");
    let max = a.get(3).and_then(|s| s.parse().ok()).unwrap_or(2_000_000);
    let t = Instant::now();
    let g = firstlook_core::mesh::load(&src, &meta, &spec, max, &CancelToken::new()).expect("load");
    println!(
        "{:?}: {} cells, {} corners, {} neighbours in {:.2} s",
        spec.kind,
        g.ncells,
        g.verts.len(),
        g.neighbors.len(),
        t.elapsed().as_secs_f64()
    );
    let t = Instant::now();
    let lod = g.lod();
    println!(
        "lod: cell {:.3}°, levels {:?} in {:.2} s",
        lod.cell_deg,
        lod.levels.iter().map(|l| l.len()).collect::<Vec<_>>(),
        t.elapsed().as_secs_f64()
    );
    let v: Vec<f32> = (0..g.ncells).map(|c| c as f32).collect();
    let t = Instant::now();
    for l in &lod.levels {
        std::hint::black_box(l.values(&v));
    }
    println!("lod values in {:.3} s", t.elapsed().as_secs_f64());
    if let Some(p) = a.get(4) {
        let mut f = std::io::BufWriter::new(std::fs::File::create(p).unwrap());
        let mut w = |b: &[u8]| f.write_all(b).unwrap();
        let n = |x: usize| (x as u64).to_le_bytes();
        w(&n(g.ncells));
        w(&n(g.verts.len()));
        w(&n(g.neighbors.len()));
        for c in &g.centers {
            w(&c[0].to_le_bytes());
            w(&c[1].to_le_bytes());
        }
        for o in g.offsets.iter() {
            w(&o.to_le_bytes());
        }
        for v in g.verts.iter() {
            w(&v[0].to_le_bytes());
            w(&v[1].to_le_bytes());
        }
        for o in &g.nbr_offsets {
            w(&o.to_le_bytes());
        }
        for o in &g.neighbors {
            w(&o.to_le_bytes());
        }
        for j in 0..360 {
            for i in 0..720 {
                let c = g.cell_at(
                    -180.0 + i as f64 * 0.5 + 0.13,
                    -90.0 + j as f64 * 0.5 + 0.07,
                );
                w(&(c.map_or(-1i64, |c| c as i64)).to_le_bytes());
            }
        }
    }
}
