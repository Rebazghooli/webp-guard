use std::path::Path;

/// Cross-platform single-instance lock guard.
pub enum InstanceGuard {
    #[cfg(all(windows, feature = "win"))]
    Windows(crate::win_integration::SingleInstanceGuard),
    #[cfg(unix)]
    Unix(crate::unix_integration::UnixInstanceGuard),
}

impl InstanceGuard {
    pub fn acquire() -> anyhow::Result<Option<Self>> {
        #[cfg(all(windows, feature = "win"))]
        {
            Ok(
                crate::win_integration::SingleInstanceGuard::acquire(crate::MUTEX_NAME)?
                    .map(Self::Windows),
            )
        }
        #[cfg(unix)]
        {
            let lock_path = crate::unix_integration::default_lock_path()?;
            Ok(crate::unix_integration::UnixInstanceGuard::acquire(&lock_path)?.map(Self::Unix))
        }
    }
}

pub fn is_auto_start_enabled() -> anyhow::Result<bool> {
    #[cfg(all(windows, feature = "win"))]
    {
        crate::win_integration::is_auto_start_enabled(&crate::win_integration::RegistryTargets::production())
    }
    #[cfg(unix)]
    {
        let path = crate::unix_integration::autostart_file_path()?;
        Ok(crate::unix_integration::is_auto_start_enabled_at(&path))
    }
}

pub fn set_auto_start(exe_path: &Path, enabled: bool) -> anyhow::Result<()> {
    #[cfg(all(windows, feature = "win"))]
    {
        crate::win_integration::set_auto_start(
            &crate::win_integration::RegistryTargets::production(),
            exe_path,
            enabled,
        )
    }
    #[cfg(unix)]
    {
        let path = crate::unix_integration::autostart_file_path()?;
        crate::unix_integration::set_auto_start_at(&path, exe_path, enabled)
    }
}

pub fn open_folder(path: &Path) -> anyhow::Result<()> {
    #[cfg(all(windows, feature = "win"))]
    {
        std::process::Command::new("explorer.exe").arg(path).spawn()?;
        Ok(())
    }
    #[cfg(unix)]
    {
        crate::unix_integration::open_path_with_system(path)
    }
}

pub fn open_log(path: &Path) -> anyhow::Result<()> {
    #[cfg(all(windows, feature = "win"))]
    {
        crate::win_integration::open_file_default(path)
    }
    #[cfg(unix)]
    {
        crate::unix_integration::open_path_with_system(path)
    }
}

pub fn show_info(title: &str, message: &str) {
    #[cfg(all(windows, feature = "win"))]
    {
        crate::win_integration::show_info(title, message);
    }
    #[cfg(unix)]
    {
        eprintln!("[{title}] {message}");
    }
}

pub fn show_error(title: &str, message: &str) {
    #[cfg(all(windows, feature = "win"))]
    {
        crate::win_integration::show_error(title, message);
    }
    #[cfg(unix)]
    {
        eprintln!("[{title} ERROR] {message}");
    }
}
