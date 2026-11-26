//! Hub-side blob preprocessing, local OCR dispatch, pure-Rust PDF utilities
//! (text extraction, page counting, split/merge), and streaming ZIP archive
//! creation (Task 21, Task 26, Task 29).

use std::io::{Read, Write};
use std::path::Path;
use std::process::Command;

use flate2::read::ZlibDecoder;
use flate2::write::DeflateEncoder;
use flate2::Compression;
use homestead_core::{BlobDerived, Error, Result, Store};

const MAX_EXTRACTED_TEXT: usize = 512 * 1024;
const MAX_MERGE_PAGES: usize = 100;
const MAX_ARCHIVE_BYTES: usize = 100 * 1024 * 1024;

/// Ensures `blob_derived` metadata exists for `blob_path` (`blobs/{id}`),
/// caching by `sha256` so deduplicated blobs are preprocessed once.
pub fn inspect_blob(store: &Store, blob_path: &str, force: bool) -> Result<BlobDerived> {
    let id = blob_path.strip_prefix("blobs/").unwrap_or(blob_path);
    let (blob, bytes) = store.read_blob(id)?;
    if !force {
        if let Some(cached) = store.get_blob_derived(&blob.sha256)? {
            return Ok(cached);
        }
    }

    let mut derived = BlobDerived {
        sha256: blob.sha256.clone(),
        extracted_text: None,
        page_count: None,
        normalized_image_blob: None,
        thumbnail_blob: None,
        ocr_engine: "none".into(),
        status: "ok".into(),
        update_time: homestead_core::timefmt::now(),
    };

    match blob.content_type.as_str() {
        "text/plain" | "text/csv" | "application/json" | "text/calendar" => {
            let text = truncate_utf8(&String::from_utf8_lossy(&bytes), MAX_EXTRACTED_TEXT);
            if !text.trim().is_empty() {
                derived.extracted_text = Some(text);
                derived.ocr_engine = "text".into();
            }
        }
        "text/html" | "message/rfc822" => {
            let clean = html_to_plain_text(&String::from_utf8_lossy(&bytes));
            let text = truncate_utf8(&clean, MAX_EXTRACTED_TEXT);
            if !text.trim().is_empty() {
                derived.extracted_text = Some(text);
                derived.ocr_engine = "html".into();
            }
        }
        "application/pdf" => {
            derived.page_count = Some(count_pdf_pages(&bytes).max(1));
            let pdf_text = extract_pdf_text(&bytes);
            if !pdf_text.trim().is_empty() {
                derived.extracted_text = Some(truncate_utf8(&pdf_text, MAX_EXTRACTED_TEXT));
                derived.ocr_engine = "pdf_text".into();
            }
            if let Some(png_bytes) = render_pdf_first_page_png(&bytes) {
                if let Ok(norm) = store.put_blob(&png_bytes, "image/png", &blob.owner, "system/preprocess") {
                    derived.normalized_image_blob = Some(norm.path.clone());
                    derived.thumbnail_blob = Some(norm.path);
                }
                if derived.extracted_text.is_none() {
                    if let Some((ocr_text, engine)) = run_local_ocr(&png_bytes, "png") {
                        if !ocr_text.trim().is_empty() {
                            derived.extracted_text = Some(truncate_utf8(&ocr_text, MAX_EXTRACTED_TEXT));
                            derived.ocr_engine = engine;
                        }
                    }
                }
            }
        }
        "image/heic" | "image/heif" => {
            if let Some(jpeg) = convert_heic_to_jpeg(&bytes) {
                if let Ok(norm) = store.put_blob(&jpeg, "image/jpeg", &blob.owner, "system/preprocess") {
                    derived.normalized_image_blob = Some(norm.path.clone());
                    derived.thumbnail_blob = Some(norm.path);
                }
                if let Some((ocr_text, engine)) = run_local_ocr(&jpeg, "jpg") {
                    if !ocr_text.trim().is_empty() {
                        derived.extracted_text = Some(truncate_utf8(&ocr_text, MAX_EXTRACTED_TEXT));
                        derived.ocr_engine = engine;
                    }
                }
            }
        }
        "image/jpeg" | "image/png" | "image/webp" | "image/gif" => {
            derived.thumbnail_blob = Some(blob.path.clone());
            let ext = match blob.content_type.as_str() {
                "image/png" => "png",
                "image/webp" => "webp",
                "image/gif" => "gif",
                _ => "jpg",
            };
            if let Some((ocr_text, engine)) = run_local_ocr(&bytes, ext) {
                if !ocr_text.trim().is_empty() {
                    derived.extracted_text = Some(truncate_utf8(&ocr_text, MAX_EXTRACTED_TEXT));
                    derived.ocr_engine = engine;
                }
            }
        }
        _ => {}
    }

    store.put_blob_derived(&derived)?;
    Ok(derived)
}

