use crate::{detect::Masker, MaskError, Result, MAX_INPUT, MAX_OUTPUT, MAX_TEXT};
use image::codecs::{png::PngDecoder, webp::WebPDecoder};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use std::io::Cursor;
use std::time::{Duration, Instant};

const MAX_PAGES: usize = 32;
const MAX_IMAGE_SIDE: u32 = 8_192;
const MAX_IMAGE_PIXELS: u64 = 13_000_000;
const PDF_RENDER_SIDE: usize = 2_400;
const MAX_RENDER_BYTES: usize = (PDF_RENDER_SIDE + 1).pow(2) + 64;
const MAX_DECODE_BYTES: u64 = 128 * 1024 * 1024;
pub(crate) const DOCUMENT_TIMEOUT: Duration = Duration::from_secs(120);
#[cfg(unix)]
const TOOL_TIMEOUT: Duration = Duration::from_secs(20);
const INVALID_IMAGE: MaskError = MaskError("invalid or unsupported image");
const MULTIPLE_IMAGES: MaskError = MaskError("multiple image frames are not supported");
#[cfg(unix)]
const TOOL_FAILED: MaskError = MaskError("visual extraction tool failed");
const TOOL_LIMIT: MaskError = MaskError("visual extraction output exceeds size limit");
#[cfg(unix)]
const TIMED_OUT: MaskError = MaskError("visual extraction timed out");

pub(crate) fn extract_visual(
    masker: &mut Masker,
    data: &[u8],
    fmt: &str,
    ocr_all: bool,
    lang: &str,
) -> Result<String> {
    if data.is_empty() || data.len() > MAX_INPUT {
        return Err(MaskError("invalid visual input size"));
    }
    if !valid_language(lang) {
        return Err(MaskError("invalid OCR language"));
    }

    let deadline = Instant::now() + DOCUMENT_TIMEOUT;
    if fmt == "pdf" {
        return extract_pdf(masker, data, ocr_all, lang, deadline);
    }

    let raster = image_raster(data, raster_format(fmt)?)?;
    masker.mask(&ocr(&raster, lang, deadline)?)
}

pub(crate) fn raster_format(fmt: &str) -> Result<ImageFormat> {
    Ok(match fmt {
        "png" => ImageFormat::Png,
        "jpg" | "jpeg" => ImageFormat::Jpeg,
        "tif" | "tiff" => ImageFormat::Tiff,
        "webp" => ImageFormat::WebP,
        "bmp" => ImageFormat::Bmp,
        _ => return Err(MaskError("unsupported visual format")),
    })
}

pub(crate) fn valid_language(lang: &str) -> bool {
    lang.len() <= 64
        && lang.split('+').all(|part| {
            let mut bytes = part.bytes();
            bytes.next().is_some_and(|byte| byte.is_ascii_alphabetic())
                && bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        })
}

fn extract_pdf(
    masker: &mut Masker,
    data: &[u8],
    ocr_all: bool,
    lang: &str,
    deadline: Instant,
) -> Result<String> {
    if !data.starts_with(b"%PDF-") {
        return Err(MaskError("invalid PDF header"));
    }

    let info = run_tool(
        "pdfinfo",
        &["-enc", "UTF-8", "-"],
        data,
        64 * 1024,
        deadline,
    )?;
    let pages = pdf_page_count(&info)?;
    let layout = cropped_layout(data, deadline)?;
    let native = pdf_text_pages(&layout, pages)?;
    let mut result = String::new();
    let mut pending = None;
    for (index, page) in native.iter().enumerate() {
        let recognized = if page.is_empty() || ocr_all {
            ocr_pdf_page(data, index + 1, lang, deadline)?
        } else {
            String::new()
        };
        let masked = merge_views(page, &recognized, masker, pending)?;
        // Capture a trailing label before replacing any other field in that row.
        pending = masker
            .ends_with_pending_field(page, pending)
            .or_else(|| masker.ends_with_pending_field(&recognized, pending));
        append_page(&mut result, &masked)?;
    }
    // Preserve context for a field label at the bottom of a page.
    masker.mask(&result)
}

