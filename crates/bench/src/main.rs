//! `firstlook-bench gen` writes synthetic multi-GB NetCDF-4 files;
//! `firstlook-bench run` measures open time, tile and series latency and GPU
//! frame time on them, optionally emulating a remote link.

mod generate;
mod gpu;
mod run;

use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::time::Duration;

#[derive(Parser)]
#[command(name = "firstlook-bench", about = "FirstLook benchmarks")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Write the synthetic benchmark files (about 6 GB uncompressed at scale 1).
    Gen {
        #[arg(long, default_value = "bench-data")]
        dir: PathBuf,
        /// Multiply the number of time steps (2 gives about 12 GB uncompressed).
        #[arg(long, default_value_t = 1.0)]
        scale: f64,
        /// Only write files whose name contains this.
        #[arg(long)]
        only: Option<String>,
    },
    /// Measure the files in DIR.
    Run {
        #[arg(long, default_value = "bench-data")]
        dir: PathBuf,
        /// Viewport in pixels (WxH).
        #[arg(long, default_value = "1920x1080")]
        viewport: String,
        #[arg(long, default_value_t = 4)]
        workers: usize,
        /// Block cache size in MiB.
        #[arg(long, default_value_t = 1024)]
        cache_mb: usize,
        /// Emulate a remote agent: round-trip latency per tile request (ms).
        #[arg(long)]
        latency_ms: Option<u64>,
        /// Emulated link bandwidth in Mbit/s (with --latency-ms).
        #[arg(long, default_value_t = 100.0)]
        mbps: f64,
        /// With --latency-ms: also measure through the real agent, this
        /// `firstlook` binary (default: next to firstlook-bench).
        #[arg(long)]
        agent: bool,
        #[arg(long)]
        agent_bin: Option<PathBuf>,
        /// Tile requests in flight through the agent.
        #[arg(long, default_value_t = 8)]
        inflight: usize,
        /// Skip the GPU frame-time test.
        #[arg(long)]
        no_gpu: bool,
        /// Write results as JSON here.
        #[arg(long)]
        json: Option<PathBuf>,
    },
}

fn main() {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Gen { dir, scale, only } => {
            if let Err(e) = generate::generate(&dir, scale, only.as_deref()) {
                eprintln!("error: {e}");
                std::process::exit(1);
            }
        }
        Cmd::Run {
            dir,
            viewport,
            workers,
            cache_mb,
            latency_ms,
            mbps,
            agent,
            agent_bin,
            inflight,
            no_gpu,
            json,
        } => {
            let (w, h) = viewport
                .split_once('x')
                .and_then(|(a, b)| Some((a.parse().ok()?, b.parse().ok()?)))
                .unwrap_or((1920, 1080));
            let opts = run::Opts {
                viewport: (w, h),
                workers,
                cache_bytes: cache_mb << 20,
                remote: latency_ms.map(|l| run::Remote {
                    latency: Duration::from_millis(l),
                    bytes_per_sec: mbps * 1e6 / 8.0,
                }),
                agent: (agent || agent_bin.is_some()).then(|| {
                    agent_bin.unwrap_or_else(|| {
                        let exe = std::env::current_exe().unwrap_or_default();
                        exe.with_file_name(format!("firstlook{}", std::env::consts::EXE_SUFFIX))
                    })
                }),
                agent_inflight: inflight,
            };
            if opts.agent.is_some() && opts.remote.is_none() {
                eprintln!("--agent needs --latency-ms");
                std::process::exit(2);
            }
            let mut gpu = if no_gpu { None } else { gpu::Gpu::new((w, h)) };
            if !no_gpu && gpu.is_none() {
                eprintln!("no GPU adapter: skipping frame times");
            }
            let mut reports = vec![];
            let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
                .map(|d| {
                    d.filter_map(|e| e.ok().map(|e| e.path()))
                        .filter(|p| p.extension().is_some_and(|e| e == "nc"))
                        .collect()
                })
                .unwrap_or_default();
            files.sort();
            if files.is_empty() {
                eprintln!(
                    "no .nc files in {} (run `firstlook-bench gen` first)",
                    dir.display()
                );
                std::process::exit(1);
            }
            for f in files {
                eprintln!("benchmarking {}…", f.display());
                match run::bench_file(&f, &opts, gpu.as_mut()) {
                    Ok(r) => {
                        print_report(&r, &opts);
                        reports.push(r);
                    }
                    Err(e) => eprintln!("  failed: {e}"),
                }
            }
            if let Some(p) = json {
                let _ = std::fs::write(
                    &p,
                    serde_json::to_string_pretty(&reports).unwrap_or_default(),
                );
                eprintln!("wrote {}", p.display());
            }
        }
    }
}

