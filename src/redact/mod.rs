//! Redaction starts with a fresh RGB raster. Only these pixels are ever encoded.
use crate::{
    cli::save, detect::Masker, read_path, visual, MaskError, Options, Result, MAX_INPUT, MAX_TEXT,
    UNSUPPORTED,
};
use image::{ImageEncoder, RgbImage};
use std::{collections::BTreeMap, path::Path, time::Instant};
mod lines;
mod pdf;

const MAX_ARTIFACT: usize = 64 * 1024 * 1024;
const MAX_REGIONS: usize = 4096;
const OUTPUT_TYPE: MaskError = MaskError("use a new .png for images or a new .pdf for PDFs");
const REVIEW: &str = "OCR and pattern matching can miss personal data. Review all pages, including faces, signatures and codes, before sharing.";
const NO_MATCH: &str = "No regions were detected. Visible personal data may remain.";
const GEOMETRY: MaskError = MaskError("invalid redaction geometry");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rect {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}
#[derive(Debug, Clone)]
struct Word {
    text: String,
    rect: Rect,
}
type Line = Vec<Word>;
#[derive(Clone, Copy, Debug)]
struct Hit {
    rect: Rect,
    kind: &'static str,
}

/// Counts describe detected regions, not unique people. No source text or paths.
#[derive(Debug, serde::Serialize)]
pub struct RedactionReport {
    pub format: &'static str,
    pub counts: BTreeMap<String, usize>,
    pub warnings: Vec<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policy: Option<crate::Policy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review: Option<Vec<&'static str>>,
}

/// Redact a file, creating a new PNG (images) or a raster-only PDF. Never overwrites.
pub fn redact_file(
    input: impl AsRef<Path>,
    output: impl AsRef<Path>,
    options: &Options,
    whole_line: bool,
) -> Result<RedactionReport> {
    let input = input.as_ref();
    crate::cli::ensure_new(output.as_ref())?;
    let format = extension(input).ok_or(UNSUPPORTED)?;
    save_redacted(
        &read_path(input, MAX_INPUT)?,
        format,
        output.as_ref(),
        options,
        whole_line,
    )
}

fn extension(path: &Path) -> Option<&str> {
    path.extension()?.to_str()
}

pub(crate) fn save_redacted(
    data: &[u8],
    format: &str,
    output: &Path,
    options: &Options,
    whole_line: bool,
) -> Result<RedactionReport> {
    let expected = if format.trim_start_matches('.').eq_ignore_ascii_case("pdf") {
        "pdf"
    } else {
        "png"
    };
    if !extension(output).is_some_and(|s| s.eq_ignore_ascii_case(expected)) {
        return Err(OUTPUT_TYPE);
    }
    let (artifact, report) = redact_bytes(data, format, options, whole_line)?;
    save(output, &artifact)?;
    Ok(report)
}

