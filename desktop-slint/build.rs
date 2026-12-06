//! On every target, the `slint_debug_info` cfg the UI tests check. On Windows, also the exe's icon
//! and version resources (the version, product name and description from Cargo), compiled with
//! tauri-winres, which the Tauri host's build already uses.

fn main() {
    println!("cargo:rerun-if-changed=icons/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=PROFILE");
    println!("cargo:rustc-check-cfg=cfg(slint_debug_info)");
    // Mirrors `desktop-slint/ui/build.rs`: Slint element debug info exists only for PROFILE=debug.
    if std::env::var("PROFILE").as_deref() == Ok("debug") {
        println!("cargo:rustc-cfg=slint_debug_info");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut resource = tauri_winres::WindowsResource::new();
    resource
        .set_icon("icons/icon.ico")
        .set("ProductName", "MKV Anime Batch")
        .set("FileDescription", "MKV Anime Batch");
    resource
        .compile()
        .expect("compile the Windows exe's resources");
}
