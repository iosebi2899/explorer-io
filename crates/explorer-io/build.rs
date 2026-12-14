//! Embed the app icon and version details in explorer-io.exe, so Explorer,
//! the Start menu, the taskbar and "Apps & features" show them.

fn main() {
    println!("cargo:rerun-if-changed=assets/explorer-io.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/explorer-io.ico")
            .set("ProductName", "explorer-io")
            .set("FileDescription", "explorer-io")
            .set("InternalName", "explorer-io.exe")
            .set("OriginalFilename", "explorer-io.exe");
        if let Err(e) = res.compile() {
            panic!("Can't embed the app icon: {e}");
        }
    }
}
