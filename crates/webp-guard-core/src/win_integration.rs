use anyhow::Context;
use std::path::Path;
use std::time::{Duration, Instant};
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, HANDLE,
    RPC_E_CHANGED_MODE, S_FALSE, S_OK, WAIT_OBJECT_0, WIN32_ERROR,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, KEY_WRITE,
    REG_DWORD, REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, OpenEventW, OpenMutexW, SetEvent, WaitForSingleObject,
    EVENT_MODIFY_STATE, SYNCHRONIZATION_SYNCHRONIZE,
};
use windows::Win32::UI::Shell::{IShellLinkW, ShellExecuteW, ShellLink};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_YESNO,
    SW_SHOWNORMAL,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryTargets {
    pub run_subkey: String,
    pub run_value_name: String,
    pub uninstall_subkey: String,
}

impl RegistryTargets {
    pub fn production() -> Self {
        Self {
            run_subkey: "Software\\Microsoft\\Windows\\CurrentVersion\\Run".to_string(),
            run_value_name: crate::APP_NAME.to_string(),
            uninstall_subkey: "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\WebPGuard"
                .to_string(),
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn wide_as_bytes(wide: &[u16]) -> &[u8] {
    // SAFETY: `u16` has no alignment/validity restrictions when viewed as `&[u8]`.
    unsafe { std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), std::mem::size_of_val(wide)) }
}

fn win32_result(err: WIN32_ERROR, context: &str) -> anyhow::Result<()> {
    if err == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(anyhow::Error::from(windows::core::Error::from(err)).context(context.to_string()))
    }
}

struct RegKey(HKEY);

impl Drop for RegKey {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is an open HKEY owned by this wrapper.
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

fn open_hkcu_subkey(subkey: &str, sam: windows::Win32::System::Registry::REG_SAM_FLAGS) -> anyhow::Result<Option<RegKey>> {
    let subkey_w = to_wide_null(subkey);
    let mut hkey = HKEY::default();
    // SAFETY: `subkey_w` is NUL-terminated UTF-16 and `hkey` is a valid out-pointer.
    let err = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            0,
            sam,
            &mut hkey,
        )
    };
    if err == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    win32_result(err, &format!("failed to open HKCU\\{subkey}"))?;
    Ok(Some(RegKey(hkey)))
}

fn create_hkcu_subkey(subkey: &str) -> anyhow::Result<RegKey> {
    let subkey_w = to_wide_null(subkey);
    let mut hkey = HKEY::default();
    // SAFETY: `subkey_w` is NUL-terminated UTF-16 and `hkey` is a valid out-pointer.
    let err = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey_w.as_ptr()),
            0,
            None,
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut hkey,
            None,
        )
    };
    win32_result(err, &format!("failed to create HKCU\\{subkey}"))?;
    Ok(RegKey(hkey))
}

fn set_reg_sz(key: &RegKey, name: &str, value: &str) -> anyhow::Result<()> {
    let name_w = to_wide_null(name);
    let val_w = to_wide_null(value);
    // SAFETY: `name_w` is NUL-terminated UTF-16 and `val_w` bytes live for the call.
    let err = unsafe {
        RegSetValueExW(
            key.0,
            PCWSTR(name_w.as_ptr()),
            0,
            REG_SZ,
            Some(wide_as_bytes(&val_w)),
        )
    };
    win32_result(err, &format!("failed to set registry value {name}"))
}

fn set_reg_dword(key: &RegKey, name: &str, value: u32) -> anyhow::Result<()> {
    let name_w = to_wide_null(name);
    let bytes = value.to_le_bytes();
    // SAFETY: `name_w` is NUL-terminated UTF-16 and `bytes` is a 4-byte little-endian DWORD.
    let err = unsafe {
        RegSetValueExW(
            key.0,
            PCWSTR(name_w.as_ptr()),
            0,
            REG_DWORD,
            Some(&bytes),
        )
    };
    win32_result(err, &format!("failed to set registry DWORD {name}"))
}

