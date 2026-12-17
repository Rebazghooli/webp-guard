fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../webp-guard-core/src/icon.rs");

    #[cfg(windows)]
    embed_windows_icon();
}

#[cfg(windows)]
fn embed_windows_icon() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    let out_dir = std::path::PathBuf::from(
        std::env::var_os("OUT_DIR").expect("OUT_DIR environment variable must be set"),
    );
    let ico_path = out_dir.join("app.ico");
    let ico_bytes = webp_guard_core::icon::generate_app_ico_bytes();
    std::fs::write(&ico_path, ico_bytes).expect("failed to write generated app.ico");

    let mut res = winresource::WindowsResource::new();
    res.set_icon(
        ico_path
            .to_str()
            .expect("OUT_DIR app.ico path must be valid UTF-8"),
    );
    res.set("ProductName", "WebPGuard");
    res.set(
        "FileDescription",
        "WebPGuard - Automatic Product Image WebP Converter",
    );
    res.compile().expect("failed to compile Windows resource");
}
