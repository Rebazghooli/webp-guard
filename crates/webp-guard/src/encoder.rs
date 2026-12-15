use std::collections::HashSet;
use std::ffi::CStr;
use std::fs::OpenOptions;
use std::io::Write;
use std::mem::MaybeUninit;
use std::path::{Path, PathBuf};

use anyhow::Context;

use crate::decoder::{decode_image_file, AnimFrame, DecodedImage, PixelFormat, StaticFrame};

const WEBP_MAX_DIMENSION: u32 = 16383;
const MIN_ANIM_FRAME_DELAY_MS: u32 = 10;

/// Metadata summary returned after converting a source image and replacing it on disk.
#[derive(Debug, Clone)]
pub struct ConversionOutcome {
    pub outputs: Vec<PathBuf>,
    pub source_bytes: u64,
    pub output_bytes: u64,
}

fn path_exists_on_disk(path: &Path) -> bool {
    path.exists() || std::fs::symlink_metadata(path).is_ok()
}

fn contains_path_case_insensitive(reserved: &HashSet<PathBuf>, candidate: &Path) -> bool {
    reserved.iter().any(|existing| {
        existing
            .as_os_str()
            .eq_ignore_ascii_case(candidate.as_os_str())
    })
}

/// Returns the first non-colliding `.webp` output path in `dir` for `stem`
/// (optionally suffixed with `_page<n>`), appending `_1`, `_2`, ... if needed.
pub fn next_available_webp_path(dir: &Path, stem: &str, page_number: Option<usize>) -> PathBuf {
    next_available_webp_path_excluding(dir, stem, page_number, &HashSet::new())
}

fn next_available_webp_path_excluding(
    dir: &Path,
    stem: &str,
    page_number: Option<usize>,
    reserved: &HashSet<PathBuf>,
) -> PathBuf {
    let base = match page_number {
        Some(n) => format!("{stem}_page{n}"),
        None => stem.to_string(),
    };

    let first = dir.join(format!("{base}.webp"));
    if !path_exists_on_disk(&first) && !contains_path_case_insensitive(reserved, &first) {
        return first;
    }

    for suffix in 1usize.. {
        let candidate = dir.join(format!("{base}_{suffix}.webp"));
        if !path_exists_on_disk(&candidate) && !contains_path_case_insensitive(reserved, &candidate)
        {
            return candidate;
        }
    }
    unreachable!("unbounded suffix iteration always yields a free path")
}

/// Verifies that `bytes` is a valid non-empty RIFF/WEBP container whose declared
/// RIFF payload fits within the available buffer length.
pub fn verify_webp_bytes(bytes: &[u8]) -> bool {
    if bytes.len() <= 12 {
        return false;
    }
    if &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WEBP" {
        return false;
    }
    let riff_size = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize;
    riff_size >= 4
        && riff_size
            .checked_add(8)
            .is_some_and(|total| total <= bytes.len())
}

fn validate_quality(quality: f32) -> anyhow::Result<()> {
    if !quality.is_finite() || !(0.0..=100.0).contains(&quality) {
        anyhow::bail!("WebP quality must be finite and within 0.0..=100.0, got {quality}");
    }
    Ok(())
}

fn validate_dimensions(width: u32, height: u32) -> anyhow::Result<()> {
    if width == 0 || height == 0 || width > WEBP_MAX_DIMENSION || height > WEBP_MAX_DIMENSION {
        anyhow::bail!(
            "invalid WebP dimensions {width}x{height} (must be 1..={WEBP_MAX_DIMENSION})"
        );
    }
    Ok(())
}

fn build_lossy_webp_config(quality: f32) -> anyhow::Result<webp::WebPConfig> {
    validate_quality(quality)?;
    let mut config =
        webp::WebPConfig::new().map_err(|()| anyhow::anyhow!("failed to initialize WebPConfig"))?;
    config.lossless = 0;
    config.alpha_compression = 1;
    config.quality = quality;
    if unsafe { libwebp_sys::WebPValidateConfig(&config) } == 0 {
        anyhow::bail!("WebPConfig validation failed for quality {quality}");
    }
    Ok(config)
}

