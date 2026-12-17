pub mod config;
pub mod icon;
pub mod logger;
#[cfg(any(all(windows, feature = "win"), unix))]
pub mod platform;
#[cfg(unix)]
pub mod unix_integration;
#[cfg(all(windows, feature = "win"))]
pub mod win_integration;

pub const APP_NAME: &str = "WebPGuard";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_WEBP_QUALITY: f32 = 85.0;
pub const MUTEX_NAME: &str = "Local\\WebPGuardSingleInstanceMutex";
pub const STOP_EVENT_NAME: &str = "Local\\WebPGuardStopEvent";