pub fn is_auto_start_enabled(targets: &RegistryTargets) -> anyhow::Result<bool> {
    let Some(key) = open_hkcu_subkey(&targets.run_subkey, KEY_READ)? else {
        return Ok(false);
    };

    let name_w = to_wide_null(&targets.run_value_name);
    let mut val_type = REG_VALUE_TYPE::default();
    let mut cb_data: u32 = 0;

    // SAFETY: Querying required buffer size for an existing value.
    let err = unsafe {
        RegQueryValueExW(
            key.0,
            PCWSTR(name_w.as_ptr()),
            None,
            Some(&mut val_type),
            None,
            Some(&mut cb_data),
        )
    };
    if err == ERROR_FILE_NOT_FOUND {
        return Ok(false);
    }
    win32_result(
        err,
        &format!("failed to query HKCU\\{}\\{}", targets.run_subkey, targets.run_value_name),
    )?;

    if cb_data == 0 {
        return Ok(false);
    }

    let mut buf = vec![0u8; cb_data as usize];
    // SAFETY: `buf` has length `cb_data` bytes.
    let err = unsafe {
        RegQueryValueExW(
            key.0,
            PCWSTR(name_w.as_ptr()),
            None,
            Some(&mut val_type),
            Some(buf.as_mut_ptr()),
            Some(&mut cb_data),
        )
    };
    if err == ERROR_FILE_NOT_FOUND {
        return Ok(false);
    }
    win32_result(
        err,
        &format!("failed to read HKCU\\{}\\{}", targets.run_subkey, targets.run_value_name),
    )?;

    if val_type == REG_SZ || val_type == REG_EXPAND_SZ {
        let len_bytes = (cb_data as usize).min(buf.len());
        let wide: Vec<u16> = buf[..len_bytes]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&ch| ch != 0)
            .collect();
        let text = String::from_utf16_lossy(&wide);
        Ok(!text.trim().is_empty())
    } else {
        Ok(cb_data > 0)
    }
}

pub fn set_auto_start(
    targets: &RegistryTargets,
    exe_path: &Path,
    enabled: bool,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        !targets.run_subkey.is_empty() && !targets.run_value_name.is_empty(),
        "run_subkey and run_value_name must not be empty"
    );
    if enabled {
        let key = create_hkcu_subkey(&targets.run_subkey)?;
        let cmd = format!("\"{}\"", exe_path.display());
        set_reg_sz(&key, &targets.run_value_name, &cmd)?;
    } else if let Some(key) = open_hkcu_subkey(&targets.run_subkey, KEY_SET_VALUE)? {
        let name_w = to_wide_null(&targets.run_value_name);
        // SAFETY: `name_w` is NUL-terminated UTF-16.
        let err = unsafe { RegDeleteValueW(key.0, PCWSTR(name_w.as_ptr())) };
        if err != ERROR_FILE_NOT_FOUND {
            win32_result(
                err,
                &format!(
                    "failed to delete HKCU\\{}\\{}",
                    targets.run_subkey, targets.run_value_name
                ),
            )?;
        }
    }
    Ok(())
}

pub fn write_uninstall_entry(
    targets: &RegistryTargets,
    exe_path: &Path,
    install_dir: &Path,
    version: &str,
) -> anyhow::Result<()> {
    let key = create_hkcu_subkey(&targets.uninstall_subkey)?;
    let exe_str = exe_path.to_string_lossy();
    let install_str = install_dir.to_string_lossy();
    let uninstall_cmd = format!("\"{}\" --uninstall", exe_path.display());

    set_reg_sz(&key, "DisplayName", crate::APP_NAME)?;
    set_reg_sz(&key, "DisplayVersion", version)?;
    set_reg_sz(&key, "Publisher", crate::APP_NAME)?;
    set_reg_sz(&key, "DisplayIcon", &exe_str)?;
    set_reg_sz(&key, "InstallLocation", &install_str)?;
    set_reg_sz(&key, "UninstallString", &uninstall_cmd)?;
    set_reg_dword(&key, "NoModify", 1)?;
    set_reg_dword(&key, "NoRepair", 1)?;
    Ok(())
}

pub fn remove_all_registry_entries(targets: &RegistryTargets) -> anyhow::Result<()> {
    set_auto_start(targets, Path::new(""), false)?;

    if targets.uninstall_subkey.is_empty() {
        return Ok(());
    }
    let uninstall_w = to_wide_null(&targets.uninstall_subkey);
    // SAFETY: `uninstall_w` is NUL-terminated UTF-16.
    let err = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(uninstall_w.as_ptr())) };
    if err != ERROR_FILE_NOT_FOUND {
        win32_result(
            err,
            &format!("failed to delete registry tree HKCU\\{}", targets.uninstall_subkey),
        )?;
    }
    Ok(())
}

