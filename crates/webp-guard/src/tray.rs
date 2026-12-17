use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::Context;
use muda::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use rfd::FileDialog;
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};
use webp_guard_core::config::{load_config, save_config, AppConfig, AppPaths};
use webp_guard_core::icon::generate_tray_rgba;
use webp_guard_core::logger::BoundedLogger;
use webp_guard_core::platform::{
    is_auto_start_enabled, open_folder, open_log, set_auto_start, show_error, show_info,
};
use webp_guard_core::APP_NAME;

#[cfg(windows)]
use std::sync::mpsc;
#[cfg(windows)]
use std::thread::JoinHandle;
#[cfg(windows)]
use webp_guard_core::win_integration::StopSignal;
#[cfg(windows)]
use webp_guard_core::STOP_EVENT_NAME;
#[cfg(windows)]
use windows::Win32::Foundation::{LPARAM, WPARAM};
#[cfg(windows)]
use windows::Win32::System::Threading::GetCurrentThreadId;
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, PeekMessageW, PostQuitMessage, PostThreadMessageW,
    TranslateMessage, MSG, PM_NOREMOVE, WM_APP, WM_QUIT,
};

use crate::watcher::WatcherController;

#[cfg(windows)]
const WM_APP_MENU_EVENT: u32 = WM_APP + 1;
const MAX_TOOLTIP_CHARS: usize = 127;
const MAX_MENU_PATH_CHARS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LoopControl {
    Continue,
    Exit,
}

struct MenuEventHandlerReset;

impl Drop for MenuEventHandlerReset {
    fn drop(&mut self) {
        MenuEvent::set_event_handler(None::<fn(MenuEvent)>);
    }
}

