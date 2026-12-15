use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::Context;
use webp_guard_core::config::AppPaths;
use webp_guard_core::win_integration::{
    remove_all_registry_entries, remove_shortcut, signal_stop_and_wait, RegistryTargets,
};
use webp_guard_core::{MUTEX_NAME, STOP_EVENT_NAME};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

fn remove_dir_all_if_exists(dir: &Path) -> anyhow::Result<()> {
    if dir.as_os_str().is_empty() {
        return Ok(());
    }
    match std::fs::remove_dir_all(dir) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => {
            Err(err).with_context(|| format!("failed to remove directory {}", dir.display()))
        }
    }
}

fn build_self_delete_script(dir_str: &str) -> String {
    format!(
        "(timeout /T 1 /NOBREAK >nul 2>&1 || ping -n 2 127.0.0.1 >nul) & rmdir /S /Q \"{dir_str}\" 2>nul & if exist \"{dir_str}\" (ping -n 3 127.0.0.1 >nul & rmdir /S /Q \"{dir_str}\" 2>nul)"
    )
}

fn spawn_detached_self_delete(install_dir: &Path) -> anyhow::Result<()> {
    if install_dir.as_os_str().is_empty() || !install_dir.exists() {
        return Ok(());
    }

    let dir_str = install_dir
        .to_str()
        .context("install_dir contains non-UTF-8 characters")?;
    anyhow::ensure!(
        !dir_str.contains('"'),
        "install_dir contains invalid quote character: {dir_str}"
    );

    let script = build_self_delete_script(dir_str);
    Command::new("cmd.exe")
        .arg("/C")
        .raw_arg(&script)
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn()
        .with_context(|| {
            format!(
                "failed to spawn detached self-delete for {}",
                install_dir.display()
            )
        })?;

    Ok(())
}

fn run_uninstall_inner<F, S>(
    paths: &AppPaths,
    targets: &RegistryTargets,
    confirm_fn: F,
    stop_fn: S,
    spawn_self_delete: bool,
) -> anyhow::Result<bool>
where
    F: FnOnce() -> bool,
    S: FnOnce() -> bool,
{
    if !confirm_fn() {
        return Ok(false);
    }

    if !stop_fn() {
        anyhow::bail!(
            "Timed out waiting for running WebPGuard instance to exit. Close WebPGuard from the system tray and try uninstalling again."
        );
    }

    remove_all_registry_entries(targets)?;
    remove_shortcut(&paths.start_menu_shortcut)?;

    if let Some(config_dir) = paths.config_file.parent() {
        remove_dir_all_if_exists(config_dir)?;
    }
    if let Some(log_dir) = paths.log_file.parent() {
        remove_dir_all_if_exists(log_dir)?;
    }

    if spawn_self_delete {
        spawn_detached_self_delete(&paths.install_dir)?;
    }

    Ok(true)
}