fn print_report(r: &run::FileReport, o: &run::Opts) {
    println!("\n== {} ({:.2} GB on disk) ==", r.file, r.size_gb);
    println!(
        "  variable           {} {:?}, chunks {:?}",
        r.variable, r.shape, r.chunks
    );
    println!(
        "  open (cold / warm) {:8.1} ms / {:.1} ms",
        r.open_cold_ms, r.open_warm_ms
    );
    println!(
        "  overview           {:8.1} ms, first tile after {:.1} ms ({} tiles at level {}, fits {}×{})",
        r.overview_cold_ms,
        r.overview_first_tile_ms,
        r.overview_tiles,
        r.overview_level,
        o.viewport.0,
        o.viewport.1
    );
    println!(
        "  next time step     {:8.1} ms cold, {:.1} ms from block cache",
        r.step_cold_ms, r.step_warm_ms
    );
    println!(
        "  full-res window    {:8.1} ms cold, {:.1} ms with overview blocks cached ({} tiles)",
        r.zoom_cold_ms, r.zoom_cached_ms, r.zoom_tiles
    );
    println!(
        "  point time series  {:8.1} ms ({} steps)",
        r.point_series_ms, r.point_series_len
    );
    println!("  32×32 area mean    {:8.1} ms", r.area_series_ms);
    println!(
        "  ∂/∂x overview      {:8.1} ms, first tile after {:.1} ms (derived, cold)",
        r.derived_overview_ms, r.derived_first_tile_ms
    );
    if let (Some(a), Some(b), Some(c), Some(rem)) = (
        r.remote_overview_ms,
        r.remote_zoom_ms,
        r.remote_step_ms,
        o.remote,
    ) {
        println!(
            "  remote emulation   overview {a:.1} ms (first tile {:.1} ms), step {c:.1} ms, full-res window {b:.1} ms  ({} ms RTT, {:.0} Mbit/s)",
            r.remote_first_tile_ms.unwrap_or(f64::NAN),
            rem.latency.as_millis(),
            rem.bytes_per_sec * 8.0 / 1e6
        );
    }
    if let Some(a) = &r.agent {
        println!(
            "  through the agent  ({:.0} ms RTT, {:.0} Mbit/s, {} in flight)",
            a.rtt_ms, a.mbps, a.inflight
        );
        println!(
            "    connect {:.0} ms, open {:.0} ms",
            a.connect_ms, a.open_ms
        );
        println!(
            "    overview {:.0} ms (first tile {:.0} ms), {:.1} MB sent for {:.1} MB of tiles",
            a.overview_ms,
            a.overview_first_tile_ms,
            a.overview_bytes as f64 / 1e6,
            a.overview_raw_bytes as f64 / 1e6
        );
        println!(
            "    next step {:.0} ms, full-res window {:.0} ms, point series {:.0} ms, area mean {:.0} ms",
            a.step_ms, a.zoom_ms, a.point_series_ms, a.area_series_ms
        );
    }
    if let Some(f) = &r.frame {
        println!(
            "  GPU frame (pan)    mean {:.2} ms, p95 {:.2} ms, max {:.2} ms, first {:.1} ms  [{}]",
            f.mean_ms, f.p95_ms, f.max_ms, f.first_ms, f.adapter
        );
    }
}