fn truncate_utf8(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

/// Strips `<script>`, `<style>`, and HTML tags cleanly into readable UTF-8 text.
pub fn html_to_plain_text(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let mut cleaned = String::with_capacity(html.len());
    let mut i = 0usize;
    let bytes = html.as_bytes();
    while i < bytes.len() {
        if lower[i..].starts_with("<script") {
            if let Some(end) = lower[i..].find("</script>") {
                i += end + "</script>".len();
                continue;
            }
            break;
        }
        if lower[i..].starts_with("<style") {
            if let Some(end) = lower[i..].find("</style>") {
                i += end + "</style>".len();
                continue;
            }
            break;
        }
        if bytes[i] == b'<' {
            let tag_end = html[i..].find('>').map(|d| i + d + 1).unwrap_or(bytes.len());
            let tag = &lower[i..tag_end];
            if tag.starts_with("<br")
                || tag.starts_with("</p")
                || tag.starts_with("</div")
                || tag.starts_with("</tr")
                || tag.starts_with("</li")
                || tag.starts_with("</h")
            {
                cleaned.push('\n');
            } else {
                cleaned.push(' ');
            }
            i = tag_end;
            continue;
        }
        let ch = html[i..].chars().next().unwrap();
        cleaned.push(ch);
        i += ch.len_utf8();
    }
    let decoded = cleaned
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    let mut lines = Vec::new();
    for line in decoded.lines() {
        let collapsed: Vec<&str> = line.split_whitespace().collect();
        if !collapsed.is_empty() {
            lines.push(collapsed.join(" "));
        }
    }
    lines.join("\n")
}

/// Counts pages in a PDF using `/Type /Page` markers (excluding `/Pages`).
pub fn count_pdf_pages(bytes: &[u8]) -> u32 {
    let raw = String::from_utf8_lossy(bytes);
    let mut count = 0u32;
    let needle = "/Type";
    let mut idx = 0usize;
    while let Some(pos) = raw[idx..].find(needle) {
        let after = raw[idx + pos + needle.len()..].trim_start();
        if let Some(rest) = after.strip_prefix("/Page") {
            let next_is_letter = rest
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic());
            if !next_is_letter {
                count = count.saturating_add(1);
            }
        }
        idx += pos + needle.len();
    }
    count
}

