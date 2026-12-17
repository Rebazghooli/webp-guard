<div align="center">

# WebPGuard

**轻量、高速的系统托盘文件夹监控工具：自动将新保存的任意格式图片转换为 WebP，并在验证后永久删除原文件。**

[English](README.md) | [فارسی](README.fa.md) | **简体中文**

</div>

---

## 为什么选择 WebPGuard？

如果你需要为电商网站上传商品图片，或者经常导出网页用图，手动将大量 PNG、JPEG、TIFF、SVG 或 HEIC 转换为 WebP 非常耗时。**WebPGuard** 可在 **Windows、macOS 和 Linux** 系统托盘中静默运行并监控指定文件夹：

1. 将任意格式的图片保存、导出或移动到目标文件夹。
2. WebPGuard 会等待文件写入完成，在不改变**原始像素尺寸（宽 × 高）**并自动修正 EXIF 方向的前提下，将其编码为 **WebP**（默认质量 `85%`，保留透明通道）。
3. 在磁盘上验证生成的 `.webp` 文件有效后，**永久删除**原始文件。

---

## 核心特性

- **保持原始尺寸：** 绝不缩放或裁剪图片分辨率。
- **广泛的格式支持：**
  - **位图格式：** JPEG/JPG、PNG（支持 APNG 转动态 WebP）、GIF（动态 GIF 转动态 WebP）、BMP、TIFF（多页 TIFF 自动拆分为 `_page1.webp`、`_page2.webp`...）、ICO、TGA、PNM、DDS、Farbfeld、QOI、OpenEXR、HDR。
  - **矢量格式：** SVG / SVGZ 按原始尺寸栅格化转换。
  - **系统原生解码回退：** 通过 Windows WIC、`sips`（macOS）或 `heif-convert`（Linux）支持 HEIC/HEIF、AVIF、JXR 与常见相机 RAW 格式。
- **安全防误删设计：**
  - **仅处理启动后新增文件：** 启动前文件夹内已存在的旧文件不会被转换或删除（即使在文件夹内重命名或移动）。
  - **真正的暂停（Pause）模式：** 暂停期间放入的文件会被完全忽略，恢复后也不会补转换或删除。
  - **防重名覆盖：** 目标 `.webp` 已存在时自动追加 `_1`、`_2` 等后缀，绝不静默覆盖。
  - **原子写入与校验：** 仅当 `.webp` 成功落盘并通过 `RIFF....WEBP` 文件头校验后才永久删除原文件。
  - **自动跳过无关文件：** 已有 `.webp`、临时下载文件（`.tmp`、`.crdownload`、`.part`）、系统文件和无法解码的非图片文件均会保留。
- **轻量独立：** 纯 Rust 编写，极低内存/CPU 占用，无需 Python、Node.js 或 ImageMagick 运行环境。

---

## 安装使用

前往 **[Releases](../../releases)** 页面下载对应系统的安装包：

- **Windows：** 运行 `WebPGuardSetup-windows-x86_64.exe`（无需管理员权限，自动安装到用户目录并配置开机自启、开始菜单快捷方式及标准卸载项）。
- **macOS：** 打开 `WebPGuard-macos.dmg` 并将 `WebPGuard.app` 拖入「应用程序」。
- **Linux：** 安装 `webp-guard_0.1.0_amd64.deb` 或解压 `WebPGuard-linux-x86_64.tar.gz`（需 `libgtk-3-0` 与 `libayatana-appindicator3-1`）。

首次启动时会弹出文件夹选择框，只需选择一次你的图片文件夹即可。

---

## 从源码构建

需要 **Rust 1.85+**（Windows 需安装 Visual Studio C++ Build Tools；Debian/Ubuntu 需安装 `libgtk-3-dev libayatana-appindicator3-dev libxdo-dev`）。

```bash
# 运行全部测试
cargo test --workspace

# 构建主程序
cargo build --release -p webp-guard

# 仅 Windows：构建自包含安装程序（需先完成 webp-guard 的 release 构建）
cargo build --release -p webp-guard-setup
```

---

## 开源协议

基于 [MIT License](LICENSE) 开源。
