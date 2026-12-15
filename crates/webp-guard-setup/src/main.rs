#![windows_subsystem = "windows"]

use anyhow::Context;
use webp_guard_core::config::AppPaths;
use webp_guard_core::win_integration::{show_error, show_info, RegistryTargets};

mod installer;

static EMBEDDED_APP_BYTES: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/WebPGuard.exe"));

fn run() -> anyhow::Result<()> {
    let paths = AppPaths::resolve()?;
    installer::install_from_bytes(
        EMBEDDED_APP_BYTES,
        &paths,
        &RegistryTargets::production(),
        true,
    )?;

    std::process::Command::new(&paths.install_exe)
        .spawn()
        .with_context(|| {
            format!(
                "WebPGuard was installed, but failed to launch {}",
                paths.install_exe.display()
            )
        })?;

    show_info(
        "WebPGuard Setup",
        "WebPGuard was installed successfully and is now running in your system tray.",
    );

    Ok(())
}

fn main() {
    if let Err(err) = run() {
        show_error("WebPGuard Setup Error", &format!("{err:#}"));
        std::process::exit(1);
    }
}
