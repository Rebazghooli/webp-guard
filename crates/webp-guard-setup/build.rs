use std::path::PathBuf;

fn main() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../webp-guard-core/src/icon.rs");

    let out_dir = PathBuf::from(
        std::env::var_os("OUT_DIR").expect("OUT_DIR environment variable must be set"),
    );

    let manifest_dir = PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR")
            .expect("CARGO_MANIFEST_DIR environment variable must be set"),
    );
    let release_exe = manifest_dir
        .join("..")
        .join("..")
        .join("target")
        .join("release")
        .join("WebPGuard.exe");
    println!("cargo:rerun-if-changed={}", release_exe.display());

    let staged_exe = out_dir.join("WebPGuard.exe");
    let profile = std::env::var("PROFILE").unwrap_or_default();

    if profile == "release" {
        let meta = std::fs::metadata(&release_exe).unwrap_or_else(|_| {
            panic!(
                "Build webp-guard in release mode first: cargo build --release -p webp-guard (missing {})",
                release_exe.display()
            )
        });
        assert!(
            meta.len() > 0,
            "Build webp-guard in release mode first: cargo build --release -p webp-guard (empty {})",
            release_exe.display()
        );
        std::fs::copy(&release_exe, &staged_exe).unwrap_or_else(|err| {
            panic!(
                "failed to copy {} to {}: {err}",
                release_exe.display(),
                staged_exe.display()
            )
        });
    } else if std::fs::metadata(&release_exe)
        .map(|meta| meta.is_file() && meta.len() > 0)
        .unwrap_or(false)
    {
        std::fs::copy(&release_exe, &staged_exe).unwrap_or_else(|err| {
            panic!(
                "failed to copy {} to {}: {err}",
                release_exe.display(),
                staged_exe.display()
            )
        });
    } else {
        std::fs::write(&staged_exe, b"WebPGuard-debug-placeholder")
            .expect("failed to write debug placeholder WebPGuard.exe");
    }

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    #[cfg(windows)]
    embed_windows_icon(&out_dir);
}

#[cfg(windows)]
fn embed_windows_icon(out_dir: &std::path::Path) {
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
    res.set("FileDescription", "WebPGuard Setup");
    res.compile().expect("failed to compile Windows resource");
}
