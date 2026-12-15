use anyhow::Context;
use flate2::read::GzDecoder;
use image::{
    AnimationDecoder, DynamicImage, GenericImageView, ImageBuffer, ImageFormat, ImageReader, Luma,
    LumaA, Rgb, Rgba,
};
use std::io::{Cursor, Read};
use std::path::Path;
use tiff::decoder::{Decoder as TiffFileDecoder, DecodingResult};
use tiff::tags::Tag as TiffTag;
use tiff::ColorType as TiffColorType;
use windows::core::{PROPVARIANT, PCWSTR};
use windows::Win32::Foundation::{GENERIC_READ, RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICBitmapFrameDecode,
    IWICImagingFactory, IWICPalette, WICBitmapDitherTypeNone, WICBitmapPaletteTypeMedianCut,
    WICDecodeMetadataCacheOnLoad,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Rgb8,
    Rgba8,
}

#[derive(Debug, Clone)]
pub struct StaticFrame {
    pub width: u32,
    pub height: u32,
    pub format: PixelFormat,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct AnimFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub delay_ms: u32,
}

#[derive(Debug, Clone)]
pub enum DecodedImage {
    Static(StaticFrame),
    Animated {
        width: u32,
        height: u32,
        frames: Vec<AnimFrame>,
    },
    MultiPage(Vec<StaticFrame>),
}

/// Decodes a non-WebP image file into exact-dimension RGB8/RGBA8 pixel buffers,
/// applying EXIF orientation and preserving animated frames or multi-page TIFF pages.
pub fn decode_image_file(path: &Path) -> anyhow::Result<DecodedImage> {
    ensure_not_webp(path, None)?;

    if is_svg_extension(path) {
        return decode_svg(path).map(DecodedImage::Static);
    }

    let bytes =
        std::fs::read(path).with_context(|| format!("failed to read {}", path.display()))?;
    ensure_not_webp(path, Some(&bytes))?;

    match decode_raster_bytes(path, &bytes) {
        RasterOutcome::Decoded(decoded) => Ok(decoded),
        RasterOutcome::MultiFrameFailed(err) => Err(err),
        RasterOutcome::TryWic(primary_err) => match decode_via_wic(path) {
            Ok(frame) => Ok(DecodedImage::Static(frame)),
            Err(wic_err) => Err(anyhow::anyhow!(
                "failed to decode {} (primary: {primary_err:#}; WIC fallback: {wic_err:#})",
                path.display()
            )),
        },
    }
}

enum RasterOutcome {
    Decoded(DecodedImage),
    TryWic(anyhow::Error),
    MultiFrameFailed(anyhow::Error),
}

/// Applies an EXIF Orientation tag value (`1..=8`) to a decoded `DynamicImage`.
pub fn apply_orientation(img: DynamicImage, orientation: u16) -> DynamicImage {
    match orientation {
        2 => img.fliph(),
        3 => img.rotate180(),
        4 => img.flipv(),
        5 => img.rotate90().fliph(),
        6 => img.rotate90(),
        7 => img.rotate270().fliph(),
        8 => img.rotate270(),
        _ => img,
    }
}

/// Decodes a non-WebP image file using Windows Imaging Component (WIC).
pub fn decode_via_wic(path: &Path) -> anyhow::Result<StaticFrame> {
    ensure_not_webp(path, None)?;

    let mut header = [0u8; 12];
    if let Ok(mut file) = std::fs::File::open(path) {
        if file.read_exact(&mut header).is_ok() {
            ensure_not_webp(path, Some(&header))?;
        }
    }

    let _com = ComGuard::init_multithreaded()?;
    decode_via_wic_in_apartment(path)
}

fn ensure_not_webp(path: &Path, bytes: Option<&[u8]>) -> anyhow::Result<()> {
    if path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("webp"))
    {
        anyhow::bail!("refusing to decode .webp file: {}", path.display());
    }
    if let Some(data) = bytes {
        if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
            anyhow::bail!("refusing to decode WebP content: {}", path.display());
        }
    }
    Ok(())
}

fn is_svg_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("svg") || ext.eq_ignore_ascii_case("svgz"))
}

fn decode_svg(path: &Path) -> anyhow::Result<StaticFrame> {
    let raw = std::fs::read(path).with_context(|| format!("failed to read {}", path.display()))?;
    let svg_bytes = if raw.starts_with(&[0x1F, 0x8B]) {
        let mut decoder = GzDecoder::new(raw.as_slice());
        let mut out = Vec::new();
        decoder
            .read_to_end(&mut out)
            .with_context(|| format!("failed to decompress svgz {}", path.display()))?;
        out
    } else {
        raw
    };

    let options = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_data(&svg_bytes, &options)
        .with_context(|| format!("failed to parse SVG {}", path.display()))?;

    let int_size = tree.size().to_int_size();
    let width = int_size.width();
    let height = int_size.height();
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height)
        .context("failed to allocate SVG render pixmap")?;

    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::default(),
        &mut pixmap.as_mut(),
    );

    let data = unpremultiply_rgba(pixmap.data());
    Ok(StaticFrame {
        width,
        height,
        format: PixelFormat::Rgba8,
        data,
    })
}

fn unpremultiply_u8(c: u8, a: u8) -> u8 {
    let a16 = u16::from(a);
    ((u16::from(c) * 255 + a16 / 2) / a16).min(255) as u8
}

fn unpremultiply_u16(c: u16, a: u16) -> u16 {
    let a32 = u32::from(a);
    ((u32::from(c) * 65535 + a32 / 2) / a32).min(65535) as u16
}

fn unpremultiply_rgba(premul: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(premul.len());
    for px in premul.chunks_exact(4) {
        let a = px[3];
        match a {
            0 => out.extend_from_slice(&[0, 0, 0, 0]),
            255 => out.extend_from_slice(px),
            _ => out.extend_from_slice(&[
                unpremultiply_u8(px[0], a),
                unpremultiply_u8(px[1], a),
                unpremultiply_u8(px[2], a),
                a,
            ]),
        }
    }
    out
}

fn read_exif_orientation(bytes: &[u8]) -> u16 {
    let Ok(exif) = exif::Reader::new().read_from_container(&mut Cursor::new(bytes)) else {
        return 1;
    };
    exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY)
        .and_then(|field| field.value.get_uint(0))
        .and_then(|val| u16::try_from(val).ok())
        .unwrap_or(1)
}