#[cfg(windows)]
struct StopMonitorGuard {
    exit_flag: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

#[cfg(windows)]
impl Drop for StopMonitorGuard {
    fn drop(&mut self) {
        self.exit_flag.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

struct TrayMenuIds {
    pause_resume: MenuId,
    change_folder: MenuId,
    open_folder: MenuId,
    start_with_windows: MenuId,
    open_log: MenuId,
    exit: MenuId,
}

struct TrayState {
    paths: AppPaths,
    config: AppConfig,
    logger: Arc<BoundedLogger>,
    watcher: Option<WatcherController>,
    tray_icon: TrayIcon,
    status_item: MenuItem,
    pause_item: MenuItem,
    auto_start_item: CheckMenuItem,
    ids: TrayMenuIds,
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    let char_count = text.chars().count();
    if char_count <= max_chars {
        return text.to_string();
    }
    if max_chars <= 3 {
        return ".".repeat(max_chars);
    }
    let mut out: String = text.chars().take(max_chars - 3).collect();
    out.push_str("...");
    out
}

fn escape_menu_mnemonics(text: &str) -> String {
    text.replace('&', "&&")
}

fn format_status_text(config: &AppConfig) -> String {
    match config.watch_folder.as_deref() {
        Some(folder) if folder.is_dir() => {
            let folder_display = truncate_chars(&folder.to_string_lossy(), MAX_MENU_PATH_CHARS);
            let safe_folder = escape_menu_mnemonics(&folder_display);
            if config.paused {
                format!("Paused ({safe_folder})")
            } else {
                format!("Active: {safe_folder}")
            }
        }
        _ => "No folder selected".to_string(),
    }
}

fn format_tooltip(config: &AppConfig) -> String {
    let raw = match config.watch_folder.as_deref() {
        Some(folder) if folder.is_dir() => {
            let folder_str = folder.to_string_lossy();
            if config.paused {
                format!("{APP_NAME} \u{2014} Paused ({folder_str})")
            } else {
                format!("{APP_NAME} \u{2014} Active: {folder_str}")
            }
        }
        _ => {
            if config.paused {
                format!("{APP_NAME} \u{2014} Paused (No folder selected)")
            } else {
                format!("{APP_NAME} \u{2014} No folder selected")
            }
        }
    };
    truncate_chars(&raw, MAX_TOOLTIP_CHARS)
}

fn format_pause_label(paused: bool) -> &'static str {
    if paused {
        "Resume Watching"
    } else {
        "Pause Watching"
    }
}

fn build_tray_icon_graphic(paused: bool) -> anyhow::Result<Icon> {
    let (rgba, width, height) = generate_tray_rgba(paused);
    Icon::from_rgba(rgba, width, height)
        .map_err(|err| anyhow::anyhow!("failed to construct tray icon RGBA: {err}"))
}

fn pick_watch_folder(initial_dir: Option<&Path>) -> Option<PathBuf> {
    let mut dialog = FileDialog::new().set_title("WebPGuard \u{2014} Select Product Images Folder");
    if let Some(dir) = initial_dir.filter(|p| p.is_dir()) {
        dialog = dialog.set_directory(dir);
    }
    dialog.pick_folder()
}

fn resolve_initial_watch_folder<F>(
    config: &mut AppConfig,
    config_file: &Path,
    logger: &BoundedLogger,
    stop_signaled: &AtomicBool,
    pick_fn: F,
) -> bool
where
    F: FnOnce(Option<&Path>) -> Option<PathBuf>,
{
    if stop_signaled.load(Ordering::Acquire) {
        logger.log(
            "INFO",
            "startup aborted by stop signal before initial folder check",
        );
        return false;
    }

    let has_valid_folder = config.watch_folder.as_deref().is_some_and(|p| p.is_dir());
    if has_valid_folder {
        return true;
    }

    let picked = pick_fn(config.watch_folder.as_deref());
    if stop_signaled.load(Ordering::Acquire) {
        logger.log(
            "INFO",
            "startup aborted by stop signal during initial folder selection",
        );
        return false;
    }

    if let Some(picked) = picked {
        config.watch_folder = Some(picked.clone());
        if let Err(err) = save_config(config_file, config) {
            logger.log(
                "WARN",
                &format!("failed to save selected watch folder to config: {err:#}"),
            );
        }
        logger.log(
            "INFO",
            &format!("initial watched folder selected: {}", picked.display()),
        );
    } else {
        logger.log("INFO", "initial folder selection skipped or canceled");
    }

    true
}

fn auto_start_target_exe(paths: &AppPaths) -> anyhow::Result<PathBuf> {
    if paths.install_exe.is_file() {
        Ok(paths.install_exe.clone())
    } else {
        std::env::current_exe().context("failed to determine current executable path")
    }
}

impl TrayState {
    fn refresh_ui(&self) {
        self.status_item.set_text(format_status_text(&self.config));
        self.pause_item
            .set_text(format_pause_label(self.config.paused));

        if let Err(err) = self
            .tray_icon
            .set_tooltip(Some(format_tooltip(&self.config)))
        {
            self.logger
                .log("WARN", &format!("failed to update tray tooltip: {err}"));
        }

        match build_tray_icon_graphic(self.config.paused) {
            Ok(icon) => {
                if let Err(err) = self.tray_icon.set_icon(Some(icon)) {
                    self.logger
                        .log("WARN", &format!("failed to update tray icon: {err}"));
                }
            }
            Err(err) => {
                self.logger
                    .log("WARN", &format!("failed to build tray icon graphic: {err:#}"));
            }
        }
    }

    fn toggle_pause(&mut self) {
        let next_paused = !self.config.paused;
        self.config.paused = next_paused;

        if let Some(ref watcher) = self.watcher {
            watcher.set_paused(next_paused);
        }

        if let Err(err) = save_config(&self.paths.config_file, &self.config) {
            self.logger
                .log("WARN", &format!("failed to save pause state: {err:#}"));
        }

        self.logger.log(
            "INFO",
            if next_paused {
                "watching paused"
            } else {
                "watching resumed"
            },
        );
        self.refresh_ui();
    }

    fn change_watched_folder(&mut self) {
        let Some(new_folder) = pick_watch_folder(self.config.watch_folder.as_deref()) else {
            return;
        };

        let switch_res = if let Some(ref watcher) = self.watcher {
            watcher.set_folder(new_folder.clone(), self.config.recursive)
        } else {
            WatcherController::start(
                new_folder.clone(),
                self.config.webp_quality,
                self.config.recursive,
                self.config.paused,
                Arc::clone(&self.logger),
            )
            .map(|controller| {
                self.watcher = Some(controller);
            })
        };

        if let Err(err) = switch_res {
            self.logger.log(
                "ERROR",
                &format!(
                    "failed to switch watched folder to {}: {err:#}",
                    new_folder.display()
                ),
            );
            show_error(
                APP_NAME,
                &format!(
                    "Could not watch folder {}:\n{err:#}",
                    new_folder.display()
                ),
            );
            return;
        }

        self.config.watch_folder = Some(new_folder.clone());
        if let Err(err) = save_config(&self.paths.config_file, &self.config) {
            self.logger
                .log("WARN", &format!("failed to save updated watch folder: {err:#}"));
        }

        self.logger.log(
            "INFO",
            &format!("watched folder changed to {}", new_folder.display()),
        );
        self.refresh_ui();
    }