fn encode_static_frame(frame: &StaticFrame, quality: f32) -> anyhow::Result<Vec<u8>> {
    validate_dimensions(frame.width, frame.height)?;
    let bpp = match frame.format {
        PixelFormat::Rgb8 => 3usize,
        PixelFormat::Rgba8 => 4usize,
    };
    let expected_len = (frame.width as usize)
        .checked_mul(frame.height as usize)
        .and_then(|px| px.checked_mul(bpp))
        .context("static frame buffer size overflow")?;
    if frame.data.len() != expected_len {
        anyhow::bail!(
            "static frame buffer length mismatch: expected {expected_len} bytes for {}x{} {:?}, got {}",
            frame.width,
            frame.height,
            frame.format,
            frame.data.len()
        );
    }

    let config = build_lossy_webp_config(quality)?;
    let encoder = match frame.format {
        PixelFormat::Rgb8 => webp::Encoder::from_rgb(&frame.data, frame.width, frame.height),
        PixelFormat::Rgba8 => webp::Encoder::from_rgba(&frame.data, frame.width, frame.height),
    };
    let encoded = encoder
        .encode_advanced(&config)
        .map_err(|err| anyhow::anyhow!("static WebP encoding failed: {err:?}"))?;
    Ok(encoded.to_vec())
}

struct OwnedAnimEncoder(*mut libwebp_sys::WebPAnimEncoder);

impl Drop for OwnedAnimEncoder {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { libwebp_sys::WebPAnimEncoderDelete(self.0) };
        }
    }
}

struct OwnedPicture(libwebp_sys::WebPPicture);

impl OwnedPicture {
    fn new_rgba(width: u32, height: u32, rgba: &[u8], stride: i32) -> anyhow::Result<Self> {
        let pic = libwebp_sys::WebPPicture::new()
            .map_err(|()| anyhow::anyhow!("failed to initialize WebPPicture"))?;
        let mut owned = Self(pic);
        owned.0.use_argb = 1;
        owned.0.width = i32::try_from(width).context("width overflows i32")?;
        owned.0.height = i32::try_from(height).context("height overflows i32")?;
        let ok = unsafe { libwebp_sys::WebPPictureImportRGBA(&mut owned.0, rgba.as_ptr(), stride) };
        if ok == 0 {
            anyhow::bail!(
                "WebPPictureImportRGBA failed for {width}x{height} ({:?})",
                owned.0.error_code
            );
        }
        Ok(owned)
    }
}

impl Drop for OwnedPicture {
    fn drop(&mut self) {
        unsafe { libwebp_sys::WebPPictureFree(&mut self.0) };
    }
}

struct OwnedWebPData(libwebp_sys::WebPData);

impl OwnedWebPData {
    fn new() -> Self {
        Self(libwebp_sys::WebPData::default())
    }
}

impl Drop for OwnedWebPData {
    fn drop(&mut self) {
        if !self.0.bytes.is_null() {
            unsafe { libwebp_sys::WebPDataClear(&mut self.0) };
        }
    }
}

fn anim_encoder_error(enc: *mut libwebp_sys::WebPAnimEncoder) -> String {
    if enc.is_null() {
        return "null WebPAnimEncoder".to_string();
    }
    let err_ptr = unsafe { libwebp_sys::WebPAnimEncoderGetError(enc) };
    if err_ptr.is_null() {
        "unknown WebPAnimEncoder error".to_string()
    } else {
        unsafe { CStr::from_ptr(err_ptr) }
            .to_string_lossy()
            .into_owned()
    }
}

