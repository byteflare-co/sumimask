//! Local, rule-based masking for text and files.
#![deny(unsafe_op_in_unsafe_fn)]

use std::fmt;

/// A safe-to-display error with no input text or paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MaskError(pub(crate) &'static str);

impl fmt::Display for MaskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for MaskError {}

pub type Result<T> = std::result::Result<T, MaskError>;
pub const MAX_INPUT: usize = 32 * 1024 * 1024;
pub const MAX_TEXT: usize = 4 * 1024 * 1024;
pub const MAX_OUTPUT: usize = 16 * 1024 * 1024;

mod appi;
pub use appi::Policy;
pub mod cli;
mod detect;
mod documents;
mod office;
mod redact;
pub use redact::{redact_bytes, redact_file, RedactionReport};
#[cfg(feature = "python")]
mod python;
mod structured;
mod visual;

use detect::Masker;
use std::{borrow::Cow, collections::BTreeMap, fs::File, io::Read, path::Path};

const UNSUPPORTED: MaskError = MaskError("unsupported format; see the supported input list");
const LARGE: MaskError = MaskError("input or output exceeds the size limit");
const READ: MaskError = MaskError("cannot read input");
const ENCODING: MaskError = MaskError("invalid text encoding or binary input");
const EXTRACT: &str = "Text-only extraction. Layout, metadata, attachments and embedded content may be omitted. Review before sharing.";
const OCR: &str = "OCR may miss or misread text. Review the result before sharing.";

/// Options shared by the Rust, command-line, Python and Node.js interfaces.
/// Literal terms and field names are never included in a report.
#[derive(Clone)]
pub struct Options {
    pub terms: Vec<String>,
    pub fields: Vec<String>,
    pub lang: String,
    /// Also mask URLs, handles and possible identifiers. May mask ordinary data.
    pub strict: bool,
    /// Enable a named policy. JpAppi includes strict matching.
    pub policy: Option<Policy>,
    pub ocr_all: bool,
    pub encoding: String,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            terms: vec![],
            fields: vec![],
            lang: "eng".into(),
            strict: false,
            policy: None,
            ocr_all: false,
            encoding: "utf-8".into(),
        }
    }
}

/// The text and format describe a new artifact. No original spans or values
/// are stored in the counts or warnings.
#[derive(serde::Serialize, PartialEq, Eq)]
pub struct MaskResult {
    pub text: String,
    pub format: String,
    pub counts: BTreeMap<String, usize>,
    pub warnings: Vec<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policy: Option<Policy>,
    /// Distinct manual review cues. No original strings or positions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review: Option<Vec<&'static str>>,
}

impl MaskResult {
    pub fn detected(&self) -> bool {
        self.counts.values().any(|&n| n > 0)
            || self.review.as_ref().is_some_and(|cues| !cues.is_empty())
    }
}

fn decode<'a>(data: &'a [u8], encoding: &str) -> Result<Cow<'a, str>> {
    if data.len() > MAX_TEXT {
        return Err(LARGE);
    }
    let enc = match encoding.to_ascii_lowercase().as_str() {
        "utf8" | "utf-8" => encoding_rs::UTF_8,
        "shift-jis" | "shift_jis" | "cp932" => encoding_rs::SHIFT_JIS,
        "utf-16le" => encoding_rs::UTF_16LE,
        "utf-16be" => encoding_rs::UTF_16BE,
        _ => return Err(ENCODING),
    };
    let data = if let Some((bom, skip)) = encoding_rs::Encoding::for_bom(data) {
        if bom != enc {
            return Err(ENCODING);
        }
        &data[skip..]
    } else {
        data
    };
    let text = enc
        .decode_without_bom_handling_and_without_replacement(data)
        .ok_or(ENCODING)?;
    if text.len() > MAX_TEXT {
        return Err(LARGE);
    }
    check_controls(&text)?;
    Ok(text)
}

fn check_controls(text: &str) -> Result<()> {
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n' | '\u{c}'))
    {
        return Err(ENCODING);
    }
    Ok(())
}