fn decode_raster_bytes(path: &Path, bytes: &[u8]) -> RasterOutcome {
    let reader = match ImageReader::new(Cursor::new(bytes)).with_guessed_format() {
        Ok(reader) => reader,
        Err(err) => {
            return RasterOutcome::TryWic(
                anyhow::Error::new(err).context("failed to sniff image format"),
            )
        }
    };
    let Some(format) = reader
        .format()
        .or_else(|| ImageFormat::from_path(path).ok())
        .filter(|fmt| *fmt != ImageFormat::WebP)
    else {
        return RasterOutcome::TryWic(anyhow::anyhow!("unrecognized raster format"));
    };
    let orientation = read_exif_orientation(bytes);

    match format {
        ImageFormat::Gif => match image::codecs::gif::GifDecoder::new(Cursor::new(bytes)) {
            Ok(decoder) => frames_to_decoded(decoder.into_frames(), orientation),
            Err(err) => RasterOutcome::TryWic(anyhow::Error::new(err).context("GIF decode failed")),
        },
        ImageFormat::Png => {
            let png = match image::codecs::png::PngDecoder::new(Cursor::new(bytes)) {
                Ok(png) => png,
                Err(err) => {
                    return RasterOutcome::TryWic(anyhow::Error::new(err).context("PNG decode failed"))
                }
            };
            match png.is_apng() {
                Ok(true) => match png.apng() {
                    Ok(apng) => frames_to_decoded(apng.into_frames(), orientation),
                    Err(err) => {
                        RasterOutcome::TryWic(anyhow::Error::new(err).context("APNG decode failed"))
                    }
                },
                Ok(false) => match DynamicImage::from_decoder(png) {
                    Ok(img) => RasterOutcome::Decoded(DecodedImage::Static(dynamic_to_static_frame(
                        apply_orientation(img, orientation),
                    ))),
                    Err(err) => RasterOutcome::TryWic(
                        anyhow::Error::new(err).context("PNG image decode failed"),
                    ),
                },
                Err(err) => RasterOutcome::TryWic(
                    anyhow::Error::new(err).context("failed to inspect APNG metadata"),
                ),
            }
        }
        ImageFormat::Tiff => decode_tiff_pages(bytes),
        fmt => match ImageReader::with_format(Cursor::new(bytes), fmt).decode() {
            Ok(img) => RasterOutcome::Decoded(DecodedImage::Static(dynamic_to_static_frame(
                apply_orientation(img, orientation),
            ))),
            Err(err) => RasterOutcome::TryWic(
                anyhow::Error::new(err).context(format!("{fmt:?} decode failed")),
            ),
        },
    }
}

fn frame_delay_ms(delay: image::Delay) -> u32 {
    let (num, den) = delay.numer_denom_ms();
    if num == 0 || den == 0 {
        100
    } else {
        let rounded = (u64::from(num) + u64::from(den) / 2) / u64::from(den);
        u32::try_from(rounded).unwrap_or(u32::MAX).max(1)
    }
}

fn frames_to_decoded(frames_iter: image::Frames<'_>, orientation: u16) -> RasterOutcome {
    let mut frames = Vec::new();
    for frame_res in frames_iter {
        let frame = match frame_res {
            Ok(frame) => frame,
            Err(err) => {
                let err = anyhow::Error::new(err).context("failed to decode animation frame");
                return if frames.is_empty() {
                    RasterOutcome::TryWic(err)
                } else {
                    RasterOutcome::MultiFrameFailed(err)
                };
            }
        };
        let delay_ms = frame_delay_ms(frame.delay());
        let rgba_img = if matches!(orientation, 2..=8) {
            apply_orientation(DynamicImage::ImageRgba8(frame.into_buffer()), orientation)
                .into_rgba8()
        } else {
            frame.into_buffer()
        };
        let (width, height) = rgba_img.dimensions();
        frames.push(AnimFrame {
            width,
            height,
            rgba: rgba_img.into_raw(),
            delay_ms,
        });
    }

    if frames.is_empty() {
        return RasterOutcome::TryWic(anyhow::anyhow!("animated image contained zero frames"));
    }
    if frames.len() == 1 {
        let only = frames.into_iter().next().unwrap();
        return RasterOutcome::Decoded(DecodedImage::Static(rgba_buffer_to_static_frame(
            only.width,
            only.height,
            only.rgba,
        )));
    }

    let width = frames[0].width;
    let height = frames[0].height;
    RasterOutcome::Decoded(DecodedImage::Animated {
        width,
        height,
        frames,
    })
}

fn decode_tiff_pages(bytes: &[u8]) -> RasterOutcome {
    let mut decoder = match TiffFileDecoder::new(Cursor::new(bytes)) {
        Ok(decoder) => decoder,
        Err(err) => {
            return RasterOutcome::TryWic(
                anyhow::Error::new(err).context("failed to open TIFF decoder"),
            )
        }
    };
    let mut pages = Vec::new();

    let wrap_err = |pages: &[StaticFrame], err: anyhow::Error| -> RasterOutcome {
        if pages.is_empty() {
            RasterOutcome::TryWic(err)
        } else {
            RasterOutcome::MultiFrameFailed(err)
        }
    };

    loop {
        let (width, height) = match decoder.dimensions() {
            Ok(dims) => dims,
            Err(err) => {
                return wrap_err(
                    &pages,
                    anyhow::Error::new(err).context("failed to read TIFF page dimensions"),
                )
            }
        };
        let color_type = match decoder.colortype() {
            Ok(ct) => ct,
            Err(err) => {
                return wrap_err(
                    &pages,
                    anyhow::Error::new(err).context("failed to read TIFF page color type"),
                )
            }
        };
        let planar_config = match decoder.find_tag(TiffTag::PlanarConfiguration) {
            Ok(Some(val)) => match val.into_u16() {
                Ok(cfg) => cfg,
                Err(err) => {
                    return wrap_err(
                        &pages,
                        anyhow::Error::new(err).context("invalid TIFF PlanarConfiguration tag"),
                    )
                }
            },
            Ok(None) => 1,
            Err(err) => {
                return wrap_err(
                    &pages,
                    anyhow::Error::new(err).context("failed to read TIFF PlanarConfiguration tag"),
                )
            }
        };
        if planar_config > 1 {
            return wrap_err(
                &pages,
                anyhow::anyhow!("unsupported TIFF PlanarConfiguration = {planar_config}"),
            );
        }
        let extra_samples = match decoder.find_tag(TiffTag::ExtraSamples) {
            Ok(Some(val)) => val.into_u16_vec().ok(),
            _ => None,
        };
        let orientation = decoder
            .find_tag(TiffTag::Orientation)
            .ok()
            .flatten()
            .and_then(|v| v.into_u16().ok())
            .unwrap_or(1);
        let result = match decoder.read_image() {
            Ok(res) => res,
            Err(err) => {
                return wrap_err(
                    &pages,
                    anyhow::Error::new(err).context("failed to decode TIFF page pixels"),
                )
            }
        };

        let dynamic = match tiff_result_to_dynamic(
            width,
            height,
            color_type,
            extra_samples.as_deref(),
            result,
        ) {
            Ok(img) => img,
            Err(err) => return wrap_err(&pages, err),
        };
        let oriented = apply_orientation(dynamic, orientation);
        pages.push(dynamic_to_static_frame(oriented));

        if !decoder.more_images() {
            break;
        }
        if let Err(err) = decoder.next_image() {
            return RasterOutcome::MultiFrameFailed(
                anyhow::Error::new(err).context("failed to advance to next TIFF page"),
            );
        }
    }

    if pages.is_empty() {
        return RasterOutcome::TryWic(anyhow::anyhow!("TIFF contained zero pages"));
    }
    if pages.len() == 1 {
        RasterOutcome::Decoded(DecodedImage::Static(pages.into_iter().next().unwrap()))
    } else {
        RasterOutcome::Decoded(DecodedImage::MultiPage(pages))
    }
}

