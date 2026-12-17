<div align="center">

<img src="assets/banner.svg" alt="WebPGuard Banner" width="100%" />

<br/><br/>

[![CI](https://img.shields.io/github/actions/workflow/status/Rebazghooli/webp-guard/ci.yml?style=for-the-badge&logo=githubactions&logoColor=white&label=CI&color=22c55e)](https://github.com/Rebazghooli/webp-guard/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/Rebazghooli/webp-guard?style=for-the-badge&logo=github&logoColor=white&color=10b981&label=Release)](https://github.com/Rebazghooli/webp-guard/releases)
[![Windows](https://img.shields.io/badge/Windows-x86__64-0078D4?style=for-the-badge&logo=windows&logoColor=white)](#-installation)
[![macOS](https://img.shields.io/badge/macOS-Universal%20App-111827?style=for-the-badge&logo=apple&logoColor=white)](#-installation)
[![Linux](https://img.shields.io/badge/Linux-GTK3%20%2F%20DEB-FCC624?style=for-the-badge&logo=linux&logoColor=black)](#-installation)
[![Rust](https://img.shields.io/badge/Rust-1.85%2B-dea584?style=for-the-badge&logo=rust&logoColor=black)](#-building-from-source)
[![License](https://img.shields.io/badge/License-MIT-3b82f6?style=for-the-badge)](LICENSE)

<br/>

**English** &nbsp;•&nbsp; [🇮🇷 فارسی (Persian)](README.fa.md) &nbsp;•&nbsp; [🇨🇳 简体中文 (Chinese)](README.zh-CN.md)

<br/>

> **Drop any image into your product folder — get a web-ready `.webp` in milliseconds, keep exact pixel dimensions, and auto-clean the original safely.**

</div>

---

## ✨ Why WebPGuard?

Managing product images for an online store or website shouldn't mean opening Photoshop or running CLI commands for every single export. **WebPGuard** lives quietly in your **System Tray** (Windows, macOS, and Linux) and guards your chosen folder around the clock:

| ⚡ Zero Friction | 📐 Exact Pixel Dimensions | 🛡️ Anti-Data-Loss Safety |
| :--- | :--- | :--- |
| Native Rust binary with **~0% idle CPU**, no console window, and instant startup at login. | **Never resizes or crops.** Automatically applies EXIF orientation so phone/camera shots stay upright. | Permanently deletes the source **only after** atomic temp-write, `sync_all()`, and `RIFF....WEBP` header verification. |

| ⏸️ True Pause Mode | 🆕 New Files Only | 🚫 Zero Overwrites |
| :--- | :--- | :--- |
| Files dropped while **Paused** are ignored forever—never queued or converted on Resume. | Pre-existing files in your folder stay untouched, even if renamed or moved internally. | Name collisions automatically become `photo_1.webp`, `photo_2.webp` instead of overwriting. |

---

## 🔄 How It Works

```mermaid
flowchart LR
    A["📁 Drop Image\n(PNG / JPG / SVG / HEIC / TIFF / GIF...)"] --> B{"⏸️ Paused or\nPre-existing File ID?"}
    B -- "Yes" --> Z["🙈 Ignore & Leave Untouched"]
    B -- "No" --> C["⏳ Wait for Writer Lock Release\n(Photoshop / Browser Export)"]
    C --> D["🎨 Decode & Fix EXIF Orientation\n(image · resvg · WIC / sips)"]
    D --> E["⚡ Encode WebP 85%\n(Keep Exact Width × Height + Alpha)"]
    E --> F["💾 Atomic Temp Write\n+ RIFF/WEBP Verify"]
    F -- "Verified ✅" --> G["🗑️ Permanently Delete Original"]
    F -- "Failed ❌" --> Z
```

---

## 🎨 Supported Image Formats

| Category | Formats Supported | Behavior |
| :--- | :--- | :--- |
| **Standard Raster** | `JPEG`, `JPG`, `PNG`, `BMP`, `ICO`, `TGA`, `PNM`, `DDS`, `Farbfeld`, `QOI`, `OpenEXR`, `HDR` | Content-sniffed (even misnamed files like PNG saved as `.jpg`) → Static `.webp` |
| **Animations** | `Animated GIF`, `APNG` | Preserves all frames & delays → **Animated `.webp`** |
| **Multi-Page** | `Multi-page TIFF` (including palette, multiband gray+alpha) | Splits safely → `<name>_page1.webp`, `<name>_page2.webp`, ... |
| **Vector Graphics** | `SVG`, `SVGZ` | Rasterized cleanly at intrinsic dimensions with alpha → `.webp` |
| **OS Native Codecs** | `HEIC`, `HEIF`, `AVIF`, `JXR`, Camera `RAW` (`DNG`, `CR2`, `NEF`, `ARW`) | Decoded via **Windows WIC**, **macOS `sips`**, or **Linux `heif-convert`** |
| **Safely Skipped** | `.webp`, `.tmp`, `.crdownload`, `.part`, `desktop.ini`, `Thumbs.db`, non-images | Never re-encoded, never deleted |

---

## 📦 Installation

Download the latest release for your platform from **[GitHub Releases](https://github.com/Rebazghooli/webp-guard/releases/latest)**:

| OS | Package | Install Notes |
| :--- | :--- | :--- |
| 🪟 **Windows** | `WebPGuardSetup-windows-x86_64.exe` | One-click per-user installer (`%LocalAppData%\Programs\WebPGuard`), Start Menu shortcut, auto-start, and Apps & Features uninstaller (`--uninstall`). |
| 🍎 **macOS** | `WebPGuard-macos.dmg` | Drag `WebPGuard.app` to Applications. Runs purely in the menu bar (`LSUIElement`, no Dock icon). |
| 🐧 **Linux** | `webp-guard_0.1.0_amd64.deb` / `.tar.gz` | Install via `sudo apt install ./webp-guard_0.1.0_amd64.deb` (requires `libgtk-3-0`, `libayatana-appindicator3-1`). |

On first launch, a native folder picker opens so you can select your product images folder once.

---

## 🖱️ System Tray Menu

Right-click the **WebPGuard** tray icon anytime:

- **Status:** `Active: <folder>` / `Paused` / `No folder selected`
- **Pause Watching / Resume Watching** *(swaps tray badge green ↔ amber)*
- **Change Watched Folder...** *(switches folder & resets File-ID baseline)*
- **Open Watched Folder**
- **Start with Windows / Start at Login**
- **Open Log File** *(bounded rotating log)*
- **Exit**

---

## 🛠️ Building from Source

Requires **Rust 1.85+** (plus Visual Studio C++ Build Tools on Windows; `libgtk-3-dev libayatana-appindicator3-dev libxdo-dev` on Debian/Ubuntu Linux).

```bash
# Run full workspace test suite
cargo test --workspace

# Lint with zero warnings
cargo clippy --workspace --all-targets -- -D warnings

# Build main application
cargo build --release -p webp-guard

# Windows only: build standalone self-installer (requires release WebPGuard.exe built first)
cargo build --release -p webp-guard-setup
```

---

<div align="center">

Released under the **[MIT License](LICENSE)** • Made with ❤️ in Rust

</div>
