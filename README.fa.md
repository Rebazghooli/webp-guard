<div dir="rtl">

<div align="center">

<img src="assets/banner.svg" alt="WebPGuard Banner" width="100%" />

<br/><br/>

[![CI](https://img.shields.io/github/actions/workflow/status/Rebazghooli/webp-guard/ci.yml?style=for-the-badge&logo=githubactions&logoColor=white&label=CI&color=22c55e)](https://github.com/Rebazghooli/webp-guard/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/Rebazghooli/webp-guard?style=for-the-badge&logo=github&logoColor=white&color=10b981&label=Release)](https://github.com/Rebazghooli/webp-guard/releases)
[![Windows](https://img.shields.io/badge/Windows-x86__64-0078D4?style=for-the-badge&logo=windows&logoColor=white)](#-نصب-و-اجرا)
[![macOS](https://img.shields.io/badge/macOS-Universal%20App-111827?style=for-the-badge&logo=apple&logoColor=white)](#-نصب-و-اجرا)
[![Linux](https://img.shields.io/badge/Linux-GTK3%20%2F%20DEB-FCC624?style=for-the-badge&logo=linux&logoColor=black)](#-نصب-و-اجرا)
[![Rust](https://img.shields.io/badge/Rust-1.85%2B-dea584?style=for-the-badge&logo=rust&logoColor=black)](#-کامپایل-از-سورس)
[![License](https://img.shields.io/badge/License-MIT-3b82f6?style=for-the-badge)](LICENSE)

<br/>

[🇺🇸 English](README.md) &nbsp;•&nbsp; **🇮🇷 فارسی** &nbsp;•&nbsp; [🇨🇳 简体中文](README.zh-CN.md)

<br/>

> **هر عکسی را در پوشه محصولاتتان بیندازید — در کسری از ثانیه بدون تغییر ابعاد تبدیل به `.webp` شود و فایل قبلی به‌صورت ایمن و دائمی پاک شود.**

</div>

---

## ✨ چرا WebPGuard؟

اگر تصاویر محصولات فروشگاه اینترنتی یا وب‌سایتتان را مدام خروجی می‌گیرید، تبدیل دستی تک‌تک عکس‌ها به WebP وقت‌گیر است. **WebPGuard** بی‌صدا کنار ساعت سیستم (**Windows**، **macOS** و **Linux**) می‌نشیند و مراقب پوشه شماست:

| ⚡ کاملاً سبک و بی‌دردسر | 📐 حفظ دقیق ابعاد اصلی | 🛡️ ایمنی صددرصدی در حذف |
| :--- | :--- | :--- |
| نوشته‌شده با Rust؛ مصرف CPU در بیکاری **نزدیک به ۰٪**، بدون پنجره سیاه CMD و با اجرای خودکار. | **هرگز تغییر سایز یا برش نمی‌دهد.** چرخش EXIF عکس‌های موبایل را خودکار اصلاح می‌کند. | فایل مبدأ **فقط پس از** نوشتن اتمیک، `sync_all()` و تایید هدر `RIFF....WEBP` دائماً پاک می‌شود. |

| ⏸️ حالت Pause واقعی | 🆕 فقط فایل‌های جدید | 🚫 بدون جایگزینی ناخواسته |
| :--- | :--- | :--- |
| فایل‌هایی که در زمان Pause ذخیره شوند برای همیشه نادیده گرفته می‌شوند (حتی بعد از Resume). | عکس‌های قدیمی پوشه حتی با تغییر نام یا جابه‌جایی درون پوشه دست‌نخورده می‌مانند. | در صورت هم‌نامی، به‌جای پاک کردن عکس قبلی، پسوند `_1.webp`، `_2.webp` می‌گیرد. |

---

## 🔄 چرخه هوشمند تبدیل

```mermaid
flowchart LR
    A["📁 ورود عکس جدید\n(PNG / JPG / SVG / HEIC / TIFF / GIF...)"] --> B{"⏸️ حالت Pause یا\nفایل قدیمی؟"}
    B -- "بله" --> Z["🙈 نادیده گرفتن و حفظ فایل"]
    B -- "خیر" --> C["⏳ انتظار تا آزاد شدن قفل فایل\n(فتوشاپ / مرورگر)"]
    C --> D["🎨 رمزگشایی و اصلاح چرخش EXIF\n(image · resvg · WIC / sips)"]
    D --> E["⚡ ساخت WebP با کیفیت 85%\n(حفظ دقیق ابعاد + شفافیت)"]
    E --> F["💾 ذخیره اتمیک موقت\n+ تایید هدر RIFF/WEBP"]
    F -- "تایید شد ✅" --> G["🗑️ حذف دائمی فایل اصلی"]
    F -- "خطا داد ❌" --> Z
```

---

## 🎨 فرمت‌های پشتیبانی‌شده

| دسته | فرمت‌ها | خروجی |
| :--- | :--- | :--- |
| **تصاویر پیکسلی** | `JPEG`, `JPG`, `PNG`, `BMP`, `ICO`, `TGA`, `PNM`, `DDS`, `Farbfeld`, `QOI`, `OpenEXR`, `HDR` | تشخیص از محتوای فایل (حتی با پسوند اشتباه) ← `.webp` با کیفیت ۸۵٪ |
| **تصاویر متحرک** | `Animated GIF`, `APNG` | حفظ همه فریم‌ها و زمان‌بندی ← **WebP متحرک** |
| **اسناد چندصفحه‌ای** | `Multi-page TIFF` (شامل پالت و Gray+Alpha) | تفکیک امن صفحات ← `<name>_page1.webp`, `<name>_page2.webp` |
| **تصاویر وکتوری** | `SVG`, `SVGZ` | رندر شفاف با ابعاد اصلی ← `.webp` |
| **کدک‌های بومی سیستم** | `HEIC`, `HEIF`, `AVIF`, `JXR`, فرمت‌های `RAW` دوربین | رمزگشایی از طریق **Windows WIC**، **macOS `sips`** یا **`heif-convert` لینوکس** |
| **فایل‌های امن (نادیده‌گرفته‌شده)** | `.webp`, `.tmp`, `.crdownload`, `.part`, `desktop.ini`, `Thumbs.db` | هرگز دوباره تبدیل یا پاک نمی‌شوند |

---

## 📦 نصب و اجرا

آخرین نسخه سیستم‌عامل خودتان را از **[صفحه Releases](https://github.com/Rebazghooli/webp-guard/releases/latest)** دانلود کنید:

| سیستم‌عامل | فایل دانلودی | توضیحات نصب |
| :--- | :--- | :--- |
| 🪟 **Windows** | `WebPGuardSetup-windows-x86_64.exe` | نصاب تک‌کلیکی بدون نیاز به ادمین (`%LocalAppData%\Programs\WebPGuard`)، شورتکات منوی استارت، اجرای خودکار و Uninstall استاندارد. |
| 🍎 **macOS** | `WebPGuard-macos.dmg` | فایل `WebPGuard.app` را داخل Applications بکشید. فقط در نوار منوی بالا اجرا می‌شود (بدون آیکون Dock). |
| 🐧 **Linux** | `webp-guard_0.1.0_amd64.deb` / `.tar.gz` | نصب با `sudo apt install ./webp-guard_0.1.0_amd64.deb` (نیازمند `libgtk-3-0` و `libayatana-appindicator3-1`). |

در اولین اجرا، پنجره انتخاب پوشه باز می‌شود تا پوشه تصاویر محصولاتتان را یک بار انتخاب کنید.

---

## 🖱️ منوی آیکون کنار ساعت (System Tray)

با راست‌کلیک روی آیکون **WebPGuard** دسترسی سریع دارید به:

- **Status:** نمایش وضعیت فعلی (`Active` / `Paused` / `No folder selected`)
- **Pause Watching / Resume Watching** *(تغییر رنگ آیکون سبز ↔ کهربایی)*
- **Change Watched Folder...** *(تغییر پوشه و ثبت لیست پایه جدید)*
- **Open Watched Folder**
- **Start with Windows / Start at Login**
- **Open Log File**
- **Exit**

---

## 🛠️ کامپایل از سورس

نیازمند **Rust 1.85+** (همراه با Visual Studio C++ Build Tools در ویندوز؛ و `libgtk-3-dev libayatana-appindicator3-dev libxdo-dev` در اوبونتو/دبیان).

```bash
# اجرای همه تست‌ها
cargo test --workspace

# بررسی کیفیت کد با Clippy
cargo clippy --workspace --all-targets -- -D warnings

# بیلد برنامه اصلی
cargo build --release -p webp-guard

# فقط ویندوز: ساخت فایل نصاب مستقل (بعد از بیلد release برنامه اصلی)
cargo build --release -p webp-guard-setup
```

---

<div align="center">

منتشرشده تحت **[مجوز MIT](LICENSE)** • ساخته‌شده با ❤️ و زبان Rust

</div>

</div>
