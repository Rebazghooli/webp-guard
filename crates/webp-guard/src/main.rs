#![cfg_attr(windows, windows_subsystem = "windows")]

use std::sync::Arc;

use webp_guard_core::config::AppPaths;
use webp_guard_core::logger::BoundedLogger;
use webp_guard_core::platform::{show_error, show_info, InstanceGuard};
use webp_guard_core::APP_NAME;

mod decoder;
mod encoder;
mod tray;
#[cfg(windows)]
mod uninstall;
mod watcher;

fn main() {
    #[cfg(windows)]
    if std::env::args_os().any(|arg| arg == "--uninstall") {
        use webp_guard_core::win_integration::{confirm_yes_no, RegistryTargets};
        let paths = match AppPaths::resolve() {
            Ok(paths) => paths,
            Err(err) => {
                show_error(
                    "WebPGuard Uninstall",
                    &format!("Failed to resolve application paths: {err:#}"),
                );
                std::process::exit(1);
            }
        };

        if let Err(err) = uninstall::run_uninstall_with(
            &paths,
            &RegistryTargets::production(),
            || {
                confirm_yes_no(
                    "WebPGuard Uninstall",
                    "Uninstall WebPGuard and stop watching your product images folder?",
                )
            },
            true,
        ) {
            show_error("WebPGuard Uninstall", &format!("Uninstall failed: {err:#}"));
            std::process::exit(1);
        }
        return;
    }

    let paths = match AppPaths::resolve() {
        Ok(paths) => paths,
        Err(err) => {
            show_error(
                APP_NAME,
                &format!("Failed to resolve application paths: {err:#}"),
            );
            std::process::exit(1);
        }
    };

    let _instance_guard = match InstanceGuard::acquire() {
        Ok(Some(guard)) => guard,
        Ok(None) => {
            show_info(
                APP_NAME,
                "WebPGuard is already running in the system tray.",
            );
            return;
        }
        Err(err) => {
            show_error(
                APP_NAME,
                &format!("Failed to acquire single-instance lock: {err:#}"),
            );
            std::process::exit(1);
        }
    };

    let logger = Arc::new(BoundedLogger::new(paths.log_file.clone(), 512 * 1024));
    if let Err(err) = tray::run_tray_app(paths, Arc::clone(&logger)) {
        logger.log("ERROR", &format!("fatal tray error: {err:#}"));
        show_error(APP_NAME, &format!("WebPGuard encountered an error: {err:#}"));
        std::process::exit(1);
    }
}
