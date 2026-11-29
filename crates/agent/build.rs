// Compile the browser front end into `firstlook serve` when
// FIRSTLOOK_WEB_DIST names a directory holding its bundle (index.html, the
// JavaScript glue and the .wasm), as scripts/web/build.sh makes it.
// Without it, `firstlook serve` needs --web-dir.

use std::fmt::Write as _;

fn main() {
    println!("cargo:rerun-if-env-changed=FIRSTLOOK_WEB_DIST");
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("web_assets.rs");
    let mut code = String::from("pub static EMBEDDED: &[(&str, &[u8])] = &[\n");
    if let Ok(dir) = std::env::var("FIRSTLOOK_WEB_DIST") {
        let dir =
            std::fs::canonicalize(&dir).unwrap_or_else(|e| panic!("FIRSTLOOK_WEB_DIST={dir}: {e}"));
        println!("cargo:rerun-if-changed={}", dir.display());
        let mut files: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
            .collect();
        files.sort_by_key(|e| e.file_name());
        for e in files {
            println!("cargo:rerun-if-changed={}", e.path().display());
            let _ = writeln!(
                code,
                "    ({:?}, include_bytes!({:?})),",
                e.file_name().to_string_lossy(),
                e.path().display().to_string()
            );
        }
    }
    code.push_str("];\n");
    std::fs::write(out, code).unwrap();
}
