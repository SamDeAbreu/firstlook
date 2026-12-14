// Release builds on Windows are GUI programs (no console window); command
// line uses attach to the terminal they were started from (see main).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
//! The `firstlook` binary: the desktop app, plus the `agent` subcommand that
//! runs next to the data on a remote machine.

use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "firstlook",
    version = firstlook_protocol::VERSION_STRING,
    about = "A fast viewer for NetCDF and HDF5 data"
)]
struct Cli {
    /// Files to open (local paths; ssh://host/path arrives in milestone 3).
    paths: Vec<PathBuf>,
    /// Memory for decoded data, in MiB (default: last setting, else 1024).
    #[arg(long)]
    cache_mb: Option<usize>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Serve the data protocol on stdin/stdout (run on the remote machine).
    Agent {
        /// Speak the protocol on stdin/stdout (the only mode for now).
        #[arg(long)]
        stdio: bool,
        /// Memory for decoded data, in MiB (default 2048).
        #[arg(long)]
        cache_mb: Option<usize>,
    },
    /// Print a file's structure, like `ncdump -h`, and exit.
    Info { path: PathBuf },
    /// Serve FirstLook to a web browser: only the files and directories
    /// given here can be opened. Prints the address to open, which holds a
    /// random access token.
    Serve {
        /// Files and directories to share (directories with everything in them).
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Port to listen on (0 picks a free one).
        #[arg(long, default_value_t = 0)]
        port: u16,
        /// Address to listen on. The default only accepts connections from
        /// this machine (use an SSH tunnel from elsewhere). Anything else
        /// exposes the server to the network, protected by the token only.
        #[arg(long, default_value = "127.0.0.1")]
        bind: std::net::IpAddr,
        /// Memory for decoded data, in MiB (default 2048).
        #[arg(long)]
        cache_mb: Option<usize>,
        /// Serve the web front end from this directory (built by
        /// scripts/web/build.sh) instead of the built-in copy.
        #[arg(long)]
        web_dir: Option<PathBuf>,
        /// Also write host, port, token and address to this file (readable
        /// only by you), for scripts.
        #[arg(long)]
        info_file: Option<PathBuf>,
    },
}

fn main() {
    #[cfg(windows)]
    {
        // Print --help, --version and subcommand output in the calling
        // terminal, if there is one.
        use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        // SAFETY: a plain Win32 call; failure (no parent console) is fine.
        unsafe {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or(
        "info,wgpu_core=warn,wgpu_hal=warn,naga=warn,eframe=warn,egui_wgpu=warn",
    ))
    .init();
    // Datasets of many files hold descriptors for every file; the default
    // soft limit (256 on macOS) is far below what the system allows.
    firstlook_core::fdlimit::raise_fd_limit();
    let cli = Cli::parse();
    match cli.command {
        Some(Command::Agent { cache_mb, .. }) => {
            if let Err(e) = firstlook_agent::run_stdio(cache_mb.map(|m| m << 20)) {
                eprintln!("{e}");
                std::process::exit(2);
            }
        }
        Some(Command::Info { path }) => info(&path),
        Some(Command::Serve {
            paths,
            port,
            bind,
            cache_mb,
            web_dir,
            info_file,
        }) => {
            if !bind.is_loopback() {
                eprintln!(
                    "warning: listening on {bind}: anyone who can reach this port and learns the token can read the served files"
                );
            }
            let opts = firstlook_agent::web::ServeOptions {
                paths,
                bind,
                port,
                cache_bytes: cache_mb.map(|m| m << 20),
                web_dir,
                token: None,
            };
            if let Err(e) = firstlook_agent::web::run(opts, info_file) {
                eprintln!("{e}");
                std::process::exit(2);
            }
        }
        None => run_gui(cli.paths, cli.cache_mb),
    }
}

fn info(path: &std::path::Path) {
    use std::io::Write;
    // Write errors (e.g. a closed pipe in `firstlook info f.nc | head`) end the listing quietly.
    let mut out = std::io::stdout().lock();
    macro_rules! println {
        ($($t:tt)*) => {
            if writeln!(out, $($t)*).is_err() {
                return;
            }
        };
    }
    let t0 = std::time::Instant::now();
    let src = match firstlook_core::open::open_path(path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let meta = src.metadata();
    println!(
        "{} ({}) opened in {:.1} ms",
        meta.title,
        meta.format,
        t0.elapsed().as_secs_f64() * 1000.0
    );
    for g in meta.root.walk() {
        println!("group {}", g.path);
        for d in &g.dims {
            println!(
                "  dim {} = {}{}",
                d.name,
                d.len,
                if d.unlimited { " (unlimited)" } else { "" }
            );
        }
        for v in &g.variables {
            let dims = v
                .dims
                .iter()
                .map(|d| d.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            println!("  {} {}({dims})", v.dtype.name(), v.name);
            if let Some(c) = &v.storage.chunks {
                println!("    chunks {:?} filters {:?}", c, v.storage.filters);
            }
            for a in &v.attrs {
                println!("    :{} = {}", a.name, a.value.display());
            }
        }
    }
}

fn run_gui(paths: Vec<PathBuf>, cache_mb: Option<usize>) {
    let result = eframe::run_native(
        "FirstLook",
        firstlook_app::native_options(),
        Box::new(move |cc| {
            Ok(Box::new(firstlook_app::FirstLookApp::with_cache(
                cc, paths, cache_mb,
            )))
        }),
    );
    if let Err(e) = result {
        eprintln!("FirstLook could not start: {e}");
        std::process::exit(1);
    }
}
