//! Puts the program's picture into the Windows executable, so that it is
//! what Explorer, the taskbar and a shortcut show for it. The picture is
//! drawn by the same code the window draws it with (`src/icon.rs`).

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
        // A program without its picture is still the program: where the
        // tools for this are not installed, it is built without.
        if let Err(e) = written.and_then(|()| resource.compile()) {
            println!("cargo:warning=the executable has no icon: {e}");
        }
    }
    // (Elsewhere there is nothing to do with it.)
    let _ = icon::rgba;
}
