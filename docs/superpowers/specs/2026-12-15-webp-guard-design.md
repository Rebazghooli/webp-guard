# WebPGuard — Design Document

## 1. Intent and Why
The user maintains a local folder on Windows where product images for an e-commerce store are saved, exported, or copied in various image formats. Currently, preparing those images for web upload requires manual conversion and cleanup.

**WebPGuard** automates this completely in a **lightweight and fast** Windows utility: once installed, it runs silently in the Windows System Tray on startup, watches the chosen product images folder, immediately converts any newly saved image (in any supported image format) into WebP **without changing its pixel dimensions**, and permanently deletes the original source file once conversion succeeds.

---

## 2. Goals, Non-Goals, and Anti-Goals

### Goals
- **Lightweight, fast, zero-effort background operation:** Automatically launches with Windows, runs with minimal RAM/CPU and no console window, and stays accessible via a Windows System Tray icon.
- **Broadest practical image format support:**
  1. **Primary decoder (`image` crate):** JPEG/JPG, PNG (including APNG), GIF (including animated GIF), BMP, TIFF (including multi-page TIFF), ICO, TGA, PNM, DDS, Farbfeld, QOI, OpenEXR, HDR.
  2. **Vector decoder (`resvg`):** SVG / SVGZ rasterized cleanly at intrinsic width/height.
  3. **Windows Imaging Component (`WIC` via `windows` crate) fallback:** Automatically decodes formats supported natively by Windows or installed Windows codec packs (e.g., HEIC/HEIF, AVIF, JXR/WDP, camera RAW formats such as DNG/CR2/NEF/ARW).
- **Preserve original dimensions:** Output `.webp` matches the source image's exact width and height (after applying EXIF orientation so rotated phone/camera photos appear upright).
- **Newly saved files only:** Only process files created, saved, or moved into the watched folder **after** the app starts (including images inside newly moved-in subfolders). Pre-existing files already in the folder at startup stay untouched—even if renamed or moved inside the folder.
- **Pause means ignore completely:** While paused, any files added, moved, or saved in the folder are completely ignored and never queued or retroactively converted/deleted upon Resume.
- **Permanent deletion after verified conversion:** Permanently delete the original file (`std::fs::remove_file`, bypassing Recycle Bin) only after the `.webp` file is completely written and verified valid/non-empty.
- **Native Windows self-installer (`WebPGuardSetup.exe`):** Single executable installer built in Rust that installs the app per-user, creates a Start Menu shortcut, registers auto-start with Windows, registers cleanly in Windows Apps & Features (with working uninstaller), and launches the app immediately.

### Non-Goals
- Resizing, cropping, watermarking, or altering aspect ratio.
- Auto-converting files that already existed in the folder before the app started.
- Re-encoding or modifying files that are already `.webp`.
- Heavy ICC color profile CMS transforms (fast direct RGB/RGBA conversion was chosen for speed and lightness).
- Cross-platform support (macOS/Linux); strictly targeting `x86_64-pc-windows-msvc`.
- A complex settings GUI window (System Tray menu + native folder picker + lightweight dialogs).

### Anti-Goals
- **Never delete an original file** if decoding fails, encoding fails, the output file cannot be written, or the output `.webp` fails verification.
- **Never delete or queue files** saved while the watcher is **Paused**.
- **Never delete non-image files** (`txt`, `ini`, `db`, `tmp`, `.crdownload`, `.part`, etc.) or existing `.webp` files.
- **Never silently overwrite** an existing `.webp` file when converting a different-format image with the same base stem.
- **Never pop up a black terminal/console window** in normal operation.

---

## 3. Constraints
- **Toolchain available on machine:** Rust `1.85.0` (`stable-x86_64-pc-windows-msvc`) and Visual Studio 2019 (MSVC `cl.exe`).
- **Tools NOT installed on machine:** `cmake`, `nasm`, `Inno Setup`, `WiX`, `NSIS`.
  - All Rust crate dependencies must build purely with `cargo` + MSVC (`cc` crate is fine; crates requiring `cmake` or `nasm` such as `libheif-rs` or `dav1d` are avoided).
  - Packaging is handled natively in Rust via `WebPGuardSetup.exe`.
- **Target project location:** Workspace created under `C:\Users\kurdan\.gemini\antigravity\scratch\webp-guard`.

---

## 4. Approaches Considered