/// Executes the uninstallation sequence after invoking `confirm_fn`.
///
/// When `spawn_self_delete` is `true`, signals any running `WebPGuard` instance
/// to exit and schedules a detached `cmd.exe` removal of `paths.install_dir`.
pub fn run_uninstall_with<F>(
    paths: &AppPaths,
    targets: &RegistryTargets,
    confirm_fn: F,
    spawn_self_delete: bool,
) -> anyhow::Result<bool>
where
    F: FnOnce() -> bool,
{
    run_uninstall_inner(
        paths,
        targets,
        confirm_fn,
        || {
            if spawn_self_delete {
                signal_stop_and_wait(STOP_EVENT_NAME, MUTEX_NAME, Duration::from_secs(5))
            } else {
                true
            }
        },
        spawn_self_delete,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use tempfile::TempDir;
    use webp_guard_core::config::{save_config, AppConfig};
    use webp_guard_core::win_integration::{
        is_auto_start_enabled, set_auto_start, write_uninstall_entry, SingleInstanceGuard,
        StopSignal,
    };
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegDeleteTreeW, RegOpenKeyExW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    };

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn to_wide_null(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct TestRegistryCleanup {
        parent_subkey: String,
    }

    impl Drop for TestRegistryCleanup {
        fn drop(&mut self) {
            let parent_w = to_wide_null(&self.parent_subkey);
            // SAFETY: Best-effort cleanup of the isolated test HKCU key tree.
            unsafe {
                let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(parent_w.as_ptr()));
            }
        }
    }

    fn subkey_exists(subkey: &str) -> bool {
        let subkey_w = to_wide_null(subkey);
        let mut hkey = HKEY::default();
        // SAFETY: `subkey_w` is NUL-terminated UTF-16 and `hkey` is a valid out-pointer.
        let err = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey_w.as_ptr()),
                0,
                KEY_READ,
                &mut hkey,
            )
        };
        if err == ERROR_SUCCESS {
            // SAFETY: `hkey` was successfully opened above.
            unsafe {
                let _ = RegCloseKey(hkey);
            }
            true
        } else {
            false
        }
    }

    fn setup_fixture() -> (TempDir, AppPaths, RegistryTargets, TestRegistryCleanup) {
        let dir = TempDir::new().expect("temp dir");
        let app_data = dir.path().join("AppData");
        let local_app_data = dir.path().join("LocalAppData");
        let start_menu = dir.path().join("StartMenu");
        let paths = AppPaths::for_base_dirs(&app_data, &local_app_data, &start_menu);

        save_config(&paths.config_file, &AppConfig::default()).expect("write config.json");
        if let Some(log_dir) = paths.log_file.parent() {
            std::fs::create_dir_all(log_dir).expect("create log dir");
        }
        std::fs::write(&paths.log_file, b"[0.000] [INFO] test log\n").expect("write log file");
        std::fs::create_dir_all(&start_menu).expect("create start menu dir");
        std::fs::write(&paths.start_menu_shortcut, b"dummy-lnk").expect("write dummy .lnk");

        let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let parent_subkey = format!(
            "Software\\WebPGuardTestUninstall_{}_{}",
            std::process::id(),
            seq
        );
        let cleanup = TestRegistryCleanup {
            parent_subkey: parent_subkey.clone(),
        };
        let targets = RegistryTargets {
            run_subkey: format!("{parent_subkey}\\Run"),
            run_value_name: "WebPGuard".to_string(),
            uninstall_subkey: format!("{parent_subkey}\\Uninstall\\WebPGuard"),
        };

        set_auto_start(&targets, &paths.install_exe, true).expect("set test auto-start");
        write_uninstall_entry(&targets, &paths.install_exe, &paths.install_dir, "0.1.0")
            .expect("write test uninstall entry");

        (dir, paths, targets, cleanup)
    }

    #[test]
    fn test_uninstall_removes_registry_shortcut_config_and_logs() {
        let (_dir, paths, targets, _cleanup) = setup_fixture();

        let uninstalled =
            run_uninstall_with(&paths, &targets, || true, false).expect("uninstall succeeds");
        assert!(uninstalled, "confirmed uninstall should return Ok(true)");

        assert!(
            !is_auto_start_enabled(&targets).expect("query auto-start after uninstall"),
            "auto-start entry should be removed"
        );
        assert!(
            !subkey_exists(&targets.uninstall_subkey),
            "uninstall registry key should be removed"
        );
        assert!(
            !paths.start_menu_shortcut.exists(),
            "Start Menu shortcut should be removed"
        );
        assert!(
            !paths.config_file.parent().expect("config parent").exists(),
            "config parent dir should be removed"
        );
        assert!(
            !paths.log_file.parent().expect("log parent").exists(),
            "log parent dir should be removed"
        );
    }

    #[test]
    fn test_uninstall_canceled_preserves_everything() {
        let (_dir, paths, targets, _cleanup) = setup_fixture();

        let uninstalled =
            run_uninstall_with(&paths, &targets, || false, false).expect("canceled returns Ok");
        assert!(!uninstalled, "canceled uninstall should return Ok(false)");

        assert!(
            is_auto_start_enabled(&targets).expect("query auto-start after cancel"),
            "auto-start entry should be preserved on cancel"
        );
        assert!(
            subkey_exists(&targets.uninstall_subkey),
            "uninstall registry key should be preserved on cancel"
        );
        assert!(
            paths.start_menu_shortcut.exists(),
            "Start Menu shortcut should be preserved on cancel"
        );
        assert!(
            paths.config_file.exists(),
            "config.json should be preserved on cancel"
        );
        assert!(
            paths.log_file.exists(),
            "log file should be preserved on cancel"
        );
    }

    #[test]
    fn test_uninstall_signals_isolated_stop_event_and_builds_self_delete_script() {
        let (_dir, paths, targets, _cleanup) = setup_fixture();
        let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let test_event = format!("Local\\WebPGuardTestUninstallStop_{}_{}", std::process::id(), seq);
        let test_mutex = format!(
            "Local\\WebPGuardTestUninstallMutex_{}_{}",
            std::process::id(),
            seq
        );

        let guard = SingleInstanceGuard::acquire(&test_mutex)
            .expect("acquire test mutex")
            .expect("mutex should be Some");
        let stop = StopSignal::create(&test_event).expect("create test stop signal");

        let stopper = std::thread::spawn(move || {
            assert!(stop.wait_timeout(2000), "uninstall should signal stop event");
            drop(guard);
        });

        let uninstalled = run_uninstall_inner(
            &paths,
            &targets,
            || true,
            || signal_stop_and_wait(&test_event, &test_mutex, Duration::from_secs(5)),
            false,
        )
        .expect("uninstall inner succeeds");
        assert!(uninstalled);
        stopper.join().expect("join stopper thread");

        let script = build_self_delete_script(r"C:\Users\Alice Smith\AppData\Local\Programs\WebPGuard");
        assert!(script.contains("timeout /T 1 /NOBREAK"));
        assert!(script.contains(r#"rmdir /S /Q "C:\Users\Alice Smith\AppData\Local\Programs\WebPGuard""#));
    }

    #[test]
    fn test_uninstall_aborts_without_deleting_when_stop_signal_times_out() {
        let (_dir, paths, targets, _cleanup) = setup_fixture();
        let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let test_event = format!(
            "Local\\WebPGuardTestUninstallTimeoutStop_{}_{}",
            std::process::id(),
            seq
        );
        let test_mutex = format!(
            "Local\\WebPGuardTestUninstallTimeoutMutex_{}_{}",
            std::process::id(),
            seq
        );

        let _guard = SingleInstanceGuard::acquire(&test_mutex)
            .expect("acquire test mutex")
            .expect("mutex should be Some");
        let _stop = StopSignal::create(&test_event).expect("create test stop signal");

        // Keep `_guard` held past the timeout so `signal_stop_and_wait` returns `false`.
        let err = run_uninstall_inner(
            &paths,
            &targets,
            || true,
            || signal_stop_and_wait(&test_event, &test_mutex, Duration::from_millis(80)),
            false,
        )
        .expect_err("uninstall must fail when running instance refuses to exit");
        assert!(
            err.to_string().to_ascii_lowercase().contains("exit")
                || err.to_string().to_ascii_lowercase().contains("timed out"),
            "unexpected error message: {err:#}"
        );

        // Also verify stop_fn returning false directly aborts cleanly.
        assert!(
            run_uninstall_inner(&paths, &targets, || true, || false, false).is_err(),
            "stop_fn returning false must abort uninstall"
        );

        assert!(
            is_auto_start_enabled(&targets).expect("query auto-start after timeout"),
            "auto-start entry must remain intact when stop times out"
        );
        assert!(
            subkey_exists(&targets.uninstall_subkey),
            "uninstall registry key must remain intact when stop times out"
        );
        assert!(
            paths.start_menu_shortcut.exists(),
            "Start Menu shortcut must remain intact when stop times out"
        );
        assert!(
            paths.config_file.exists(),
            "config.json must remain intact when stop times out"
        );
        assert!(
            paths.log_file.exists(),
            "log file must remain intact when stop times out"
        );
    }
}