fn encode_animated_frames(
    width: u32,
    height: u32,
    frames: &[AnimFrame],
    quality: f32,
) -> anyhow::Result<Vec<u8>> {
    validate_dimensions(width, height)?;
    if frames.is_empty() {
        anyhow::bail!("cannot encode animated WebP with zero frames");
    }

    let expected_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .context("animated frame buffer size overflow")?;
    let stride = i32::try_from(
        width
            .checked_mul(4)
            .context("animated frame stride overflow")?,
    )
    .context("animated frame stride overflows i32")?;

    let config = build_lossy_webp_config(quality)?;
    let mux_abi = libwebp_sys::WebPGetMuxABIVersion();
    let mut enc_opts = MaybeUninit::<libwebp_sys::WebPAnimEncoderOptions>::uninit();
    let opts_ok =
        unsafe { libwebp_sys::WebPAnimEncoderOptionsInitInternal(enc_opts.as_mut_ptr(), mux_abi) };
    if opts_ok == 0 {
        anyhow::bail!("failed to initialize WebPAnimEncoderOptions");
    }
    let mut enc_opts = unsafe { enc_opts.assume_init() };
    enc_opts.anim_params.loop_count = 0;
    enc_opts.anim_params.bgcolor = 0;

    let raw_enc = unsafe {
        libwebp_sys::WebPAnimEncoderNewInternal(
            width as std::ffi::c_int,
            height as std::ffi::c_int,
            &enc_opts,
            mux_abi,
        )
    };
    if raw_enc.is_null() {
        anyhow::bail!("WebPAnimEncoderNewInternal returned null for {width}x{height}");
    }
    let enc = OwnedAnimEncoder(raw_enc);

    // Use libwebp's C AnimEncoder API directly because webp 0.3.1's wrapper hardcodes
    // timestamp 0 on the final NULL flush call, which discards the last frame's delay.
    let mut timestamp_ms: u64 = 0;
    for (idx, frame) in frames.iter().enumerate() {
        if frame.width != width || frame.height != height {
            anyhow::bail!(
                "animation frame {idx} dimension mismatch: expected {width}x{height}, got {}x{}",
                frame.width,
                frame.height
            );
        }
        if frame.rgba.len() != expected_len {
            anyhow::bail!(
                "animation frame {idx} buffer length mismatch: expected {expected_len}, got {}",
                frame.rgba.len()
            );
        }

        let mut pic = OwnedPicture::new_rgba(width, height, &frame.rgba, stride)?;
        let ts_cint = std::ffi::c_int::try_from(timestamp_ms)
            .context("animation frame timestamp overflows c_int")?;
        let add_ok =
            unsafe { libwebp_sys::WebPAnimEncoderAdd(enc.0, &mut pic.0, ts_cint, &config) };
        if add_ok == 0 {
            let detail = anim_encoder_error(enc.0);
            anyhow::bail!(
                "WebPAnimEncoderAdd failed on frame {idx} ({:?}): {detail}",
                pic.0.error_code
            );
        }

        let step = u64::from(frame.delay_ms.max(MIN_ANIM_FRAME_DELAY_MS));
        timestamp_ms = timestamp_ms
            .checked_add(step)
            .context("animation total duration overflow")?;
    }

    let end_ts = std::ffi::c_int::try_from(timestamp_ms)
        .context("animation final timestamp overflows c_int")?;
    let flush_ok = unsafe {
        libwebp_sys::WebPAnimEncoderAdd(enc.0, std::ptr::null_mut(), end_ts, std::ptr::null())
    };
    if flush_ok == 0 {
        let detail = anim_encoder_error(enc.0);
        anyhow::bail!("WebPAnimEncoderAdd finalize failed: {detail}");
    }

    let mut webp_data = OwnedWebPData::new();
    let assemble_ok = unsafe { libwebp_sys::WebPAnimEncoderAssemble(enc.0, &mut webp_data.0) };
    if assemble_ok == 0 {
        let detail = anim_encoder_error(enc.0);
        anyhow::bail!("WebPAnimEncoderAssemble failed: {detail}");
    }
    if webp_data.0.bytes.is_null() || webp_data.0.size == 0 {
        anyhow::bail!("WebPAnimEncoderAssemble produced empty output");
    }

    Ok(unsafe { std::slice::from_raw_parts(webp_data.0.bytes, webp_data.0.size) }.to_vec())
}