| Approach | Summary | Trade-offs | Decision |
|---|---|---|---|
| **1. All-Rust Tray App + Native Rust Self-Installer** | Cargo workspace with `webp-guard` (tray app) and `webp-guard-setup` (installer embedding the compiled tray binary). | Zero external installer tools required; per-user install needs no admin prompt; simpler install UI than a classic Next/Finish wizard. | **Picked by user** |
| **2. All-Rust Tray App + Inno Setup** | Same tray app packaged using Inno Setup (`ISCC.exe`). | Classic multi-step Windows setup wizard UI, but requires downloading/installing Inno Setup first. | Rejected by user |

---

## 5. Architecture & Decided Design

### 5.1 Workspace Structure
Cargo workspace with three crates:
- `webp-guard-core` (lib): Shared constants, config persistence (`%AppData%\WebPGuard\config.json`), Windows registry helpers (auto-start, uninstall entry), Windows `.lnk` shortcut creation.
- `webp-guard` (bin, `#![windows_subsystem = "windows"]`): The System Tray watcher & converter executable (`WebPGuard.exe`).
- `webp-guard-setup` (bin, `#![windows_subsystem = "windows"]`): Self-contained installer (`WebPGuardSetup.exe`) embedding the release `WebPGuard.exe` via `include_bytes!`.

### 5.2 First Run & Configuration
- Config stored at `%AppData%\WebPGuard\config.json`:
  - `watch_folder`: `Option<PathBuf>`
  - `paused`: `bool` (default `false`; if `true` when closed, tray starts in Paused state with clear tooltip/icon status)
  - `webp_quality`: `f32` (default `85.0`)
  - `recursive`: `bool` (default `true`)
- **Single-instance guard:** Named Windows Mutex (`Local\WebPGuardSingleInstanceMutex`). Launching `WebPGuard.exe` a second time notifies the user cleanly and exits without spawning a duplicate tray icon.
- **First-run UX:** If `watch_folder` is unset or missing on disk, automatically open a native Windows folder picker (`rfd::FileDialog`) so the user selects their product images folder once.

### 5.3 System Tray UI (`tray-icon` + `muda`)
- Custom embedded `.ico` icon showing active vs paused state in tooltip (`WebPGuard — Active: <folder>` or `WebPGuard — Paused`).
- Right-click context menu:
  1. **Status label (disabled info item):** e.g., `Active: <folder>` / `Paused` / `No folder selected`
  2. **Pause Watching / Resume Watching**
  3. **Change Watched Folder...** (opens folder picker, updates config, resets baseline & restarts watcher)
  4. **Open Watched Folder** (opens in Windows Explorer)
  5. **Start with Windows** (checkable item synced with `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\WebPGuard`)
  6. **Open Log File** (`%LocalAppData%\WebPGuard\webp-guard.log` — bounded/rotated text log)
  7. **Exit**

### 5.4 Folder Watcher, Baseline Tracking, & File Safety Pipeline
- **Lightweight startup baseline:** On startup (or folder change), perform a fast metadata-only scan of the watched folder recording pre-existing files' Windows File IDs (`(volume_serial, file_index)` via `GetFileInformationByHandle`, falling back to canonical path) into an in-memory `HashSet`, **without reading or converting any file**.
  - Pre-existing files remain untouched even if renamed or moved inside the watched folder.
  - When `paused == true`, all incoming filesystem events are immediately dropped (never queued).
  - Resuming refreshes the baseline so any files added while paused stay untouched even if later renamed internally.
- **Moved-in subfolders:** When a directory creation/rename-into-folder event arrives (e.g., moving a folder of photos from Desktop into the watched folder on the same volume), recursively walk that new directory and enqueue non-WebP files whose File ID is not in the baseline set, deduplicated against concurrent file `Create` events.
- **Relevant events:** `Create`, `Modify(Data(_))`, `Modify(Name(To/Any))`.
- **Filtering (ignored immediately, never deleted):**
  - Files already ending in `.webp` (case-insensitive).
  - Temporary / hidden / system files: names starting with `.` or `~$`, or extensions `.tmp`, `.temp`, `.crdownload`, `.part`, `.partial`, `.opdownload`, `.download`, `webpguard-tmp`, plus `thumbs.db` and `desktop.ini`.
- **Debouncing & File-Lock Waiting:**
  - Per-path debounce (~300–350ms) to coalesce multi-write bursts.
  - Before reading, verify the writer released the file lock (non-destructive open check / stable size + retry backoff up to ~10s; if still locked, log and leave untouched).