fn tiff_result_to_dynamic(
    width: u32,
    height: u32,
    color_type: TiffColorType,
    extra_samples: Option<&[u16]>,
    result: DecodingResult,
) -> anyhow::Result<DynamicImage> {
    let make_err = || anyhow::anyhow!("unsupported TIFF buffer dimensions or format");
    match (color_type, result) {
        (TiffColorType::Gray(1), DecodingResult::U8(buf)) => {
            let expanded = expand_1bit_gray(width, height, &buf)?;
            ImageBuffer::<Luma<u8>, _>::from_raw(width, height, expanded)
                .map(DynamicImage::ImageLuma8)
                .ok_or_else(make_err)
        }
        (TiffColorType::Gray(8), DecodingResult::U8(buf)) => {
            ImageBuffer::<Luma<u8>, _>::from_raw(width, height, buf)
                .map(DynamicImage::ImageLuma8)
                .ok_or_else(make_err)
        }
        (TiffColorType::Gray(16), DecodingResult::U16(buf)) => {
            ImageBuffer::<Luma<u16>, _>::from_raw(width, height, buf)
                .map(DynamicImage::ImageLuma16)
                .ok_or_else(make_err)
        }
        (
            TiffColorType::Multiband {
                bit_depth: 8,
                num_samples: 2,
            },
            DecodingResult::U8(mut buf),
        ) => {
            normalize_multiband_gray_alpha(&mut buf, 0, u8::MAX, extra_samples, unpremultiply_u8)?;
            ImageBuffer::<LumaA<u8>, _>::from_raw(width, height, buf)
                .map(DynamicImage::ImageLumaA8)
                .ok_or_else(make_err)
        }
        (
            TiffColorType::Multiband {
                bit_depth: 16,
                num_samples: 2,
            },
            DecodingResult::U16(mut buf),
        ) => {
            normalize_multiband_gray_alpha(
                &mut buf,
                0,
                u16::MAX,
                extra_samples,
                unpremultiply_u16,
            )?;
            ImageBuffer::<LumaA<u16>, _>::from_raw(width, height, buf)
                .map(DynamicImage::ImageLumaA16)
                .ok_or_else(make_err)
        }
        (TiffColorType::RGB(8), DecodingResult::U8(buf)) => {
            ImageBuffer::<Rgb<u8>, _>::from_raw(width, height, buf)
                .map(DynamicImage::ImageRgb8)
                .ok_or_else(make_err)
        }
        (TiffColorType::RGB(16), DecodingResult::U16(buf)) => {
            ImageBuffer::<Rgb<u16>, _>::from_raw(width, height, buf)
                .map(DynamicImage::ImageRgb16)
                .ok_or_else(make_err)
        }
        (TiffColorType::RGB(32), DecodingResult::F32(buf)) => {
            ImageBuffer::<Rgb<f32>, _>::from_raw(width, height, buf)
                .map(DynamicImage::ImageRgb32F)
                .ok_or_else(make_err)
        }
        (TiffColorType::RGBA(8), DecodingResult::U8(buf)) => {
            ImageBuffer::<Rgba<u8>, _>::from_raw(width, height, buf)
                .map(DynamicImage::ImageRgba8)
                .ok_or_else(make_err)
        }
        (TiffColorType::RGBA(16), DecodingResult::U16(buf)) => {
            ImageBuffer::<Rgba<u16>, _>::from_raw(width, height, buf)
                .map(DynamicImage::ImageRgba16)
                .ok_or_else(make_err)
        }
        (TiffColorType::RGBA(32), DecodingResult::F32(buf)) => {
            ImageBuffer::<Rgba<f32>, _>::from_raw(width, height, buf)
                .map(DynamicImage::ImageRgba32F)
                .ok_or_else(make_err)
        }
        (TiffColorType::CMYK(8), DecodingResult::U8(buf)) => {
            let mut rgb = Vec::with_capacity((buf.len() / 4) * 3);
            for cmyk in buf.chunks_exact(4) {
                let kf = 1.0 - f32::from(cmyk[3]) / 255.0;
                rgb.push(((255.0 - f32::from(cmyk[0])) * kf) as u8);
                rgb.push(((255.0 - f32::from(cmyk[1])) * kf) as u8);
                rgb.push(((255.0 - f32::from(cmyk[2])) * kf) as u8);
            }
            ImageBuffer::<Rgb<u8>, _>::from_raw(width, height, rgb)
                .map(DynamicImage::ImageRgb8)
                .ok_or_else(make_err)
        }
        (TiffColorType::CMYK(16), DecodingResult::U16(buf)) => {
            let mut rgb = Vec::with_capacity((buf.len() / 4) * 3);
            for cmyk in buf.chunks_exact(4) {
                let kf = 1.0 - f32::from(cmyk[3]) / 65535.0;
                rgb.push(((65535.0 - f32::from(cmyk[0])) * kf) as u16);
                rgb.push(((65535.0 - f32::from(cmyk[1])) * kf) as u16);
                rgb.push(((65535.0 - f32::from(cmyk[2])) * kf) as u16);
            }
            ImageBuffer::<Rgb<u16>, _>::from_raw(width, height, rgb)
                .map(DynamicImage::ImageRgb16)
                .ok_or_else(make_err)
        }
        (other, _) => anyhow::bail!("unsupported TIFF color type: {other:?}"),
    }
}

fn normalize_multiband_gray_alpha<T: Copy + Eq>(
    buf: &mut [T],
    zero: T,
    opaque: T,
    extra_samples: Option<&[u16]>,
    unpremul: impl Fn(T, T) -> T,
) -> anyhow::Result<()> {
    match extra_samples {
        Some([1]) => {
            for px in buf.chunks_exact_mut(2) {
                let a = px[1];
                if a == zero {
                    px[0] = zero;
                } else if a != opaque {
                    px[0] = unpremul(px[0], a);
                }
            }
            Ok(())
        }
        Some([2]) => Ok(()),
        _ => anyhow::bail!("unsupported TIFF multiband 2-sample page without alpha ExtraSamples"),
    }
}

fn expand_1bit_gray(width: u32, height: u32, packed: &[u8]) -> anyhow::Result<Vec<u8>> {
    let row_bytes = width.div_ceil(8) as usize;
    let total_rows = height as usize;
    anyhow::ensure!(
        packed.len() >= row_bytes.saturating_mul(total_rows),
        "1-bit TIFF buffer shorter than expected"
    );
    let mut out = Vec::with_capacity((width as usize).saturating_mul(total_rows));
    for row in packed.chunks_exact(row_bytes).take(total_rows) {
        for x in 0..width as usize {
            let bit = (row[x / 8] >> (7 - (x % 8))) & 1;
            out.push(if bit != 0 { 255 } else { 0 });
        }
    }
    Ok(out)
}

fn dynamic_to_static_frame(img: DynamicImage) -> StaticFrame {
    if !img.color().has_alpha() {
        let (width, height) = img.dimensions();
        let rgb = img.into_rgb8();
        return StaticFrame {
            width,
            height,
            format: PixelFormat::Rgb8,
            data: rgb.into_raw(),
        };
    }

    let rgba = img.into_rgba8();
    let (width, height) = rgba.dimensions();
    rgba_buffer_to_static_frame(width, height, rgba.into_raw())
}