struct ComGuard {
    should_uninitialize: bool,
}

impl ComGuard {
    fn init_apartment() -> anyhow::Result<Self> {
        // SAFETY: Initializes COM STA for the calling thread.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self {
                should_uninitialize: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self {
                should_uninitialize: false,
            })
        } else {
            Err(anyhow::Error::from(windows::core::Error::from(hr))
                .context("CoInitializeEx failed"))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninitialize {
            // SAFETY: Paired with a successful `CoInitializeEx` on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

pub fn create_shortcut(
    shortcut_path: &Path,
    target_exe: &Path,
    working_dir: &Path,
    description: &str,
) -> anyhow::Result<()> {
    if let Some(parent) = shortcut_path.parent() {
        std::fs::create_dir_all(parent).with_context(|| {
            format!("failed to create shortcut directory {}", parent.display())
        })?;
    }

    let _com = ComGuard::init_apartment()?;

    // SAFETY: COM is initialized on this thread; `ShellLink` implements `IShellLinkW` and `IPersistFile`.
    let shell_link: IShellLinkW = unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }
        .context("failed to create ShellLink COM instance")?;

    let target_w = to_wide_null(&target_exe.to_string_lossy());
    let working_w = to_wide_null(&working_dir.to_string_lossy());
    let desc_w = to_wide_null(description);
    let shortcut_w = to_wide_null(&shortcut_path.to_string_lossy());

    // SAFETY: All wide buffers are NUL-terminated and live across their respective COM calls.
    unsafe {
        shell_link
            .SetPath(PCWSTR(target_w.as_ptr()))
            .context("IShellLinkW::SetPath failed")?;
        shell_link
            .SetWorkingDirectory(PCWSTR(working_w.as_ptr()))
            .context("IShellLinkW::SetWorkingDirectory failed")?;
        shell_link
            .SetDescription(PCWSTR(desc_w.as_ptr()))
            .context("IShellLinkW::SetDescription failed")?;
        shell_link
            .SetIconLocation(PCWSTR(target_w.as_ptr()), 0)
            .context("IShellLinkW::SetIconLocation failed")?;

        let persist_file: IPersistFile = shell_link
            .cast()
            .context("failed to query IPersistFile from IShellLinkW")?;
        persist_file
            .Save(PCWSTR(shortcut_w.as_ptr()), true)
            .with_context(|| format!("failed to save shortcut {}", shortcut_path.display()))?;
    }

    Ok(())
}

pub fn remove_shortcut(shortcut_path: &Path) -> anyhow::Result<()> {
    match std::fs::remove_file(shortcut_path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err).with_context(|| {
            format!("failed to remove shortcut {}", shortcut_path.display())
        }),
    }
}

struct OwnedHandle(HANDLE);