// Match each view in its original order before deduplicating lines. A label
// missing from one view must still protect a value visible in both views.
fn merge_views(
    native: &str,
    ocr: &str,
    masker: &mut Masker,
    pending: crate::appi::Pending,
) -> Result<String> {
    use std::collections::{BTreeMap, VecDeque};
    if native.is_empty() {
        return masker.mask_with_pending(ocr, pending);
    }
    if ocr.is_empty() {
        return masker.mask_with_pending(native, pending);
    }
    let mut seen = BTreeMap::<&str, VecDeque<usize>>::new();
    let mut text = String::new();
    let mut merged = Vec::new();
    let mut values = BTreeMap::new();
    for (source, original) in [(native, true), (ocr, false)] {
        let spans = masker.spans_with_pending(source, pending)?;
        for &(start, end, kind) in &spans {
            if matches!(
                kind,
                "CUSTOM"
                    | "NAME"
                    | "ID"
                    | "ADDRESS"
                    | "DOB"
                    | crate::appi::SENSITIVE
                    | crate::appi::IDENTIFIER
            ) {
                let term = source[start..end].trim();
                if matches!(kind, crate::appi::SENSITIVE | crate::appi::IDENTIFIER) {
                    values.insert(term, kind);
                } else {
                    values.entry(term).or_insert("CUSTOM");
                }
            }
        }
        let mut pos = 0;
        for row in source.split_inclusive('\n') {
            let line = row.trim_end_matches('\n');
            let found = if original {
                None
            } else {
                seen.get_mut(line).and_then(VecDeque::pop_front)
            };
            let dest = if let Some(offset) = found {
                offset
            } else {
                if !text.is_empty() {
                    text.push('\n');
                }
                let offset = text.len();
                if offset + line.len() > MAX_TEXT {
                    return Err(TOOL_LIMIT);
                }
                text.push_str(line);
                if original {
                    seen.entry(line).or_default().push_back(offset);
                }
                offset
            };
            let first = spans.partition_point(|s| s.1 <= pos);
            for &(from, to, kind) in &spans[first..] {
                if from >= pos + line.len() {
                    break;
                }
                if !line.is_empty() {
                    merged.push((
                        dest + from.saturating_sub(pos),
                        dest + line.len().min(to - pos),
                        kind,
                    ));
                }
            }
            pos += row.len();
        }
    }
    // A native label may be followed by a value only present in the scan.
    merged.extend(masker.spans(&text)?);
    // A detected field may be present as a bare value in the other
    // representation, e.g. an OCR line that lost its heading.
    values.remove("");
    if !values.is_empty() {
        let terms = aho_corasick::AhoCorasick::new(values.keys()).map_err(|_| TOOL_LIMIT)?;
        for found in terms.find_overlapping_iter(&text) {
            // Match an independent value, not the suffix of another product
            // code or a single digit inside a date.
            let token = |c: char| c.is_ascii_alphanumeric() || c == '_';
            let value = &text[found.start()..found.end()];
            if (value.starts_with(token) && text[..found.start()].ends_with(token))
                || (value.ends_with(token) && text[found.end()..].starts_with(token))
            {
                continue;
            }
            if merged.len() >= 400_000 {
                return Err(TOOL_LIMIT);
            }
            merged.push((found.start(), found.end(), values[value]));
        }
    }
    masker.mask_ranges(&text, merged)
}

pub(crate) fn pdf_page_count(info: &[u8]) -> Result<usize> {
    let info = std::str::from_utf8(info).map_err(|_| MaskError("invalid PDF information"))?;
    let field = |key| {
        let mut values = info.lines().filter_map(|line| line.strip_prefix(key));
        let value = values.next()?.trim();
        values.next().is_none().then_some(value)
    };
    if field("Encrypted:") != Some("no") {
        return Err(MaskError("encrypted PDF or missing encryption status"));
    }
    field("Pages:")
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|pages| (1..=MAX_PAGES).contains(pages))
        .ok_or(MaskError("invalid PDF page count or page limit exceeded"))
}