/// Mask a string with the built-in rules. For dictionaries and a report,
/// call mask_bytes with format "txt" and custom options.
pub fn mask_text(input: &str) -> Result<String> {
    Ok(mask_bytes(input.as_bytes(), "txt", &Options::default())?.text)
}

pub(crate) fn read_bounded(reader: impl Read, limit: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| READ)?;
    if bytes.len() > limit {
        return Err(LARGE);
    }
    Ok(bytes)
}

fn read_path(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let mut options = File::options();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Reject a FIFO without waiting for a writer, even if the path changed.
        options.custom_flags(libc::O_NONBLOCK | libc::O_NOCTTY);
    }
    let file = options.open(path).map_err(|_| READ)?;
    if !file.metadata().map_err(|_| READ)?.is_file() {
        return Err(READ);
    }
    read_bounded(file, limit)
}

/// Read a file using its extension, or a caller-supplied format. No output
/// file is written by this function.
pub fn mask_file(
    path: impl AsRef<Path>,
    format: Option<&str>,
    options: &Options,
) -> Result<MaskResult> {
    let path = path.as_ref();
    let fmt = format
        .or_else(|| path.extension()?.to_str())
        .ok_or(UNSUPPORTED)?;
    mask_bytes(&read_path(path, MAX_INPUT)?, fmt, options)
}

/// Process a complete input in memory. The format is an extension without a
/// leading dot. Unsupported files and partial failures return an error.
pub fn mask_bytes(data: &[u8], format: &str, options: &Options) -> Result<MaskResult> {
    if data.len() > MAX_INPUT {
        return Err(LARGE);
    }
    if format.len() > 16 {
        return Err(UNSUPPORTED);
    }
    let raw = format.trim_start_matches('.').to_ascii_lowercase();
    let fmt = match raw.as_str() {
        "text" | "log" | "md" | "markdown" | "rst" | "srt" | "vtt" => "txt",
        "ndjson" => "jsonl",
        "htm" => "html",
        "yml" => "yaml",
        s => s,
    };
    let mut m = Masker::configured(options)?;
    let mut warnings = vec![];
    let mut output = "txt";
    let text = match fmt {
        "docx" | "xlsx" | "pptx" | "odt" | "ods" | "odp" => {
            warnings.push(EXTRACT);
            office::mask_office(data, fmt, &mut m)?
        }
        "pdf" | "png" | "jpg" | "jpeg" | "bmp" | "tif" | "tiff" | "webp" => {
            let ocr_all = options.ocr_all || options.policy.is_some();
            let body =
                visual::extract_visual(&mut m, data, fmt, ocr_all, &options.ocr_languages())?;
            documents::require_text(&body)?;
            warnings.push(EXTRACT);
            warnings.push(OCR);
            if fmt == "pdf" && !ocr_all {
                warnings.push("Images on PDF pages with a text layer are omitted. Use --ocr-all to recognize entire pages.");
            }
            body
        }
        "eml" => {
            warnings.push(EXTRACT);
            documents::email(data, &mut m)?
        }
        "html" | "xml" => {
            warnings.push(EXTRACT);
            documents::markup(&decode(data, &options.encoding)?, fmt, &mut m)?
        }
        "json" | "jsonl" | "yaml" | "toml" => {
            output = if fmt == "jsonl" { "jsonl" } else { "json" };
            if matches!(fmt, "yaml" | "toml") {
                warnings.push("Converted to JSON. Comments and presentation are omitted.");
            }
            structured::mappings(&decode(data, &options.encoding)?, fmt, &mut m)?
        }
        "csv" | "tsv" => {
            output = fmt;
            structured::table(
                &decode(data, &options.encoding)?,
                if fmt == "csv" { b',' } else { b'\t' },
                &mut m,
            )?
        }
        "txt" => m.mask(&decode(data, &options.encoding)?)?,
        _ => return Err(UNSUPPORTED),
    };
    if text.len() > MAX_OUTPUT {
        return Err(LARGE);
    }
    // Extractors can decode control characters absent from the raw input.
    check_controls(&text)?;
    let review = m.review(&mut warnings);
    Ok(MaskResult {
        policy: options.policy,
        review,
        text,
        format: output.into(),
        counts: m.counts,
        warnings,
    })
}