fn rgba_buffer_to_static_frame(width: u32, height: u32, rgba: Vec<u8>) -> StaticFrame {
    if rgba.chunks_exact(4).all(|px| px[3] == 255) {
        let mut rgb = Vec::with_capacity((rgba.len() / 4) * 3);
        for px in rgba.chunks_exact(4) {
            rgb.extend_from_slice(&px[..3]);
        }
        StaticFrame {
            width,
            height,
            format: PixelFormat::Rgb8,
            data: rgb,
        }
    } else {
        StaticFrame {
            width,
            height,
            format: PixelFormat::Rgba8,
            data: rgba,
        }
    }
}

struct ComGuard {
    should_uninitialize: bool,
}

impl ComGuard {
    fn init_multithreaded() -> anyhow::Result<Self> {
        // SAFETY: Initializes COM MTA for this thread; handles pre-initialized STA/MTA cleanly.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self {
                should_uninitialize: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self {
                should_uninitialize: false,
            })
        } else {
            Err(anyhow::Error::from(windows::core::Error::from(hr))
                .context("CoInitializeEx failed"))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninitialize {
            // SAFETY: Paired with a successful `CoInitializeEx` on this thread.
            unsafe { CoUninitialize() };
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn read_wic_orientation(frame: &IWICBitmapFrameDecode) -> u16 {
    // SAFETY: `frame` is a valid WIC bitmap frame COM pointer.
    let Ok(reader) = (unsafe { frame.GetMetadataQueryReader() }) else {
        return 1;
    };

    const QUERIES: &[&str] = &[
        "System.Photo.Orientation",
        "/app1/ifd/{ushort=274}",
        "/ifd/{ushort=274}",
    ];
    for query in QUERIES {
        let query_w = to_wide_null(query);
        let mut prop = PROPVARIANT::default();
        // SAFETY: `query_w` is NUL-terminated UTF-16 and `prop` is a valid `PROPVARIANT`.
        if unsafe { reader.GetMetadataByName(PCWSTR(query_w.as_ptr()), &mut prop) }.is_ok() {
            if let Ok(val) = u16::try_from(&prop) {
                if (1..=8).contains(&val) {
                    return val;
                }
            }
        }
    }
    1
}

fn decode_via_wic_in_apartment(path: &Path) -> anyhow::Result<StaticFrame> {
    // SAFETY: COM is initialized on this thread by `ComGuard`.
    let factory: IWICImagingFactory =
        unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
            .context("failed to create WICImagingFactory")?;

    let path_w = to_wide_null(&path.to_string_lossy());
    // SAFETY: `path_w` is NUL-terminated UTF-16 and `factory` is a valid COM object.
    let decoder = unsafe {
        factory.CreateDecoderFromFilename(
            PCWSTR(path_w.as_ptr()),
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnLoad,
        )
    }
    .with_context(|| format!("WIC failed to open {}", path.display()))?;

    // SAFETY: `decoder` is initialized for `path`.
    let frame = unsafe { decoder.GetFrame(0) }.context("WIC GetFrame(0) failed")?;
    let orientation = read_wic_orientation(&frame);

    // SAFETY: `factory` creates a fresh format converter.
    let converter =
        unsafe { factory.CreateFormatConverter() }.context("WIC CreateFormatConverter failed")?;
    // SAFETY: Converts frame 0 to packed 32bpp BGRA without dithering or palette.
    unsafe {
        converter.Initialize(
            &frame,
            &GUID_WICPixelFormat32bppBGRA,
            WICBitmapDitherTypeNone,
            None::<&IWICPalette>,
            0.0,
            WICBitmapPaletteTypeMedianCut,
        )
    }
    .context("WIC FormatConverter::Initialize failed")?;

    let mut width = 0u32;
    let mut height = 0u32;
    // SAFETY: `width` and `height` are valid out-pointers.
    unsafe { converter.GetSize(&mut width, &mut height) }.context("WIC GetSize failed")?;
    anyhow::ensure!(width > 0 && height > 0, "WIC reported zero image dimensions");

    let stride = width
        .checked_mul(4)
        .context("WIC image stride overflow")?;
    let buf_len = usize::try_from(
        u64::from(stride)
            .checked_mul(u64::from(height))
            .context("WIC pixel buffer overflow")?,
    )
    .context("WIC pixel buffer exceeds addressable memory")?;

    let mut bgra = vec![0u8; buf_len];
    // SAFETY: `bgra` has exact size `stride * height` bytes.
    unsafe { converter.CopyPixels(std::ptr::null(), stride, &mut bgra) }
        .context("WIC CopyPixels failed")?;

    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }

    if matches!(orientation, 2..=8) {
        let rgba_img = ImageBuffer::<Rgba<u8>, _>::from_raw(width, height, bgra)
            .context("WIC RGBA buffer dimensions mismatch")?;
        let oriented = apply_orientation(DynamicImage::ImageRgba8(rgba_img), orientation);
        Ok(dynamic_to_static_frame(oriented))
    } else {
        Ok(rgba_buffer_to_static_frame(width, height, bgra))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use image::{Delay, DynamicImage, Frame, ImageEncoder, ImageFormat, RgbImage, Rgba, RgbaImage};
    use std::io::{Cursor, Write};
    use tempfile::TempDir;

    fn encode_png_bytes(img: &DynamicImage) -> Vec<u8> {
        let mut buf = Vec::new();
        img.write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
            .expect("encode png");
        buf
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    fn png_chunk(chunk_type: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(12 + data.len());
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(chunk_type);
        out.extend_from_slice(data);
        let mut crc_input = Vec::with_capacity(4 + data.len());
        crc_input.extend_from_slice(chunk_type);
        crc_input.extend_from_slice(data);
        out.extend_from_slice(&crc32(&crc_input).to_be_bytes());
        out
    }

    fn build_two_frame_apng(width: u32, height: u32, delay1_ms: u16, delay2_ms: u16) -> Vec<u8> {
        let mut frame1 = RgbaImage::new(width, height);
        for p in frame1.pixels_mut() {
            *p = Rgba([255, 0, 0, 255]);
        }
        let mut frame2 = RgbaImage::new(width, height);
        for p in frame2.pixels_mut() {
            *p = Rgba([0, 0, 255, 255]);
        }

        let mut png1 = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png1)
            .write_image(
                frame1.as_raw(),
                width,
                height,
                image::ExtendedColorType::Rgba8,
            )
            .expect("encode frame1 png");

        let mut png2 = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png2)
            .write_image(
                frame2.as_raw(),
                width,
                height,
                image::ExtendedColorType::Rgba8,
            )
            .expect("encode frame2 png");

        let extract_chunks = |png: &[u8]| -> (Vec<u8>, Vec<u8>) {
            let mut pos = 8usize;
            let mut ihdr = Vec::new();
            let mut idat = Vec::new();
            while pos + 12 <= png.len() {
                let len = u32::from_be_bytes(png[pos..pos + 4].try_into().unwrap()) as usize;
                let ctype = &png[pos + 4..pos + 8];
                let data = &png[pos + 8..pos + 8 + len];
                if ctype == b"IHDR" {
                    ihdr = data.to_vec();
                } else if ctype == b"IDAT" {
                    idat.extend_from_slice(data);
                }
                pos += 12 + len;
            }
            (ihdr, idat)
        };

        let (ihdr1, idat1) = extract_chunks(&png1);
        let (_ihdr2, idat2) = extract_chunks(&png2);

        let mut out = Vec::new();
        out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);
        out.extend_from_slice(&png_chunk(b"IHDR", &ihdr1));

        let mut actl = Vec::new();
        actl.extend_from_slice(&2u32.to_be_bytes());
        actl.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&png_chunk(b"acTL", &actl));

        let make_fctl = |seq: u32, delay_ms: u16| -> Vec<u8> {
            let mut d = Vec::with_capacity(26);
            d.extend_from_slice(&seq.to_be_bytes());
            d.extend_from_slice(&width.to_be_bytes());
            d.extend_from_slice(&height.to_be_bytes());
            d.extend_from_slice(&0u32.to_be_bytes());
            d.extend_from_slice(&0u32.to_be_bytes());
            d.extend_from_slice(&delay_ms.to_be_bytes());
            d.extend_from_slice(&1000u16.to_be_bytes());
            d.push(0);
            d.push(0);
            d
        };

        out.extend_from_slice(&png_chunk(b"fcTL", &make_fctl(0, delay1_ms)));
        out.extend_from_slice(&png_chunk(b"IDAT", &idat1));
        out.extend_from_slice(&png_chunk(b"fcTL", &make_fctl(1, delay2_ms)));

        let mut fdat = Vec::with_capacity(4 + idat2.len());
        fdat.extend_from_slice(&2u32.to_be_bytes());
        fdat.extend_from_slice(&idat2);
        out.extend_from_slice(&png_chunk(b"fdAT", &fdat));
        out.extend_from_slice(&png_chunk(b"IEND", &[]));
        out
    }

    fn inject_exif_orientation(jpeg: &[u8], orientation: u16) -> Vec<u8> {
        assert!(jpeg.starts_with(&[0xFF, 0xD8]));
        let mut app1 = Vec::new();
        app1.extend_from_slice(&[0xFF, 0xE1]);
        app1.extend_from_slice(&34u16.to_be_bytes());
        app1.extend_from_slice(b"Exif\0\0");
        app1.extend_from_slice(b"II");
        app1.extend_from_slice(&42u16.to_le_bytes());
        app1.extend_from_slice(&8u32.to_le_bytes());
        app1.extend_from_slice(&1u16.to_le_bytes());
        app1.extend_from_slice(&0x0112u16.to_le_bytes());
        app1.extend_from_slice(&3u16.to_le_bytes());
        app1.extend_from_slice(&1u32.to_le_bytes());
        app1.extend_from_slice(&orientation.to_le_bytes());
        app1.extend_from_slice(&0u16.to_le_bytes());
        app1.extend_from_slice(&0u32.to_le_bytes());

        let mut out = Vec::with_capacity(jpeg.len() + app1.len());
        out.extend_from_slice(&jpeg[..2]);
        out.extend_from_slice(&app1);
        out.extend_from_slice(&jpeg[2..]);
        out
    }

    #[test]
    fn test_decodes_png_preserving_alpha_and_dimensions() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("alpha.png");
        let mut img = RgbaImage::from_pixel(17, 9, Rgba([255, 10, 20, 255]));
        img.put_pixel(3, 4, Rgba([10, 200, 30, 128]));
        let bytes = encode_png_bytes(&DynamicImage::ImageRgba8(img));
        std::fs::write(&path, bytes).unwrap();

        let decoded = decode_image_file(&path).unwrap();
        match decoded {
            DecodedImage::Static(frame) => {
                assert_eq!(frame.width, 17);
                assert_eq!(frame.height, 9);
                assert_eq!(frame.format, PixelFormat::Rgba8);
                let idx = ((4 * 17 + 3) * 4) as usize;
                assert_eq!(&frame.data[idx..idx + 4], &[10, 200, 30, 128]);
            }
            other => panic!("expected Static, got {other:?}"),
        }
    }

    #[test]
    fn test_decodes_misnamed_png_saved_with_jpg_extension() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("fake.jpg");
        let img = RgbImage::from_pixel(13, 7, image::Rgb([100, 150, 200]));
        let bytes = encode_png_bytes(&DynamicImage::ImageRgb8(img));
        std::fs::write(&path, bytes).unwrap();

        let decoded = decode_image_file(&path).unwrap();
        match decoded {
            DecodedImage::Static(frame) => {
                assert_eq!(frame.width, 13);
                assert_eq!(frame.height, 7);
                assert_eq!(frame.format, PixelFormat::Rgb8);
            }
            other => panic!("expected Static, got {other:?}"),
        }
    }

    #[test]
    fn test_rejects_non_image_text_with_png_extension() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("notes.png");
        std::fs::write(&path, b"not an image").unwrap();

        assert!(decode_image_file(&path).is_err());
    }

    #[test]
    fn test_decodes_svg_at_intrinsic_dimensions() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("vector.svg");
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="24"><rect width="40" height="24" fill="#ff0000"/></svg>"##;
        std::fs::write(&path, svg).unwrap();

        let decoded = decode_image_file(&path).unwrap();
        match decoded {
            DecodedImage::Static(frame) => {
                assert_eq!(frame.width, 40);
                assert_eq!(frame.height, 24);
                assert_eq!(frame.format, PixelFormat::Rgba8);
                assert_eq!(frame.data.len(), 40 * 24 * 4);
                assert_eq!(&frame.data[0..4], &[255, 0, 0, 255]);
            }
            other => panic!("expected Static, got {other:?}"),
        }
    }

    #[test]
    fn test_decodes_svgz_and_unpremultiplies_alpha() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("semi.svgz");
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="12" height="8"><rect width="12" height="8" fill="#ff0000" fill-opacity="0.5"/></svg>"##;
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(svg.as_bytes()).unwrap();
        let compressed = gz.finish().unwrap();
        std::fs::write(&path, compressed).unwrap();

        let decoded = decode_image_file(&path).unwrap();
        match decoded {
            DecodedImage::Static(frame) => {
                assert_eq!(frame.width, 12);
                assert_eq!(frame.height, 8);
                assert_eq!(frame.format, PixelFormat::Rgba8);
                assert!(
                    frame.data[0] >= 250,
                    "expected unpremultiplied red, got {}",
                    frame.data[0]
                );
                assert!(
                    frame.data[3] > 100 && frame.data[3] < 160,
                    "expected ~128 alpha, got {}",
                    frame.data[3]
                );
            }
            other => panic!("expected Static, got {other:?}"),
        }
    }

    #[test]
    fn test_applies_exif_orientation_6_swapping_dimensions() {
        let img = DynamicImage::ImageRgb8(RgbImage::from_pixel(20, 10, image::Rgb([10, 20, 30])));
        let rotated = apply_orientation(img, 6);
        assert_eq!(rotated.width(), 10);
        assert_eq!(rotated.height(), 20);

        let dir = TempDir::new().unwrap();
        let path = dir.path().join("rotated.jpg");
        let raw_img = RgbImage::from_pixel(20, 10, image::Rgb([40, 80, 120]));
        let mut jpeg_bytes = Vec::new();
        DynamicImage::ImageRgb8(raw_img)
            .write_to(&mut Cursor::new(&mut jpeg_bytes), ImageFormat::Jpeg)
            .unwrap();
        let exif_jpeg = inject_exif_orientation(&jpeg_bytes, 6);
        std::fs::write(&path, exif_jpeg).unwrap();

        let decoded = decode_image_file(&path).unwrap();
        match decoded {
            DecodedImage::Static(frame) => {
                assert_eq!(frame.width, 10);
                assert_eq!(frame.height, 20);
            }
            other => panic!("expected Static, got {other:?}"),
        }

        let wic_frame = decode_via_wic(&path).unwrap();
        assert_eq!(wic_frame.width, 10);
        assert_eq!(wic_frame.height, 20);
    }

    #[test]
    fn test_applies_all_exif_orientations_1_to_8() {
        let mut base = RgbImage::new(3, 2);
        let r = Rgb([255, 0, 0]);
        let g = Rgb([0, 255, 0]);
        let b = Rgb([0, 0, 255]);
        let y = Rgb([255, 255, 0]);
        base.put_pixel(0, 0, r);
        base.put_pixel(2, 0, g);
        base.put_pixel(0, 1, b);
        base.put_pixel(2, 1, y);

        let cases = [
            (1u16, 3u32, 2u32, [r, g, b, y]),
            (2, 3, 2, [g, r, y, b]),
            (3, 3, 2, [y, b, g, r]),
            (4, 3, 2, [b, y, r, g]),
            (5, 2, 3, [r, b, g, y]),
            (6, 2, 3, [b, r, y, g]),
            (7, 2, 3, [y, g, b, r]),
            (8, 2, 3, [g, y, r, b]),
        ];

        for (orientation, exp_w, exp_h, [tl, tr, bl, br]) in cases {
            let out = apply_orientation(DynamicImage::ImageRgb8(base.clone()), orientation);
            assert_eq!(out.width(), exp_w, "orientation {orientation} width");
            assert_eq!(out.height(), exp_h, "orientation {orientation} height");
            let rgb = out.to_rgb8();
            assert_eq!(*rgb.get_pixel(0, 0), tl, "orientation {orientation} TL");
            assert_eq!(*rgb.get_pixel(exp_w - 1, 0), tr, "orientation {orientation} TR");
            assert_eq!(*rgb.get_pixel(0, exp_h - 1), bl, "orientation {orientation} BL");
            assert_eq!(
                *rgb.get_pixel(exp_w - 1, exp_h - 1),
                br,
                "orientation {orientation} BR"
            );
        }
    }

    #[test]
    fn test_decodes_animated_gif_and_apng_preserving_frames() {
        let dir = TempDir::new().unwrap();

        let gif_path = dir.path().join("anim.gif");
        let mut gif_bytes = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut gif_bytes);
            let f1 = Frame::from_parts(
                RgbaImage::from_pixel(8, 6, Rgba([255, 0, 0, 255])),
                0,
                0,
                Delay::from_numer_denom_ms(120, 1),
            );
            let f2 = Frame::from_parts(
                RgbaImage::from_pixel(8, 6, Rgba([0, 255, 0, 255])),
                0,
                0,
                Delay::from_numer_denom_ms(250, 1),
            );
            encoder.encode_frames([f1, f2]).unwrap();
        }
        std::fs::write(&gif_path, gif_bytes).unwrap();

        match decode_image_file(&gif_path).unwrap() {
            DecodedImage::Animated {
                width,
                height,
                frames,
            } => {
                assert_eq!(width, 8);
                assert_eq!(height, 6);
                assert_eq!(frames.len(), 2);
                assert_eq!(frames[0].delay_ms, 120);
                assert_eq!(frames[1].delay_ms, 250);
            }
            other => panic!("expected Animated GIF, got {other:?}"),
        }

        let apng_path = dir.path().join("anim.png");
        let apng_bytes = build_two_frame_apng(10, 5, 110, 220);
        std::fs::write(&apng_path, apng_bytes).unwrap();

        match decode_image_file(&apng_path).unwrap() {
            DecodedImage::Animated {
                width,
                height,
                frames,
            } => {
                assert_eq!(width, 10);
                assert_eq!(height, 5);
                assert_eq!(frames.len(), 2);
                assert_eq!(frames[0].delay_ms, 110);
                assert_eq!(frames[1].delay_ms, 220);
            }
            other => panic!("expected Animated APNG, got {other:?}"),
        }
    }

    #[test]
    fn test_decodes_multipage_tiff_preserving_all_pages() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("multi.tiff");
        let mut buf = Cursor::new(Vec::new());
        {
            let mut tiff = tiff::encoder::TiffEncoder::new(&mut buf).unwrap();
            let page1 = vec![200u8; 12 * 8 * 3];
            tiff.write_image::<tiff::encoder::colortype::RGB8>(12, 8, &page1)
                .unwrap();
            let page2 = vec![50u8; 16 * 10 * 3];
            tiff.write_image::<tiff::encoder::colortype::RGB8>(16, 10, &page2)
                .unwrap();
        }
        std::fs::write(&path, buf.into_inner()).unwrap();

        match decode_image_file(&path).unwrap() {
            DecodedImage::MultiPage(pages) => {
                assert_eq!(pages.len(), 2);
                assert_eq!(pages[0].width, 12);
                assert_eq!(pages[0].height, 8);
                assert_eq!(pages[0].format, PixelFormat::Rgb8);
                assert_eq!(pages[1].width, 16);
                assert_eq!(pages[1].height, 10);
                assert_eq!(pages[1].format, PixelFormat::Rgb8);
            }
            other => panic!("expected MultiPage TIFF, got {other:?}"),
        }
    }

    #[test]
    fn test_wic_fallback_decodes_valid_bmp_directly() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("sample.bmp");
        let mut img = RgbImage::from_pixel(6, 4, image::Rgb([12, 34, 56]));
        img.put_pixel(5, 3, image::Rgb([200, 150, 100]));
        DynamicImage::ImageRgb8(img)
            .save_with_format(&path, ImageFormat::Bmp)
            .unwrap();

        let frame = decode_via_wic(&path).unwrap();
        assert_eq!(frame.width, 6);
        assert_eq!(frame.height, 4);
        assert_eq!(frame.format, PixelFormat::Rgb8);
        assert_eq!(&frame.data[0..3], &[12, 34, 56]);
        let last_idx = ((3 * 6 + 5) * 3) as usize;
        assert_eq!(&frame.data[last_idx..last_idx + 3], &[200, 150, 100]);
    }

    #[test]
    fn test_rejects_webp_without_invoking_wic() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("existing.webp");
        std::fs::write(&path, b"RIFF\x10\x00\x00\x00WEBPVP8 ").unwrap();

        assert!(decode_image_file(&path).is_err());
        assert!(decode_via_wic(&path).is_err());

        let misnamed = dir.path().join("actually_webp.jpg");
        std::fs::write(&misnamed, b"RIFF\x10\x00\x00\x00WEBPVP8 ").unwrap();
        assert!(decode_image_file(&misnamed).is_err());
        assert!(decode_via_wic(&misnamed).is_err());
    }

    #[test]
    fn test_wic_preserves_alpha_channel() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("wic_alpha.png");
        let mut img = RgbaImage::from_pixel(5, 4, Rgba([20, 40, 60, 255]));
        img.put_pixel(2, 1, Rgba([210, 120, 30, 128]));
        DynamicImage::ImageRgba8(img)
            .save_with_format(&path, ImageFormat::Png)
            .unwrap();

        let frame = decode_via_wic(&path).unwrap();
        assert_eq!(frame.width, 5);
        assert_eq!(frame.height, 4);
        assert_eq!(frame.format, PixelFormat::Rgba8);
        let idx = ((5 + 2) * 4) as usize;
        assert_eq!(&frame.data[idx..idx + 4], &[210, 120, 30, 128]);
    }

    #[test]
    fn test_truncated_multipage_tiff_returns_error_instead_of_dropping_page() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("broken_multi.tiff");
        let mut buf = Cursor::new(Vec::new());
        {
            let mut tiff = tiff::encoder::TiffEncoder::new(&mut buf).unwrap();
            let page1 = vec![200u8; 8 * 8 * 3];
            tiff.write_image::<tiff::encoder::colortype::RGB8>(8, 8, &page1)
                .unwrap();
            let page2 = vec![50u8; 32 * 32 * 3];
            tiff.write_image::<tiff::encoder::colortype::RGB8>(32, 32, &page2)
                .unwrap();
        }
        let mut bytes = buf.into_inner();
        bytes.truncate(bytes.len() - 100);
        std::fs::write(&path, bytes).unwrap();

        assert!(decode_image_file(&path).is_err());
    }

    struct GrayA8Tiff;
    impl tiff::encoder::colortype::ColorType for GrayA8Tiff {
        type Inner = u8;
        const TIFF_VALUE: tiff::tags::PhotometricInterpretation =
            tiff::tags::PhotometricInterpretation::BlackIsZero;
        const BITS_PER_SAMPLE: &'static [u16] = &[8, 8];
        const SAMPLE_FORMAT: &'static [tiff::tags::SampleFormat] =
            &[tiff::tags::SampleFormat::Uint; 2];

        fn horizontal_predict(row: &[Self::Inner], result: &mut Vec<Self::Inner>) {
            result.extend_from_slice(row);
        }
    }

    struct GrayA16Tiff;
    impl tiff::encoder::colortype::ColorType for GrayA16Tiff {
        type Inner = u16;
        const TIFF_VALUE: tiff::tags::PhotometricInterpretation =
            tiff::tags::PhotometricInterpretation::BlackIsZero;
        const BITS_PER_SAMPLE: &'static [u16] = &[16, 16];
        const SAMPLE_FORMAT: &'static [tiff::tags::SampleFormat] =
            &[tiff::tags::SampleFormat::Uint; 2];

        fn horizontal_predict(row: &[Self::Inner], result: &mut Vec<Self::Inner>) {
            result.extend_from_slice(row);
        }
    }

    fn write_planar_rgb_page(
        tiff: &mut tiff::encoder::TiffEncoder<&mut Cursor<Vec<u8>>>,
        width: u32,
        height: u32,
    ) {
        let mut d = tiff.image_directory().unwrap();
        let plane_len = (width * height) as usize;
        let r_plane = vec![255u8; plane_len];
        let g_plane = vec![128u8; plane_len];
        let b_plane = vec![64u8; plane_len];
        let off_r = u32::try_from(d.write_data(&r_plane[..]).unwrap()).unwrap();
        let off_g = u32::try_from(d.write_data(&g_plane[..]).unwrap()).unwrap();
        let off_b = u32::try_from(d.write_data(&b_plane[..]).unwrap()).unwrap();
        let cnt = u32::try_from(plane_len).unwrap();

        d.write_tag(TiffTag::ImageWidth, width).unwrap();
        d.write_tag(TiffTag::ImageLength, height).unwrap();
        d.write_tag(TiffTag::BitsPerSample, &[8u16, 8, 8][..])
            .unwrap();
        d.write_tag(TiffTag::SamplesPerPixel, 3u16).unwrap();
        d.write_tag(TiffTag::SampleFormat, &[1u16, 1, 1][..]).unwrap();
        d.write_tag(TiffTag::PhotometricInterpretation, 2u16)
            .unwrap();
        d.write_tag(TiffTag::PlanarConfiguration, 2u16).unwrap();
        d.write_tag(TiffTag::Compression, 1u16).unwrap();
        d.write_tag(TiffTag::RowsPerStrip, height).unwrap();
        d.write_tag(TiffTag::StripOffsets, &[off_r, off_g, off_b][..])
            .unwrap();
        d.write_tag(TiffTag::StripByteCounts, &[cnt, cnt, cnt][..])
            .unwrap();
        d.finish().unwrap();
    }

    #[test]
    fn test_rejects_planar_tiff_configuration_2() {
        let mut single_buf = Cursor::new(Vec::new());
        {
            let mut tiff = tiff::encoder::TiffEncoder::new(&mut single_buf).unwrap();
            write_planar_rgb_page(&mut tiff, 4, 4);
        }
        let single_bytes = single_buf.into_inner();
        match decode_tiff_pages(&single_bytes) {
            RasterOutcome::TryWic(err) => {
                assert!(
                    err.to_string().contains("PlanarConfiguration"),
                    "expected PlanarConfiguration error, got: {err:#}"
                );
            }
            other => panic!(
                "expected page-0 PlanarConfiguration=2 TIFF to return TryWic, got {}",
                match other {
                    RasterOutcome::Decoded(_) => "Decoded",
                    RasterOutcome::TryWic(_) => "TryWic",
                    RasterOutcome::MultiFrameFailed(_) => "MultiFrameFailed",
                }
            ),
        }

        let dir = TempDir::new().unwrap();
        let path = dir.path().join("planar_page2.tiff");
        let mut multi_buf = Cursor::new(Vec::new());
        {
            let mut tiff = tiff::encoder::TiffEncoder::new(&mut multi_buf).unwrap();
            let page1 = vec![200u8; 4 * 4 * 3];
            tiff.write_image::<tiff::encoder::colortype::RGB8>(4, 4, &page1)
                .unwrap();
            write_planar_rgb_page(&mut tiff, 4, 4);
        }
        std::fs::write(&path, multi_buf.into_inner()).unwrap();

        let err = decode_image_file(&path).unwrap_err();
        assert!(
            err.to_string().contains("PlanarConfiguration"),
            "expected PlanarConfiguration error on page 2, got: {err:#}"
        );
    }

    #[test]
    fn test_decodes_multipage_tiff_with_multiband_gray_alpha_and_orientation() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("multiband_oriented.tiff");
        let mut buf = Cursor::new(Vec::new());
        {
            let mut tiff = tiff::encoder::TiffEncoder::new(&mut buf).unwrap();

            // Page 0: 6x4 RGB8 (normal orientation)
            let page1 = vec![200u8; 6 * 4 * 3];
            tiff.write_image::<tiff::encoder::colortype::RGB8>(6, 4, &page1)
                .unwrap();

            // Page 1: 3x2 8-bit Gray+Alpha (ExtraSamples=[2] unassociated) + Orientation=6 (90 deg CW -> 2x3)
            let mut page2 = tiff.new_image::<GrayA8Tiff>(3, 2).unwrap();
            page2
                .encoder()
                .write_tag(TiffTag::ExtraSamples, &[2u16][..])
                .unwrap();
            page2.encoder().write_tag(TiffTag::Orientation, 6u16).unwrap();
            // (0,0)=[10,255], (1,0)=[20,255], (2,0)=[30,255], (0,1)=[40,128], (1,1)=[50,255], (2,1)=[60,255]
            let ga8 = vec![10, 255, 20, 255, 30, 255, 40, 128, 50, 255, 60, 255];
            page2.write_data(&ga8).unwrap();

            // Page 2: 2x2 16-bit Gray+Alpha (ExtraSamples=[1] associated/premultiplied)
            let mut page3 = tiff.new_image::<GrayA16Tiff>(2, 2).unwrap();
            page3
                .encoder()
                .write_tag(TiffTag::ExtraSamples, &[1u16][..])
                .unwrap();
            // premul ~(128<<8, 128<<8) => unpremultiplied gray ~255, alpha ~128
            let ga16 = vec![32768u16, 32768, 65535, 65535, 0, 65535, 0, 0];
            page3.write_data(&ga16).unwrap();
        }
        std::fs::write(&path, buf.into_inner()).unwrap();

        match decode_image_file(&path).unwrap() {
            DecodedImage::MultiPage(pages) => {
                assert_eq!(pages.len(), 3);
                assert_eq!((pages[0].width, pages[0].height), (6, 4));
                assert_eq!(pages[0].format, PixelFormat::Rgb8);

                // Page 1 rotated 90 CW from 3x2 -> 2x3; (0,1)=[40,128] moves to top-left (0,0)
                assert_eq!((pages[1].width, pages[1].height), (2, 3));
                assert_eq!(pages[1].format, PixelFormat::Rgba8);
                assert_eq!(&pages[1].data[0..4], &[40, 40, 40, 128]);

                // Page 2 unpremultiplied 16-bit -> 8-bit RGBA8
                assert_eq!((pages[2].width, pages[2].height), (2, 2));
                assert_eq!(pages[2].format, PixelFormat::Rgba8);
                assert!(pages[2].data[0] >= 250, "expected unpremultiplied luma, got {}", pages[2].data[0]);
                assert!(pages[2].data[3] > 100 && pages[2].data[3] < 160);
            }
            other => panic!("expected MultiPage, got {other:?}"),
        }

        // Multiband 2-sample WITHOUT ExtraSamples=1|2 must not be treated as alpha on multi-page TIFF
        let invalid_path = dir.path().join("multiband_no_extra.tiff");
        let mut bad_buf = Cursor::new(Vec::new());
        {
            let mut tiff = tiff::encoder::TiffEncoder::new(&mut bad_buf).unwrap();
            let page1 = vec![200u8; 4 * 4 * 3];
            tiff.write_image::<tiff::encoder::colortype::RGB8>(4, 4, &page1)
                .unwrap();
            let mut page2 = tiff.new_image::<GrayA8Tiff>(2, 2).unwrap();
            page2
                .encoder()
                .write_tag(TiffTag::ExtraSamples, &[0u16][..])
                .unwrap();
            page2.write_data(&[10, 20, 30, 40, 50, 60, 70, 80]).unwrap();
        }
        std::fs::write(&invalid_path, bad_buf.into_inner()).unwrap();
        assert!(decode_image_file(&invalid_path).is_err());
    }

    #[test]
    fn test_decodes_1bit_gray_tiff() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("mono.tiff");
        let mut buf = Cursor::new(Vec::new());
        {
            let mut tiff = tiff::encoder::TiffEncoder::new(&mut buf).unwrap();
            let mut d = tiff.image_directory().unwrap();
            // 9x3 1-bit monochrome: row 0 = 10000000 1..., row 1 = 00000000 0..., row 2 = 11111111 1...
            let packed = [0b1000_0000u8, 0b1000_0000, 0x00, 0x00, 0xFF, 0b1000_0000];
            let offset = d.write_data(&packed[..]).unwrap();
            d.write_tag(TiffTag::ImageWidth, 9u32).unwrap();
            d.write_tag(TiffTag::ImageLength, 3u32).unwrap();
            d.write_tag(TiffTag::BitsPerSample, &[1u16][..]).unwrap();
            d.write_tag(TiffTag::SamplesPerPixel, 1u16).unwrap();
            d.write_tag(TiffTag::SampleFormat, &[1u16][..]).unwrap();
            d.write_tag(TiffTag::PhotometricInterpretation, 1u16)
                .unwrap();
            d.write_tag(TiffTag::Compression, 1u16).unwrap();
            d.write_tag(TiffTag::RowsPerStrip, 3u32).unwrap();
            d.write_tag(TiffTag::StripOffsets, &[u32::try_from(offset).unwrap()][..])
                .unwrap();
            d.write_tag(
                TiffTag::StripByteCounts,
                &[u32::try_from(packed.len()).unwrap()][..],
            )
            .unwrap();
            d.finish().unwrap();
        }
        std::fs::write(&path, buf.into_inner()).unwrap();

        match decode_image_file(&path).unwrap() {
            DecodedImage::Static(frame) => {
                assert_eq!(frame.width, 9);
                assert_eq!(frame.height, 3);
                assert_eq!(frame.format, PixelFormat::Rgb8);
                assert_eq!(&frame.data[0..3], &[255, 255, 255]); // (0,0) = 1
                assert_eq!(&frame.data[3..6], &[0, 0, 0]); // (1,0) = 0
                let idx_8_0 = (8 * 3) as usize;
                assert_eq!(&frame.data[idx_8_0..idx_8_0 + 3], &[255, 255, 255]); // (8,0) = 1
                let idx_0_1 = (9 * 3) as usize;
                assert_eq!(&frame.data[idx_0_1..idx_0_1 + 3], &[0, 0, 0]); // (0,1) = 0
            }
            other => panic!("expected Static 1-bit TIFF, got {other:?}"),
        }
    }

    #[test]
    fn test_decodes_tga_by_extension_fallback() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("sprite.tga");
        let mut img = RgbaImage::from_pixel(11, 7, Rgba([20, 40, 60, 255]));
        img.put_pixel(4, 2, Rgba([200, 100, 50, 140]));
        DynamicImage::ImageRgba8(img)
            .save_with_format(&path, ImageFormat::Tga)
            .unwrap();

        match decode_image_file(&path).unwrap() {
            DecodedImage::Static(frame) => {
                assert_eq!(frame.width, 11);
                assert_eq!(frame.height, 7);
                assert_eq!(frame.format, PixelFormat::Rgba8);
                let idx = ((2 * 11 + 4) * 4) as usize;
                assert_eq!(&frame.data[idx..idx + 4], &[200, 100, 50, 140]);
            }
            other => panic!("expected Static TGA, got {other:?}"),
        }
    }
}
