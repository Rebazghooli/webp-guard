# WebPGuard Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build a lightweight, fast Windows Rust System Tray folder watcher (`WebPGuard.exe`) and standalone Rust self-installer (`WebPGuardSetup.exe`) that converts newly added images of any format to WebP while preserving exact pixel dimensions and permanently deleting originals after verified conversion.

**Architecture:** A three-crate Cargo workspace (`webp-guard-core` for config/logging/icons/Win32 registry-shortcut-IPC, `webp-guard` for the GUI-subsystem System Tray watcher/decoder/encoder/uninstaller, and `webp-guard-setup` embedding the compiled `WebPGuard.exe`). A Win32 main thread runs the `tray-icon` + `muda` message loop while a background `notify` worker debounces events, checks a Windows File-ID startup baseline, decodes via `resvg`/`image`/Windows WIC, encodes lossy/animated WebP at quality 85, writes atomically, and permanently removes sources.

**Tech Stack:** Rust `1.85.0` (`x86_64-pc-windows-msvc`), MSVC VS 2019 (`cl.exe`), `image 0.25` (pure-Rust decoders, no `dav1d`/`nasm`), `webp 0.3` (`libwebp-sys` with `mux`/`demux` via `cc`), `resvg`, `windows`, `notify`, `tray-icon`, `muda`, `rfd`, `serde` + `serde_json`, `winresource` (or `winres`).

**Spec:** `docs/superpowers/specs/2026-12-15-webp-guard-design.md`

## Global Constraints
- Target exclusively `x86_64-pc-windows-msvc` using Rust `1.85.0` and MSVC; zero dependency on `cmake`, `nasm`, `Inno Setup`, `WiX`, or `NSIS`.
- Both `WebPGuard.exe` and `WebPGuardSetup.exe` must use `#![windows_subsystem = "windows"]` (never open a black console window).
- Preserve exact source pixel width and height (after applying EXIF orientation); never resize or crop images.
- Fast direct RGB/RGBA conversion without heavy ICC CMS transforms; encode lossy WebP at quality `85.0` (with alpha support when present).
- Never convert pre-existing files on startup; never convert/queue files saved while Paused; never convert/modify existing `.webp` files; never delete non-image files or originals whose conversion/verification failed.
- Never silently overwrite an existing `.webp` file; use `_1`, `_2`, ... collision suffixes.
- Permanent delete (`std::fs::remove_file`, bypassing Recycle Bin) happens only after all output `.webp` files exist on disk with valid `RIFF....WEBP` header and non-zero size.
- Per-user install under `%LocalAppData%\Programs\WebPGuard\WebPGuard.exe` with no Admin/UAC prompt required.

## Review Focus
1. **Misnamed or non-image files (e.g., PNG saved as `.jpg`, text file renamed `.png`, `desktop.ini`):** `decode_image_file` must sniff bytes via `image::ImageReader::with_guessed_format()` (not extension alone) and leave true non-images untouched on disk. (Pinned in Task 3 & Task 4)
2. **Incomplete/locked exports & temp download renames (e.g., `.crdownload`/`.tmp` renamed to `.png`, or file locked briefly by writer):** Watcher must ignore temp names, coalesce bursts, wait with backoff for writer lock release, and skip deletion if lock persists past timeout. (Pinned in Task 5)
3. **Collisions + multi-page TIFF + animated GIF/APNG:** `shoe.png` arriving when `shoe.webp` exists yields `shoe_1.webp`; multi-page TIFF writes `name_page1.webp`, `name_page2.webp` (with collision suffixes if needed); animated GIF/APNG produces animated WebP without truncating frames. (Pinned in Task 3 & Task 4)
4. **Pause/Resume & pre-existing vs moved-in folder semantics:** Files added while Paused stay ignored forever even after Resume and internal rename; pre-existing files at startup stay untouched after internal rename/move; moving an external subfolder into the watched folder converts all eligible images inside it. (Pinned in Task 5)
5. **Failed/interrupted atomic write & single-instance/installer upgrade safety:** Output temp file failure cleans up `.webpguard-tmp` and preserves the original; launching `WebPGuard.exe` twice exits cleanly via named Mutex; `WebPGuardSetup.exe` signals an active `WebPGuard.exe` to stop before overwriting. (Pinned in Task 2, Task 4 & Task 7)

---

### File Structure

```text
webp-guard/
├── Cargo.toml
├── docs/superpowers/
│   ├── specs/2026-12-15-webp-guard-design.md
│   └── plans/2026-12-15-webp-guard.md
└── crates/
    ├── webp-guard-core/
    │   ├── Cargo.toml
    │   └── src/
    │       ├── lib.rs
    │       ├── config.rs
    │       ├── logger.rs
    │       ├── icon.rs
    │       └── win_integration.rs
    ├── webp-guard/
    │   ├── Cargo.toml
    │   ├── build.rs
    │   └── src/
    │       ├── main.rs
    │       ├── decoder.rs
    │       ├── encoder.rs
    │       ├── watcher.rs
    │       ├── tray.rs
    │       └── uninstall.rs
    └── webp-guard-setup/
        ├── Cargo.toml
        ├── build.rs
        └── src/
            ├── main.rs
            └── installer.rs
```

