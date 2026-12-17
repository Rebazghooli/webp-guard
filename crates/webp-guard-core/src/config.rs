use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub watch_folder: Option<PathBuf>,
    pub paused: bool,
    pub webp_quality: f32,
    pub recursive: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            watch_folder: None,
            paused: false,
            webp_quality: crate::DEFAULT_WEBP_QUALITY,
            recursive: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    pub config_file: PathBuf,
    pub log_file: PathBuf,
    pub install_dir: PathBuf,
    pub install_exe: PathBuf,
    pub start_menu_shortcut: PathBuf,
}

impl AppPaths {
    pub fn for_base_dirs(
        app_data: &Path,
        local_app_data: &Path,
        start_menu_programs: &Path,
    ) -> Self {
        let install_dir = local_app_data.join("Programs").join(crate::APP_NAME);
        let install_exe = install_dir.join("WebPGuard.exe");

        Self {
            config_file: app_data.join(crate::APP_NAME).join("config.json"),
            log_file: local_app_data.join(crate::APP_NAME).join("webp-guard.log"),
            install_dir,
            install_exe,
            start_menu_shortcut: start_menu_programs.join("WebPGuard.lnk"),
        }
    }

    #[cfg(windows)]
    pub fn resolve() -> anyhow::Result<Self> {
        let app_data = std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .context("APPDATA environment variable is not set")?;
        let local_app_data = std::env::var_os("LOCALAPPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .context("LOCALAPPDATA environment variable is not set")?;
        let start_menu_programs = app_data
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs");

        Ok(Self::for_base_dirs(
            &app_data,
            &local_app_data,
            &start_menu_programs,
        ))
    }

    #[cfg(target_os = "macos")]
    pub fn resolve() -> anyhow::Result<Self> {
        let home = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .context("HOME environment variable is not set")?;
        let app_support = home.join("Library").join("Application Support");
        let logs_base = home.join("Library").join("Logs");
        let install_dir = home.join("Applications").join("WebPGuard.app").join("Contents").join("MacOS");

        Ok(Self {
            config_file: app_support.join(crate::APP_NAME).join("config.json"),
            log_file: logs_base.join(crate::APP_NAME).join("webp-guard.log"),
            install_exe: install_dir.join("WebPGuard"),
            install_dir,
            start_menu_shortcut: home
                .join("Library")
                .join("LaunchAgents")
                .join("com.webpguard.app.plist"),
        })
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    pub fn resolve() -> anyhow::Result<Self> {
        let home = std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .context("HOME environment variable is not set")?;
        let config_base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"));
        let data_base = std::env::var_os("XDG_DATA_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local").join("share"));
        let install_dir = home.join(".local").join("bin");

        Ok(Self {
            config_file: config_base.join("webp-guard").join("config.json"),
            log_file: data_base.join("webp-guard").join("webp-guard.log"),
            install_exe: install_dir.join("WebPGuard"),
            install_dir,
            start_menu_shortcut: data_base
                .join("applications")
                .join("webp-guard.desktop"),
        })
    }
}

pub fn load_config(path: &Path) -> anyhow::Result<AppConfig> {
    let raw = match std::fs::read_to_string(path) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(AppConfig::default()),
        Err(err) => {
            return Err(err).with_context(|| format!("failed to read config at {}", path.display()))
        }
    };

    serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse config JSON at {}", path.display()))
}

pub fn save_config(path: &Path, config: &AppConfig) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("failed to create config directory {}", parent.display()))?;
    }

    let json = serde_json::to_string_pretty(config).context("failed to serialize AppConfig")?;

    let tmp_name = format!(
        ".{}.tmp",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("config.json")
    );
    let tmp_path = path.with_file_name(tmp_name);

    std::fs::write(&tmp_path, json.as_bytes())
        .with_context(|| format!("failed to write temporary config {}", tmp_path.display()))?;

    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err)
            .with_context(|| format!("failed to finalize config at {}", path.display()));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_config_round_trip_and_defaults() {
        let dir = TempDir::new().expect("temp dir");
        let cfg_path = dir.path().join("WebPGuard").join("config.json");

        let missing = load_config(&cfg_path).expect("load missing config");
        assert_eq!(
            missing,
            AppConfig {
                watch_folder: None,
                paused: false,
                webp_quality: 85.0,
                recursive: true,
            }
        );

        let custom = AppConfig {
            watch_folder: Some(PathBuf::from(r"C:\Photos\Products")),
            paused: true,
            webp_quality: 85.0,
            recursive: true,
        };
        save_config(&cfg_path, &custom).expect("save config");
        let loaded = load_config(&cfg_path).expect("reload config");
        assert_eq!(loaded, custom);
    }

    #[test]
    fn test_app_paths_for_base_dirs() {
        let app_data = Path::new(r"C:\Users\Alice\AppData\Roaming");
        let local_app_data = Path::new(r"C:\Users\Alice\AppData\Local");
        let start_menu = Path::new(
            r"C:\Users\Alice\AppData\Roaming\Microsoft\Windows\Start Menu\Programs",
        );

        let paths = AppPaths::for_base_dirs(app_data, local_app_data, start_menu);

        assert_eq!(
            paths.config_file,
            app_data.join("WebPGuard").join("config.json")
        );
        assert_eq!(
            paths.log_file,
            local_app_data.join("WebPGuard").join("webp-guard.log")
        );
        assert_eq!(
            paths.install_dir,
            local_app_data.join("Programs").join("WebPGuard")
        );
        assert_eq!(
            paths.install_exe,
            local_app_data
                .join("Programs")
                .join("WebPGuard")
                .join("WebPGuard.exe")
        );
        assert_eq!(
            paths.start_menu_shortcut,
            start_menu.join("WebPGuard.lnk")
        );
    }
}