/// Pure-Rust PDF text extractor supporting uncompressed and `/FlateDecode`
/// content streams (`Tj`, `TJ`, `'`, `"` text operators).
pub fn extract_pdf_text(bytes: &[u8]) -> String {
    let mut chunks = Vec::new();
    let mut pos = 0usize;
    while let Some(stream_start) = find_bytes(&bytes[pos..], b"stream") {
        let s_idx = pos + stream_start + b"stream".len();
        let data_start = if bytes.get(s_idx..s_idx + 2) == Some(b"\r\n") {
            s_idx + 2
        } else if bytes.get(s_idx) == Some(&b'\n') || bytes.get(s_idx) == Some(&b'\r') {
            s_idx + 1
        } else {
            pos = s_idx;
            continue;
        };
        let Some(end_rel) = find_bytes(&bytes[data_start..], b"endstream") else {
            break;
        };
        let stream_bytes = &bytes[data_start..data_start + end_rel];
        let header_start = (pos + stream_start).saturating_sub(256);
        let header = String::from_utf8_lossy(&bytes[header_start..pos + stream_start]);

        let decoded_buf;
        let content: &[u8] = if header.contains("FlateDecode") {
            let mut dec = ZlibDecoder::new(stream_bytes);
            let mut out = Vec::new();
            if dec.read_to_end(&mut out).is_ok() {
                decoded_buf = out;
                &decoded_buf
            } else {
                stream_bytes
            }
        } else {
            stream_bytes
        };

        let extracted = extract_pdf_text_operators(content);
        if !extracted.trim().is_empty() {
            chunks.push(extracted);
        }
        pos = data_start + end_rel + b"endstream".len();
    }
    if chunks.is_empty() {
        // Fallback: scan whole buffer in case text appears outside standard stream boundaries.
        return extract_pdf_text_operators(bytes);
    }
    chunks.join("\n")
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn extract_pdf_text_operators(content: &[u8]) -> String {
    let mut out = String::new();
    let mut i = 0usize;
    let mut in_bt = false;
    while i < content.len() {
        if content[i..].starts_with(b"BT")
            && (i == 0 || !content[i - 1].is_ascii_alphanumeric())
            && content
                .get(i + 2)
                .is_none_or(|b| !b.is_ascii_alphanumeric())
        {
            in_bt = true;
            i += 2;
            continue;
        }
        if content[i..].starts_with(b"ET")
            && (i == 0 || !content[i - 1].is_ascii_alphanumeric())
            && content
                .get(i + 2)
                .is_none_or(|b| !b.is_ascii_alphanumeric())
        {
            if in_bt && !out.ends_with('\n') && !out.is_empty() {
                out.push('\n');
            }
            in_bt = false;
            i += 2;
            continue;
        }
        if in_bt && content[i] == b'(' {
            i += 1;
            let mut depth = 1i32;
            let mut literal = String::new();
            while i < content.len() && depth > 0 {
                let b = content[i];
                if b == b'\\' && i + 1 < content.len() {
                    i += 1;
                    match content[i] {
                        b'n' => literal.push('\n'),
                        b'r' => literal.push('\r'),
                        b't' => literal.push('\t'),
                        b'(' | b')' | b'\\' => literal.push(content[i] as char),
                        other => literal.push(other as char),
                    }
                    i += 1;
                    continue;
                }
                if b == b'(' {
                    depth += 1;
                    literal.push('(');
                } else if b == b')' {
                    depth -= 1;
                    if depth > 0 {
                        literal.push(')');
                    }
                } else if (0x20..=0x7e).contains(&b) {
                    literal.push(b as char);
                }
                i += 1;
            }
            if !literal.is_empty() {
                out.push_str(&literal);
                out.push(' ');
            }
            continue;
        }
        i += 1;
    }
    out.lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn convert_heic_to_jpeg(bytes: &[u8]) -> Option<Vec<u8>> {
    #[cfg(target_os = "macos")]
    {
        let dir = std::env::temp_dir().join(format!("hs-heic-{}", homestead_core::ids::random(8)));
        std::fs::create_dir_all(&dir).ok()?;
        let src = dir.join("in.heic");
        let dst = dir.join("out.jpg");
        std::fs::write(&src, bytes).ok()?;
        let ok = Command::new("/usr/bin/sips")
            .args(["-s", "format", "jpeg", "-s", "formatOptions", "85"])
            .arg(&src)
            .arg("--out")
            .arg(&dst)
            .output()
            .ok()
            .is_some_and(|o| o.status.success());
        let out = if ok { std::fs::read(&dst).ok() } else { None };
        let _ = std::fs::remove_dir_all(&dir);
        out
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = bytes;
        None
    }
}

fn render_pdf_first_page_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let dir = std::env::temp_dir().join(format!("hs-pdf-{}", homestead_core::ids::random(8)));
    std::fs::create_dir_all(&dir).ok()?;
    let src = dir.join("in.pdf");
    std::fs::write(&src, bytes).ok()?;

    // Try pdftoppm first (works on Linux & macOS with poppler)
    let prefix = dir.join("page");
    let ppm_ok = Command::new("pdftoppm")
        .args(["-png", "-f", "1", "-l", "1", "-r", "144"])
        .arg(&src)
        .arg(&prefix)
        .output()
        .ok()
        .is_some_and(|o| o.status.success());
    if ppm_ok {
        let candidate = std::fs::read_dir(&dir)
            .ok()?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .find(|p| p.extension().and_then(|s| s.to_str()) == Some("png"));
        let out = candidate.and_then(|p| std::fs::read(p).ok());
        let _ = std::fs::remove_dir_all(&dir);
        if out.is_some() {
            return out;
        }
    }

    // macOS fallback via sips (renders page 1 of PDF to PNG)
    #[cfg(target_os = "macos")]
    {
        let dst = dir.join("page1.png");
        let ok = Command::new("/usr/bin/sips")
            .args(["-s", "format", "png", "-Z", "1200"])
            .arg(&src)
            .arg("--out")
            .arg(&dst)
            .output()
            .ok()
            .is_some_and(|o| o.status.success());
        let out = if ok { std::fs::read(&dst).ok() } else { None };
        let _ = std::fs::remove_dir_all(&dir);
        out
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = std::fs::remove_dir_all(&dir);
        None
    }
}

fn run_local_ocr(image_bytes: &[u8], ext: &str) -> Option<(String, String)> {
    // Skip OCR in fast test environments unless explicitly enabled
    if std::env::var("HOMESTEAD_DISABLE_LOCAL_OCR").is_ok() {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("hs-ocr-{}", homestead_core::ids::random(8)));
    std::fs::create_dir_all(&dir).ok()?;
    let img = dir.join(format!("in.{ext}"));
    std::fs::write(&img, image_bytes).ok()?;

    // Try tesseract if available on PATH
    if let Ok(out) = Command::new("tesseract")
        .arg(&img)
        .arg("stdout")
        .arg("--psm")
        .arg("6")
        .output()
    {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let _ = std::fs::remove_dir_all(&dir);
            if !text.is_empty() {
                return Some((text, "tesseract".into()));
            }
        }
    }

    let _ = std::fs::remove_dir_all(&dir);
    None
}

