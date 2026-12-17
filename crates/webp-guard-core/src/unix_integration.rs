use anyhow::Context;
use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

/// Single-instance advisory file lock for macOS and Linux.
pub struct UnixInstanceGuard {
    _file: File,
    lock_path: PathBuf,
}

impl UnixInstanceGuard {
    pub fn acquire(lock_path: &Path) -> anyhow::Result<Option<Self>> {
        if let Some(parent) = lock_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).with_context(|| {
                    format!("failed to create lock directory {}", parent.display())
                })?;
            }
        }

        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(lock_path)
            .with_context(|| format!("failed to open instance lock {}", lock_path.display()))?;

        // SAFETY: `file.as_raw_fd()` is an open file descriptor owned by `file`.
        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EWOULDBLOCK)
                || err.raw_os_error() == Some(libc::EAGAIN)
            {
                return Ok(None);
            }
            return Err(err)
                .with_context(|| format!("flock failed for {}", lock_path.display()));
        }

        Ok(Some(Self {
            _file: file,
            lock_path: lock_path.to_path_buf(),
        }))
    }
}

impl Drop for UnixInstanceGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.lock_path);
    }
}

pub fn default_lock_path() -> anyhow::Result<PathBuf> {
    let paths = crate::config::AppPaths::resolve()?;
    let base = paths
        .config_file
        .parent()
        .unwrap_or_else(|| Path::new("/tmp"));
    Ok(base.join("webp-guard.lock"))
}

pub fn autostart_file_path() -> anyhow::Result<PathBuf> {
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .context("HOME environment variable is not set")?;

    #[cfg(target_os = "macos")]
    {
        Ok(home
            .join("Library")
            .join("LaunchAgents")
            .join("com.webpguard.app.plist"))
    }

    #[cfg(not(target_os = "macos"))]
    {
        let config_base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"));
        Ok(config_base.join("autostart").join("webp-guard.desktop"))
    }
}

pub fn is_auto_start_enabled_at(path: &Path) -> bool {
    path.is_file()
}

pub fn set_auto_start_at(path: &Path, exe_path: &Path, enabled: bool) -> anyhow::Result<()> {
    if !enabled {
        match std::fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => {
                return Err(err)
                    .with_context(|| format!("failed to remove autostart file {}", path.display()))
            }
        }
    }

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).with_context(|| {
                format!("failed to create autostart directory {}", parent.display())
            })?;
        }
    }

    let content = render_autostart_entry(exe_path);
    std::fs::write(path, content.as_bytes())
        .with_context(|| format!("failed to write autostart file {}", path.display()))?;
    Ok(())
}

fn render_autostart_entry(exe_path: &Path) -> String {
    #[cfg(target_os = "macos")]
    {
        let escaped = exe_path
            .to_string_lossy()
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>com.webpguard.app</string>
    <key>ProgramArguments</key>
    <array>
        <string>{escaped}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
</dict>
</plist>
"#
        )
    }

    #[cfg(not(target_os = "macos"))]
    {
        let exe_escaped = exe_path
            .to_string_lossy()
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        format!(
            "[Desktop Entry]\n\
             Type=Application\n\
             Name=WebPGuard\n\
             Comment=Automatic WebP Image Folder Watcher\n\
             Exec=\"{exe_escaped}\"\n\
             Terminal=false\n\
             X-GNOME-Autostart-enabled=true\n"
        )
    }
}

pub fn open_path_with_system(path: &Path) -> anyhow::Result<()> {
    #[cfg(target_os = "macos")]
    let cmd = "open";
    #[cfg(not(target_os = "macos"))]
    let cmd = "xdg-open";

    std::process::Command::new(cmd)
        .arg(path)
        .spawn()
        .with_context(|| format!("failed to launch {cmd} for {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_unix_autostart_lifecycle() {
        let dir = TempDir::new().unwrap();
        let entry = dir.path().join("autostart").join("webp-guard-entry");
        let exe = dir.path().join("WebPGuard");

        assert!(!is_auto_start_enabled_at(&entry));
        set_auto_start_at(&entry, &exe, true).unwrap();
        assert!(is_auto_start_enabled_at(&entry));
        let text = std::fs::read_to_string(&entry).unwrap();
        assert!(text.contains("WebPGuard"));
        set_auto_start_at(&entry, &exe, false).unwrap();
        assert!(!is_auto_start_enabled_at(&entry));
    }

    #[test]
    fn test_unix_instance_guard_blocks_second_acquire() {
        let dir = TempDir::new().unwrap();
        let lock_path = dir.path().join("app.lock");
        let first = UnixInstanceGuard::acquire(&lock_path).unwrap();
        assert!(first.is_some());
        let second = UnixInstanceGuard::acquire(&lock_path).unwrap();
        assert!(second.is_none());
        drop(first);
        let third = UnixInstanceGuard::acquire(&lock_path).unwrap();
        assert!(third.is_some());
    }
}
