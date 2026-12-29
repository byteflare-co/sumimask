//! One CLI implementation for the native binary and the Python console script.
use crate::{
    mask_bytes, mask_file, read_bounded, read_path, MaskError, Options, Result, MAX_INPUT,
};
use clap::{error::ErrorKind, Parser};
use std::{
    ffi::OsString,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
};

#[derive(Parser)]
#[command(
    name = "sumimask",
    version,
    about = "Mask common personal data locally. Review the result before sharing.",
    after_help = "Text, CSV/TSV, JSON/JSONL, YAML/TOML, HTML/XML, EML, Office, OpenDocument, PDF and images.\nDocuments and images yield text, not a modified original. PDF and OCR require local tools.\nExit codes: 0 success, 1 matches in --check mode, 2 error."
)]
struct Args {
    /// File to read. Omit or use - for standard input.
    input: Option<PathBuf>,
    /// Write a new file. Existing paths are never overwritten.
    #[arg(short = 'o', long, conflicts_with = "check")]
    output: Option<PathBuf>,
    /// Input extension, e.g. jsonl. Defaults to the file extension or txt for stdin.
    #[arg(short = 'f', long)]
    format: Option<String>,
    /// No body output. Exit 1 if anything matched, 0 if nothing matched.
    #[arg(long)]
    check: bool,
    /// Print counts, output format and warnings as JSON to stderr.
    #[arg(long)]
    report: bool,
    /// Return a JSON object including the masked text.
    #[arg(long,conflicts_with_all=["check","report"])]
    json: bool,
    /// UTF-8 dictionary with one literal term per line.
    #[arg(long)]
    terms_file: Option<PathBuf>,
    /// Also mask this field or column. Repeat for multiple names.
    #[arg(long = "field")]
    fields: Vec<String>,
    /// Recognize whole PDF pages, including images on pages with text.
    #[arg(long)]
    ocr_all: bool,
    /// Installed Tesseract languages, e.g. jpn+eng.
    #[arg(long, default_value = "eng")]
    lang: String,
    /// Text input encoding (utf-8, shift_jis, utf-16le, utf-16be).
    #[arg(long, default_value = "utf-8")]
    encoding: String,
}

const WRITE: MaskError = MaskError("cannot write output; use a new path in a writable directory");

fn save(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|_| WRITE)?;
    tmp.write_all(bytes).map_err(|_| WRITE)?;
    tmp.as_file().sync_all().map_err(|_| WRITE)?;
    tmp.persist_noclobber(path).map_err(|_| WRITE)?;
    Ok(())
}

fn execute(args: Args) -> Result<u8> {
    let terms = if let Some(file) = args.terms_file {
        let bytes = read_path(&file, 256 * 1024)?;
        let input =
            std::str::from_utf8(&bytes).map_err(|_| MaskError("invalid UTF-8 dictionary"))?;
        let lines: Vec<_> = input
            .trim_start_matches('\u{feff}')
            .lines()
            .map(str::to_owned)
            .collect();
        if lines.is_empty() {
            return Err(MaskError("empty dictionary"));
        }
        lines
    } else {
        vec![]
    };
    let opts = Options {
        terms,
        fields: args.fields,
        ocr_all: args.ocr_all,
        lang: args.lang,
        encoding: args.encoding,
    };
    let fmt = args.format.as_deref();
    let result = match args.input {
        Some(path) if path != Path::new("-") => mask_file(path, fmt, &opts)?,
        _ => {
            if io::stdin().is_terminal() {
                return Err(MaskError("supply a file or pipe input; see --help"));
            }
            let data = read_bounded(io::stdin().lock(), MAX_INPUT)?;
            mask_bytes(&data, fmt.unwrap_or("txt"), &opts)?
        }
    };
    if args.report {
        let report = serde_json::json!({"counts":result.counts,"format":result.format,"warnings":result.warnings});
        writeln!(io::stderr().lock(), "{report}").map_err(|_| WRITE)?;
    } else if !args.json {
        for warning in &result.warnings {
            writeln!(io::stderr().lock(), "sumimask: {warning}").map_err(|_| WRITE)?;
        }
    }
    if args.check {
        return Ok(u8::from(result.detected()));
    }
    let body = if args.json {
        serde_json::to_vec(&result).map_err(|_| WRITE)?
    } else {
        result.text.into_bytes()
    };
    if let Some(output) = args.output {
        save(&output, &body)?;
    } else {
        let mut out = io::stdout().lock();
        out.write_all(&body)
            .and_then(|()| out.flush())
            .map_err(|_| WRITE)?;
    }
    Ok(0)
}

/// Run on process standard streams. Arguments include the program name.
pub fn run(args: impl IntoIterator<Item = OsString>) -> u8 {
    let parsed = match Args::try_parse_from(args) {
        Ok(args) => args,
        Err(err)
            if matches!(
                err.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) =>
        {
            return if err.print().is_ok() { 0 } else { 2 };
        }
        Err(_) => {
            let _ = writeln!(
                io::stderr().lock(),
                "sumimask: invalid arguments; see --help"
            );
            return 2;
        }
    };
    match execute(parsed) {
        Ok(status) => status,
        Err(err) => {
            let _ = writeln!(io::stderr().lock(), "sumimask: {err}");
            2
        }
    }
}