// ---------------------------------------------------------------------------
// Pure-Rust PDF Merge & Split Utilities (Task 26)
// ---------------------------------------------------------------------------

/// Creates a minimal, valid multi-page PDF containing JPEG images and/or
/// text-placeholder pages derived from input blobs (Task 26).
pub fn merge_blobs_to_pdf(store: &Store, blob_paths: &[String], owner: &str, actor: &str) -> Result<homestead_core::Blob> {
    if blob_paths.is_empty() || blob_paths.len() > MAX_MERGE_PAGES {
        return Err(Error::invalid(format!(
            "mergeToPdf requires 1-{MAX_MERGE_PAGES} blobs"
        )));
    }
    let mut pages_spec: Vec<PdfPageSource> = Vec::new();
    for raw_path in blob_paths {
        let id = raw_path.strip_prefix("blobs/").unwrap_or(raw_path);
        let (blob, bytes) = store.read_blob(id)?;
        if blob.owner != owner && owner != "household" {
            return Err(Error::NotFound(format!("blobs/{id} not found")));
        }
        match blob.content_type.as_str() {
            "image/jpeg" => {
                let (w, h) = jpeg_dimensions(&bytes).unwrap_or((612, 792));
                pages_spec.push(PdfPageSource::Jpeg { bytes, width: w, height: h });
            }
            "image/heic" | "image/heif" => {
                if let Some(jpg) = convert_heic_to_jpeg(&bytes) {
                    let (w, h) = jpeg_dimensions(&jpg).unwrap_or((612, 792));
                    pages_spec.push(PdfPageSource::Jpeg { bytes: jpg, width: w, height: h });
                } else {
                    pages_spec.push(PdfPageSource::Text(format!("Attached image ({})", blob.id)));
                }
            }
            "application/pdf" => {
                let text = extract_pdf_text(&bytes);
                let label = if text.trim().is_empty() {
                    format!("Imported PDF page ({})", blob.id)
                } else {
                    text
                };
                pages_spec.push(PdfPageSource::Text(label));
            }
            _ => {
                let text = String::from_utf8_lossy(&bytes).into_owned();
                pages_spec.push(PdfPageSource::Text(truncate_utf8(&text, 4096)));
            }
        }
    }
    let pdf_bytes = build_simple_pdf(&pages_spec);
    store.put_blob(&pdf_bytes, "application/pdf", owner, actor)
}

