# Sumimask

[日本語](README.ja.md) · [Releases](https://github.com/byteflare-co/sumimask/releases) · [Agent skill](.agents/skills/sumimask/SKILL.md)

Mask personal information on your own machine. One Rust engine powers a command, Python, TypeScript for Node.js, and an agent skill. No account, network service, or model download is needed for masking.

```console
$ printf '連絡先は demo@example.org、電話は 090-1234-5678 です。' | sumimask
連絡先は [EMAIL]、電話は [PHONE] です。
```

**Review every result before sharing.** Rules and OCR can miss identifying details or hide ordinary text. An empty report does not prove anonymity. Choose `--redact` to create a visually blacked-out PNG or PDF. The original still contains the original information.

See [detection coverage and Japan’s privacy law (Japanese)](PII.ja.md). No mode evaluates legal compliance, re-identification risk or whether the result qualifies as pseudonymized or anonymized information under Japanese law.

## Install

Download an archive for your platform from [Releases](https://github.com/byteflare-co/sumimask/releases), verify its checksum, and put the extracted `sumimask` executable on your `PATH`. Or build the CLI with current stable Rust.

```sh
cargo install --locked --git https://github.com/byteflare-co/sumimask --tag v0.3.0 sumimask
sumimask --version
```

Python users can install the matching wheel from the release with `python -m pip install ./sumimask-…whl`. This includes the same command. To build from source with Python 3.11+ and Rust, run the following.

```sh
python -m pip install "git+https://github.com/byteflare-co/sumimask.git@v0.3.0"
```

PDF and image support uses trusted **local** executables on macOS and Linux. Install [Poppler](https://poppler.freedesktop.org/) for PDF and [Tesseract](https://tesseract-ocr.github.io/tessdoc/Command-Line-Usage.html) for OCR. Other formats run without them.

```sh
# Debian or Ubuntu
sudo apt-get install poppler-utils tesseract-ocr tesseract-ocr-eng tesseract-ocr-jpn
# macOS with Homebrew
brew install poppler tesseract tesseract-lang
```

## Choose a mode

| Goal | Command |
| --- | --- |
| Cover detected words on a screenshot | `sumimask --redact --report -o share.png capture.jpg` |
| Cover whole matching lines on every PDF page | `sumimask --redact --whole-line --lang jpn+eng -o share.pdf scan.pdf` |
| Extract masked text only | `sumimask --ocr-all -o review.txt scan.pdf` |
| Check without printing the body | `sumimask --check --report --ocr-all share.pdf` |

Add `--strict` to any mode to cover URLs, social handles, digit runs of five or more, possible mixed letter-and-number IDs, some short labeled codes and additional names. This can also hide ordinary links and numbers. For domain-specific terms add `--terms-file` or `--field`.

### Japanese privacy screening

Pass `--policy jp-appi` to include strict matching and mask supported fields such as passport numbers (`[JP_IDENTIFIER]`) and medical history (`[JP_SENSITIVE]`). See the [Japanese coverage guide](PII.ja.md) for examples and limits.

```sh
sumimask --policy jp-appi --check --report -- input.txt
sumimask --policy jp-appi --redact --field 部屋番号 --report -o share.pdf -- input.pdf
```

Reports add `policy` and an ordered, deduplicated `review` array. `BIOMETRIC`, `LINKAGE` and `SPECIAL_CARE` indicate possible biometric, cross-record or sensitive context. A heading can trigger a review even after its value has been masked. A room number alone can remain visible. Use `--field` for extra labels. No result determines legal status.

With this policy, OCR defaults to `jpn+eng` and always includes Japanese. Install the Japanese data. PDF extraction and checks use OCR on every page. Use `mask_file("input.csv", policy="jp-appi")` in Python or `await maskFile("input.csv", { policy: "jp-appi" })` in Node to obtain `result.review`. Python returns a `PolicyMaskResult` or `PolicyRedactionReport` with the extra fields only for an active policy. For strings, pass UTF-8 bytes to `mask_bytes` or `maskBytes` with format `txt` to retain the report.

### Visual redaction

`--redact` needs a new output path. Single PNG, JPEG, TIFF, BMP and WebP images become RGB PNG files with orientation applied, transparency composited on white and original metadata discarded. PDF pages are rendered to the visible crop at about 2,400 pixels on the longest side. The engine checks both word coordinates from Poppler and OCR on each page. It overwrites matched pixels with solid black and creates a new PDF containing only the resulting page images. Original text layers, attachments, interactive forms, links, signatures and accessibility tags are lost. Physical size may change, especially for nonstandard page units. Use the same local OCR language data as the source. Tesseract is required for every visual redaction, including text PDFs.

A match can cover more than the sensitive substring. A word box includes all its pixels. `--whole-line` covers the recognized line containing a match. Counts describe regions and can differ from text mode. A zero-match file can still be written with a warning. Check every page visually. Unrecognized names, handwriting, faces, signatures, QR codes, tiny or rotated text and other identifiers can survive. A page with neither readable native words nor readable OCR, including a blank page, stops the whole operation. Visual output is capped at 64 MiB. Nearly square PDF pages can fail redaction if pixel rounding makes orientation ambiguous. In this case no new file is created. Extraction and checking use the text rules below, so their results can differ from visual redaction.

## Choose an input

| Input | Default output | What is processed in text mode |
| --- | --- | --- |
| String, stdin, TXT, LOG, MD, Markdown, RST, SRT, VTT | Text | Text rules on the full string, including markup in Markdown |
| CSV, TSV | Same delimiter | First row as headers, every cell, including quoted multiline values |
| JSON, JSONL, NDJSON | JSON or JSON Lines | Keys, nested objects, arrays, strings and numbers |
| YAML, YML, TOML | JSON | One document. Comments and presentation are discarded. YAML aliases and merge keys are rejected |
| HTML, HTM, XML | Text | Body text with inline runs joined. No attributes, scripts in HTML, or remote resource loading. XML also recognizes sensitive element names |
| EML | Text | Decoded message body, preferring plain text. Headers, subject and attachments are excluded |
| DOCX, PPTX, XLSX, ODT, ODP, ODS | Text | Body paragraphs, slides or table rows. Tables use the first nonempty row as headers. Notes, attachments, embedded pictures and formula cells are omitted |
| PDF | Text | Each page's text layer. OCR is used for pages with no text. Use `--ocr-all` to include OCR on mixed pages. Exact duplicate lines are removed across the two sources, but spelling differences can cause repeats |
| PNG, JPEG, JPG, TIFF, TIF, BMP, WebP | Text | OCR on a single image. No face, signature or barcode detection |

Text hidden by CSS or inherited document styles can appear in extracted text. Review the extraction before sharing.

Use `--format txt` for other **known plain-text** sources. Unknown file extensions, audio, video, legacy binary Office files, encrypted PDFs and general archives are unsupported. Do not force a structured or binary format through plain-text mode. Text defaults to UTF-8. For other supported encodings specify `--encoding shift_jis`, `utf-16le` or `utf-16be`.

## Use the command

```sh
# Add a dataset-specific column. Only counts and warnings go to stderr.
sumimask customers.csv --field member_ref -o masked.csv --report

# Match private terms in JSON Lines logs. Use one UTF-8 term per line.
sumimask --format jsonl --terms-file terms.txt -o masked.jsonl < events.ndjson

# OCR an entire Japanese and English document.
sumimask scans.pdf --ocr-all --lang jpn+eng -o review.txt

# Check in CI without printing any body.
sumimask --check --report exported.json
```

Use `-o` for a new file. Existing paths are refused, including the original and symlinks. Without `-o` the body goes to stdout, so avoid shell redirection to an existing path. `--json` returns an envelope with `text`, `format`, `counts` and `warnings`. **It includes content.** `--report` sends metadata only to stderr. With a policy, both JSON outputs also include `policy` and `review`. `--check` suppresses all body output and exits 1 for matches or review cues, 0 for neither. Errors exit 2. A normal masking run exits 0 on success.

## Python

```python
from sumimask import mask_bytes, mask_file, mask_text

assert mask_text("Contact demo@example.org") == "Contact [EMAIL]"
result = mask_bytes(b'{"member_ref":"A17","active":true}', "json", fields=["member_ref"])
assert result.text == '{"member_ref":"[CUSTOM]","active":true}'
assert result.counts == {"CUSTOM": 1}
document = mask_file("letter.docx", terms=["Example Family"])

from sumimask import redact_file, redact_bytes

report = redact_file("scan.pdf", "share.pdf", strict=True, lang="jpn+eng")
with open("screenshot.jpg", "rb") as source:
    png, report = redact_bytes(source.read(), "jpeg", whole_line=True)
```

`mask_file` only reads its input. `mask_bytes` and `mask_file` return a `MaskResult` with text, output format, counts and warnings. Use `lang="jpn+eng"` and `ocr_all=True` for mixed PDFs. Processing errors raise `MaskError`.

## TypeScript

Use Node.js 20+ with the CLI on `PATH`, or pass a trusted executable path in `binary`. The [Node package](typescript/README.md) starts the local CLI with no shell. It has no runtime npm dependencies.

```sh
npm install https://github.com/byteflare-co/sumimask/releases/download/v0.3.0/byteflare-co-sumimask-0.3.0.tgz
```

```ts
import { maskBytes, maskFile, maskText, redactFile } from "@byteflare-co/sumimask";

const text = await maskText("Call 090-1234-5678");
const rows = await maskBytes(Buffer.from("name,plan\nExample,basic\n"), "csv");
const pdf = await maskFile("scan.pdf", { ocrAll: true, lang: "jpn+eng" });
const report = await redactFile("scan.pdf", "share.pdf", { strict: true, lang: "jpn+eng" });
```

## Rust

When upgrading from 0.2.0, add `policy: None` to exhaustive `Options` literals. From 0.1.0, also add `strict: false`. Using `..Default::default()` needs no change. To opt in, use `policy: Some(Policy::JpAppi)`. Results have two new fields, `policy` and `review`.

Add `sumimask = { git = "https://github.com/byteflare-co/sumimask", tag = "v0.3.0" }` to your dependencies.

```rust
use sumimask::{mask_text, mask_bytes, Options};

fn main() -> sumimask::Result<()> {
    assert_eq!(mask_text("demo@example.org")?, "[EMAIL]");
    let options = Options { fields: vec!["member_ref".into()], ..Options::default() };
    let output = mask_bytes(br#"{"member_ref":"A17"}"#, "json", &options)?;
    assert!(output.detected());
    Ok(())
}
```

For pixel output use `redact_file(input, output, &options, whole_line)` or `redact_bytes(data, "png", &options, whole_line)`. The latter returns a byte vector and a report.

## Agent skill

Install the CLI first. Copy [the sumimask directory](.agents/skills/sumimask) from this repository into your agent's skills directory, or unpack the skill release there. In a checkout the same skill is available under `.agents/skills`, `.codex/skills` and `.claude/skills`. For example, ask an agent to do the following.

> Use $sumimask to mask contacts.csv into a new review.csv. Include the member_ref column. Report counts only and keep both files local.

The skill uses file paths, a separate destination and a check pass. It instructs the agent to keep both bodies out of its conversation. Use neutral filenames and a private working directory.

## Rules and limits

- Built-in rules cover common email addresses, Japanese and international phone formats, Japanese postal codes and 12-digit personal number patterns, Luhn-valid payment card candidates, IPv4, IPv6, MAC addresses, and US SSN patterns. Full-width ASCII is handled. Names, addresses and dates of birth rely on context such as labels, Japanese honorifics or recognized field names. Use literal terms for unlabeled names. Matching is deterministic and has no reversible lookup table.
- A sensitive field masks its entire value, even a nested object. Null and empty strings stay empty. Additional field names ignore case, width and punctuation. Long numeric scalars can become `[ID]`, including timestamps. Counts are replacements, not distinct people. The [rules](src/detect.rs) and [tests](tests/engine.rs) show examples.
- Duplicate or colliding keys, ambiguous CSV quotation, row-width mismatches and formula-like spreadsheet cells can fail the whole operation. Output is intended as data. Avoid executing it as markup or code.
- The byte limits are 32 MiB for input files, 4 MiB for text or extracted bodies and 16 MiB for output text. Office archives allow 2,048 entries and 64 MiB expanded. External tools have a 20-second limit per invocation and share a 120-second document budget. Images allow 13 megapixels and 8,192 pixels per side. PDFs allow 32 pages. A blank or unreadable page can fail the entire input. OCR defaults to English unless a policy adds languages. Document layout, hidden data and transcription fidelity are not guaranteed.
- Use an isolated environment with memory, time and network limits when processing untrusted files. The library runs in the caller's process. It does not sandbox parsers or third-party executables. Review [security guidance](SECURITY.md) before deployment.

## Development

Use stable Rust, Python 3.11+ in a virtual environment, Node.js 20+, Poppler and English Tesseract. All test inputs are synthetic.

```sh
python -m pip install -r tests/requirements.txt
cargo test --locked && cargo build --locked
maturin build --locked -i python
python -m pip install --force-reinstall target/wheels/*.whl
python -m pytest -q tests
(cd typescript && npm ci --ignore-scripts && npm test)
```

[MIT](LICENSE). Release archives include third-party license notices.

### Assemble a release

Check out the exact revision tested by a successful Checks run. The Linux
artifacts target x86-64 on Ubuntu 24.04 and the macOS builds target Apple
silicon. Compatibility with older Linux distributions is unverified.
Download the artifacts into a fresh directory, then build the skill archive
and checksums from the same revision with Python 3.11 or later.

```sh
gh run download "$RUN_ID" -D downloads
python tools/release.py downloads release
(cd release && shasum -a 256 -c SHA256SUMS)
```

Before publishing, verify the CLI, wheel, Node package and skill in a fresh
directory using synthetic examples from this README. Check the downloads
against the same checksum file after publishing.