---

### Task 1: Workspace Scaffold, Config, Bounded Logger, and Icon Assets (`webp-guard-core`)

**Files:**
- Create: `Cargo.toml`
- Create: `crates/webp-guard-core/Cargo.toml`
- Create: `crates/webp-guard-core/src/lib.rs`
- Create: `crates/webp-guard-core/src/config.rs`
- Create: `crates/webp-guard-core/src/logger.rs`
- Create: `crates/webp-guard-core/src/icon.rs`

**Interfaces:**
- Consumes: `serde`, `serde_json`, `anyhow`, `directories` (or Win32 KnownFolders/`env::var_os` for `APPDATA`/`LOCALAPPDATA`).
- Produces:
  - `webp_guard_core::{APP_NAME, APP_VERSION, DEFAULT_WEBP_QUALITY, MUTEX_NAME, STOP_EVENT_NAME}`
  - `webp_guard_core::config::{AppConfig, AppPaths, load_config, save_config}`
  - `webp_guard_core::logger::BoundedLogger` (`new(PathBuf, u64)`, `log(&self, level: &str, msg: &str)`)
  - `webp_guard_core::icon::{generate_tray_rgba(paused: bool) -> (Vec<u8>, u32, u32), generate_app_ico_bytes() -> Vec<u8>}`

- [ ] **Step 1: Initialize git repo and write failing unit tests for `config`, `logger`, and `icon`**

Create the workspace `Cargo.toml` (with `webp-guard-core`, `webp-guard`, `webp-guard-setup` — or add members progressively as each crate is created so `cargo test -p webp-guard-core` compiles immediately in Task 1) and `crates/webp-guard-core/Cargo.toml`, stub empty/todo module signatures so tests compile, and write tests in `config.rs`, `logger.rs`, and `icon.rs`:
- `test_config_round_trip_and_defaults`: verifies missing config returns `AppConfig { watch_folder: None, paused: false, webp_quality: 85.0, recursive: true }` and `save_config`/`load_config` round-trips cleanly.
- `test_app_paths_for_base_dirs`: verifies `install_exe`, `config_file`, `log_file`, `start_menu_shortcut` paths.
- `test_logger_caps_file_size`: writes lines past `max_bytes = 512` and asserts file size stays bounded (`<= 1024` bytes) and keeps latest line.
- `test_icon_generation_valid_rgba_and_ico`: asserts `generate_tray_rgba(false)` and `generate_tray_rgba(true)` return distinct `32 * 32 * 4` RGBA buffers, and `generate_app_ico_bytes()` starts with valid ICO header (`0, 0, 1, 0`) and embeds a PNG or BMP directory entry.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p webp-guard-core`
Expected: FAIL (`unimplemented!()` panics in stubbed functions).

- [ ] **Step 3: Implement `config.rs`, `logger.rs`, and `icon.rs`**

- `AppConfig`: `#[serde(default)]` with `watch_folder: Option<PathBuf>`, `paused: bool`, `webp_quality: f32` (`85.0`), `recursive: bool` (`true`).
- `AppPaths::resolve()`: resolves `%AppData%`, `%LocalAppData%`, and `%AppData%\Microsoft\Windows\Start Menu\Programs` via `for_base_dirs`.
- `BoundedLogger`: `Mutex<()>`-synchronized append; when file size exceeds `max_bytes`, rotates current log to `.old` (overwriting prior `.old`) and starts fresh so total disk usage stays strictly bounded.
- `icon.rs`: deterministic 32×32 RGBA icon painter (rounded green badge with crisp `"W"` motif when active; amber/muted badge when paused) and minimal single-image 32×32 32bpp BMP-in-ICO encoder for `generate_app_ico_bytes()`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p webp-guard-core`
Expected: PASS (all 4+ unit tests green).

- [ ] **Step 5: Commit**

```bash
git init
git add Cargo.toml crates/webp-guard-core docs/
git commit -m "feat(core): scaffold workspace with config, bounded logger, and icon generator"
```

---

### Task 2: Windows Registry, Shortcut, Single-Instance Mutex, and Stop Signal (`webp-guard-core`)

**Files:**
- Modify: `crates/webp-guard-core/Cargo.toml`
- Modify: `crates/webp-guard-core/src/lib.rs`
- Create: `crates/webp-guard-core/src/win_integration.rs`

**Interfaces:**
- Consumes: `windows` crate (Win32 Registry, Shell `IShellLinkW` / `IPersistFile`, Threading Mutex/Event/Wait, UI MessageBoxW), `winreg` (or direct `windows` Registry APIs).
- Produces:
  - `RegistryTargets { pub run_subkey: String, pub run_value_name: String, pub uninstall_subkey: String }` with `RegistryTargets::production() -> Self`
  - `is_auto_start_enabled(targets: &RegistryTargets) -> anyhow::Result<bool>`
  - `set_auto_start(targets: &RegistryTargets, exe_path: &Path, enabled: bool) -> anyhow::Result<()>`
  - `write_uninstall_entry(targets: &RegistryTargets, exe_path: &Path, install_dir: &Path, version: &str) -> anyhow::Result<()>`
  - `remove_all_registry_entries(targets: &RegistryTargets) -> anyhow::Result<()>`
  - `create_shortcut(shortcut_path: &Path, target_exe: &Path, working_dir: &Path, description: &str) -> anyhow::Result<()>`
  - `remove_shortcut(shortcut_path: &Path) -> anyhow::Result<()>`
  - `SingleInstanceGuard::acquire(mutex_name: &str) -> anyhow::Result<Option<SingleInstanceGuard>>`
  - `StopSignal::create(event_name: &str) -> anyhow::Result<StopSignal>`
  - `StopSignal::wait_timeout(&self, timeout_ms: u32) -> bool`
  - `signal_stop_and_wait(event_name: &str, mutex_name: &str, timeout: Duration) -> bool`
  - `confirm_yes_no(title: &str, message: &str) -> bool`
  - `show_info(title: &str, message: &str)` / `show_error(title: &str, message: &str)`

- [ ] **Step 1: Write failing tests in `crates/webp-guard-core/src/win_integration.rs`**

Tests must isolate registry/IPC side effects using unique test subkeys under `Software\WebPGuardTest_<pid>` and unique mutex/event names:
- `test_registry_autostart_and_uninstall_lifecycle`: enables auto-start, verifies `is_auto_start_enabled == true`, writes uninstall entry, disables auto-start (`== false`), calls `remove_all_registry_entries`, verifies clean removal.
- `test_shortcut_create_and_remove`: creates a `.lnk` in a `tempfile::TempDir`, asserts non-empty file exists, removes it cleanly.
- `test_single_instance_mutex_blocks_second_acquire`: acquires unique mutex (`Option::Some`), second `acquire` on same name returns `Ok(None)`, dropping first guard allows re-acquiring `Ok(Some)`.
- `test_stop_signal_notifies_waiter`: creates `StopSignal` on unique event name, spawns thread calling `signal_stop_and_wait` (or opens & sets event), verifies `wait_timeout(1000)` returns `true`.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p webp-guard-core win_integration`
Expected: FAIL (`unimplemented!()` or missing module).