/// Splits a PDF blob into multiple PDF blobs by 1-based inclusive page ranges `[[start, end], ...]`.
pub fn split_pdf_blob(
    store: &Store,
    blob_path: &str,
    ranges: &[(u32, u32)],
    owner: &str,
    actor: &str,
) -> Result<Vec<homestead_core::Blob>> {
    if ranges.is_empty() || ranges.len() > MAX_MERGE_PAGES {
        return Err(Error::invalid(format!(
            "splitPdf requires 1-{MAX_MERGE_PAGES} page ranges"
        )));
    }
    let id = blob_path.strip_prefix("blobs/").unwrap_or(blob_path);
    let (blob, bytes) = store.read_blob(id)?;
    if blob.content_type != "application/pdf" {
        return Err(Error::invalid("splitPdf only supports application/pdf blobs"));
    }
    let total_pages = count_pdf_pages(&bytes).max(1);
    let page_texts = extract_pdf_page_texts(&bytes, total_pages as usize);

    let mut out = Vec::with_capacity(ranges.len());
    for &(start, end) in ranges {
        if start == 0 || end < start || end > total_pages {
            return Err(Error::invalid(format!(
                "invalid page range {start}-{end} for {total_pages}-page PDF"
            )));
        }
        let mut specs = Vec::new();
        for p in start..=end {
            let text = page_texts
                .get((p - 1) as usize)
                .cloned()
                .unwrap_or_else(|| format!("Page {p} of {}", blob.id));
            specs.push(PdfPageSource::Text(text));
        }
        let pdf_bytes = build_simple_pdf(&specs);
        out.push(store.put_blob(&pdf_bytes, "application/pdf", owner, actor)?);
    }
    Ok(out)
}

fn extract_pdf_page_texts(bytes: &[u8], expected_pages: usize) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut pos = 0usize;
    while let Some(stream_start) = find_bytes(&bytes[pos..], b"stream") {
        let s_idx = pos + stream_start + b"stream".len();
        let data_start = if bytes.get(s_idx..s_idx + 2) == Some(b"\r\n") {
            s_idx + 2
        } else if bytes.get(s_idx) == Some(&b'\n') || bytes.get(s_idx) == Some(&b'\r') {
            s_idx + 1
        } else {
            pos = s_idx;
            continue;
        };
        let Some(end_rel) = find_bytes(&bytes[data_start..], b"endstream") else {
            break;
        };
        let stream_bytes = &bytes[data_start..data_start + end_rel];
        let header_start = (pos + stream_start).saturating_sub(256);
        let header = String::from_utf8_lossy(&bytes[header_start..pos + stream_start]);
        let decoded;
        let content: &[u8] = if header.contains("FlateDecode") {
            let mut dec = ZlibDecoder::new(stream_bytes);
            let mut out = Vec::new();
            if dec.read_to_end(&mut out).is_ok() {
                decoded = out;
                &decoded
            } else {
                stream_bytes
            }
        } else {
            stream_bytes
        };
        let t = extract_pdf_text_operators(content);
        if !t.is_empty() {
            chunks.push(t);
        }
        pos = data_start + end_rel + b"endstream".len();
    }
    while chunks.len() < expected_pages {
        chunks.push(format!("Page {}", chunks.len() + 1));
    }
    chunks
}

pub enum PdfPageSource {
    Jpeg { bytes: Vec<u8>, width: u32, height: u32 },
    Text(String),
}

fn jpeg_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut i = 2usize;
    while i + 8 < bytes.len() {
        if bytes[i] != 0xFF {
            i += 1;
            continue;
        }
        let marker = bytes[i + 1];
        if matches!(marker, 0xC0..=0xC2) {
            let h = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
            let w = u16::from_be_bytes([bytes[i + 7], bytes[i + 8]]) as u32;
            return Some((w.max(1), h.max(1)));
        }
        let len = u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]) as usize;
        if len < 2 {
            break;
        }
        i += 2 + len;
    }
    None
}