/// Encodes a decoded image (`Static`, `Animated`, or `MultiPage`) into one or more
/// lossy WebP byte buffers at `quality` while preserving exact pixel dimensions.
pub fn encode_webp_bytes(decoded: &DecodedImage, quality: f32) -> anyhow::Result<Vec<Vec<u8>>> {
    validate_quality(quality)?;
    match decoded {
        DecodedImage::Static(frame) => Ok(vec![encode_static_frame(frame, quality)?]),
        DecodedImage::Animated {
            width,
            height,
            frames,
        } => Ok(vec![encode_animated_frames(
            *width, *height, frames, quality,
        )?]),
        DecodedImage::MultiPage(pages) => {
            if pages.is_empty() {
                anyhow::bail!("cannot encode empty multi-page image");
            }
            pages
                .iter()
                .enumerate()
                .map(|(idx, frame)| {
                    encode_static_frame(frame, quality)
                        .with_context(|| format!("failed to encode page {}", idx + 1))
                })
                .collect()
        }
    }
}

struct TransactionCleanup {
    temps: Vec<PathBuf>,
    outputs: Vec<PathBuf>,
    committed: bool,
}

impl TransactionCleanup {
    fn new() -> Self {
        Self {
            temps: Vec::new(),
            outputs: Vec::new(),
            committed: false,
        }
    }

    fn disarm(&mut self) {
        self.committed = true;
    }
}

impl Drop for TransactionCleanup {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        for path in self.temps.drain(..) {
            let _ = std::fs::remove_file(path);
        }
        for path in self.outputs.drain(..) {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn resolve_target_paths(dir: &Path, stem: &str, count: usize, is_multipage: bool) -> Vec<PathBuf> {
    let mut reserved = HashSet::new();
    let mut paths = Vec::with_capacity(count);
    for idx in 0..count {
        let page_num = if is_multipage { Some(idx + 1) } else { None };
        let path = next_available_webp_path_excluding(dir, stem, page_num, &reserved);
        reserved.insert(path.clone());
        paths.push(path);
    }
    paths
}

fn write_and_commit_outputs(
    parent_dir: &Path,
    stem: &str,
    target_paths: &[PathBuf],
    buffers: &[Vec<u8>],
) -> anyhow::Result<Vec<PathBuf>> {
    if target_paths.len() != buffers.len() {
        anyhow::bail!(
            "target path count ({}) does not match encoded buffer count ({})",
            target_paths.len(),
            buffers.len()
        );
    }

    let mut cleanup = TransactionCleanup::new();
    let mut staged = Vec::with_capacity(buffers.len());

    // Phase 1: stage all temp files, flush/sync, and check metadata lengths before renaming.
    for (idx, (buf, target)) in buffers.iter().zip(target_paths.iter()).enumerate() {
        let temp_path = parent_dir.join(format!(".{stem}.webpguard-tmp.{idx}"));
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&temp_path)
            .with_context(|| format!("failed to create temp WebP file {}", temp_path.display()))?;
        // Track only temp files this call opened so pre-existing entries (e.g. dirs) stay untouched.
        cleanup.temps.push(temp_path.clone());

        file.write_all(buf)
            .with_context(|| format!("failed to write {}", temp_path.display()))?;
        file.flush()
            .with_context(|| format!("failed to flush {}", temp_path.display()))?;
        file.sync_all()
            .with_context(|| format!("failed to sync {}", temp_path.display()))?;
        drop(file);

        let expected_len = u64::try_from(buf.len()).context("WebP buffer size overflows u64")?;
        let temp_len = std::fs::metadata(&temp_path)
            .with_context(|| format!("failed to stat temp WebP {}", temp_path.display()))?
            .len();
        if temp_len != expected_len || temp_len <= 12 {
            anyhow::bail!(
                "temp WebP length verification failed for {} (expected {expected_len}, got {temp_len})",
                temp_path.display()
            );
        }

        staged.push((temp_path, target.clone(), expected_len));
    }

    // Phase 2: rename each staged temp to its collision-free final path and verify on disk.
    let mut reserved_final = HashSet::new();
    let mut final_outputs = Vec::with_capacity(staged.len());
    let is_multipage = target_paths.len() > 1;
    for (idx, (temp_path, desired_target, expected_len)) in staged.into_iter().enumerate() {
        let final_path = if path_exists_on_disk(&desired_target)
            || contains_path_case_insensitive(&reserved_final, &desired_target)
        {
            let page_num = if is_multipage { Some(idx + 1) } else { None };
            next_available_webp_path_excluding(parent_dir, stem, page_num, &reserved_final)
        } else {
            desired_target
        };
        reserved_final.insert(final_path.clone());

        std::fs::rename(&temp_path, &final_path).with_context(|| {
            format!(
                "failed to rename {} to {}",
                temp_path.display(),
                final_path.display()
            )
        })?;

        cleanup.temps.retain(|p| p != &temp_path);
        cleanup.outputs.push(final_path.clone());

        let disk_meta = std::fs::metadata(&final_path)
            .with_context(|| format!("missing finalized WebP output {}", final_path.display()))?;
        if !disk_meta.is_file() || disk_meta.len() != expected_len {
            anyhow::bail!(
                "finalized WebP length verification failed for {} (expected {expected_len}, got {})",
                final_path.display(),
                disk_meta.len()
            );
        }

        let disk_bytes = std::fs::read(&final_path).with_context(|| {
            format!("failed to re-read finalized WebP {}", final_path.display())
        })?;
        if !verify_webp_bytes(&disk_bytes) {
            anyhow::bail!(
                "finalized WebP failed RIFF/WEBP verification on disk: {}",
                final_path.display()
            );
        }

        final_outputs.push(final_path);
    }

    cleanup.disarm();
    Ok(final_outputs)
}

/// Decodes `source`, encodes WebP output(s) at `quality`, writes and verifies them atomically,
/// and permanently deletes `source` only after every output `.webp` is verified on disk.
pub fn convert_and_replace_file(source: &Path, quality: f32) -> anyhow::Result<ConversionOutcome> {
    if source
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("webp"))
    {
        anyhow::bail!("refusing to convert .webp file: {}", source.display());
    }

