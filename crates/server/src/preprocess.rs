//! Hub-side blob preprocessing, local OCR dispatch, and PDF text/page inspection.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use flate2::read::ZlibDecoder;
use homestead_core::{BlobDerived, Result, Store};

const MAX_EXTRACTED_TEXT: usize = 512 * 1024;
/// Maximum decompressed size of a single PDF `/FlateDecode` stream (prevents zlib bombs).
const MAX_PDF_STREAM_DECOMPRESSED: u64 = 8 * 1024 * 1024;
/// Maximum cumulative decompressed bytes across all streams in one PDF.
const MAX_PDF_TOTAL_DECOMPRESSED: usize = 24 * 1024 * 1024;
/// Maximum number of PDF streams inspected per file.
const MAX_PDF_STREAMS: usize = 512;
/// Hard wall-clock timeout for external preprocessing helpers (`sips`, `pdftoppm`, `tesseract`).
const SUBPROCESS_TIMEOUT: Duration = Duration::from_secs(15);
/// Maximum stdout bytes captured from a preprocessing helper.
const MAX_SUBPROCESS_STDOUT: u64 = 2 * 1024 * 1024;

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Option<Self> {
        let path = std::env::temp_dir().join(format!("{prefix}-{}", homestead_core::ids::random(12)));
        std::fs::create_dir_all(&path).ok()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700));
        }
        Some(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

fn run_command_with_timeout(cmd: &mut Command, timeout: Duration) -> Option<(bool, Vec<u8>)> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().ok()?;
    let stdout_handle = child.stdout.take().map(|out| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = out.take(MAX_SUBPROCESS_STDOUT).read_to_end(&mut buf);
            buf
        })
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let stdout = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    status.map(|st| (st.success(), stdout))
}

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
/// content streams (`Tj`, `TJ`, `'`, `"` text operators) with strict
/// decompression caps to defend against `/FlateDecode` zlib bombs.
pub fn extract_pdf_text(bytes: &[u8]) -> String {
    let mut chunks = Vec::new();
    let mut pos = 0usize;
    let mut streams_seen = 0usize;
    let mut total_decompressed = 0usize;
    while streams_seen < MAX_PDF_STREAMS {
        let Some(stream_start) = find_bytes(&bytes[pos..], b"stream") else {
            break;
        };
        streams_seen += 1;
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
            let remaining = MAX_PDF_TOTAL_DECOMPRESSED.saturating_sub(total_decompressed);
            if remaining == 0 {
                break;
            }
            let cap = (remaining as u64).min(MAX_PDF_STREAM_DECOMPRESSED);
            let mut dec = ZlibDecoder::new(stream_bytes).take(cap.saturating_add(1));
            let mut out = Vec::new();
            match dec.read_to_end(&mut out) {
                Ok(_) if (out.len() as u64) <= cap => {
                    total_decompressed = total_decompressed.saturating_add(out.len());
                    decoded_buf = out;
                    &decoded_buf
                }
                // Oversized (zlib bomb) or corrupt stream: skip safely without OOM.
                _ => &[],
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
        let dir = TempDirGuard::new("hs-heic")?;
        let src = dir.path().join("in.heic");
        let dst = dir.path().join("out.jpg");
        std::fs::write(&src, bytes).ok()?;
        let mut cmd = Command::new("/usr/bin/sips");
        cmd.args(["-s", "format", "jpeg", "-s", "formatOptions", "85"])
            .arg(&src)
            .arg("--out")
            .arg(&dst);
        let ok = run_command_with_timeout(&mut cmd, SUBPROCESS_TIMEOUT)
            .is_some_and(|(success, _)| success);
        if ok {
            std::fs::read(&dst).ok()
        } else {
            None
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = bytes;
        None
    }
}

fn render_pdf_first_page_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let dir = TempDirGuard::new("hs-pdf")?;
    let src = dir.path().join("in.pdf");
    std::fs::write(&src, bytes).ok()?;

    // Try pdftoppm first (works on Linux & macOS with poppler)
    let prefix = dir.path().join("page");
    let mut ppm = Command::new("pdftoppm");
    ppm.args(["-png", "-f", "1", "-l", "1", "-r", "144"])
        .arg(&src)
        .arg(&prefix);
    let ppm_ok = run_command_with_timeout(&mut ppm, SUBPROCESS_TIMEOUT)
        .is_some_and(|(success, _)| success);
    if ppm_ok {
        let candidate = std::fs::read_dir(dir.path())
            .ok()?
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .find(|p| p.extension().and_then(|s| s.to_str()) == Some("png"));
        if let Some(out) = candidate.and_then(|p| std::fs::read(p).ok()) {
            return Some(out);
        }
    }

    // macOS fallback via sips (renders page 1 of PDF to PNG)
    #[cfg(target_os = "macos")]
    {
        let dst = dir.path().join("page1.png");
        let mut sips = Command::new("/usr/bin/sips");
        sips.args(["-s", "format", "png", "-Z", "1200"])
            .arg(&src)
            .arg("--out")
            .arg(&dst);
        let ok = run_command_with_timeout(&mut sips, SUBPROCESS_TIMEOUT)
            .is_some_and(|(success, _)| success);
        if ok {
            std::fs::read(&dst).ok()
        } else {
            None
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

fn run_local_ocr(image_bytes: &[u8], ext: &str) -> Option<(String, String)> {
    // Skip OCR in fast test environments unless explicitly enabled
    if std::env::var("HOMESTEAD_DISABLE_LOCAL_OCR").is_ok() {
        return None;
    }
    let dir = TempDirGuard::new("hs-ocr")?;
    let img = dir.path().join(format!("in.{ext}"));
    std::fs::write(&img, image_bytes).ok()?;

    // Try tesseract if available on PATH
    let mut cmd = Command::new("tesseract");
    cmd.arg(&img).arg("stdout").arg("--psm").arg("6");
    if let Some((true, stdout)) = run_command_with_timeout(&mut cmd, SUBPROCESS_TIMEOUT) {
        let text = String::from_utf8_lossy(&stdout).trim().to_string();
        if !text.is_empty() {
            return Some((text, "tesseract".into()));
        }
    }

    None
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
    fn inspect_blob_extracts_pdf_text_and_page_count() {
        let store = Store::open_in_memory().unwrap();
        let pdf = b"%PDF-1.4\n\
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
2 0 obj << /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >> endobj\n\
3 0 obj << /Type /Page /Parent 2 0 R /Contents 5 0 R >> endobj\n\
4 0 obj << /Type /Page /Parent 2 0 R /Contents 6 0 R >> endobj\n\
5 0 obj << /Length 42 >>\nstream\nBT (Invoice from Smile Care $142.00) Tj ET\nendstream\nendobj\n\
6 0 obj << /Length 45 >>\nstream\nBT (Page two HSA reimbursement details) Tj ET\nendstream\nendobj\n\
%%EOF\n";
        assert_eq!(count_pdf_pages(pdf), 2);
        let text = extract_pdf_text(pdf);
        assert!(text.contains("Smile Care"));
        assert!(text.contains("reimbursement"));

        let b = store
            .put_blob(pdf, "application/pdf", "household", "people/admin")
            .unwrap();
        let derived = inspect_blob(&store, &b.path, false).unwrap();
        assert_eq!(derived.page_count, Some(2));
        assert!(derived
            .extracted_text
            .as_deref()
            .is_some_and(|t| t.contains("Smile Care")));
    }

    #[test]
    fn extract_pdf_text_safely_skips_flate_zlib_bomb() {
        use flate2::write::ZlibEncoder;
        use flate2::Compression;
        use std::io::Write;

        // 10 MiB of zeros compresses to ~10 KiB, exceeding MAX_PDF_STREAM_DECOMPRESSED (8 MiB).
        let huge = vec![b'A'; 10 * 1024 * 1024];
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::best());
        enc.write_all(&huge).unwrap();
        let compressed = enc.finish().unwrap();
        assert!(compressed.len() < 32 * 1024);

        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n1 0 obj << /Filter /FlateDecode >>\nstream\n");
        pdf.extend_from_slice(&compressed);
        pdf.extend_from_slice(b"\nendstream\nendobj\n");
        pdf.extend_from_slice(b"2 0 obj << /Length 26 >>\nstream\nBT (Safe Page Text) Tj ET\nendstream\nendobj\n%%EOF\n");

        let text = extract_pdf_text(&pdf);
        assert!(text.contains("Safe Page Text"), "got: {text}");
        assert!(!text.contains("AAAA"));
    }
}