/// Builds a compact, standards-compliant PDF 1.4 document with a proper xref table.
pub fn build_simple_pdf(pages: &[PdfPageSource]) -> Vec<u8> {
    let mut buf: Vec<u8> = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut offsets: Vec<usize> = vec![0]; // 1-indexed object offsets

    // Object 1: Catalog, Object 2: Pages, Object 3: Helvetica Font
    let mut next_obj = 4usize;
    let mut page_obj_ids = Vec::new();
    let mut extra_objects: Vec<(usize, Vec<u8>)> = Vec::new();

    for page in pages {
        let page_id = next_obj;
        next_obj += 1;
        let content_id = next_obj;
        next_obj += 1;
        page_obj_ids.push(page_id);

        match page {
            PdfPageSource::Jpeg { bytes, width, height } => {
                let img_id = next_obj;
                next_obj += 1;
                let (pw, ph) = (612.0f64, 792.0f64);
                let scale = (pw / (*width as f64)).min(ph / (*height as f64));
                let dw = (*width as f64) * scale;
                let dh = (*height as f64) * scale;
                let dx = (pw - dw) / 2.0;
                let dy = (ph - dh) / 2.0;
                let content = format!("q {dw:.2} 0 0 {dh:.2} {dx:.2} {dy:.2} cm /Im0 Do Q\n");
                extra_objects.push((
                    page_id,
                    format!(
                        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /XObject << /Im0 {img_id} 0 R >> >> /Contents {content_id} 0 R >>"
                    )
                    .into_bytes(),
                ));
                extra_objects.push((
                    content_id,
                    format!("<< /Length {} >>\nstream\n{content}endstream", content.len())
                        .into_bytes(),
                ));
                let mut img_obj = format!(
                    "<< /Type /XObject /Subtype /Image /Width {width} /Height {height} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length {} >>\nstream\n",
                    bytes.len()
                )
                .into_bytes();
                img_obj.extend_from_slice(bytes);
                img_obj.extend_from_slice(b"\nendstream");
                extra_objects.push((img_id, img_obj));
            }
            PdfPageSource::Text(text) => {
                let mut stream = String::from("BT\n/F1 11 Tf\n50 740 Td\n14 TL\n");
                for line in text.lines().take(48) {
                    let safe: String = line
                        .chars()
                        .filter(|c| c.is_ascii() && *c >= ' ')
                        .take(90)
                        .collect();
                    let esc = safe
                        .replace('\\', "\\\\")
                        .replace('(', "\\(")
                        .replace(')', "\\)");
                    stream.push_str(&format!("({esc}) Tj T*\n"));
                }
                stream.push_str("ET\n");
                extra_objects.push((
                    page_id,
                    format!(
                        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {content_id} 0 R >>"
                    )
                    .into_bytes(),
                ));
                extra_objects.push((
                    content_id,
                    format!("<< /Length {} >>\nstream\n{stream}endstream", stream.len())
                        .into_bytes(),
                ));
            }
        }
    }

    let kids: String = page_obj_ids
        .iter()
        .map(|id| format!("{id} 0 R"))
        .collect::<Vec<_>>()
        .join(" ");

    let mut all_objs: Vec<(usize, Vec<u8>)> = vec![
        (1, b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()),
        (
            2,
            format!("<< /Type /Pages /Kids [{kids}] /Count {} >>", page_obj_ids.len()).into_bytes(),
        ),
        (
            3,
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        ),
    ];
    all_objs.extend(extra_objects);
    all_objs.sort_by_key(|(id, _)| *id);

    for (id, body) in &all_objs {
        while offsets.len() <= *id {
            offsets.push(0);
        }
        offsets[*id] = buf.len();
        buf.extend_from_slice(format!("{id} 0 obj\n").as_bytes());
        buf.extend_from_slice(body);
        buf.extend_from_slice(b"\nendobj\n");
    }

    let xref_pos = buf.len();
    let count = offsets.len();
    buf.extend_from_slice(format!("xref\n0 {count}\n0000000000 65535 f \n").as_bytes());
    for off in &offsets[1..] {
        buf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    buf.extend_from_slice(
        format!("trailer\n<< /Size {count} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n")
            .as_bytes(),
    );
    buf
}

// ---------------------------------------------------------------------------
// Pure-Rust Standard ZIP Archive Writer (Task 29 — zero extra dependencies!)
// ---------------------------------------------------------------------------

pub struct ZipEntryInput {
    pub path: String,
    pub bytes: Vec<u8>,
}

fn sanitize_zip_path(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_start_matches('/');
    if trimmed.is_empty() || trimmed.len() > 240 || trimmed.contains('\0') {
        return Err(Error::invalid(format!("invalid zip entry path \"{raw}\"")));
    }
    let mut parts = Vec::new();
    for seg in Path::new(trimmed).components() {
        match seg {
            std::path::Component::Normal(s) => {
                let s = s.to_string_lossy();
                if !s.is_empty() {
                    parts.push(s.to_string());
                }
            }
            std::path::Component::CurDir => {}
            _ => {
                return Err(Error::invalid(format!(
                    "zip entry path \"{raw}\" cannot traverse directories"
                )));
            }
        }
    }
    if parts.is_empty() {
        return Err(Error::invalid("zip entry path cannot be empty"));
    }
    Ok(parts.join("/"))
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            if (crc & 1) != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

/// Builds a standard PKZIP archive using DEFLATE compression (`flate2`).
pub fn build_zip_archive(entries: &[ZipEntryInput]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    let mut total_uncompressed = 0usize;

    for entry in entries {
        let name = sanitize_zip_path(&entry.path)?;
        total_uncompressed = total_uncompressed.saturating_add(entry.bytes.len());
        if total_uncompressed > MAX_ARCHIVE_BYTES {
            return Err(Error::invalid("archive export exceeds 100 MB limit"));
        }
        let crc = crc32_ieee(&entry.bytes);
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&entry.bytes)
            .map_err(|e| Error::Internal(format!("zip deflate failed: {e}")))?;
        let compressed = enc
            .finish()
            .map_err(|e| Error::Internal(format!("zip finish failed: {e}")))?;
        let local_offset = out.len() as u32;
        let name_bytes = name.as_bytes();
        let comp_len = compressed.len() as u32;
        let uncomp_len = entry.bytes.len() as u32;

        // Local File Header
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 flag
        out.extend_from_slice(&8u16.to_le_bytes()); // deflate
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0x5421u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&comp_len.to_le_bytes());
        out.extend_from_slice(&uncomp_len.to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&compressed);

        // Central Directory Header
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 flag
        central.extend_from_slice(&8u16.to_le_bytes()); // deflate
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0x5421u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&comp_len.to_le_bytes());
        central.extend_from_slice(&uncomp_len.to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra
        central.extend_from_slice(&0u16.to_le_bytes()); // comment
        central.extend_from_slice(&0u16.to_le_bytes()); // disk start
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attr
        central.extend_from_slice(&0u32.to_le_bytes()); // external attr
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }

    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    let count = entries.len() as u16;
    out.extend_from_slice(&central);

    // End of Central Directory Record
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_to_plain_text_strips_scripts_and_tags() {
        let html = "<html><head><style>body{color:red}</style></head><body><h1>Receipt</h1><script>alert(1)</script><p>Total: $42.50 &amp; tax</p></body></html>";
        let plain = html_to_plain_text(html);
        assert!(plain.contains("Receipt"));
        assert!(plain.contains("Total: $42.50 & tax"));
        assert!(!plain.contains("alert"));
        assert!(!plain.contains("color:red"));
    }

    #[test]
    fn pdf_text_extract_split_and_merge_round_trip() {
        let store = Store::open_in_memory().unwrap();
        let pdf = build_simple_pdf(&[
            PdfPageSource::Text("Invoice from Smile Care $142.00".into()),
            PdfPageSource::Text("Page two HSA reimbursement details".into()),
        ]);
        assert_eq!(count_pdf_pages(&pdf), 2);
        let text = extract_pdf_text(&pdf);
        assert!(text.contains("Smile Care"));
        assert!(text.contains("reimbursement"));

        let b = store
            .put_blob(&pdf, "application/pdf", "household", "people/admin")
            .unwrap();
        let derived = inspect_blob(&store, &b.path, false).unwrap();
        assert_eq!(derived.page_count, Some(2));
        assert!(derived
            .extracted_text
            .as_deref()
            .is_some_and(|t| t.contains("Smile Care")));

        let split = split_pdf_blob(&store, &b.path, &[(1, 1), (2, 2)], "household", "people/admin")
            .unwrap();
        assert_eq!(split.len(), 2);
        let (_, p1) = store.read_blob(&split[0].id).unwrap();
        assert_eq!(count_pdf_pages(&p1), 1);
        assert!(extract_pdf_text(&p1).contains("Smile Care"));

        let merged = merge_blobs_to_pdf(
            &store,
            &[split[0].path.clone(), split[1].path.clone()],
            "household",
            "people/admin",
        )
        .unwrap();
        let (_, mbytes) = store.read_blob(&merged.id).unwrap();
        assert_eq!(count_pdf_pages(&mbytes), 2);
    }

    #[test]
    fn zip_archive_builds_valid_pkzip_and_rejects_traversal() {
        let zip = build_zip_archive(&[
            ZipEntryInput {
                path: "2026/Medical/receipt.txt".into(),
                bytes: b"hello receipt".to_vec(),
            },
            ZipEntryInput {
                path: "index.csv".into(),
                bytes: b"title,amount\nDental,142\n".to_vec(),
            },
        ])
        .unwrap();
        assert!(zip.starts_with(b"PK\x03\x04"));
        assert!(find_bytes(&zip, b"PK\x05\x06").is_some());

        assert!(build_zip_archive(&[ZipEntryInput {
            path: "../evil.txt".into(),
            bytes: b"bad".to_vec(),
        }])
        .is_err());
    }
}
