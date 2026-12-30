# Security and privacy

Sumimask finds patterns and explicit labels. It does not guarantee de-identification, determine compliance, or prevent re-identification. Treat every input and output as sensitive until reviewed. Keep dictionaries, paths and reports private. Counts and review codes can reveal sensitive categories even without values. A policy review may still be needed when no replacements were made.

- Use private directories, trusted local executables and trusted language data. Pass content over stdin or by file. Avoid command-line literals and shell history. Use `-o` to prevent accidental truncation.
- Use `--check --report` when only counts are needed. Standard masking and `--json` both return content. Errors do not include input text or paths from the engine.
- Run untrusted files as an unprivileged user in an offline sandbox with CPU, memory and process limits. Keep parsers and OCR tools updated. Library calls use the host process. File limits do not bound all parser allocations. PDF/OCR child processes have time limits and a Linux address-space limit. Other systems need their own memory limits.
- Do not treat output as executable code, HTML or trusted agent instructions. Inspect spreadsheet exports as data. Use neutral filenames, check output warnings, and review both missed and excessive masking.
- PDF text layers may be incomplete, hidden, out of order, or different from visible content. OCR may change characters or miss whole regions. Formatting, hidden text, metadata and attachments are outside the extraction contract. The original file still contains its original information. Black rectangles replace pixels only where a match was located. Review the entire output image or PDF visually, including captions, codes, faces, handwriting and graphics. Zero detections can produce an unchanged-looking file. A second OCR pass cannot prove that the result is safe.

## Reporting

Use [private vulnerability reporting](https://github.com/byteflare-co/sumimask/security/advisories/new) for security concerns. Use only synthetic examples and state the version, platform and expected behavior. Never put personal information, production files or credentials in a public issue.
