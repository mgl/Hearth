//! Rebuilds when a translation changes. Windows: embed the application icon and version information in hearth.exe.

fn main() {
    println!("cargo:rerun-if-changed=locales");
    println!("cargo:rerun-if-changed=icons/hearth.ico");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("icons/hearth.ico")
            .set("ProductName", "Hearth")
            .set(
                "FileDescription",
                "Hearth: end-to-end encrypted chat and voice",
            );
        if let Err(e) = res.compile() {
            // a missing resource compiler must not break the build
            println!("cargo:warning=no icon embedded in hearth.exe: {e}");
        }
    }
}