    fn open_watched_folder(&self) {
        match self.config.watch_folder.as_deref() {
            Some(folder) if folder.is_dir() => {
                if let Err(err) = open_folder(folder) {
                    self.logger.log(
                        "WARN",
                        &format!(
                            "failed to open file manager for {}: {err:#}",
                            folder.display()
                        ),
                    );
                    show_error(
                        APP_NAME,
                        &format!("Failed to open folder {}: {err:#}", folder.display()),
                    );
                }
            }
            _ => {
                show_info(
                    APP_NAME,
                    "No valid watched folder is currently configured. Use \"Change Watched Folder...\" to select one.",
                );
            }
        }
    }

    fn toggle_auto_start(&self) {
        let desired = self.auto_start_item.is_checked();
        let target_res = auto_start_target_exe(&self.paths)
            .and_then(|exe| set_auto_start(&exe, desired));

        if let Err(err) = target_res {
            self.auto_start_item.set_checked(!desired);
            self.logger
                .log("ERROR", &format!("failed to toggle auto-start: {err:#}"));
            show_error(
                APP_NAME,
                &format!("Failed to update auto-start setting:\n{err:#}"),
            );
            return;
        }

        self.logger.log(
            "INFO",
            if desired {
                "Auto-start enabled"
            } else {
                "Auto-start disabled"
            },
        );
    }

    fn open_log_file(&self) {
        if !self.paths.log_file.exists() {
            self.logger.log("INFO", "WebPGuard log initialized");
        }
        if let Err(err) = open_log(&self.paths.log_file) {
            self.logger
                .log("WARN", &format!("failed to open log file: {err:#}"));
            show_error(
                APP_NAME,
                &format!("Failed to open log file:\n{err:#}"),
            );
        }
    }

