//! Server-side media variants: image resizing, EXIF orientation & metadata
//! stripping, HEIC conversion, and video poster frame extraction.
//!
//! Derived renditions live in `<blob_dir>/.variants/<sha256[..2]>/` and are
//! strictly regenerable caches — excluded from backups and deleted when their
//! source blob is removed.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::codecs::webp::WebPEncoder;
use image::imageops::FilterType;
use image::metadata::Orientation;
use image::{ColorType, DynamicImage, ImageDecoder, ImageEncoder, ImageReader, Limits, Rgb, RgbImage};

use crate::blob::Blob;
use crate::store::Store;
use crate::{ids, Error, Result};

/// Maximum pixels decoded for a single image (100 MP) to guard against
/// decompression bombs.
const MAX_IMAGE_DIM: u32 = 20_000;
const MAX_DECODE_ALLOC: u64 = 256 * 1024 * 1024;

/// Longest edge (px) for each derived variant.
pub const THUMB_MAX_EDGE: u32 = 400;
pub const POSTER_MAX_EDGE: u32 = 1280;
pub const VIEW_MAX_EDGE: u32 = 2048;

/// Named media renditions served by `GET /v1/blobs/{id}:download?variant=...`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    Original,
    Thumb,
    View,
    Poster,
}

impl Variant {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Original => "original",
            Self::Thumb => "thumb",
            Self::View => "view",
            Self::Poster => "poster",
        }
    }

    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "original" => Ok(Self::Original),
            "thumb" => Ok(Self::Thumb),
            "view" => Ok(Self::View),
            "poster" => Ok(Self::Poster),
            other => Err(Error::invalid(format!(
                "variant must be \"thumb\", \"view\", \"poster\", or \"original\" (got \"{other}\")"
            ))),
        }
    }

    pub fn max_edge(self) -> Option<u32> {
        match self {
            Self::Original => None,
            Self::Thumb => Some(THUMB_MAX_EDGE),
            Self::Poster => Some(POSTER_MAX_EDGE),
            Self::View => Some(VIEW_MAX_EDGE),
        }
    }
}

/// Output image format for derived renditions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat {
    Jpeg,
    Webp,
    Png,
}

impl OutputFormat {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "jpeg" | "jpg" => Ok(Self::Jpeg),
            "webp" => Ok(Self::Webp),
            "png" => Ok(Self::Png),
            other => Err(Error::invalid(format!(
                "format must be \"jpeg\", \"webp\", or \"png\" (got \"{other}\")"
            ))),
        }
    }

    pub fn ext(self) -> &'static str {
        match self {
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
            Self::Png => "png",
        }
    }

    pub fn content_type(self) -> &'static str {
        match self {
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
            Self::Png => "image/png",
        }
    }
}

/// A resolved on-disk file ready to stream over HTTP.
#[derive(Debug, Clone)]
pub struct ResolvedVariant {
    pub path: PathBuf,
    pub content_type: String,
    pub variant: Variant,
    pub size_bytes: u64,
    pub etag: String,
}

pub fn is_heic_content_type(ct: &str) -> bool {
    matches!(ct, "image/heic" | "image/heif")
}

pub fn is_image_content_type(ct: &str) -> bool {
    matches!(
        ct,
        "image/jpeg"
            | "image/jpg"
            | "image/png"
            | "image/gif"
            | "image/webp"
            | "image/heic"
            | "image/heif"
    )
}

pub fn is_video_content_type(ct: &str) -> bool {
    matches!(
        ct,
        "video/mp4"
            | "video/quicktime"
            | "video/webm"
            | "video/x-m4v"
            | "video/3gpp"
            | "video/mpeg"
            | "video/ogg"
    )
}

fn video_extension(ct: &str) -> &'static str {
    match ct {
        "video/quicktime" => "mov",
        "video/webm" => "webm",
        "video/x-m4v" => "m4v",
        "video/3gpp" => "3gp",
        "video/mpeg" => "mpg",
        "video/ogg" => "ogv",
        _ => "mp4",
    }
}