pub(crate) fn cropped_layout(data: &[u8], deadline: Instant) -> Result<Vec<u8>> {
    // Poppler's plain text mode ignores -cropbox. Read only words from the
    // cropped layout, never the XHTML document header or PDF metadata.
    run_tool(
        "pdftotext",
        &["-bbox-layout", "-cropbox", "-enc", "UTF-8", "-", "-"],
        data,
        MAX_INPUT,
        deadline,
    )
}

pub(crate) fn parse_layout(layout: &[u8]) -> Result<roxmltree::Document<'_>> {
    const INVALID: MaskError = MaskError("invalid PDF text layout");
    let xml = std::str::from_utf8(layout).map_err(|_| INVALID)?;
    let doc = roxmltree::Document::parse_with_options(
        xml,
        roxmltree::ParsingOptions {
            allow_dtd: true,
            nodes_limit: 1_000_000,
            ..Default::default()
        },
    )
    .map_err(|_| INVALID)?;
    Ok(doc)
}

fn pdf_text_pages(layout: &[u8], pages: usize) -> Result<Vec<String>> {
    const INVALID: MaskError = MaskError("invalid PDF text layout");
    let doc = parse_layout(layout)?;
    let mut result = Vec::with_capacity(pages);
    for page in doc.descendants().filter(|n| n.has_tag_name("page")) {
        if result.len() == pages {
            return Err(INVALID);
        }
        let mut body = String::new();
        for line in page.descendants().filter(|n| n.has_tag_name("line")) {
            let mut sep = if body.is_empty() { "" } else { "\n" };
            for word in line.children().filter(|n| n.has_tag_name("word")) {
                let text = word.text().ok_or(INVALID)?;
                if body.len() + sep.len() + text.len() > MAX_TEXT {
                    return Err(TOOL_LIMIT);
                }
                body.push_str(sep);
                body.push_str(text);
                sep = " ";
            }
        }
        result.push(body);
    }
    if result.len() != pages {
        return Err(INVALID);
    }
    Ok(result)
}

fn ocr_pdf_page(data: &[u8], page: usize, lang: &str, deadline: Instant) -> Result<String> {
    let page = page.to_string();
    let side = PDF_RENDER_SIDE.to_string();
    let raster = run_tool(
        "pdftoppm",
        &[
            "-f",
            &page,
            "-l",
            &page,
            "-singlefile",
            "-cropbox",
            "-scale-to",
            &side,
            "-gray",
            "-",
        ],
        data,
        MAX_RENDER_BYTES,
        deadline,
    )?;
    ocr(&raster, lang, deadline)
}

fn ocr(raster: &[u8], lang: &str, deadline: Instant) -> Result<String> {
    if raster.is_empty() {
        return Err(MaskError("empty OCR image"));
    }
    check_languages(lang, deadline)?;
    let bytes = run_tool(
        "tesseract",
        &["stdin", "stdout", "-l", lang],
        raster,
        MAX_TEXT,
        deadline,
    )?;
    let mut text = String::from_utf8(bytes).map_err(|_| MaskError("invalid OCR text encoding"))?;
    text.truncate(text.trim_end().len());
    let start = text.len() - text.trim_start().len();
    text.drain(..start);
    if text.is_empty() {
        return Err(MaskError("no text found on visual page"));
    }
    Ok(text)
}

pub(crate) fn check_languages(lang: &str, deadline: Instant) -> Result<()> {
    // Tesseract can exit successfully after silently dropping one language.
    let langs = run_tool("tesseract", &["--list-langs"], &[], 64 * 1024, deadline)?;
    let available = String::from_utf8_lossy(&langs);
    if !lang
        .split('+')
        .all(|name| available.lines().any(|item| item.trim() == name))
    {
        return Err(MaskError("required OCR language is not installed"));
    }
    Ok(())
}

