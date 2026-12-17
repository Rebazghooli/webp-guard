<div align="center">

# WebPGuard

**Lightweight, fast System Tray folder watcher that automatically converts newly saved images to WebP and permanently deletes originals.**

**English** | [فارسی](README.fa.md) | [简体中文](README.zh-CN.md)

</div>

---

## Why WebPGuard?

If you manage product photos for an e-commerce store or regularly export images for the web, manually converting every PNG, JPEG, TIFF, SVG, or HEIC to WebP gets tedious quickly. **WebPGuard** sits quietly in your System Tray (Windows, macOS, and Linux) and watches your chosen folder:

1. You save, export, or move an image into the watched folder.
2. WebPGuard waits until the file write finishes, decodes the image (preserving **exact original pixel width & height** and applying EXIF orientation), and encodes it to **WebP** (quality `85%`, preserving alpha transparency).
3. After verifying the `.webp` output on disk, WebPGuard **permanently deletes** the original source file.

---

## Features

- **Preserves original dimensions:** Never resizes or crops your images.
- **Broad format support:**
  - **Raster:** JPEG/JPG, PNG (including APNG -> animated WebP), GIF (animated GIF -> animated WebP), BMP, TIFF (multi-page TIFF -> `_page1.webp`, `_page2.webp`, ...), ICO, TGA, PNM, DDS, Farbfeld, QOI, OpenEXR, HDR.
  - **Vector:** SVG / SVGZ rasterized cleanly at intrinsic dimensions.
  - **OS native fallback:** HEIC/HEIF, AVIF, JXR, and camera RAW via Windows WIC (Windows), `sips` (macOS), or `heif-convert` (Linux).
- **Safe by design:**
  - **New files only:** Pre-existing files in the folder before WebPGuard starts are never touched—even if renamed or moved inside the folder.
  - **True Pause mode:** Files added while **Paused** are completely ignored (even after resuming).
  - **Collision-safe naming:** Never silently overwrites an existing `.webp` file; appends `_1`, `_2`, etc.
  - **Atomic verification:** Only permanently deletes the original after the `.webp` file is written, synced, and verified with a valid `RIFF....WEBP` header.
  - **Ignores non-images & temp files:** `.webp`, `.tmp`, `.crdownload`, `.part`, `desktop.ini`, `Thumbs.db`, and unsupported files are never deleted.
- **Lightweight & native:** Written in Rust with minimal memory/CPU overhead and no Python/Node/ImageMagick runtime required.

---

## Installation

Download the latest release for your OS from the **[Releases](../../releases)** page:

- **Windows:** Run `WebPGuardSetup-windows-x86_64.exe` (installs per-user to `%LocalAppData%\Programs\WebPGuard`, adds Start Menu shortcut, auto-start, and standard Windows Uninstall support).
- **macOS:** Open `WebPGuard-macos.dmg` and drag `WebPGuard.app` to Applications.
- **Linux:** Install `webp-guard_0.1.0_amd64.deb` (`sudo apt install ./webp-guard_0.1.0_amd64.deb`) or extract `WebPGuard-linux-x86_64.tar.gz` (requires GTK3 & AppIndicator runtime libraries: `libgtk-3-0`, `libayatana-appindicator3-1`).

On first launch, WebPGuard opens a folder picker so you can choose your product images folder once.

---

## Building from Source

Requires **Rust 1.85+** (and Visual Studio C++ Build Tools on Windows; `libgtk-3-dev libayatana-appindicator3-dev libxdo-dev` on Debian/Ubuntu Linux).

```bash
# Run all tests
cargo test --workspace

# Build main application
cargo build --release -p webp-guard

# Windows only: build standalone self-installer (requires release WebPGuard.exe built first)
cargo build --release -p webp-guard-setup
```

---

## License

Released under the [MIT License](LICENSE).