- [ ] **Step 3: Implement `win_integration.rs`**

- Use `HKCU` via `winreg` (or `windows::Win32::System::Registry`) for `RegistryTargets` (production keys: `Software\Microsoft\Windows\CurrentVersion\Run` value `WebPGuard`, and `Software\Microsoft\Windows\CurrentVersion\Uninstall\WebPGuard` with `DisplayName`, `DisplayVersion`, `Publisher`, `DisplayIcon`, `InstallLocation`, `UninstallString = "\"<exe>\" --uninstall"`, `NoModify = 1`, `NoRepair = 1`).
- Use COM (`CoInitializeEx` + `IShellLinkW` + `IPersistFile`) via `windows` crate for `create_shortcut`.
- Use `CreateMutexW` + `GetLastError() == ERROR_ALREADY_EXISTS` for `SingleInstanceGuard`, and manual/auto-reset `CreateEventW` / `OpenEventW` / `SetEvent` / `WaitForSingleObject` for `StopSignal` and `signal_stop_and_wait` (polls until mutex is acquirable or timeout expires).

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p webp-guard-core`
Expected: PASS (all `webp-guard-core` tests green; clean test registry keys removed).

- [ ] **Step 5: Commit**

```bash
git add crates/webp-guard-core
git commit -m "feat(core): add Windows registry, shortcut, single-instance mutex, and stop event helpers"
```

---

### Task 3: Multi-Format Image Decoder & EXIF Orientation (`webp-guard::decoder`)

**Files:**
- Create: `crates/webp-guard/Cargo.toml`
- Create: `crates/webp-guard/src/decoder.rs`
- Create: `crates/webp-guard/src/main.rs` (minimal stub `mod decoder;` for compilation)

**Interfaces:**
- Consumes: `image` (`0.25`, `default-features = false`, pure-Rust format features: `png`, `jpeg`, `gif`, `bmp`, `ico`, `tiff`, `tga`, `pnm`, `dds`, `ff`, `qoi`, `exr`, `hdr`, `rayon`), `kamadak-exif` (for JPEG/TIFF EXIF Orientation tag reading), `resvg` (for `.svg`/`.svgz`), `windows` (`Win32::Graphics::Imaging` WIC fallback), `tiff` (for multi-page TIFF iteration if not re-exported by `image`).
- Produces:
  - `PixelFormat::{Rgb8, Rgba8}`
  - `StaticFrame { pub width: u32, pub height: u32, pub format: PixelFormat, pub data: Vec<u8> }`
  - `AnimFrame { pub width: u32, pub height: u32, pub rgba: Vec<u8>, pub delay_ms: u32 }`
  - `DecodedImage::{Static(StaticFrame), Animated { width: u32, height: u32, frames: Vec<AnimFrame> }, MultiPage(Vec<StaticFrame>)}`
  - `decode_image_file(path: &Path) -> anyhow::Result<DecodedImage>`
  - `apply_orientation(img: DynamicImage, orientation: u16) -> DynamicImage`

- [ ] **Step 1: Create `crates/webp-guard/Cargo.toml` (`[[bin]] name = "WebPGuard"`, `path = "src/main.rs"`) and write failing tests in `crates/webp-guard/src/decoder.rs`**

Construct synthetic test fixtures programmatically in `tempfile::TempDir` inside tests:
- `test_decodes_png_preserving_alpha_and_dimensions`: 17×9 RGBA PNG with semi-transparent pixel -> `DecodedImage::Static`, `width == 17`, `height == 9`, `PixelFormat::Rgba8`.
- `test_decodes_misnamed_png_saved_with_jpg_extension`: writes PNG bytes to `fake.jpg` -> `decode_image_file` succeeds with exact dimensions (pins Review Focus #1).
- `test_rejects_non_image_text_with_png_extension`: writes `"not an image"` to `notes.png` -> returns `Err(_)` (pins Review Focus #1).
- `test_decodes_svg_at_intrinsic_dimensions`: writes `<svg width="40" height="24">...</svg>` -> `DecodedImage::Static`, `width == 40`, `height == 24`, `Rgba8`.
- `test_applies_exif_orientation_6_swapping_dimensions`: creates 20×10 `DynamicImage`, tests `apply_orientation(img, 6)` (90° CW) -> `width == 10`, `height == 20`; also verifies `decode_image_file` reads Orientation=6 from a JPEG with crafted APP1/EXIF segment and outputs `10×20`.
- `test_decodes_animated_gif_and_apng_preserving_frames`: generates 2-frame GIF (and 2-frame APNG) -> `DecodedImage::Animated` with `frames.len() == 2` and preserved delays (pins Review Focus #3).
- `test_decodes_multipage_tiff_preserving_all_pages`: writes 2-page TIFF (`12×8` and `16×10`) using `tiff` crate -> `DecodedImage::MultiPage` with 2 frames at exact original sizes (pins Review Focus #3).
- `test_wic_fallback_decodes_valid_bmp_directly`: exercises `decode_via_wic` on a BMP file on Windows and verifies exact `width`, `height`, and pixel RGB values.

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p webp-guard decoder`
Expected: FAIL (`unimplemented!()`).

