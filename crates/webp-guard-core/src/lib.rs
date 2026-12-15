pub mod config;
pub mod icon;
pub mod logger;

pub const APP_NAME: &str = "WebPGuard";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEFAULT_WEBP_QUALITY: f32 = 85.0;
pub const MUTEX_NAME: &str = "Local\\WebPGuardSingleInstanceMutex";
pub const STOP_EVENT_NAME: &str = "Local\\WebPGuardStopEvent";