    fn handle_event(&mut self, event: &MenuEvent) -> LoopControl {
        let id = event.id();
        if *id == self.ids.pause_resume {
            self.toggle_pause();
            LoopControl::Continue
        } else if *id == self.ids.change_folder {
            self.change_watched_folder();
            LoopControl::Continue
        } else if *id == self.ids.open_folder {
            self.open_watched_folder();
            LoopControl::Continue
        } else if *id == self.ids.start_with_windows {
            self.toggle_auto_start();
            LoopControl::Continue
        } else if *id == self.ids.open_log {
            self.open_log_file();
            LoopControl::Continue
        } else if *id == self.ids.exit {
            LoopControl::Exit
        } else {
            LoopControl::Continue
        }
    }
}

#[cfg(windows)]
fn drain_menu_events(rx: &mpsc::Receiver<MenuEvent>, state: &mut TrayState) -> LoopControl {
    while let Ok(event) = rx.try_recv() {
        if state.handle_event(&event) == LoopControl::Exit {
            return LoopControl::Exit;
        }
    }
    LoopControl::Continue
}

fn auto_start_menu_label() -> &'static str {
    #[cfg(windows)]
    {
        "Start with Windows"
    }
    #[cfg(not(windows))]
    {
        "Start at Login"
    }
}

fn build_tray_state(
    paths: AppPaths,
    config: AppConfig,
    logger: Arc<BoundedLogger>,
) -> anyhow::Result<TrayState> {
    let auto_start_enabled = match is_auto_start_enabled() {
        Ok(enabled) => enabled,
        Err(err) => {
            logger.log(
                "WARN",
                &format!("failed to query auto-start state: {err:#}"),
            );
            false
        }
    };

    let status_item = MenuItem::new(format_status_text(&config), false, None);
    let pause_item = MenuItem::new(format_pause_label(config.paused), true, None);
    let change_folder_item = MenuItem::new("Change Watched Folder...", true, None);
    let open_folder_item = MenuItem::new("Open Watched Folder", true, None);
    let auto_start_item =
        CheckMenuItem::new(auto_start_menu_label(), true, auto_start_enabled, None);
    let open_log_item = MenuItem::new("Open Log File", true, None);
    let exit_item = MenuItem::new("Exit", true, None);

    let ids = TrayMenuIds {
        pause_resume: pause_item.id().clone(),
        change_folder: change_folder_item.id().clone(),
        open_folder: open_folder_item.id().clone(),
        start_with_windows: auto_start_item.id().clone(),
        open_log: open_log_item.id().clone(),
        exit: exit_item.id().clone(),
    };

    let menu = Menu::with_items(&[
        &status_item,
        &PredefinedMenuItem::separator(),
        &pause_item,
        &change_folder_item,
        &open_folder_item,
        &PredefinedMenuItem::separator(),
        &auto_start_item,
        &open_log_item,
        &PredefinedMenuItem::separator(),
        &exit_item,
    ])
    .context("failed to build tray context menu")?;

    let initial_icon = build_tray_icon_graphic(config.paused)?;
    let tray_icon = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip(format_tooltip(&config))
        .with_icon(initial_icon)
        .build()
        .context("failed to create system tray icon")?;

    let watcher = match config.watch_folder.as_deref() {
        Some(folder) if folder.is_dir() => {
            match WatcherController::start(
                folder.to_path_buf(),
                config.webp_quality,
                config.recursive,
                config.paused,
                Arc::clone(&logger),
            ) {
                Ok(controller) => {
                    logger.log(
                        "INFO",
                        &format!(
                            "watching {} (paused={}, recursive={}, quality={})",
                            folder.display(),
                            config.paused,
                            config.recursive,
                            config.webp_quality
                        ),
                    );
                    Some(controller)
                }
                Err(err) => {
                    logger.log(
                        "ERROR",
                        &format!("failed to start watcher for {}: {err:#}", folder.display()),
                    );
                    show_error(
                        APP_NAME,
                        &format!(
                            "Failed to start watching {}:\n{err:#}",
                            folder.display()
                        ),
                    );
                    None
                }
            }
        }
        _ => None,
    };

    Ok(TrayState {
        paths,
        config,
        logger,
        watcher,
        tray_icon,
        status_item,
        pause_item,
        auto_start_item,
        ids,
    })
}

/// Runs the Windows System Tray UI, watcher lifecycle, and Win32 message loop.
#[cfg(windows)]
pub fn run_tray_app(paths: AppPaths, logger: Arc<BoundedLogger>) -> anyhow::Result<()> {
    let mut config = match load_config(&paths.config_file) {
        Ok(cfg) => cfg,
        Err(err) => {
            logger.log(
                "WARN",
                &format!("failed to load config, falling back to defaults: {err:#}"),
            );
            AppConfig::default()
        }
    };

    // Initialize the thread's Win32 message queue and StopSignal before any modal
    // first-run dialog so installers/uninstallers never observe a missing stop event
    // while SingleInstanceGuard is held.
    let mut msg = MSG::default();
    // SAFETY: `msg` is a valid out-pointer; `PM_NOREMOVE` ensures a Win32 message queue exists.
    unsafe {
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
    }
    // SAFETY: Returns the OS thread identifier of the current thread.
    let main_thread_id = unsafe { GetCurrentThreadId() };

    let (menu_tx, menu_rx) = mpsc::channel::<MenuEvent>();
    MenuEvent::set_event_handler(Some(move |event| {
        let _ = menu_tx.send(event);
        // SAFETY: `main_thread_id` is alive for the duration of `run_tray_app` and has an initialized queue.
        unsafe {
            let _ = PostThreadMessageW(main_thread_id, WM_APP_MENU_EVENT, WPARAM(0), LPARAM(0));
        }
    }));
    let _menu_handler_reset = MenuEventHandlerReset;

    let stop_monitor_exit = Arc::new(AtomicBool::new(false));
    let stop_signaled = Arc::new(AtomicBool::new(false));
    let stop_signal =
        StopSignal::create(STOP_EVENT_NAME).context("failed to create Windows stop event")?;
    let monitor_exit = Arc::clone(&stop_monitor_exit);
    let monitor_signaled = Arc::clone(&stop_signaled);
    let stop_thread = std::thread::Builder::new()
        .name("webp-guard-stop-monitor".to_string())
        .spawn(move || {
            while !monitor_exit.load(Ordering::Acquire) {
                if stop_signal.wait_timeout(250) {
                    monitor_signaled.store(true, Ordering::Release);
                    // SAFETY: `main_thread_id` is alive while `_stop_monitor` is in scope.
                    unsafe {
                        let _ = PostThreadMessageW(main_thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
                    }
                    while !monitor_exit.load(Ordering::Acquire) {
                        std::thread::sleep(std::time::Duration::from_millis(250));
                        if !monitor_exit.load(Ordering::Acquire) {
                            // SAFETY: Re-post WM_QUIT in case a modal menu/dialog loop consumed it.
                            unsafe {
                                let _ =
                                    PostThreadMessageW(main_thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
                            }
                        }
                    }
                    break;
                }
            }
        })
        .context("failed to spawn stop monitor thread")?;
    let _stop_monitor = StopMonitorGuard {
        exit_flag: Arc::clone(&stop_monitor_exit),
        handle: Some(stop_thread),
    };

    if !resolve_initial_watch_folder(
        &mut config,
        &paths.config_file,
        &logger,
        &stop_signaled,
        pick_watch_folder,
    ) {
        stop_monitor_exit.store(true, Ordering::Release);
        return Ok(());
    }

    if stop_signaled.load(Ordering::Acquire) {
        stop_monitor_exit.store(true, Ordering::Release);
        return Ok(());
    }

    let mut state = build_tray_state(paths, config, logger)?;

    loop {
        if stop_signaled.load(Ordering::Acquire) {
            break;
        }

        // SAFETY: `msg` is a valid out-pointer; `None` reads all messages queued for this thread.
        let ret = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if ret.0 <= 0 {
            break;
        }

        if msg.message == WM_APP_MENU_EVENT {
            if drain_menu_events(&menu_rx, &mut state) == LoopControl::Exit {
                // SAFETY: Posts WM_QUIT to cleanly terminate this thread's message loop.
                unsafe { PostQuitMessage(0) };
                break;
            }
            continue;
        }

        // SAFETY: Standard Win32 keyboard translation and window procedure dispatch.
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // Drain events right after DispatchMessageW in case a modal menu loop (TrackPopupMenu)
        // consumed the posted WM_APP_MENU_EVENT thread message before returning.
        if drain_menu_events(&menu_rx, &mut state) == LoopControl::Exit {
            // SAFETY: Posts WM_QUIT to cleanly terminate this thread's message loop.
            unsafe { PostQuitMessage(0) };
            break;
        }
    }

    stop_monitor_exit.store(true, Ordering::Release);
    if let Some(watcher) = state.watcher.take() {
        watcher.stop();
    }
    state.logger.log("INFO", "WebPGuard tray exiting");

    Ok(())
}

/// Runs the macOS / Linux System Tray UI and `tao` event loop.
#[cfg(not(windows))]
pub fn run_tray_app(paths: AppPaths, logger: Arc<BoundedLogger>) -> anyhow::Result<()> {
    use tao::event::Event;
    use tao::event_loop::{ControlFlow, EventLoopBuilder};
    #[cfg(target_os = "macos")]
    use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};

    #[cfg(target_os = "linux")]
    gtk::init().context("failed to initialize GTK for Linux tray icon")?;

    let mut config = match load_config(&paths.config_file) {
        Ok(cfg) => cfg,
        Err(err) => {
            logger.log(
                "WARN",
                &format!("failed to load config, falling back to defaults: {err:#}"),
            );
            AppConfig::default()
        }
    };

    let never_stopped = AtomicBool::new(false);
    let _ = resolve_initial_watch_folder(
        &mut config,
        &paths.config_file,
        &logger,
        &never_stopped,
        pick_watch_folder,
    );

    #[cfg(target_os = "macos")]
    let mut event_loop = EventLoopBuilder::<MenuEvent>::with_user_event().build();
    #[cfg(not(target_os = "macos"))]
    let event_loop = EventLoopBuilder::<MenuEvent>::with_user_event().build();

    #[cfg(target_os = "macos")]
    event_loop.set_activation_policy(ActivationPolicy::Accessory);

    let proxy = event_loop.create_proxy();
    let _handler_reset = MenuEventHandlerReset;
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
        let _ = proxy.send_event(event);
    }));

    let mut state = Some(build_tray_state(paths, config, logger)?);

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;

        if let Event::UserEvent(menu_event) = event {
            if let Some(ref mut s) = state {
                if s.handle_event(&menu_event) == LoopControl::Exit {
                    if let Some(mut s) = state.take() {
                        if let Some(watcher) = s.watcher.take() {
                            watcher.stop();
                        }
                        s.logger.log("INFO", "WebPGuard tray exiting");
                    }
                    *control_flow = ControlFlow::Exit;
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_format_status_and_tooltip_cover_all_states_and_limits() {
        let dir = TempDir::new().expect("temp dir");
        let ampersand_dir = dir.path().join("R&D Products");
        std::fs::create_dir_all(&ampersand_dir).expect("create ampersand dir");

        let active_cfg = AppConfig {
            watch_folder: Some(ampersand_dir.clone()),
            paused: false,
            ..AppConfig::default()
        };
        let active_status = format_status_text(&active_cfg);
        assert!(active_status.starts_with("Active: "));
        assert!(
            active_status.contains("R&&D Products"),
            "ampersands should be escaped for muda menu items: {active_status}"
        );
        let active_tip = format_tooltip(&active_cfg);
        assert!(active_tip.starts_with("WebPGuard \u{2014} Active: "));
        assert!(active_tip.chars().count() <= MAX_TOOLTIP_CHARS);

        let paused_cfg = AppConfig {
            watch_folder: Some(ampersand_dir),
            paused: true,
            ..AppConfig::default()
        };
        let paused_status = format_status_text(&paused_cfg);
        assert!(paused_status.starts_with("Paused ("));
        assert!(paused_status.ends_with(')'));
        let paused_tip = format_tooltip(&paused_cfg);
        assert!(paused_tip.starts_with("WebPGuard \u{2014} Paused ("));

        let missing_cfg = AppConfig {
            watch_folder: Some(dir.path().join("does-not-exist")),
            paused: false,
            ..AppConfig::default()
        };
        assert_eq!(format_status_text(&missing_cfg), "No folder selected");
        assert_eq!(
            format_tooltip(&missing_cfg),
            "WebPGuard \u{2014} No folder selected"
        );

        let deep = dir.path().join("a".repeat(200));
        std::fs::create_dir_all(&deep).expect("create deep dir");
        let long_cfg = AppConfig {
            watch_folder: Some(deep),
            paused: false,
            ..AppConfig::default()
        };
        let long_tip = format_tooltip(&long_cfg);
        assert!(
            long_tip.chars().count() <= MAX_TOOLTIP_CHARS,
            "tooltip exceeded 127 chars: {}",
            long_tip.chars().count()
        );
        assert!(long_tip.ends_with("..."));
    }

    #[test]
    fn test_pause_label_and_tray_icon_graphics() {
        assert_eq!(format_pause_label(false), "Pause Watching");
        assert_eq!(format_pause_label(true), "Resume Watching");
        assert!(build_tray_icon_graphic(false).is_ok());
        assert!(build_tray_icon_graphic(true).is_ok());
    }

    #[test]
    fn test_stop_signal_aborts_initial_folder_selection_before_save_config() {
        let dir = TempDir::new().expect("temp dir");
        let config_file = dir.path().join("AppData").join("WebPGuard").join("config.json");
        let log_file = dir.path().join("LocalAppData").join("WebPGuard").join("webp-guard.log");
        let picked_dir = dir.path().join("ProductImages");
        std::fs::create_dir_all(&picked_dir).expect("create picked dir");

        let logger = BoundedLogger::new(log_file, 64 * 1024);
        let stop_signaled = Arc::new(AtomicBool::new(false));
        let mut config = AppConfig::default();

        let should_continue = resolve_initial_watch_folder(
            &mut config,
            &config_file,
            &logger,
            &stop_signaled,
            |_| {
                stop_signaled.store(true, Ordering::Release);
                Some(picked_dir.clone())
            },
        );
        assert!(
            !should_continue,
            "stop_signaled becoming true during picker must abort startup"
        );
        assert!(
            !config_file.exists(),
            "config.json must not be saved after stop signal during initial folder picker"
        );
        assert!(
            config.watch_folder.is_none(),
            "watch_folder must not be committed after abort"
        );

        let mut picker_called = false;
        let should_continue_presignaled = resolve_initial_watch_folder(
            &mut config,
            &config_file,
            &logger,
            &stop_signaled,
            |_| {
                picker_called = true;
                Some(picked_dir.clone())
            },
        );
        assert!(!should_continue_presignaled);
        assert!(!picker_called, "picker should not open when already signaled");
        assert!(!config_file.exists());

        stop_signaled.store(false, Ordering::Release);
        let should_commit = resolve_initial_watch_folder(
            &mut config,
            &config_file,
            &logger,
            &stop_signaled,
            |_| Some(picked_dir.clone()),
        );
        assert!(should_commit, "unsignaled picker selection should commit");
        assert_eq!(config.watch_folder.as_deref(), Some(picked_dir.as_path()));
        assert!(config_file.exists(), "config.json should be saved when not signaled");
    }
}