- [ ] **Step 3: Implement `crates/webp-guard/src/decoder.rs`**

- **SVG/SVGZ:** If extension `.svg`/`.svgz` (case-insensitive), parse with `resvg::usvg::Tree::from_data` (decompressing SVGZ if gzip magic bytes `1F 8B`), render onto `tiny_skia::Pixmap` at exact `int_size()` dimensions, unpremultiply alpha from `Pixmap` premultiplied RGBA into `Rgba8`.
- **Content-sniffed raster (`image`):** Read bytes, inspect magic/EXIF orientation (`kamadak-exif::Reader` on raw bytes).
  - Detect animated GIF (`GifDecoder::new` -> `into_frames()` -> if `frames.len() > 1`, build `DecodedImage::Animated`).
  - Detect APNG (`PngDecoder::new` -> `is_apng()` -> `apng()?.into_frames()` -> if `frames.len() > 1`, build `DecodedImage::Animated`).
  - Detect multi-page TIFF (`tiff::decoder::Decoder` loop via `more_images()` / `next_image()` -> if `pages.len() > 1`, decode each page into `StaticFrame`, else single `Static`).
  - Otherwise `ImageReader::with_guessed_format()?.decode()?`, apply EXIF orientation (`1..=8`), convert to `Rgb8` if opaque (`!img.color().has_alpha()` or all alpha == 255) else `Rgba8`.