// SAFETY: Win32 mutex (when not thread-owned via bInitialOwner=false) and event handles
// can safely be closed from any thread.
unsafe impl Send for OwnedHandle {}
// SAFETY: Synchronized kernel objects; read-only handle access is thread-safe.
unsafe impl Sync for OwnedHandle {}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` is an owned Win32 HANDLE.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

pub struct SingleInstanceGuard {
    _handle: OwnedHandle,
}

impl SingleInstanceGuard {
    pub fn acquire(mutex_name: &str) -> anyhow::Result<Option<SingleInstanceGuard>> {
        let name_w = to_wide_null(mutex_name);
        // SAFETY: `name_w` is NUL-terminated UTF-16; bInitialOwner is false so the mutex
        // serves purely as a process-wide named presence lock and can be dropped on any thread.
        let handle = unsafe { CreateMutexW(None, false, PCWSTR(name_w.as_ptr())) }
            .with_context(|| format!("CreateMutexW failed for {mutex_name}"))?;
        let owned = OwnedHandle(handle);

        // SAFETY: Immediately read thread-local GetLastError after CreateMutexW.
        let last_err = unsafe { GetLastError() };
        if last_err == ERROR_ALREADY_EXISTS {
            // `owned` is dropped here, closing the duplicate handle immediately.
            return Ok(None);
        }

        Ok(Some(SingleInstanceGuard { _handle: owned }))
    }
}

pub struct StopSignal {
    handle: OwnedHandle,
}

impl StopSignal {
    pub fn create(event_name: &str) -> anyhow::Result<StopSignal> {
        let name_w = to_wide_null(event_name);
        // SAFETY: `name_w` is NUL-terminated UTF-16; manual-reset event starts non-signaled.
        let handle = unsafe { CreateEventW(None, true, false, PCWSTR(name_w.as_ptr())) }
            .with_context(|| format!("CreateEventW failed for {event_name}"))?;
        Ok(StopSignal {
            handle: OwnedHandle(handle),
        })
    }

    pub fn wait_timeout(&self, timeout_ms: u32) -> bool {
        // SAFETY: `self.handle.0` is a valid event HANDLE owned by `StopSignal`.
        unsafe { WaitForSingleObject(self.handle.0, timeout_ms) == WAIT_OBJECT_0 }
    }
}

fn is_mutex_absent(mutex_name: &str) -> bool {
    let mutex_w = to_wide_null(mutex_name);
    // SAFETY: `mutex_w` is NUL-terminated UTF-16.
    match unsafe { OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, false, PCWSTR(mutex_w.as_ptr())) } {
        Ok(handle) => {
            drop(OwnedHandle(handle));
            false
        }
        Err(err) => WIN32_ERROR::from_error(&err) == Some(ERROR_FILE_NOT_FOUND),
    }
}

pub fn signal_stop_and_wait(event_name: &str, mutex_name: &str, timeout: Duration) -> bool {
    let event_w = to_wide_null(event_name);
    // SAFETY: `event_w` is NUL-terminated UTF-16.
    let event_handle = match unsafe { OpenEventW(EVENT_MODIFY_STATE, false, PCWSTR(event_w.as_ptr())) } {
        Ok(handle) => OwnedHandle(handle),
        Err(err) => {
            // Missing named event means no instance is running; treat as already stopped.
            return WIN32_ERROR::from_error(&err) == Some(ERROR_FILE_NOT_FOUND);
        }
    };

    // SAFETY: `event_handle.0` was opened with `EVENT_MODIFY_STATE`.
    if unsafe { SetEvent(event_handle.0) }.is_err() {
        return false;
    }

    let deadline = Instant::now() + timeout;
    loop {
        if is_mutex_absent(mutex_name) {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        let remaining = deadline.saturating_duration_since(now);
        std::thread::sleep(remaining.min(Duration::from_millis(25)));
    }
}

pub fn confirm_yes_no(title: &str, message: &str) -> bool {
    let title_w = to_wide_null(title);
    let msg_w = to_wide_null(message);
    // SAFETY: Both pointers are valid NUL-terminated UTF-16 strings.
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(msg_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            MB_YESNO | MB_ICONQUESTION,
        ) == IDYES
    }
}

pub fn show_info(title: &str, message: &str) {
    let title_w = to_wide_null(title);
    let msg_w = to_wide_null(message);
    // SAFETY: Both pointers are valid NUL-terminated UTF-16 strings.
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR(msg_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

pub fn show_error(title: &str, message: &str) {
    let title_w = to_wide_null(title);
    let msg_w = to_wide_null(message);
    // SAFETY: Both pointers are valid NUL-terminated UTF-16 strings.
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR(msg_w.as_ptr()),
            PCWSTR(title_w.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

pub fn open_file_default(path: &Path) -> anyhow::Result<()> {
    let verb_w = to_wide_null("open");
    let path_w = to_wide_null(&path.to_string_lossy());
    // SAFETY: `verb_w` and `path_w` are NUL-terminated UTF-16 buffers valid across the call.
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if (result.0 as isize) <= 32 {
        std::process::Command::new("notepad.exe")
            .arg(path)
            .spawn()
            .with_context(|| format!("failed to open {} in notepad.exe", path.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use tempfile::TempDir;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn unique_id() -> String {
        let n = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        format!("{}_{}", std::process::id(), n)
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

    #[test]
    fn test_registry_autostart_and_uninstall_lifecycle() {
        let uid = unique_id();
        let parent_subkey = format!("Software\\WebPGuardTest_{uid}");
        let _cleanup = TestRegistryCleanup {
            parent_subkey: parent_subkey.clone(),
        };
        let targets = RegistryTargets {
            run_subkey: format!("{parent_subkey}\\Run"),
            run_value_name: "WebPGuard".to_string(),
            uninstall_subkey: format!("{parent_subkey}\\Uninstall\\WebPGuard"),
        };

        let exe = Path::new(r"C:\Temp\WebPGuardTest\WebPGuard.exe");
        let install_dir = Path::new(r"C:\Temp\WebPGuardTest");

        assert!(!is_auto_start_enabled(&targets).expect("check initial auto-start"));

        set_auto_start(&targets, exe, true).expect("enable auto-start");
        assert!(is_auto_start_enabled(&targets).expect("verify auto-start enabled"));

        write_uninstall_entry(&targets, exe, install_dir, "0.1.0")
            .expect("write uninstall entry");
        assert!(
            open_hkcu_subkey(&targets.uninstall_subkey, KEY_READ)
                .expect("open uninstall key")
                .is_some(),
            "uninstall key should exist after write_uninstall_entry"
        );

        set_auto_start(&targets, exe, false).expect("disable auto-start");
        assert!(!is_auto_start_enabled(&targets).expect("verify auto-start disabled"));

        remove_all_registry_entries(&targets).expect("remove all registry entries");
        assert!(!is_auto_start_enabled(&targets).expect("verify auto-start still disabled"));
        assert!(
            open_hkcu_subkey(&targets.uninstall_subkey, KEY_READ)
                .expect("check uninstall key removed")
                .is_none(),
            "uninstall key should be removed by remove_all_registry_entries"
        );
    }

    #[test]
    fn test_shortcut_create_and_remove() {
        let dir = TempDir::new().expect("temp dir");
        let shortcut = dir.path().join("WebPGuard.lnk");
        let exe = dir.path().join("WebPGuard.exe");
        std::fs::write(&exe, b"stub").expect("write stub exe");

        create_shortcut(&shortcut, &exe, dir.path(), "WebPGuard Test Shortcut")
            .expect("create shortcut");
        let meta = std::fs::metadata(&shortcut).expect("shortcut exists");
        assert!(meta.len() > 0, "expected non-empty .lnk file");

        remove_shortcut(&shortcut).expect("remove shortcut");
        assert!(!shortcut.exists(), "shortcut should be deleted");
        remove_shortcut(&shortcut).expect("removing missing shortcut should succeed");
    }

    #[test]
    fn test_single_instance_mutex_blocks_second_acquire() {
        let name = format!("Local\\WebPGuardTestMutex_{}", unique_id());
        let first = SingleInstanceGuard::acquire(&name)
            .expect("acquire first")
            .expect("first guard should be Some");

        let second = SingleInstanceGuard::acquire(&name).expect("acquire second");
        assert!(second.is_none(), "second acquire should return None");

        drop(first);

        let third = SingleInstanceGuard::acquire(&name)
            .expect("acquire after drop")
            .expect("third guard should succeed after first dropped");
        drop(third);
    }

    #[test]
    fn test_stop_signal_notifies_waiter_and_missing_event_returns_true() {
        let uid = unique_id();
        let event_name = format!("Local\\WebPGuardTestStop_{uid}");
        let mutex_name = format!("Local\\WebPGuardTestStopMutex_{uid}");

        // Missing event/mutex -> returns true immediately.
        assert!(signal_stop_and_wait(
            &event_name,
            &mutex_name,
            Duration::from_millis(500)
        ));

        let guard = SingleInstanceGuard::acquire(&mutex_name)
            .expect("acquire mutex")
            .expect("mutex should be Some");
        let stop = StopSignal::create(&event_name).expect("create stop signal");

        let ev_clone = event_name.clone();
        let mx_clone = mutex_name.clone();
        let handle = std::thread::spawn(move || {
            signal_stop_and_wait(&ev_clone, &mx_clone, Duration::from_secs(3))
        });

        assert!(
            stop.wait_timeout(1500),
            "wait_timeout should return true once signaled"
        );
        drop(guard);

        let stopped = handle.join().expect("join signal thread");
        assert!(stopped, "signal_stop_and_wait should return true after guard dropped");
    }
}
