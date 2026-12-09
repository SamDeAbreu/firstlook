//! The FirstLook class written into copied Python, tested on its own: random
//! chains of operations at random steps against the whole-domain result, and
//! misuse (see `python_class.py`). Skipped without python3, numpy and netCDF4.

use std::process::Command;

#[test]
fn python_class_fuzz() {
    let ok = Command::new("python3")
        .args(["-c", "import numpy, netCDF4"])
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        eprintln!("python3 with numpy and netCDF4 not found: skipped");
        return;
    }
    let here = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let dir = std::env::temp_dir().join(format!("firstlook-python-class-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let out = Command::new("python3")
        .arg(here.join("tests/python_class.py"))
        .arg(here.join("src/analysis/firstlook.py"))
        .args(["400", "7"])
        .current_dir(&dir)
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