- **WIC Fallback:** Initialize COM (`CoInitializeEx(COINIT_MULTITHREADED)` handling `RPC_E_CHANGED_MODE`), create `CLSID_WICImagingFactory`, `CreateDecoderFromFilename`, read frame 0, check `IWICMetadataQueryReader` for `System.Photo.Orientation` (if present, apply `apply_orientation`), use `FormatConverter` to `GUID_WICPixelFormat32bppBGRA`, copy pixels, swizzle BGRA -> RGBA (or RGB8 if opaque).
- **Important:** Do NOT use `WIC` on `.webp` (and caller filters `.webp` before decoding anyway).

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p webp-guard decoder`
Expected: PASS (all 8+ decoder tests green).

- [ ] **Step 5: Commit**

```bash
git add crates/webp-guard
git commit -m "feat(decoder): add multi-format image decoding with EXIF orientation, SVG, APNG/GIF, multi-page TIFF, and WIC fallback"
```

---

### Task 4: WebP Encoder, Collision Naming, Atomic Write, and Permanent Delete (`webp-guard::encoder`)

**Files:**
- Create: `crates/webp-guard/src/encoder.rs`
- Modify: `crates/webp-guard/src/main.rs` (add `mod encoder;`)

**Interfaces:**
- Consumes: `webp` (`0.3`, with `libwebp-sys` `mux`/`demux`), `crate::decoder::{DecodedImage, StaticFrame, AnimFrame, PixelFormat, decode_image_file}`, `webp_guard_core::DEFAULT_WEBP_QUALITY`.
- Produces:
  - `ConversionOutcome { pub outputs: Vec<PathBuf>, pub source_bytes: u64, pub output_bytes: u64 }`
  - `next_available_webp_path(dir: &Path, stem: &str, page_number: Option<usize>) -> PathBuf`
  - `verify_webp_bytes(bytes: &[u8]) -> bool`
  - `encode_webp_bytes(decoded: &DecodedImage, quality: f32) -> anyhow::Result<Vec<Vec<u8>>>`
  - `convert_and_replace_file(source: &Path, quality: f32) -> anyhow::Result<ConversionOutcome>`

- [ ] **Step 1: Write failing tests in `crates/webp-guard/src/encoder.rs`**

- `test_collision_naming_appends_incrementing_suffix`: creates `shoe.webp` and `shoe_1.webp` in `TempDir`; asserts `next_available_webp_path(dir, "shoe", None) == dir.join("shoe_2.webp")`, and with `Some(1)` yields `shoe_page1.webp` (or `shoe_page1_1.webp` if `shoe_page1.webp` exists). (Pins Review Focus #3)
- `test_verify_webp_bytes_valid_and_invalid`: asserts valid RIFF/WEBP header > 12 bytes returns `true`; empty slice or `"RIFFxxxxPNG "` returns `false`.
- `test_convert_and_replace_static_png_preserves_dimensions_and_deletes_source`: writes a `33x19` PNG into `TempDir`, calls `convert_and_replace_file(&src, 85.0)`, asserts `src.exists() == false`, `dir.join("img.webp").exists() == true`, and re-decoding `img.webp` via `image` confirms exact `33x19` dimensions.
- `test_convert_animated_gif_and_multipage_tiff_outputs`: converts 2-frame GIF -> single animated `.webp` (verified >1 frame via `webp` or RIFF `ANIM` chunk) and deletes GIF; converts 2-page TIFF -> `_page1.webp` & `_page2.webp` and deletes TIFF. (Pins Review Focus #3)
- `test_failed_decode_or_unwritable_output_preserves_source_and_cleans_temp`:
  - Subcase A: non-image `.jpg` fails decode -> `src.exists() == true`, no `.webp` or `.webpguard-tmp` created. (Pins Review Focus #1)
  - Subcase B: write failure (e.g. injecting a conflicting directory named `.<stem>.webpguard-tmp` or testing internal `write_atomic_webp_to` failing path) returns `Err`, cleans any partial temp file, and leaves `src.exists() == true`. (Pins Review Focus #5)

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p webp-guard encoder`
Expected: FAIL (`unimplemented!()`).

- [ ] **Step 3: Implement `crates/webp-guard/src/encoder.rs`**

