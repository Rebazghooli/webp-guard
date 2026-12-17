<div align="center">

<img src="assets/banner.svg" alt="WebPGuard Banner" width="100%" />

<br/><br/>

[![CI](https://img.shields.io/github/actions/workflow/status/Rebazghooli/webp-guard/ci.yml?style=for-the-badge&logo=githubactions&logoColor=white&label=CI&color=22c55e)](https://github.com/Rebazghooli/webp-guard/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/Rebazghooli/webp-guard?style=for-the-badge&logo=github&logoColor=white&color=10b981&label=Release)](https://github.com/Rebazghooli/webp-guard/releases)
[![Windows](https://img.shields.io/badge/Windows-x86__64-0078D4?style=for-the-badge&logo=windows&logoColor=white)](#-安装使用)
[![macOS](https://img.shields.io/badge/macOS-Universal%20App-111827?style=for-the-badge&logo=apple&logoColor=white)](#-安装使用)
[![Linux](https://img.shields.io/badge/Linux-GTK3%20%2F%20DEB-FCC624?style=for-the-badge&logo=linux&logoColor=black)](#-安装使用)
[![Rust](https://img.shields.io/badge/Rust-1.85%2B-dea584?style=for-the-badge&logo=rust&logoColor=black)](#-从源码构建)
[![License](https://img.shields.io/badge/License-MIT-3b82f6?style=for-the-badge)](LICENSE)

<br/>

[🇺🇸 English](README.md) &nbsp;•&nbsp; [🇮🇷 فارسی](README.fa.md) &nbsp;•&nbsp; **🇨🇳 简体中文**

<br/>

> **将任意格式的图片放入商品文件夹——毫秒级无缩放转换为 `.webp`，校验完成后安全永久删除原文件。**

</div>

---

## ✨ 为什么选择 WebPGuard？

为电商站点或网页准备商品图时，每次导出都手动转换和清理十分繁琐。**WebPGuard** 在 **Windows、macOS 和 Linux** 系统托盘中静默守护你的文件夹：

| ⚡ 极致轻量 | 📐 保持原始尺寸 | 🛡️ 防误删安全机制 |
| :--- | :--- | :--- |
| 纯 Rust 原生编译，空闲 **CPU 占用接近 0%**，无黑框命令行窗口，支持开机自启。 | **绝不缩放或裁剪图片。** 自动修正 EXIF 方向，手机/相机拍摄照片不歪斜。 | 仅在原子临时写入、`sync_all()` 并通过 `RIFF....WEBP` 文件头校验后才永久删除原文件。 |

| ⏸️ 真正的暂停模式 | 🆕 仅转换新增文件 | 🚫 绝不静默覆盖 |
| :--- | :--- | :--- |
| **暂停期间**放入的文件会被完全忽略，恢复监控后也不会补转换或删除。 | 启动前文件夹中已有的旧图片即使被重命名或内部移动也会保持原样。 | 目标文件名冲突时自动追加 `_1.webp`、`_2.webp` 后缀。 |

---

## 🔄 自动转换流程

```mermaid
flowchart LR
    A["📁 放入图片\n(PNG / JPG / SVG / HEIC / TIFF / GIF...)"] --> B{"⏸️ 已暂停或\n启动前旧文件?"}
    B -- "是" --> Z["🙈 忽略并保留原文件"]
    B -- "否" --> C["⏳ 等待文件写入锁释放\n(Photoshop / 浏览器导出)"]
    C --> D["🎨 解码并修正 EXIF 方向\n(image · resvg · WIC / sips)"]
    D --> E["⚡ 编码 WebP 85%\n(保持原始宽高 + 透明通道)"]
    E --> F["💾 原子写入临时文件\n+ RIFF/WEBP 校验"]
    F -- "校验通过 ✅" --> G["🗑️ 永久删除原文件"]
    F -- "失败 ❌" --> Z
```

---

## 🎨 支持的图片格式

| 类别 | 支持格式 | 转换行为 |
| :--- | :--- | :--- |
| **常见位图** | `JPEG`, `JPG`, `PNG`, `BMP`, `ICO`, `TGA`, `PNM`, `DDS`, `Farbfeld`, `QOI`, `OpenEXR`, `HDR` | 基于文件头魔数识别（即使扩展名写错）→ 静态 `.webp` |
| **动图格式** | `Animated GIF`, `APNG` | 保留全部帧与帧延迟 → **动态 `.webp`** |
| **多页文档** | `Multi-page TIFF`（含调色板、灰度+透明） | 安全拆分每页 → `<name>_page1.webp`, `<name>_page2.webp`, ... |
| **矢量图形** | `SVG`, `SVGZ` | 按原始固有尺寸光栅化并保留透明通道 → `.webp` |
| **系统原生解码** | `HEIC`, `HEIF`, `AVIF`, `JXR`, 相机 `RAW` | 通过 **Windows WIC**、**macOS `sips`** 或 **Linux `heif-convert`** 解码 |
| **安全跳过** | `.webp`, `.tmp`, `.crdownload`, `.part`, `desktop.ini`, `Thumbs.db`, 非图片 | 绝不重复转换，绝不删除 |

---

## 📦 安装使用

前往 **[GitHub Releases](https://github.com/Rebazghooli/webp-guard/releases/latest)** 下载对应系统安装包：

| 系统 | 安装包 | 说明 |
| :--- | :--- | :--- |
| 🪟 **Windows** | `WebPGuardSetup-windows-x86_64.exe` | 免管理员一键安装至 `%LocalAppData%\Programs\WebPGuard`，自动配置开始菜单、开机自启与标准卸载（`--uninstall`）。 |
| 🍎 **macOS** | `WebPGuard-macos.dmg` | 将 `WebPGuard.app` 拖入「应用程序」，仅在顶部菜单栏运行（`LSUIElement`，不占 Dock）。 |
| 🐧 **Linux** | `webp-guard_0.1.0_amd64.deb` / `.tar.gz` | 运行 `sudo apt install ./webp-guard_0.1.0_amd64.deb`（需 `libgtk-3-0` 与 `libayatana-appindicator3-1`）。 |

首次运行时会自动弹出文件夹选择框，只需选择一次你的图片目录即可。

---

## 🖱️ 托盘菜单

右键点击 **WebPGuard** 托盘图标即可管理：

- **状态显示：** `Active: <folder>` / `Paused` / `No folder selected`
- **Pause Watching / Resume Watching** *（图标在绿色 ↔ 琥珀色间切换）*
- **Change Watched Folder...** *（切换目录并刷新基准快照）*
- **Open Watched Folder**
- **Start with Windows / Start at Login**
- **Open Log File** *（自动轮转限制大小的日志）*
- **Exit**

---

## 🛠️ 从源码构建

需要 **Rust 1.85+**（Windows 需 Visual Studio C++ Build Tools；Debian/Ubuntu 需安装 `libgtk-3-dev libayatana-appindicator3-dev libxdo-dev`）。

```bash
# 运行全部测试
cargo test --workspace

# Clippy 静态检查
cargo clippy --workspace --all-targets -- -D warnings

# 构建主程序
cargo build --release -p webp-guard

# 仅 Windows：构建自包含安装程序（需先完成 webp-guard 的 release 构建）
cargo build --release -p webp-guard-setup
```

---

<div align="center">

基于 **[MIT License](LICENSE)** 开源 • 用 ❤️ 与 Rust 构建

</div>