    let source_meta = std::fs::metadata(source)
        .with_context(|| format!("failed to inspect source file {}", source.display()))?;
    if !source_meta.is_file() {
        anyhow::bail!("source path is not a regular file: {}", source.display());
    }
    let source_bytes = source_meta.len();

    let decoded = decode_image_file(source)?;
    let buffers = encode_webp_bytes(&decoded, quality)?;
    if buffers.is_empty() {
        anyhow::bail!("encoder produced no outputs for {}", source.display());
    }
    for (idx, buf) in buffers.iter().enumerate() {
        if !verify_webp_bytes(buf) {
            anyhow::bail!(
                "encoded WebP buffer {} failed verification for {}",
                idx,
                source.display()
            );
        }
    }

    let parent_dir = source
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .with_context(|| {
            format!(
                "source path has invalid or empty file stem: {}",
                source.display()
            )
        })?;

    let is_multipage = matches!(decoded, DecodedImage::MultiPage(_));
    let target_paths = resolve_target_paths(parent_dir, stem, buffers.len(), is_multipage);
    let outputs = write_and_commit_outputs(parent_dir, stem, &target_paths, &buffers)?;
    let output_bytes = buffers.iter().map(|b| b.len() as u64).sum();

    std::fs::remove_file(source).with_context(|| {
        format!(
            "failed to permanently delete source file {} after verified WebP conversion",
            source.display()
        )
    })?;

    Ok(ConversionOutcome {
        outputs,
        source_bytes,
        output_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Delay, DynamicImage, Frame, GenericImageView, ImageFormat, Rgba, RgbaImage};
    use std::io::Cursor;
    use tempfile::TempDir;

    #[test]
    fn test_collision_naming_appends_incrementing_suffix() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("shoe.webp"), b"existing").unwrap();
        std::fs::write(dir.path().join("shoe_1.webp"), b"existing1").unwrap();

        assert_eq!(
            next_available_webp_path(dir.path(), "shoe", None),
            dir.path().join("shoe_2.webp")
        );

        assert_eq!(
            next_available_webp_path(dir.path(), "shoe", Some(1)),
            dir.path().join("shoe_page1.webp")
        );

