//! Embeds the program icon in the Windows executable for Explorer, the taskbar
//! and shortcuts. The icon comes from the same code that the window uses,
//! `src/icon.rs`.

#[path = "src/icon.rs"]
mod icon;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/icon.rs");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let folder = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_default());
        let file = folder.join("folio.ico");
        let written = std::fs::write(&file, icon::ico());
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon(&file.to_string_lossy());
        // Without the resource tool, the build continues without an icon.
        if let Err(e) = written.and_then(|()| resource.compile()) {
            println!("cargo:warning=the executable has no icon: {e}");
        }
    }
    // Other platforms do not embed the icon.
    let _ = icon::rgba;
}
