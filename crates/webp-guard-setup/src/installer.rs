use anyhow::Context;
use std::io::Write;
use std::path::Path;
use std::time::Duration;
use webp_guard_core::config::AppPaths;
use webp_guard_core::win_integration::{
    create_shortcut, set_auto_start, signal_stop_and_wait, write_uninstall_entry, RegistryTargets,
};
use webp_guard_core::{APP_VERSION, MUTEX_NAME, STOP_EVENT_NAME};

const SHORTCUT_DESCRIPTION: &str = "WebPGuard \u{2014} Automatic WebP Image Watcher";
const RENAME_MAX_ATTEMPTS: usize = 10;
const RENAME_RETRY_DELAY: Duration = Duration::from_millis(50);

fn write_file_atomically(dest: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let parent = dest
        .parent()
        .context("destination executable path has no parent directory")?;
    std::fs::create_dir_all(parent)
        .with_context(|| format!("failed to create install directory {}", parent.display()))?;

    let tmp_path = parent.join("WebPGuard.exe.tmp");
    let write_res = (|| -> anyhow::Result<()> {
        let mut file = std::fs::File::create(&tmp_path).with_context(|| {
            format!("failed to create temporary file {}", tmp_path.display())
        })?;
        file.write_all(bytes)
            .with_context(|| format!("failed to write temporary file {}", tmp_path.display()))?;
        file.sync_all()
            .with_context(|| format!("failed to sync temporary file {}", tmp_path.display()))?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }

    for attempt in 0..RENAME_MAX_ATTEMPTS {
        match std::fs::rename(&tmp_path, dest) {
            Ok(()) => return Ok(()),
            Err(err)
                if err.kind() == std::io::ErrorKind::PermissionDenied
                    && attempt + 1 < RENAME_MAX_ATTEMPTS =>
            {
                std::thread::sleep(RENAME_RETRY_DELAY);
            }
            Err(err) => {
                let _ = std::fs::remove_file(&tmp_path);
                return Err(err).with_context(|| {
                    format!(
                        "failed to install executable {} from {}",
                        dest.display(),
                        tmp_path.display()
                    )
                });
            }
        }
    }

    unreachable!("rename loop returns on Ok or final Err")
}

pub fn install_from_bytes(
    exe_bytes: &[u8],
    paths: &AppPaths,
    targets: &RegistryTargets,
    stop_existing: bool,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        !exe_bytes.is_empty(),
        "embedded WebPGuard.exe payload is empty"
    );

    if stop_existing && !signal_stop_and_wait(STOP_EVENT_NAME, MUTEX_NAME, Duration::from_secs(5)) {
        anyhow::bail!(
            "WebPGuard is currently running and did not exit within 5 seconds. Please close WebPGuard from the system tray and run setup again."
        );
    }

    write_file_atomically(&paths.install_exe, exe_bytes)?;

    create_shortcut(
        &paths.start_menu_shortcut,
        &paths.install_exe,
        &paths.install_dir,
        SHORTCUT_DESCRIPTION,
    )?;

    set_auto_start(targets, &paths.install_exe, true)?;

    write_uninstall_entry(targets, &paths.install_exe, &paths.install_dir, APP_VERSION)?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use tempfile::TempDir;
    use webp_guard_core::win_integration::is_auto_start_enabled;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegDeleteTreeW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER,
        KEY_READ, REG_SZ, REG_VALUE_TYPE,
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
            // SAFETY: Best-effort cleanup of test-isolated HKCU key tree.
            unsafe {
                let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(parent_w.as_ptr()));
            }
        }
    }

    fn isolated_targets() -> (RegistryTargets, TestRegistryCleanup) {
        let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let parent_subkey = format!("Software\\WebPGuardTestSetup_{}_{}", std::process::id(), n);
        let targets = RegistryTargets {
            run_subkey: format!("{parent_subkey}\\Run"),
            run_value_name: "WebPGuard".to_string(),
            uninstall_subkey: format!("{parent_subkey}\\Uninstall\\WebPGuard"),
        };
        let cleanup = TestRegistryCleanup { parent_subkey };
        (targets, cleanup)
    }

    fn read_hkcu_sz(subkey: &str, value_name: &str) -> anyhow::Result<String> {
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
        anyhow::ensure!(err == ERROR_SUCCESS, "RegOpenKeyExW failed: {:?}", err);

        struct KeyGuard(HKEY);
        impl Drop for KeyGuard {
            fn drop(&mut self) {
                // SAFETY: `self.0` is an open HKEY owned by this guard.
                unsafe {
                    let _ = RegCloseKey(self.0);
                }
            }
        }
        let _guard = KeyGuard(hkey);

        let name_w = to_wide_null(value_name);
        let mut val_type = REG_VALUE_TYPE::default();
        let mut cb_data: u32 = 0;
        // SAFETY: Query buffer size for registry value.
        let err = unsafe {
            RegQueryValueExW(
                hkey,
                PCWSTR(name_w.as_ptr()),
                None,
                Some(&mut val_type),
                None,
                Some(&mut cb_data),
            )
        };
        anyhow::ensure!(err == ERROR_SUCCESS, "RegQueryValueExW size failed: {:?}", err);
        anyhow::ensure!(val_type == REG_SZ, "expected REG_SZ, got {:?}", val_type);

        let mut buf = vec![0u8; cb_data as usize];
        // SAFETY: `buf` has length `cb_data` bytes.
        let err = unsafe {
            RegQueryValueExW(
                hkey,
                PCWSTR(name_w.as_ptr()),
                None,
                Some(&mut val_type),
                Some(buf.as_mut_ptr()),
                Some(&mut cb_data),
            )
        };
        anyhow::ensure!(err == ERROR_SUCCESS, "RegQueryValueExW read failed: {:?}", err);

        let len_bytes = (cb_data as usize).min(buf.len());
        let wide: Vec<u16> = buf[..len_bytes]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&ch| ch != 0)
            .collect();
        Ok(String::from_utf16_lossy(&wide))
    }

    #[test]
    fn test_install_from_bytes_writes_exe_shortcut_and_registry() {
        let dir = TempDir::new().expect("create temp dir");
        let temp_paths = AppPaths::for_base_dirs(
            &dir.path().join("AppData"),
            &dir.path().join("LocalAppData"),
            &dir.path().join("StartMenuPrograms"),
        );
        let (test_targets, _cleanup) = isolated_targets();

        install_from_bytes(b"MZ-test-binary", &temp_paths, &test_targets, false)
            .expect("install_from_bytes should succeed");

        assert!(temp_paths.install_exe.exists(), "install_exe should exist");
        assert!(
            !temp_paths.install_dir.join("WebPGuard.exe.tmp").exists(),
            "temp file should not linger after rename"
        );
        let written = std::fs::read(&temp_paths.install_exe).expect("read install_exe");
        assert_eq!(written, b"MZ-test-binary");

        let shortcut_meta =
            std::fs::metadata(&temp_paths.start_menu_shortcut).expect("shortcut should exist");
        assert!(shortcut_meta.len() > 0, "shortcut should be non-empty");

        assert!(
            is_auto_start_enabled(&test_targets).expect("check auto-start"),
            "auto-start should be enabled"
        );

        let display_name = read_hkcu_sz(&test_targets.uninstall_subkey, "DisplayName")
            .expect("read DisplayName");
        assert_eq!(display_name, "WebPGuard");

        let uninstall_string = read_hkcu_sz(&test_targets.uninstall_subkey, "UninstallString")
            .expect("read UninstallString");
        let expected_uninstall = format!("\"{}\" --uninstall", temp_paths.install_exe.display());
        assert_eq!(uninstall_string, expected_uninstall);
    }

    #[test]
    fn test_install_from_bytes_rejects_empty_payload() {
        let dir = TempDir::new().expect("create temp dir");
        let temp_paths = AppPaths::for_base_dirs(
            &dir.path().join("AppData"),
            &dir.path().join("LocalAppData"),
            &dir.path().join("StartMenuPrograms"),
        );
        let (test_targets, _cleanup) = isolated_targets();

        let err = install_from_bytes(b"", &temp_paths, &test_targets, false)
            .expect_err("empty payload must return Err");
        assert!(
            !err.to_string().is_empty(),
            "error message should be descriptive"
        );
        assert!(
            !temp_paths.install_exe.exists(),
            "install_exe must not be created on empty payload"
        );
    }

    #[test]
    fn test_install_from_bytes_replaces_existing_exe_atomically() {
        let dir = TempDir::new().expect("create temp dir");
        let temp_paths = AppPaths::for_base_dirs(
            &dir.path().join("AppData"),
            &dir.path().join("LocalAppData"),
            &dir.path().join("StartMenuPrograms"),
        );
        let (test_targets, _cleanup) = isolated_targets();

        std::fs::create_dir_all(&temp_paths.install_dir).expect("create install_dir");
        std::fs::write(&temp_paths.install_exe, b"MZ-old-binary").expect("seed old exe");

        install_from_bytes(b"MZ-new-binary", &temp_paths, &test_targets, false)
            .expect("reinstall should replace existing exe");

        let written = std::fs::read(&temp_paths.install_exe).expect("read replaced exe");
        assert_eq!(written, b"MZ-new-binary");
        assert!(
            !temp_paths.install_dir.join("WebPGuard.exe.tmp").exists(),
            "temp file should not linger after replacement"
        );
    }
}