fn append_page(output: &mut String, page: &str) -> Result<()> {
    let separator = if output.is_empty() { "" } else { "\n\n" };
    if output.len() + separator.len() + page.len() > MAX_TEXT.min(MAX_OUTPUT) {
        return Err(TOOL_LIMIT);
    }
    output.push_str(separator);
    output.push_str(page);
    Ok(())
}

pub(crate) fn load_image(data: &[u8], format: ImageFormat) -> Result<DynamicImage> {
    if image::guess_format(data).ok() != Some(format) {
        return Err(INVALID_IMAGE);
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_SIDE);
    limits.max_image_height = Some(MAX_IMAGE_SIDE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);

    let source = Cursor::new(data);
    let image = match format {
        ImageFormat::Png => {
            let decoder = PngDecoder::with_limits(source, limits).map_err(|_| INVALID_IMAGE)?;
            if decoder.is_apng().map_err(|_| INVALID_IMAGE)? {
                return Err(MULTIPLE_IMAGES);
            }
            decode_image(decoder)?
        }
        ImageFormat::WebP => {
            let mut decoder = WebPDecoder::new(source).map_err(|_| INVALID_IMAGE)?;
            if decoder.has_animation() {
                return Err(MULTIPLE_IMAGES);
            }
            decoder.set_limits(limits).map_err(|_| INVALID_IMAGE)?;
            decode_image(decoder)?
        }
        _ => {
            if format == ImageFormat::Tiff {
                require_single_tiff_page(data)?;
            }
            let mut reader = ImageReader::with_format(source, format);
            reader.limits(limits);
            decode_image(reader.into_decoder().map_err(|_| INVALID_IMAGE)?)?
        }
    };

    Ok(image)
}

fn image_raster(data: &[u8], format: ImageFormat) -> Result<Vec<u8>> {
    let image = load_image(data, format)?;
    // Forward only pixels. Flatten transparency against white for OCR.
    let pixels = image.into_luma_alpha8();
    let header = format!("P5\n{} {}\n255\n", pixels.width(), pixels.height());
    let mut raster = Vec::with_capacity(header.len() + pixels.as_raw().len() / 2);
    raster.extend_from_slice(header.as_bytes());
    raster.extend(pixels.pixels().map(|pixel| {
        let [gray, alpha] = pixel.0.map(u16::from);
        ((gray * alpha + 255 * (255 - alpha) + 127) / 255) as u8
    }));
    Ok(raster)
}

fn decode_image(mut decoder: impl ImageDecoder) -> Result<DynamicImage> {
    let (width, height) = decoder.dimensions();
    if width == 0
        || height == 0
        || width > MAX_IMAGE_SIDE
        || height > MAX_IMAGE_SIDE
        || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS
    {
        return Err(MaskError("image dimensions exceed limit or are empty"));
    }
    if decoder.total_bytes() > MAX_DECODE_BYTES {
        return Err(MaskError("decoded image exceeds size limit"));
    }
    let orientation = decoder.orientation().map_err(|_| INVALID_IMAGE)?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(|_| INVALID_IMAGE)?;
    image.apply_orientation(orientation);
    Ok(image)
}