- `encode_static(frame, quality)`: `webp::Encoder::from_rgb` (if `Rgb8`) or `webp::Encoder::from_rgba` (if `Rgba8`), `.encode(quality)` (note: `Encoder::encode(quality)` produces lossy WebP with alpha preserved when RGBA).
- `encode_animated(width, height, frames, quality)`: configure `WebPConfig::new()` with `quality`, `lossless = 0`, build `AnimEncoder::new(width, height, &config)`, set loop count `0`, accumulate cumulative `timestamp_ms` for each frame (`delay_ms.max(10)` as frame step), finalize bytes.
- `convert_and_replace_file(source, quality)`:
  1. Decode via `decode_image_file(source)?`.
  2. Encode via `encode_webp_bytes(&decoded, quality)?`.
  3. Verify every buffer passes `verify_webp_bytes`.
  4. Resolve all collision-safe final paths (pre-reserving distinct paths across pages in `MultiPage`).
  5. Write each buffer to hidden temp path `.<stem>.webpguard-tmp.<idx>`, `sync_all()`, verify written file size == buffer len, rename atomically to final `.webp`. On any write error, remove any newly written temp/output files created during this transaction before returning `Err` so partial multi-page outputs don't accumulate and source stays intact!
  6. Only after all outputs succeed, call `std::fs::remove_file(source)?`.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p webp-guard encoder`
Expected: PASS (all encoder tests green).

- [ ] **Step 5: Commit**

```bash
git add crates/webp-guard/src/encoder.rs crates/webp-guard/src/main.rs
git commit -m "feat(encoder): add quality-85 static/animated WebP encoding, collision naming, atomic writes, and safe permanent deletion"
```

---

### Task 5: Folder Watcher, File-ID Baseline, Pause/Ignore, Moved Subfolders, & Lock Retries (`webp-guard::watcher`)

**Files:**
- Create: `crates/webp-guard/src/watcher.rs`
- Modify: `crates/webp-guard/src/main.rs` (add `mod watcher;`)

**Interfaces:**
- Consumes: `notify`, `windows` (`GetFileInformationByHandle`), `crate::encoder::convert_and_replace_file`, `webp_guard_core::logger::BoundedLogger`.
- Produces:
  - `FileIdKey` (`Eq + Hash + Clone`)
  - `file_id_for_path(path: &Path) -> anyhow::Result<FileIdKey>`
  - `BaselineIndex` (`from_dir(root: &Path, recursive: bool) -> Self`, `contains_id(&self, id: &FileIdKey) -> bool`, `refresh(&mut self, root: &Path, recursive: bool)`)
  - `should_ignore_path(path: &Path) -> bool`
  - `wait_until_readable(path: &Path, max_wait: Duration) -> bool`
  - `WatcherController` (`start(folder: PathBuf, quality: f32, recursive: bool, paused: bool, logger: Arc<BoundedLogger>) -> anyhow::Result<Self>`, `set_paused(&self, paused: bool)`, `set_folder(&self, folder: PathBuf, recursive: bool) -> anyhow::Result<()>`, `is_paused(&self) -> bool`, `stop(self)`)

- [ ] **Step 1: Write failing tests in `crates/webp-guard/src/watcher.rs`**

- `test_should_ignore_path_filters_webp_temp_and_system_files`: asserts `.webp`, `.WEBP`, `.tmp`, `.crdownload`, `.part`, `~$photo.png`, `.hidden.jpg`, `desktop.ini`, `Thumbs.db`, `.x.webpguard-tmp` return `true`; `product.jpg`, `pic.HEIC`, `banner.svg` return `false`.
- `test_wait_until_readable_waits_for_exclusive_lock_release_and_times_out`:
  - Subcase A: opens file with exclusive Windows sharing (`share_mode(0)`), spawns thread releasing lock after 150ms -> `wait_until_readable(path, Duration::from_secs(2))` returns `true`.
  - Subcase B: keeps exclusive lock held -> `wait_until_readable(path, Duration::from_millis(250))` returns `false`. (Pins Review Focus #2)
- `test_preexisting_files_ignored_even_when_renamed_or_moved_internally`: creates `old.png` in `TempDir` *before* `WatcherController::start`, waits briefly, renames `old.png` -> `renamed.png` inside folder -> asserts `renamed.png` remains untouched (not converted or deleted). (Pins Review Focus #4)
- `test_newly_saved_and_moved_in_folder_files_converted_while_temp_rename_works`:
  - Starts `WatcherController` on `TempDir`.
  - Writes `new.png` -> converted to `new.webp`, `new.png` permanently deleted.
  - Writes `dl.crdownload` (ignored) then renames to `dl.png` -> converted to `dl.webp`, `dl.png` deleted. (Pins Review Focus #2)
  - Creates external sibling folder `outside/sub/batch.png`, moves `outside/sub` into watched `TempDir` -> `TempDir/sub/batch.webp` created and `batch.png` deleted. (Pins Review Focus #4)
- `test_pause_ignores_files_forever_even_after_resume_and_rename`:
  - Starts watcher, calls `set_paused(true)`.
  - Writes `paused_pic.png` while paused.
  - Calls `set_paused(false)` (Resume), waits, then renames `paused_pic.png` -> `paused_pic_renamed.png`.
  - Asserts `paused_pic_renamed.png` still exists untouched and no `.webp` was created for it! (Pins Review Focus #4)

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test -p webp-guard watcher`
Expected: FAIL (`unimplemented!()`).

- [ ] **Step 3: Implement `crates/webp-guard/src/watcher.rs`**

- **Baseline:** `BaselineIndex` walks `root` (respecting `recursive`) collecting `FileIdKey::VolumeIndex { volume, index }` via `GetFileInformationByHandle` (`FILE_FLAG_BACKUP_SEMANTICS` not needed for files, standard read-metadata handle `CreateFileW` with `0` access + `FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE`).
- **Event filter + Pause gate:** When `paused == true`, drop incoming `notify` events immediately at receiver/callback before debouncing. On `set_paused(false)`, refresh `BaselineIndex` synchronously/before re-enabling event intake so any files saved during Pause are captured in baseline.
- **Directory move-in handling:** When a directory `Create` or `Modify(Name(To/Any))` event arrives for `dir_path` (where `dir_path.is_dir()`), recursively collect non-ignored files whose `FileIdKey` is NOT in `baseline` and feed them into the debounce map (deduplicated by canonical path / `FileIdKey`).
- **Debounce & Worker:** Dedicated worker thread maintains `HashMap<PathBuf, Instant>` (`DEBOUNCE = 350ms`) plus a `HashSet<FileIdKey>` of recently processed/in-flight outputs. When debounce expires, ignore if `paused`, ignore if `should_ignore_path`, ignore if `baseline.contains_id`, wait via `wait_until_readable(path, Duration::from_secs(10))`, then call `convert_and_replace_file(path, quality)` and log outcome.