fn cache_file_path(blob_dir: &Path, sha256: &str, variant: Variant, fmt: OutputFormat) -> PathBuf {
    let prefix = if sha256.len() >= 2 { &sha256[..2] } else { "00" };
    blob_dir
        .join(".variants")
        .join(prefix)
        .join(format!("{sha256}_{}_{}.{}", variant.as_str(), fmt.ext(), fmt.ext()))
}

/// Deletes any cached derived variants for `sha256`.
pub(crate) fn remove_cached_variants(blob_dir: &Path, sha256: &str) {
    let prefix = if sha256.len() >= 2 { &sha256[..2] } else { return };
    let dir = blob_dir.join(".variants").join(prefix);
    let needle = format!("{sha256}_");
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for entry in rd.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with(&needle) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

struct TempWorkDir(PathBuf);

impl TempWorkDir {
    fn new(label: &str) -> Result<Self> {
        let dir = std::env::temp_dir().join(format!("homestead-media-{label}-{}", ids::random(10)));
        std::fs::create_dir_all(&dir)
            .map_err(|e| Error::Internal(format!("media temp dir: {e}")))?;
        Ok(Self(dir))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempWorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn stage_input_with_ext(src: &Path, work_dir: &Path, ext: &str) -> Result<PathBuf> {
    let staged = work_dir.join(format!("input.{ext}"));
    // Try hardlink first (zero copy), fall back to copy across filesystems.
    if std::fs::hard_link(src, &staged).is_err() {
        std::fs::copy(src, &staged)
            .map_err(|e| Error::Internal(format!("stage media input: {e}")))?;
    }
    Ok(staged)
}

fn decode_standard_image(path: &Path) -> Result<DynamicImage> {
    let mut reader = ImageReader::open(path)
        .map_err(|e| Error::Internal(format!("open image: {e}")))?
        .with_guessed_format()
        .map_err(|e| Error::invalid(format!("unrecognized image format: {e}")))?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIM);
    limits.max_image_height = Some(MAX_IMAGE_DIM);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits);

    let mut decoder = reader
        .into_decoder()
        .map_err(|e| Error::invalid(format!("cannot decode image: {e}")))?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder)
        .map_err(|e| Error::invalid(format!("cannot decode image: {e}")))?;
    img.apply_orientation(orientation);
    Ok(img)
}

fn find_program(candidates: &[&str]) -> Option<PathBuf> {
    for c in candidates {
        let p = Path::new(c);
        if p.is_absolute() {
            if p.is_file() {
                return Some(p.to_path_buf());
            }
            continue;
        }
        if let Some(paths) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&paths) {
                let full = dir.join(c);
                if full.is_file() {
                    return Some(full);
                }
            }
        }
    }
    None
}

fn decode_heic_image(src: &Path) -> Result<DynamicImage> {
    let work = TempWorkDir::new("heic")?;
    let staged = stage_input_with_ext(src, work.path(), "heic")?;
    let out_png = work.path().join("decoded.png");

    // 1. macOS built-in sips / ImageIO (zero extra dependencies)
    if cfg!(target_os = "macos") {
        if let Some(sips) = find_program(&["/usr/bin/sips", "sips"]) {
            let status = Command::new(sips)
                .arg("-s")
                .arg("format")
                .arg("png")
                .arg(&staged)
                .arg("--out")
                .arg(&out_png)
                .output();
            if let Ok(o) = status {
                if o.status.success() && out_png.is_file() {
                    return decode_standard_image(&out_png);
                }
            }
        }
    }

    // 2. libheif-examples `heif-convert` (Linux/Homebrew)
    if let Some(heif_convert) = find_program(&[
        "heif-convert",
        "/opt/homebrew/bin/heif-convert",
        "/usr/local/bin/heif-convert",
        "/usr/bin/heif-convert",
    ]) {
        let status = Command::new(heif_convert)
            .arg(&staged)
            .arg(&out_png)
            .output();
        if let Ok(o) = status {
            if o.status.success() {
                if out_png.is_file() {
                    return decode_standard_image(&out_png);
                }
                // Multi-image HEICs write decoded-1.png
                let first = work.path().join("decoded-1.png");
                if first.is_file() {
                    return decode_standard_image(&first);
                }
            }
        }
    }

    // 3. ffmpeg fallback
    if let Some(ffmpeg) = find_program(&[
        "ffmpeg",
        "/opt/homebrew/bin/ffmpeg",
        "/usr/local/bin/ffmpeg",
        "/usr/bin/ffmpeg",
    ]) {
        let status = Command::new(ffmpeg)
            .args(["-y", "-v", "error", "-i"])
            .arg(&staged)
            .args(["-frames:v", "1", "-f", "image2"])
            .arg(&out_png)
            .output();
        if let Ok(o) = status {
            if o.status.success() && out_png.is_file() {
                return decode_standard_image(&out_png);
            }
        }
    }

    Err(Error::FailedPrecondition(
        "HEIC conversion requires macOS sips, heif-convert, or ffmpeg on this machine".into(),
    ))
}