/// Burn masks into image pixels or rasterize all PDF pages and rebuild a PDF.
/// Returns new binary data and a content-free report. Review before sharing.
pub fn redact_bytes(
    data: &[u8],
    format: &str,
    options: &Options,
    whole_line: bool,
) -> Result<(Vec<u8>, RedactionReport)> {
    if data.len() > MAX_INPUT {
        return Err(crate::LARGE);
    }
    if data.is_empty() || format.len() > 16 {
        return Err(UNSUPPORTED);
    }
    let lang = options.ocr_languages();
    if !visual::valid_language(&lang) {
        return Err(MaskError("invalid OCR language"));
    }
    let fmt = format.trim_start_matches('.').to_ascii_lowercase();
    let is_pdf = fmt == "pdf";
    let mut report = RedactionReport {
        format: if is_pdf { "pdf" } else { "png" },
        counts: BTreeMap::new(),
        warnings: vec![REVIEW],
        policy: options.policy,
        review: None,
    };
    let deadline = Instant::now() + visual::DOCUMENT_TIMEOUT;
    let masker = Masker::configured(options)?;
    let mut context = Context {
        pending: None,
        masker,
        lang: &lang,
        whole_line,
        deadline,
    };
    let output = if is_pdf {
        if !data.starts_with(b"%PDF-") {
            return Err(UNSUPPORTED);
        }
        let info = visual::run_tool(
            "pdfinfo",
            &["-enc", "UTF-8", "-"],
            data,
            64 * 1024,
            deadline,
        )?;
        let pages = visual::pdf_page_count(&info)?;
        visual::check_languages(&lang, deadline)?;
        let mut pdf = pdf::Pdf::new();
        let layout = visual::cropped_layout(data, deadline)?;
        let doc = visual::parse_layout(&layout)?;
        let entries: Vec<_> = doc
            .descendants()
            .filter(|n| n.has_tag_name("page"))
            .collect();
        if entries.len() != pages {
            return Err(GEOMETRY);
        }
        for (index, page) in entries.into_iter().enumerate() {
            let (mut image, native, points) = pdf::render(data, index + 1, page, deadline)?;
            context.redact_page(&mut image, &native, &mut report)?;
            pdf.add(&image, points)?;
        }
        report.warnings.push("Rasterized PDF. Original text layers, links, attachments and interactive elements are not retained.");
        pdf.finish()?
    } else {
        let original = visual::load_image(data, visual::raster_format(&fmt)?)?;
        visual::check_languages(&lang, deadline)?;
        // Do not leave original colors under a transparent mask.
        let mut image = if original.color().has_alpha() {
            let rgba = original.into_rgba8();
            RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
                let [r, g, b, a] = rgba.get_pixel(x, y).0;
                let a = u16::from(a);
                image::Rgb(
                    [r, g, b].map(|c| ((u16::from(c) * a + 255 * (255 - a) + 127) / 255) as u8),
                )
            })
        } else {
            original.into_rgb8()
        };
        context.redact_page(&mut image, &[], &mut report)?;
        let mut buf = vec![];
        image::codecs::png::PngEncoder::new(&mut buf)
            .write_image(
                image.as_raw(),
                image.width(),
                image.height(),
                image::ExtendedColorType::Rgb8,
            )
            .map_err(|_| MaskError("could not encode redacted PNG"))?;
        buf
    };
    if output.len() > MAX_ARTIFACT {
        return Err(crate::LARGE);
    }
    if report.counts.is_empty() {
        report.warnings.push(NO_MATCH);
    }
    report.review = context.masker.review(&mut report.warnings);
    Ok((output, report))
}

struct Context<'a> {
    pending: crate::appi::Pending,
    masker: Masker,
    lang: &'a str,
    whole_line: bool,
    deadline: Instant,
}
impl Context<'_> {
    fn redact_page(
        &mut self,
        image: &mut RgbImage,
        native: &[Line],
        report: &mut RedactionReport,
    ) -> Result<()> {
        let (width, height) = image.dimensions();
        let mut ppm = format!("P6\n{width} {height}\n255\n").into_bytes();
        ppm.extend_from_slice(image.as_raw());
        let tsv = visual::run_tool(
            "tesseract",
            &["stdin", "stdout", "-l", self.lang, "tsv"],
            &ppm,
            MAX_TEXT,
            self.deadline,
        )?;
        let recognized = lines::parse_tsv(&tsv, width, height)?;
        if recognized.is_empty() && native.is_empty() {
            return Err(MaskError("no text found on visual page"));
        }
        let (exact, native_pending) =
            lines::find_page_hits(native, &self.masker, self.whole_line, self.pending)?;
        let (ocr, ocr_pending) =
            lines::find_page_hits(&recognized, &self.masker, self.whole_line, self.pending)?;
        self.pending = native_pending.or(ocr_pending);
        if exact.len() + ocr.len() > MAX_REGIONS {
            return Err(crate::LARGE);
        }
        // Native extraction and OCR can see the same data. Paint both sets even
        // when only one contributes to the count. Bound repeated writes, too.
        let mut budget = u64::from(width) * u64::from(height) * 12;
        for (i, hit) in exact.iter().chain(&ocr).enumerate() {
            let r = hit.rect;
            if r.w == 0
                || r.h == 0
                || r.x >= width
                || r.y >= height
                || r.w > width - r.x
                || r.h > height - r.y
            {
                return Err(GEOMETRY);
            }
            let pad = (r.h / 5).clamp(3, 22);
            let left = r.x.saturating_sub(pad);
            let top = r.y.saturating_sub(pad);
            let right = (r.x + r.w + pad).min(width);
            let bottom = (r.y + r.h + pad).min(height);
            budget = budget
                .checked_sub(u64::from(right - left) * u64::from(bottom - top))
                .ok_or(crate::LARGE)?;
            for row in top..bottom {
                let pos = (row * width + left) as usize * 3;
                image.as_mut()[pos..pos + ((right - left) * 3) as usize].fill(0);
            }
            if i < exact.len() || !exact.iter().any(|other| overlaps(r, other.rect)) {
                *report.counts.entry(hit.kind.to_owned()).or_default() += 1;
            }
        }
        Ok(())
    }
}

fn overlaps(a: Rect, b: Rect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}