- [ ] **Step 4: Run tests to verify they pass**

Run: `cargo test -p webp-guard watcher`
Expected: PASS (all watcher integration tests green).

- [ ] **Step 5: Commit**

```bash
git add crates/webp-guard/src/watcher.rs crates/webp-guard/src/main.rs
git commit -m "feat(watcher): add File-ID baseline watcher with debounce, lock retry, moved-folder scan, and pause-ignore"
```

---

### Task 6: System Tray App, Menu Wiring, Folder Picker, and `--uninstall` (`webp-guard`)

**Files:**
- Create: `crates/webp-guard/build.rs`
- Create: `crates/webp-guard/src/tray.rs`
- Create: `crates/webp-guard/src/uninstall.rs`
- Modify: `crates/webp-guard/src/main.rs`
- Modify: `crates/webp-guard/Cargo.toml`

**Interfaces:**
- Consumes: `webp_guard_core::{config, logger, icon, win_integration}`, `crate::watcher::WatcherController`, `tray-icon`, `muda`, `rfd`, `windows` (Win32 message loop `GetMessageW` / `TranslateMessage` / `DispatchMessageW` + `PostQuitMessage` + hidden message/timer check for `StopSignal`).
- Produces:
  - `crates/webp-guard/src/uninstall.rs`: `run_uninstall_with(paths: &AppPaths, targets: &RegistryTargets, confirm_fn: impl FnOnce() -> bool, spawn_self_delete: bool) -> anyhow::Result<bool>`
  - `crates/webp-guard/src/tray.rs`: `run_tray_app(paths: AppPaths, logger: Arc<BoundedLogger>) -> anyhow::Result<()>`
  - `crates/webp-guard/src/main.rs`: `#![windows_subsystem = "windows"]`, CLI `--uninstall` dispatch, `SingleInstanceGuard` check.

- [ ] **Step 1: Write failing test for uninstall cleanup in `crates/webp-guard/src/uninstall.rs`**

- `test_uninstall_removes_registry_shortcut_config_and_logs`: sets up temp `AppPaths::for_base_dirs`, writes config + log + `.lnk` shortcut + test `RegistryTargets` keys, runs `run_uninstall_with(&paths, &targets, || true, false)` (skipping detached `rmdir` of `tempdir` executable), verifies registry entries gone, `.lnk` gone, `config_file` & `log_file` parent dirs gone, returns `Ok(true)`. Also verifies returning `false` from `confirm_fn` leaves everything intact and returns `Ok(false)`.

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test -p webp-guard uninstall`
Expected: FAIL (`unimplemented!()`).

- [ ] **Step 3: Implement `build.rs`, `uninstall.rs`, `tray.rs`, and `main.rs`**

- `build.rs`: writes a 32×32 ICO file to `OUT_DIR/app.ico` and uses `winresource` (`winres`) to embed the icon into `WebPGuard.exe`.
- `uninstall.rs`: confirms via `confirm_yes_no`, calls `signal_stop_and_wait(STOP_EVENT_NAME, MUTEX_NAME, Duration::from_secs(5))`, removes registry entries, removes Start Menu shortcut, removes `%AppData%\WebPGuard` and `%LocalAppData%\WebPGuard`, and if `spawn_self_delete == true` launches detached `cmd.exe /C timeout /T 1 /NOBREAK >nul & rmdir /S /Q "<install_dir>"` (with `CREATE_NO_WINDOW`).
- `tray.rs`:
  - Loads config via `load_config(&paths.config_file)`.
  - If `watch_folder` is `None` or missing, opens `rfd::FileDialog::new().set_title("Select Product Images Folder").pick_folder()`. Saves selection if picked.
  - Creates `muda::Menu` with items: Status (disabled), Pause/Resume, Change Watched Folder..., Open Watched Folder, Start with Windows (`CheckMenuItem`), Open Log File, Exit.
  - Builds `tray_icon::TrayIconBuilder` with `tray_icon::Icon::from_rgba` from `generate_tray_rgba(paused)` and sets tooltip.
  - Starts `WatcherController` if a folder is configured.
  - Spawns lightweight background thread polling `StopSignal::wait_timeout(200)` which posts `WM_QUIT` (`PostThreadMessageW(main_tid, WM_QUIT, 0, 0)`) on stop signal so `WebPGuardSetup.exe` or `--uninstall` exits the Win32 message loop cleanly.
  - Runs standard Win32 message loop (`GetMessageW` / `TranslateMessage` / `DispatchMessageW`), draining `MenuEvent::receiver()` and updating icon/tooltip/config/watcher on menu clicks.
- `main.rs`: checks `--uninstall` arg; otherwise acquires `SingleInstanceGuard`, shows `show_info("WebPGuard", "WebPGuard is already running in the system tray.")` if already running, initializes `BoundedLogger`, and runs `run_tray_app`.

- [ ] **Step 4: Run tests and check debug build**

Run: `cargo test -p webp-guard`
Expected: PASS (all `webp-guard` unit + integration tests green, zero warnings/errors).

- [ ] **Step 5: Commit**

```bash
git add crates/webp-guard
git commit -m "feat(tray): add System Tray UI, Win32 event loop, folder picker, icon resource, and uninstaller"
```

---

### Task 7: Native Rust Self-Installer (`webp-guard-setup`) & Release Verification

**Files:**
- Create: `crates/webp-guard-setup/Cargo.toml`
- Create: `crates/webp-guard-setup/build.rs`
- Create: `crates/webp-guard-setup/src/installer.rs`
- Create: `crates/webp-guard-setup/src/main.rs`

**Interfaces:**
- Consumes: `webp_guard_core::{APP_VERSION, MUTEX_NAME, STOP_EVENT_NAME, config::AppPaths, win_integration}`, `target/release/WebPGuard.exe` embedded via `build.rs`.
- Produces:
  - `crates/webp-guard-setup/src/installer.rs`: `install_from_bytes(exe_bytes: &[u8], paths: &AppPaths, targets: &RegistryTargets, stop_existing: bool) -> anyhow::Result<()>`
  - `WebPGuardSetup.exe` (`#![windows_subsystem = "windows"]`)