fn extract_video_poster_image(src: &Path, content_type: &str) -> Result<DynamicImage> {
    let work = TempWorkDir::new("video")?;
    let ext = video_extension(content_type);
    let staged = stage_input_with_ext(src, work.path(), ext)?;
    let out_png = work.path().join("poster.png");

    // 1. ffmpeg (fast, cross-platform; tries t=1s first, then t=0s for short clips)
    if let Some(ffmpeg) = find_program(&[
        "ffmpeg",
        "/opt/homebrew/bin/ffmpeg",
        "/usr/local/bin/ffmpeg",
        "/usr/bin/ffmpeg",
    ]) {
        for seek in [Some("00:00:01"), None] {
            let mut cmd = Command::new(&ffmpeg);
            cmd.args(["-y", "-v", "error"]);
            if let Some(ts) = seek {
                cmd.args(["-ss", ts]);
            }
            let status = cmd
                .arg("-i")
                .arg(&staged)
                .args(["-frames:v", "1", "-f", "image2"])
                .arg(&out_png)
                .output();
            if let Ok(o) = status {
                if o.status.success()
                    && std::fs::metadata(&out_png).is_ok_and(|m| m.len() > 0)
                {
                    return decode_standard_image(&out_png);
                }
            }
        }
    }

    // 2. macOS built-in QuickLook (`qlmanage`, backed by AVFoundation)
    if cfg!(target_os = "macos") {
        if let Some(ql) = find_program(&["/usr/bin/qlmanage", "qlmanage"]) {
            let status = Command::new(ql)
                .args(["-t", "-s", "1280", "-o"])
                .arg(work.path())
                .arg(&staged)
                .output();
            if let Ok(o) = status {
                if o.status.success() {
                    let ql_out = work.path().join(format!("input.{ext}.png"));
                    if ql_out.is_file() {
                        return decode_standard_image(&ql_out);
                    }
                }
            }
        }
    }

    Err(Error::FailedPrecondition(
        "video thumbnails require ffmpeg or macOS QuickLook (qlmanage) on this machine".into(),
    ))
}

/// Flattens an image with an alpha channel onto a white background for JPEG
/// encoding (so transparent PNGs don't get black halos).
fn flatten_to_rgb8(img: &DynamicImage) -> RgbImage {
    if !img.color().has_alpha() {
        return img.to_rgb8();
    }
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut rgb = RgbImage::new(w, h);
    for (x, y, px) in rgba.enumerate_pixels() {
        let a = px[3] as u32;
        let inv = 255 - a;
        let r = ((px[0] as u32 * a + 255 * inv + 127) / 255) as u8;
        let g = ((px[1] as u32 * a + 255 * inv + 127) / 255) as u8;
        let b = ((px[2] as u32 * a + 255 * inv + 127) / 255) as u8;
        rgb.put_pixel(x, y, Rgb([r, g, b]));
    }
    rgb
}