        std::fs::write(dir.path().join("shoe_page1.webp"), b"page1").unwrap();
        assert_eq!(
            next_available_webp_path(dir.path(), "shoe", Some(1)),
            dir.path().join("shoe_page1_1.webp")
        );
    }

    #[test]
    fn test_verify_webp_bytes_valid_and_invalid() {
        let valid = b"RIFF\x08\x00\x00\x00WEBPVP8 ";
        assert!(verify_webp_bytes(valid));

        assert!(!verify_webp_bytes(b""));
        assert!(!verify_webp_bytes(b"RIFF\x04\x00\x00\x00WEBP"));
        assert!(!verify_webp_bytes(b"RIFF\x08\x00\x00\x00PNG xxxx"));
        assert!(!verify_webp_bytes(b"RIFF\xff\x00\x00\x00WEBPVP8 "));
        assert!(!verify_webp_bytes(b"RIFF\x00\x00\x00\x00WEBPVP8 "));
    }

    #[test]
    fn test_convert_and_replace_static_png_preserves_dimensions_and_deletes_source() {
        let dir = TempDir::new().unwrap();
        let src = dir.path().join("img.png");
        let mut rgba = RgbaImage::from_pixel(33, 19, Rgba([20, 80, 200, 255]));
        rgba.put_pixel(10, 5, Rgba([240, 60, 30, 128]));
        DynamicImage::ImageRgba8(rgba)
            .save_with_format(&src, ImageFormat::Png)
            .unwrap();

        let outcome =
            convert_and_replace_file(&src, webp_guard_core::DEFAULT_WEBP_QUALITY).unwrap();
        let expected_out = dir.path().join("img.webp");

        assert!(!src.exists(), "source PNG must be permanently deleted");
        assert!(expected_out.exists(), "output img.webp must exist");
        assert_eq!(outcome.outputs, vec![expected_out.clone()]);
        assert!(outcome.source_bytes > 0);
        assert!(outcome.output_bytes > 12);

        let webp_bytes = std::fs::read(&expected_out).unwrap();
        assert!(verify_webp_bytes(&webp_bytes));

        let redecoded = image::open(&expected_out).unwrap();
        assert_eq!(redecoded.dimensions(), (33, 19));

        let features = webp::BitstreamFeatures::new(&webp_bytes).unwrap();
        assert_eq!((features.width(), features.height()), (33, 19));
        assert!(features.has_alpha());
        assert!(!features.has_animation());

        // Also verify opaque RGB8 JPEG conversion preserves exact dimensions without adding alpha
        let jpg_src = dir.path().join("opaque.jpg");
        DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            29,
            13,
            image::Rgb([30, 140, 210]),
        ))
        .save_with_format(&jpg_src, ImageFormat::Jpeg)
        .unwrap();
        let jpg_outcome = convert_and_replace_file(&jpg_src, 85.0).unwrap();
        let jpg_out = dir.path().join("opaque.webp");
        assert!(!jpg_src.exists());
        assert_eq!(jpg_outcome.outputs, vec![jpg_out.clone()]);
        let jpg_webp_bytes = std::fs::read(&jpg_out).unwrap();
        let jpg_features = webp::BitstreamFeatures::new(&jpg_webp_bytes).unwrap();
        assert_eq!((jpg_features.width(), jpg_features.height()), (29, 13));
        assert!(!jpg_features.has_alpha());
    }

    #[test]
    fn test_convert_animated_gif_and_multipage_tiff_outputs() {
        let dir = TempDir::new().unwrap();

        let gif_path = dir.path().join("anim.gif");
        let mut gif_bytes = Vec::new();
        {
            let mut gif_enc = image::codecs::gif::GifEncoder::new(&mut gif_bytes);
            let f1 = Frame::from_parts(
                RgbaImage::from_pixel(14, 10, Rgba([255, 0, 0, 255])),
                0,
                0,
                Delay::from_numer_denom_ms(120, 1),
            );
            let f2 = Frame::from_parts(
                RgbaImage::from_pixel(14, 10, Rgba([0, 255, 0, 255])),
                0,
                0,
                Delay::from_numer_denom_ms(250, 1),
            );
            gif_enc.encode_frames([f1, f2]).unwrap();
        }
        std::fs::write(&gif_path, gif_bytes).unwrap();

        let gif_outcome = convert_and_replace_file(&gif_path, 85.0).unwrap();
        let anim_webp = dir.path().join("anim.webp");
        assert!(!gif_path.exists(), "source GIF must be deleted");
        assert_eq!(gif_outcome.outputs, vec![anim_webp.clone()]);

        let anim_bytes = std::fs::read(&anim_webp).unwrap();
        assert!(verify_webp_bytes(&anim_bytes));
        assert!(
            anim_bytes.windows(4).any(|w| w == b"ANIM"),
            "animated WebP should contain ANIM chunk"
        );
        let features = webp::BitstreamFeatures::new(&anim_bytes).unwrap();
        assert_eq!((features.width(), features.height()), (14, 10));
        assert!(features.has_animation());

        let decoded_anim = webp::AnimDecoder::new(&anim_bytes).decode().unwrap();
        assert_eq!(decoded_anim.len(), 2);
        let f0 = decoded_anim.get_frame(0).unwrap();
        let f1 = decoded_anim.get_frame(1).unwrap();
        assert_eq!((f0.width(), f0.height()), (14, 10));
        assert_eq!((f1.width(), f1.height()), (14, 10));
        assert_eq!(f0.get_time_ms(), 120);
        assert_eq!(f1.get_time_ms(), 370);

        let tiff_path = dir.path().join("catalog.tiff");
        let mut tiff_buf = Cursor::new(Vec::new());
        {
            let mut tiff_enc = tiff::encoder::TiffEncoder::new(&mut tiff_buf).unwrap();
            let p1 = vec![200u8; 12 * 8 * 3];
            tiff_enc
                .write_image::<tiff::encoder::colortype::RGB8>(12, 8, &p1)
                .unwrap();
            let p2 = vec![50u8; 16 * 10 * 3];
            tiff_enc
                .write_image::<tiff::encoder::colortype::RGB8>(16, 10, &p2)
                .unwrap();
        }
        std::fs::write(&tiff_path, tiff_buf.into_inner()).unwrap();

        let tiff_outcome = convert_and_replace_file(&tiff_path, 85.0).unwrap();
        let page1_webp = dir.path().join("catalog_page1.webp");
        let page2_webp = dir.path().join("catalog_page2.webp");
        assert!(!tiff_path.exists(), "source TIFF must be deleted");
        assert_eq!(
            tiff_outcome.outputs,
            vec![page1_webp.clone(), page2_webp.clone()]
        );
        assert_eq!(image::open(&page1_webp).unwrap().dimensions(), (12, 8));
        assert_eq!(image::open(&page2_webp).unwrap().dimensions(), (16, 10));
    }

    #[test]
    fn test_failed_decode_or_unwritable_output_preserves_source_and_cleans_temp() {
        let dir = TempDir::new().unwrap();

        let bad_jpg = dir.path().join("bad.jpg");
        std::fs::write(&bad_jpg, b"definitely not an image file").unwrap();
        assert!(convert_and_replace_file(&bad_jpg, 85.0).is_err());
        assert!(bad_jpg.exists(), "non-image source must stay on disk");
        assert!(!dir.path().join("bad.webp").exists());
        assert!(!dir.path().join(".bad.webpguard-tmp.0").exists());

        let blocked_png = dir.path().join("blocked.png");
        DynamicImage::ImageRgb8(image::RgbImage::from_pixel(8, 8, image::Rgb([10, 20, 30])))
            .save_with_format(&blocked_png, ImageFormat::Png)
            .unwrap();
        let conflict_dir = dir.path().join(".blocked.webpguard-tmp.0");
        std::fs::create_dir(&conflict_dir).unwrap();

        assert!(convert_and_replace_file(&blocked_png, 85.0).is_err());
        assert!(
            blocked_png.exists(),
            "source must be preserved on write error"
        );
        assert!(!dir.path().join("blocked.webp").exists());
        assert!(
            conflict_dir.is_dir(),
            "pre-existing conflicting directory must not be deleted"
        );

        let multi_tiff = dir.path().join("multi.tiff");
        let mut tiff_buf = Cursor::new(Vec::new());
        {
            let mut tiff_enc = tiff::encoder::TiffEncoder::new(&mut tiff_buf).unwrap();
            let p1 = vec![180u8; 8 * 8 * 3];
            tiff_enc
                .write_image::<tiff::encoder::colortype::RGB8>(8, 8, &p1)
                .unwrap();
            let p2 = vec![90u8; 8 * 8 * 3];
            tiff_enc
                .write_image::<tiff::encoder::colortype::RGB8>(8, 8, &p2)
                .unwrap();
        }
        std::fs::write(&multi_tiff, tiff_buf.into_inner()).unwrap();
        let conflict_page2 = dir.path().join(".multi.webpguard-tmp.1");
        std::fs::create_dir(&conflict_page2).unwrap();

        assert!(convert_and_replace_file(&multi_tiff, 85.0).is_err());
        assert!(multi_tiff.exists(), "source TIFF must remain on rollback");
        assert!(
            !dir.path().join(".multi.webpguard-tmp.0").exists(),
            "page 0 temp file must be cleaned up on rollback"
        );
        assert!(!dir.path().join("multi_page1.webp").exists());
        assert!(!dir.path().join("multi_page2.webp").exists());
    }

    #[test]
    fn test_refuses_webp_input_and_rolls_back_on_rename_failure() {
        let dir = TempDir::new().unwrap();

        // Refusing .webp file by extension leaves it untouched
        let existing_webp = dir.path().join("keep.webp");
        let sample = encode_static_frame(
            &StaticFrame {
                width: 4,
                height: 4,
                format: PixelFormat::Rgb8,
                data: vec![128; 4 * 4 * 3],
            },
            85.0,
        )
        .unwrap();
        std::fs::write(&existing_webp, &sample).unwrap();
        assert!(convert_and_replace_file(&existing_webp, 85.0).is_err());
        assert_eq!(std::fs::read(&existing_webp).unwrap(), sample);

        // Phase 2 rename failure on second page rolls back first already-renamed output and temps
        let targets = vec![
            dir.path().join("rollback_page1.webp"),
            dir.path()
                .join("nonexistent_subdir")
                .join("rollback_page2.webp"),
        ];
        let buffers = vec![sample.clone(), sample];
        assert!(write_and_commit_outputs(dir.path(), "rollback", &targets, &buffers).is_err());
        assert!(
            !dir.path().join("rollback_page1.webp").exists(),
            "already renamed page 1 must be rolled back when page 2 rename fails"
        );
        assert!(!dir.path().join(".rollback.webpguard-tmp.0").exists());
        assert!(!dir.path().join(".rollback.webpguard-tmp.1").exists());
    }

    #[test]
    fn test_encode_webp_bytes_validates_inputs_and_multipage_collisions() {
        let bad_frame = DecodedImage::Static(StaticFrame {
            width: 0,
            height: 4,
            format: PixelFormat::Rgb8,
            data: vec![],
        });
        assert!(encode_webp_bytes(&bad_frame, 85.0).is_err());

        let valid_rgb = DecodedImage::Static(StaticFrame {
            width: 6,
            height: 4,
            format: PixelFormat::Rgb8,
            data: vec![200; 6 * 4 * 3],
        });
        assert!(encode_webp_bytes(&valid_rgb, -1.0).is_err());
        assert!(encode_webp_bytes(&valid_rgb, 101.0).is_err());
        assert!(encode_webp_bytes(&valid_rgb, f32::NAN).is_err());
        let encoded = encode_webp_bytes(&valid_rgb, 85.0).unwrap();
        assert_eq!(encoded.len(), 1);
        assert!(verify_webp_bytes(&encoded[0]));

        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("doc_page1.webp"), b"occupied").unwrap();
        let resolved = resolve_target_paths(dir.path(), "doc", 2, true);
        assert_eq!(
            resolved,
            vec![
                dir.path().join("doc_page1_1.webp"),
                dir.path().join("doc_page2.webp"),
            ]
        );
    }
}