### 5.5 Image Decoding, Orientation, and WebP Encoding
- **Step 1 — Fast Direct Decode (preserving exact width × height, no ICC CMS):**
  1. **`.svg` / `.svgz`:** Decode via `resvg` (`usvg` + `tiny-skia`) at intrinsic dimensions -> RGBA8.
  2. **Primary formats via `image` crate (`with_guessed_format()`):**
     - **Animated GIF & APNG:** If multi-frame (`> 1` frame), decode all frames with delays and encode to **animated WebP** (`webp::AnimEncoder`).
     - **Multi-page TIFF:** Decode each page (`tiff` decoder page iteration), apply per-page orientation if present, and save each page as `<stem>_page1.webp`, `<stem>_page2.webp`, ... (or `<stem>.webp` if single-page) so no pages are lost.
     - **Single-frame static images** (JPEG, PNG, BMP, ICO, TGA, PNM, DDS, Farbfeld, QOI, OpenEXR, HDR, static GIF/TIFF): Apply EXIF orientation (`rotate`/`flip` pixels), then convert directly to RGB8 (opaque) or RGBA8 (with alpha).
  3. **Fallback — Windows Imaging Component (`WIC`):** If `image` does not support the format (e.g., `.heic`, `.heif`, `.avif`, `.jxr`, camera RAW with installed Windows codecs), decode via `IWICImagingFactory::CreateDecoderFromFilename`, apply WIC orientation if present, and convert directly to `32bppBGRA` -> RGBA8 (or RGB8 if all alpha = 255).
  4. If all decoders fail -> log warning and **leave the original file untouched**.
- **Step 2 — Encode to WebP:**
  - Encode via `webp` crate (`libwebp` compiled via `cc` with MSVC) at quality `85.0` (exact original pixel width & height).
- **Step 3 — Collision-Safe Output Naming & Atomic Write:**
  - Target name: `<stem>.webp` (or `<stem>_page1.webp`, ... for multi-page TIFF) in the same directory as source.
  - If target path already exists, append `_1`, `_2`, etc. (`<stem>_1.webp`).
  - Write to hidden temp file `.<stem>.webpguard-tmp`, flush & sync, verify size > 0 and valid RIFF/WEBP header (`RIFF....WEBP`), then atomically rename to target `.webp`.
- **Step 4 — Permanent Delete of Original:**
  - Only after all output `.webp` files are written and verified, permanently delete the source file via `std::fs::remove_file(&source_path)`.

### 5.6 Installer & Uninstaller (`WebPGuardSetup.exe`)
- **Install path:** `%LocalAppData%\Programs\WebPGuard\WebPGuard.exe`.
- **Installer flow (`WebPGuardSetup.exe`):**
  1. Signal/stop any running `WebPGuard.exe` instance cleanly before replacing the binary.
  2. Write embedded `WebPGuard.exe` to `%LocalAppData%\Programs\WebPGuard\WebPGuard.exe`.
  3. Create Start Menu shortcut (`%AppData%\Microsoft\Windows\Start Menu\Programs\WebPGuard.lnk`) via `IShellLinkW`.
  4. Register auto-start at `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\WebPGuard`.
  5. Register Windows Uninstall entry at `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\WebPGuard` (`UninstallString = "...\WebPGuard.exe" --uninstall`).
  6. Show native completion message and launch `WebPGuard.exe`.
- **Uninstaller flow (`WebPGuard.exe --uninstall`):**
  1. Confirm uninstall with native `Yes/No` dialog.
  2. Stop any running `WebPGuard.exe` tray instance.
  3. Remove auto-start registry key, Start Menu shortcut, and Uninstall registry entry.
  4. Remove config/log directories (`%AppData%\WebPGuard`, `%LocalAppData%\WebPGuard`).
  5. Spawn detached `cmd.exe /C timeout /T 1 /NOBREAK >nul & rmdir /S /Q "%LocalAppData%\Programs\WebPGuard"` after exit.

---

## 6. Calls Made by Designer (Summary for Review)
1. **Quality `85%` WebP (lossy with alpha support):** Balances sharp e-commerce quality and very small file size.
2. **Watch subfolders recursively (`recursive = true`):** Also walks newly moved-in subfolders automatically.
3. **Startup baseline + Resume baseline refresh using Windows File IDs:** Guarantees pre-existing files and files saved during Pause are never touched even if renamed/moved internally, while remaining extremely fast and lightweight.
4. **Fast direct RGB/RGBA conversion (no ICC CMS):** Chosen per user preference for speed and lightweight binary size.
5. **Safe multi-frame & multi-page handling:** Animated GIF & APNG -> animated WebP; multi-page TIFF -> numbered `.webp` pages (`_page1`, `_page2`, ...).
6. **Collision safety:** Appends `_1`, `_2`, etc. instead of overwriting an existing `.webp` file.
7. **Per-user install (`%LocalAppData%\Programs\WebPGuard`) + bounded log file:** No UAC admin prompts required and easy troubleshooting via the tray menu.