fn require_single_tiff_page(data: &[u8]) -> Result<()> {
    // The first classic TIFF directory ends in the offset of the next image.
    let little = data.starts_with(b"II");
    let u32_at = |offset: usize| {
        let bytes: [u8; 4] = data.get(offset..)?.get(..4)?.try_into().ok()?;
        Some(if little {
            u32::from_le_bytes(bytes)
        } else {
            u32::from_be_bytes(bytes)
        })
    };
    let directory = usize::try_from(u32_at(4).ok_or(INVALID_IMAGE)?).map_err(|_| INVALID_IMAGE)?;
    let count: [u8; 2] = data
        .get(directory..)
        .and_then(|bytes| bytes.get(..2))
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or(INVALID_IMAGE)?;
    let count = if little {
        u16::from_le_bytes(count)
    } else {
        u16::from_be_bytes(count)
    };
    let next = directory
        .checked_add(2 + usize::from(count) * 12)
        .and_then(u32_at)
        .ok_or(INVALID_IMAGE)?;
    if next != 0 {
        return Err(MULTIPLE_IMAGES);
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) fn run_tool(
    name: &str,
    args: &[&str],
    input: &[u8],
    limit: usize,
    deadline: Instant,
) -> Result<Vec<u8>> {
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    use std::process::{Command, Stdio};

    let deadline = deadline.min(Instant::now() + TOOL_TIMEOUT);
    if deadline <= Instant::now() {
        return Err(TIMED_OUT);
    }
    // Poppler can report a syntax error even when its exit status is zero.
    let check_diagnostics = matches!(name, "pdfinfo" | "pdftotext" | "pdftoppm");
    // UnixStream writes suppress SIGPIPE if the child closes stdin early.
    let (input_stream, child_input) = UnixStream::pair().map_err(|_| TOOL_FAILED)?;
    let mut command = Command::new(name);
    command
        .args(args)
        .env("LC_ALL", "C")
        .env("OMP_THREAD_LIMIT", "1")
        .stdin(Stdio::from(OwnedFd::from(child_input)))
        .stdout(Stdio::piped())
        .stderr(if check_diagnostics {
            Stdio::piped()
        } else {
            Stdio::null()
        });

    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: the child hook only calls async-signal-safe libc operations.
        unsafe { command.pre_exec(limit_address_space) };
    }

    let mut child = command.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            MaskError("required visual extraction tool is not installed")
        } else {
            TOOL_FAILED
        }
    })?;
    // Release the parent's copy of the child's input endpoint before waiting for EOF.
    drop(command);
    let result = (|| {
        let output = exchange(
            Some(input_stream),
            child.stdout.take(),
            child.stderr.take(),
            input,
            limit,
            deadline,
        )?;
        // Keep the host process's signal handlers intact when used as a library.
        let status = loop {
            if let Some(status) = child.try_wait().map_err(|_| TOOL_FAILED)? {
                break status;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(TIMED_OUT);
            }
            std::thread::sleep(remaining.min(Duration::from_millis(5)));
        };
        if !status.success() {
            return Err(TOOL_FAILED);
        }
        Ok(output)
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

#[cfg(target_os = "linux")]
fn limit_address_space() -> std::io::Result<()> {
    const MAX_ADDRESS_SPACE: libc::rlim_t = 768 * 1024 * 1024;
    let mut limit = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: limit points to an initialized rlimit valid for these calls.
    if unsafe { libc::getrlimit(libc::RLIMIT_AS, &mut limit) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    limit.rlim_cur = limit.rlim_cur.min(MAX_ADDRESS_SPACE);
    limit.rlim_max = limit.rlim_max.min(MAX_ADDRESS_SPACE);
    if unsafe { libc::setrlimit(libc::RLIMIT_AS, &limit) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(unix)]
fn exchange(
    mut stdin: Option<std::os::unix::net::UnixStream>,
    mut stdout: Option<std::process::ChildStdout>,
    mut stderr: Option<std::process::ChildStderr>,
    mut input: &[u8],
    limit: usize,
    deadline: Instant,
) -> Result<Vec<u8>> {
    use std::io::{ErrorKind, Read, Write};
    use std::os::fd::{AsRawFd, RawFd};

    fn fd(pipe: &Option<impl AsRawFd>) -> RawFd {
        pipe.as_ref().map_or(-1, AsRawFd::as_raw_fd)
    }

    for fd in [fd(&stdin), fd(&stdout), fd(&stderr)]
        .into_iter()
        .filter(|fd| *fd >= 0)
    {
        // SAFETY: each descriptor is a live pipe endpoint owned by this function.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
            return Err(TOOL_FAILED);
        }
    }

    let mut buffer = [0; 8192];
    let mut output = Vec::new();
    loop {
        if input.is_empty() {
            stdin.take();
        }
        if stdin.is_none() && stdout.is_none() && stderr.is_none() {
            return Ok(output);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(TIMED_OUT);
        }

        let mut descriptors = [
            libc::pollfd {
                fd: fd(&stdin),
                events: libc::POLLOUT,
                revents: 0,
            },
            libc::pollfd {
                fd: fd(&stdout),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: fd(&stderr),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        // SAFETY: the array is exclusively borrowed and contains three pollfd entries.
        let ready = unsafe {
            libc::poll(
                descriptors.as_mut_ptr(),
                3,
                remaining.as_millis().max(1) as libc::c_int,
            )
        };
        if ready < 0 {
            if std::io::Error::last_os_error().kind() == ErrorKind::Interrupted {
                continue;
            }
            return Err(TOOL_FAILED);
        }
        let retry = |error: &std::io::Error| {
            matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted)
        };

        if let Some(pipe) = stderr.as_mut().filter(|_| descriptors[2].revents != 0) {
            match pipe.read(&mut buffer[..1]) {
                Ok(0) => {
                    stderr.take();
                }
                Err(error) if retry(&error) => {}
                _ => return Err(TOOL_FAILED),
            }
        }
        if let Some(pipe) = stdout.as_mut().filter(|_| descriptors[1].revents != 0) {
            match pipe.read(&mut buffer) {
                Ok(0) => {
                    stdout.take();
                }
                Ok(count) if count <= limit - output.len() => {
                    output.extend_from_slice(&buffer[..count])
                }
                Ok(_) => return Err(TOOL_LIMIT),
                Err(error) if retry(&error) => {}
                Err(_) => return Err(TOOL_FAILED),
            }
        }
        if let Some(pipe) = stdin.as_mut().filter(|_| descriptors[0].revents != 0) {
            match pipe.write(&input[..input.len().min(buffer.len())]) {
                Ok(count) if count > 0 => input = &input[count..],
                Err(error) if retry(&error) => {}
                _ => return Err(TOOL_FAILED),
            }
        }
    }
}

#[cfg(not(unix))]
pub(crate) fn run_tool(_: &str, _: &[&str], _: &[u8], _: usize, _: Instant) -> Result<Vec<u8>> {
    Err(MaskError("visual extraction requires a Unix platform"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{codecs::png::PngEncoder, ExtendedColorType, ImageEncoder};

    #[test]
    fn language_is_a_bounded_list_of_identifiers() {
        for valid in ["eng", "jpn+eng", "chi_sim"] {
            assert!(valid_language(valid));
        }
        for invalid in [
            "",
            "-l",
            "eng+",
            "eng++jpn",
            "tessdata/eng",
            "eng jpn",
            "日本語",
        ] {
            assert!(!valid_language(invalid));
        }
        assert!(!valid_language(&"a".repeat(65)));
    }

    #[test]
    fn rejects_invalid_pdf_information() {
        assert_eq!(pdf_page_count(b"Pages: 2\nEncrypted: no\n"), Ok(2));
        for info in [
            "Pages: 1\nEncrypted: yes (print:yes)\n",
            "Pages: 1\n",
            "Pages: 0\nEncrypted: no\n",
            "Pages: 33\nEncrypted: no\n",
            "Pages: 1\nPages: 2\nEncrypted: no\n",
        ] {
            assert!(pdf_page_count(info.as_bytes()).is_err());
        }
    }

    #[test]
    fn preserves_empty_pdf_pages_for_ocr() {
        let layout = b"<doc><page><line><word>First</word><word>page</word></line></page><page/><page><line><word>Last</word></line></page></doc>";
        assert_eq!(
            pdf_text_pages(layout, 3).unwrap(),
            ["First page", "", "Last"]
        );
        assert!(pdf_text_pages(layout, 2).is_err());
        assert!(pdf_text_pages(layout, 4).is_err());
    }

    #[test]
    fn preserves_field_context_in_both_views() -> Result<()> {
        for (native, ocr) in [
            ("member_ref: AX7", "AX7"),
            ("AX7", "member_ref: AX7"),
            ("member_ref:", "AX7"),
            ("AX7", "member_ref:\nAX7"),
            ("member_ref:\nAX7", "AX7"),
            ("member_ref:\nFooter", "member_ref:\nAX7"),
        ] {
            let mut m = Masker::new(&[], &["member_ref".into()])?;
            let output = merge_views(native, ocr, &mut m, None)?;
            assert!(!output.contains("AX7") && output.contains("[CUSTOM]"));
        }
        Ok(())
    }

    #[test]
    fn page_continuations_cover_both_views_and_respect_token_edges() -> Result<()> {
        let mut m = Masker::new(&[], &["member_ref".into()])?;
        let pending = m.ends_with_pending_field("member_ref=AX7 member_ref=\n", None);
        assert_eq!(pending, Some("CUSTOM"));
        assert_eq!(
            merge_views("BZ9", "BZ9/", &mut m, pending)?,
            "[CUSTOM]\n[CUSTOM]"
        );
        for (value, public) in [("AX7", "Product: TAX7"), ("1", "2026-01-11")] {
            let view = format!("member_ref: {value}\n{public}");
            let result = merge_views(&view, value, &mut m, None)?;
            assert_eq!(result, format!("member_ref: [CUSTOM]\n{public}\n[CUSTOM]"));
        }
        Ok(())
    }

    #[test]
    fn rejects_oversize_inputs_and_page_output() {
        let mut m = Masker::new(&[], &[]).unwrap();
        let input = vec![0; MAX_INPUT + 1];
        assert_eq!(
            extract_visual(&mut m, &input, "png", false, "eng"),
            Err(MaskError("invalid visual input size"))
        );
        assert!(extract_visual(&mut m, b"invalid", "pdf", false, "eng").is_err());

        let mut text = "x".repeat(MAX_TEXT - 2);
        assert_eq!(append_page(&mut text, "z"), Err(TOOL_LIMIT));
        assert_eq!(text.len(), MAX_TEXT - 2);
    }

    #[test]
    fn raster_contains_only_pixels_and_flattens_transparency() {
        let mut png = Vec::new();
        PngEncoder::new(&mut png)
            .write_image(&[0, 0, 0, 0, 0, 0, 0, 255], 2, 1, ExtendedColorType::Rgba8)
            .unwrap();
        assert_eq!(
            image_raster(&png, ImageFormat::Png).unwrap(),
            b"P5\n2 1\n255\n\xff\0"
        );
        assert_eq!(image_raster(&png, ImageFormat::Jpeg), Err(INVALID_IMAGE));
    }

    #[test]
    fn rejects_images_over_the_pixel_budget() {
        let mut png = Vec::new();
        let (width, height) = (4_000, 3_251);
        PngEncoder::new(&mut png)
            .write_image(
                &vec![0; (width * height) as usize],
                width,
                height,
                ExtendedColorType::L8,
            )
            .unwrap();
        assert!(image_raster(&png, ImageFormat::Png).is_err());
    }

    #[test]
    fn rejects_linked_tiff_pages() {
        let mut directories = *b"II*\0\x08\0\0\0\0\0\0\0\0\0";
        assert_eq!(require_single_tiff_page(&directories), Ok(()));
        directories[10] = 14;
        assert_eq!(require_single_tiff_page(&directories), Err(MULTIPLE_IMAGES));
        assert_eq!(
            require_single_tiff_page(&directories[..13]),
            Err(INVALID_IMAGE)
        );
    }

    #[cfg(unix)]
    #[test]
    fn bounds_child_output_without_visual_tools() {
        let bin = std::env::current_exe().unwrap();
        let bin = bin.to_str().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let output = run_tool(bin, &["--list"], &[], MAX_TEXT, deadline).unwrap();
        assert!(!output.is_empty());
        assert_eq!(
            run_tool(bin, &["--list"], &[], 1, deadline),
            Err(TOOL_LIMIT)
        );
        assert_eq!(
            run_tool(bin, &["--list"], &[], 1024, Instant::now()),
            Err(TIMED_OUT)
        );
    }
}
