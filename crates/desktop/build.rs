//! On Windows, embed the icon and version information in firstlook.exe.

fn main() {
    println!("cargo:rerun-if-changed=../../packaging/windows/firstlook.ico");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../packaging/windows/firstlook.ico")
            .set(
                "FileDescription",
                "FirstLook — a fast viewer for NetCDF and HDF5 data",
            )
            .set("ProductName", "FirstLook")
            .set(
                "LegalCopyright",
                "FirstLook contributors, MIT OR Apache-2.0",
            );
        if let Err(e) = res.compile() {
            println!("cargo:warning=could not embed the icon: {e}");
        }
    }
}