fn encode_stripped(img: &DynamicImage, variant: Variant, fmt: OutputFormat) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    match fmt {
        OutputFormat::Jpeg => {
            let quality = match variant {
                Variant::Thumb => 82,
                Variant::Poster => 85,
                Variant::View | Variant::Original => 88,
            };
            let rgb = flatten_to_rgb8(img);
            let mut enc = JpegEncoder::new_with_quality(&mut out, quality);
            enc.encode(
                rgb.as_raw(),
                rgb.width(),
                rgb.height(),
                ColorType::Rgb8.into(),
            )
            .map_err(|e| Error::Internal(format!("encode jpeg: {e}")))?;
        }
        OutputFormat::Png => {
            if img.color().has_alpha() {
                let rgba = img.to_rgba8();
                PngEncoder::new(&mut out)
                    .write_image(
                        rgba.as_raw(),
                        rgba.width(),
                        rgba.height(),
                        ColorType::Rgba8.into(),
                    )
                    .map_err(|e| Error::Internal(format!("encode png: {e}")))?;
            } else {
                let rgb = img.to_rgb8();
                PngEncoder::new(&mut out)
                    .write_image(
                        rgb.as_raw(),
                        rgb.width(),
                        rgb.height(),
                        ColorType::Rgb8.into(),
                    )
                    .map_err(|e| Error::Internal(format!("encode png: {e}")))?;
            }
        }
        OutputFormat::Webp => {
            if img.color().has_alpha() {
                let rgba = img.to_rgba8();
                WebPEncoder::new_lossless(&mut out)
                    .encode(
                        rgba.as_raw(),
                        rgba.width(),
                        rgba.height(),
                        ColorType::Rgba8.into(),
                    )
                    .map_err(|e| Error::Internal(format!("encode webp: {e}")))?;
            } else {
                let rgb = img.to_rgb8();
                WebPEncoder::new_lossless(&mut out)
                    .encode(
                        rgb.as_raw(),
                        rgb.width(),
                        rgb.height(),
                        ColorType::Rgb8.into(),
                    )
                    .map_err(|e| Error::Internal(format!("encode webp: {e}")))?;
            }
        }
    }
    Ok(out)
}