- [ ] **Step 1: Create `crates/webp-guard-setup/Cargo.toml` (`[[bin]] name = "WebPGuardSetup"`, `path = "src/main.rs"`) and write failing test in `crates/webp-guard-setup/src/installer.rs`**

- `test_install_from_bytes_writes_exe_shortcut_and_registry`: runs `install_from_bytes(b"MZ-test-binary", &temp_paths, &test_targets, false)`, verifies `temp_paths.install_exe` contains `b"MZ-test-binary"`, `temp_paths.start_menu_shortcut` exists, `is_auto_start_enabled(&test_targets) == Ok(true)`, then cleans up test registry keys.

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test -p webp-guard-setup`
Expected: FAIL (`unimplemented!()`).

- [ ] **Step 3: Implement `build.rs`, `installer.rs`, and `main.rs` for `webp-guard-setup`**

- `build.rs`: embeds ICO resource via `winresource`, resolves `<workspace_root>/target/release/WebPGuard.exe`, copies it to `OUT_DIR/WebPGuard.exe`. If `PROFILE == "release"` and `target/release/WebPGuard.exe` is missing, fail build with explicit message: `"Build webp-guard in release mode first: cargo build --release -p webp-guard"`; in debug/test builds, write a placeholder if release binary isn't built yet.
- `installer.rs`: `install_from_bytes`:
  1. If `stop_existing`, call `signal_stop_and_wait(STOP_EVENT_NAME, MUTEX_NAME, Duration::from_secs(5))`.
  2. Create `paths.install_exe.parent()` and write `exe_bytes` cleanly.
  3. Create Start Menu shortcut pointing to `paths.install_exe`.
  4. Enable auto-start (`set_auto_start(targets, &paths.install_exe, true)`).
  5. Write Windows Uninstall entry (`write_uninstall_entry`).
- `main.rs`: `#![windows_subsystem = "windows"]`, embeds `include_bytes!(concat!(env!("OUT_DIR"), "/WebPGuard.exe"))`, calls `install_from_bytes(..., true)`, launches `paths.install_exe` detached (`Command::new(&paths.install_exe).spawn()`), and shows `show_info("WebPGuard Setup", "WebPGuard installed successfully and is now running in the system tray.")` (or error dialog on failure).

- [ ] **Step 4: Build release binaries & verify entire workspace**

Run in order:
1. `cargo test --workspace` (Expected: all tests across `webp-guard-core`, `webp-guard`, `webp-guard-setup` pass)
2. `cargo build --release -p webp-guard` (Expected: produces `target/release/WebPGuard.exe`)
3. `cargo build --release -p webp-guard-setup` (Expected: produces `target/release/WebPGuardSetup.exe` embedding real `WebPGuard.exe`)
4. Verify PE subsystem of both binaries is Windows GUI (`Subsystem = 2`, NOT console `3`) via PowerShell PE header check!

- [ ] **Step 5: Commit**

```bash
git add crates/webp-guard-setup
git commit -m "feat(setup): add self-contained Windows installer embedding release WebPGuard.exe"
```
