//! Windows executable icon and version metadata.

fn main() {
    println!("cargo:rerun-if-changed=icons/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");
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