impl Store {
    /// Resolves (or lazily generates and caches) a derived variant for `blob`.
    ///
    /// - For images (`image/jpeg`, `image/png`, `image/gif`, `image/webp`,
    ///   `image/heic`, `image/heif`), `Thumb` (400px), `Poster` (1280px), and
    ///   `View` (2048px) are aspect-preserving, EXIF-oriented, and completely
    ///   stripped of EXIF/GPS/XMP metadata.
    /// - For videos (`video/*`), `Thumb` (400px) and `Poster`/`View` (1280px)
    ///   extract a poster frame via `ffmpeg` or macOS `qlmanage`.
    /// - `Variant::Original` returns the original stored blob directly.
    pub fn resolve_blob_variant(
        &self,
        blob: &Blob,
        variant: Variant,
        format: Option<OutputFormat>,
    ) -> Result<ResolvedVariant> {
        let src_path = self.blob_file_by_sha(&blob.sha256);
        if !src_path.is_file() {
            return Err(Error::Internal(format!(
                "file for {} is missing",
                blob.path
            )));
        }

        if variant == Variant::Original {
            let size_bytes = std::fs::metadata(&src_path)
                .map_err(|e| Error::Internal(format!("stat {}: {e}", blob.path)))?
                .len();
            return Ok(ResolvedVariant {
                path: src_path,
                content_type: blob.content_type.clone(),
                variant: Variant::Original,
                size_bytes,
                etag: format!("\"{}\"", blob.sha256),
            });
        }

        let ct = blob.content_type.as_str();
        let is_img = is_image_content_type(ct);
        let is_vid = is_video_content_type(ct);
        if !is_img && !is_vid {
            return Err(Error::invalid(format!(
                "variants are only available for image and video blobs (got \"{ct}\")"
            )));
        }

        let fmt = format.unwrap_or(OutputFormat::Jpeg);
        let effective_variant = if is_vid && variant == Variant::View {
            Variant::Poster
        } else {
            variant
        };
        let cached = cache_file_path(&self.blob_dir, &blob.sha256, effective_variant, fmt);
        let etag = format!(
            "\"{}-{}-{}\"",
            blob.sha256,
            effective_variant.as_str(),
            fmt.ext()
        );

        if let Ok(meta) = std::fs::metadata(&cached) {
            if meta.is_file() && meta.len() > 0 {
                return Ok(ResolvedVariant {
                    path: cached,
                    content_type: fmt.content_type().to_string(),
                    variant: effective_variant,
                    size_bytes: meta.len(),
                    etag,
                });
            }
        }

        let img = if is_img {
            if is_heic_content_type(ct) {
                decode_heic_image(&src_path)?
            } else {
                decode_standard_image(&src_path)?
            }
        } else {
            extract_video_poster_image(&src_path, ct)?
        };

        let max_edge = effective_variant.max_edge().unwrap_or(VIEW_MAX_EDGE);
        let resized = if img.width() > max_edge || img.height() > max_edge {
            img.resize(max_edge, max_edge, FilterType::CatmullRom)
        } else {
            img
        };

        let bytes = encode_stripped(&resized, effective_variant, fmt)?;
        let parent = cached.parent().expect("variant cache subdir");
        std::fs::create_dir_all(parent).map_err(|e| Error::Internal(e.to_string()))?;
        let tmp = parent.join(format!(".{}.tmp", ids::random(8)));
        {
            let mut f =
                std::fs::File::create(&tmp).map_err(|e| Error::Internal(e.to_string()))?;
            f.write_all(&bytes)
                .and_then(|_| f.sync_all())
                .map_err(|e| Error::Internal(e.to_string()))?;
        }
        if let Err(e) = std::fs::rename(&tmp, &cached) {
            let _ = std::fs::remove_file(&tmp);
            // Another concurrent writer may have raced us and succeeded.
            if !cached.is_file() {
                return Err(Error::Internal(e.to_string()));
            }
        }
        let size_bytes = std::fs::metadata(&cached)
            .map(|m| m.len())
            .unwrap_or(bytes.len() as u64);

        Ok(ResolvedVariant {
            path: cached,
            content_type: fmt.content_type().to_string(),
            variant: effective_variant,
            size_bytes,
            etag,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_jpeg_bytes(width: u32, height: u32) -> Vec<u8> {
        let mut img = RgbImage::new(width, height);
        for (x, y, px) in img.enumerate_pixels_mut() {
            *px = Rgb([
                ((x * 255) / width.max(1)) as u8,
                ((y * 255) / height.max(1)) as u8,
                128,
            ]);
        }
        let mut out = Vec::new();
        JpegEncoder::new_with_quality(&mut out, 90)
            .encode(img.as_raw(), width, height, ColorType::Rgb8.into())
            .unwrap();
        out
    }

    /// Injects a valid EXIF APP1 segment containing Orientation=6 (Rotate 90 CW)
    /// and a fake GPS/comment string right after JPEG SOI (`FF D8`).
    fn inject_exif_orientation_6_and_marker(jpeg: &[u8]) -> Vec<u8> {
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
        // Little-endian TIFF header + 1 IFD0 entry (tag 0x0112 Orientation = 6) + ASCII marker
        let mut tiff: Vec<u8> = Vec::new();
        tiff.extend_from_slice(b"II"); // little-endian
        tiff.extend_from_slice(&42u16.to_le_bytes());
        tiff.extend_from_slice(&8u32.to_le_bytes()); // IFD0 offset = 8
        tiff.extend_from_slice(&2u16.to_le_bytes()); // 2 entries
        // Entry 1: Orientation (0x0112), SHORT (3), count 1, value 6 (90 CW)
        tiff.extend_from_slice(&0x0112u16.to_le_bytes());
        tiff.extend_from_slice(&3u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&6u16.to_le_bytes());
        tiff.extend_from_slice(&0u16.to_le_bytes());
        // Entry 2: ImageDescription (0x010E), ASCII (2), count 16, offset after IFD (8 + 2 + 24 + 4 = 38)
        let secret = b"SECRET_GPS_TEXT\0";
        tiff.extend_from_slice(&0x010Eu16.to_le_bytes());
        tiff.extend_from_slice(&2u16.to_le_bytes());
        tiff.extend_from_slice(&(secret.len() as u32).to_le_bytes());
        tiff.extend_from_slice(&38u32.to_le_bytes());
        // Next IFD = 0
        tiff.extend_from_slice(&0u32.to_le_bytes());
        tiff.extend_from_slice(secret);

        let mut app1_payload = b"Exif\0\0".to_vec();
        app1_payload.extend_from_slice(&tiff);
        let seg_len = (app1_payload.len() + 2) as u16;

        let mut out = Vec::with_capacity(jpeg.len() + app1_payload.len() + 4);
        out.extend_from_slice(&jpeg[..2]); // SOI
        out.extend_from_slice(&[0xFF, 0xE1]); // APP1
        out.extend_from_slice(&seg_len.to_be_bytes());
        out.extend_from_slice(&app1_payload);
        out.extend_from_slice(&jpeg[2..]);
        out
    }

    #[test]
    fn jpeg_thumb_and_view_resize_orient_strip_exif_and_cache() {
        let store = Store::open_in_memory().unwrap();
        // Raw pixels are landscape 800x400, with EXIF orientation 6 (Rotate 90 CW)
        // so the oriented image is portrait 400x800!
        let raw_jpeg = make_jpeg_bytes(800, 400);
        let with_exif = inject_exif_orientation_6_and_marker(&raw_jpeg);
        assert!(with_exif
            .windows(b"SECRET_GPS_TEXT".len())
            .any(|w| w == b"SECRET_GPS_TEXT"));

        let blob = store
            .put_blob(&with_exif, "image/jpeg", "household", "people/alex")
            .unwrap();

        let thumb = store
            .resolve_blob_variant(&blob, Variant::Thumb, None)
            .unwrap();
        assert_eq!(thumb.variant, Variant::Thumb);
        assert_eq!(thumb.content_type, "image/jpeg");
        let thumb_bytes = std::fs::read(&thumb.path).unwrap();
        // EXIF marker MUST be completely stripped
        assert!(
            !thumb_bytes
                .windows(b"SECRET_GPS_TEXT".len())
                .any(|w| w == b"SECRET_GPS_TEXT"),
            "EXIF metadata leaked into thumb variant"
        );
        assert!(
            !thumb_bytes.windows(b"Exif\0\0".len()).any(|w| w == b"Exif\0\0"),
            "EXIF APP1 header leaked into thumb variant"
        );
        // Oriented portrait 400x800 scaled to max edge 400 -> 200x400!
        let decoded = image::load_from_memory(&thumb_bytes).unwrap();
        assert_eq!(decoded.width(), 200);
        assert_eq!(decoded.height(), 400);

        // Second call hits cache cleanly
        let thumb2 = store
            .resolve_blob_variant(&blob, Variant::Thumb, None)
            .unwrap();
        assert_eq!(thumb.path, thumb2.path);
        assert_eq!(thumb.etag, thumb2.etag);

        // View variant does NOT upscale 400x800 (stays 400x800), strips EXIF
        let view = store
            .resolve_blob_variant(&blob, Variant::View, None)
            .unwrap();
        let view_bytes = std::fs::read(&view.path).unwrap();
        assert!(!view_bytes.windows(b"Exif\0\0".len()).any(|w| w == b"Exif\0\0"));
        let view_img = image::load_from_memory(&view_bytes).unwrap();
        assert_eq!(view_img.width(), 400);
        assert_eq!(view_img.height(), 800);

        // Deleting blob removes cached variants too
        let cached_path = thumb.path.clone();
        assert!(cached_path.is_file());
        store.delete_blob(&blob.id).unwrap();
        assert!(!cached_path.exists());
    }

    #[test]
    fn png_and_webp_formats_and_non_media_rejection() {
        let store = Store::open_in_memory().unwrap();
        let jpg = make_jpeg_bytes(600, 300);
        let blob = store
            .put_blob(&jpg, "image/jpeg", "household", "people/alex")
            .unwrap();
        let webp = store
            .resolve_blob_variant(&blob, Variant::Thumb, Some(OutputFormat::Webp))
            .unwrap();
        assert_eq!(webp.content_type, "image/webp");
        let img = image::load_from_memory(&std::fs::read(&webp.path).unwrap()).unwrap();
        assert_eq!(img.width(), 400);
        assert_eq!(img.height(), 200);

        let pdf = store
            .put_blob(b"%PDF-1.4 fake", "application/pdf", "household", "people/alex")
            .unwrap();
        assert!(store
            .resolve_blob_variant(&pdf, Variant::Thumb, None)
            .is_err());
    }

    #[test]
    fn heic_and_video_poster_when_tools_available() {
        let store = Store::open_in_memory().unwrap();
        let work = TempWorkDir::new("tool-test").unwrap();

        // Test HEIC conversion via sips when running on macOS
        if cfg!(target_os = "macos") && Path::new("/usr/bin/sips").is_file() {
            let jpg_path = work.path().join("src.jpg");
            let heic_path = work.path().join("src.heic");
            std::fs::write(&jpg_path, make_jpeg_bytes(640, 480)).unwrap();
            let conv = Command::new("/usr/bin/sips")
                .args(["-s", "format", "heic"])
                .arg(&jpg_path)
                .arg("--out")
                .arg(&heic_path)
                .output();
            if let Ok(o) = conv {
                if o.status.success() && heic_path.is_file() {
                    let heic_bytes = std::fs::read(&heic_path).unwrap();
                    let blob = store
                        .put_blob(&heic_bytes, "image/heic", "household", "people/alex")
                        .unwrap();
                    let thumb = store
                        .resolve_blob_variant(&blob, Variant::Thumb, None)
                        .unwrap();
                    assert_eq!(thumb.content_type, "image/jpeg");
                    let decoded = image::load_from_memory(&std::fs::read(&thumb.path).unwrap()).unwrap();
                    assert_eq!(decoded.width(), 400);
                    assert_eq!(decoded.height(), 300);
                }
            }
        }

        // Test video poster extraction via ffmpeg when available
        if let Some(ffmpeg) = find_program(&[
            "ffmpeg",
            "/opt/homebrew/bin/ffmpeg",
            "/usr/local/bin/ffmpeg",
            "/usr/bin/ffmpeg",
        ]) {
            let mp4_path = work.path().join("clip.mp4");
            let gen = Command::new(&ffmpeg)
                .args([
                    "-y",
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=c=blue:s=640x360:d=1.5",
                    "-pix_fmt",
                    "yuv420p",
                    "-movflags",
                    "+faststart",
                ])
                .arg(&mp4_path)
                .output();
            if let Ok(o) = gen {
                if o.status.success() && mp4_path.is_file() {
                    let mp4_bytes = std::fs::read(&mp4_path).unwrap();
                    let blob = store
                        .put_blob(&mp4_bytes, "video/mp4", "household", "people/alex")
                        .unwrap();
                    let poster = store
                        .resolve_blob_variant(&blob, Variant::Poster, None)
                        .unwrap();
                    assert_eq!(poster.content_type, "image/jpeg");
                    let decoded = image::load_from_memory(&std::fs::read(&poster.path).unwrap()).unwrap();
                    assert_eq!(decoded.width(), 640);
                    assert_eq!(decoded.height(), 360);

                    let thumb = store
                        .resolve_blob_variant(&blob, Variant::Thumb, None)
                        .unwrap();
                    let decoded_t = image::load_from_memory(&std::fs::read(&thumb.path).unwrap()).unwrap();
                    assert_eq!(decoded_t.width(), 400);
                    assert_eq!(decoded_t.height(), 225);
                }
            }
        }
    }
}
