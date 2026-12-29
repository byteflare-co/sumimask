# @byteflare-co/sumimask

Mask personal information locally in Node.js 20+ using the Sumimask Rust CLI.
Install the CLI from [GitHub Releases](https://github.com/byteflare-co/sumimask/releases)
and add `sumimask` to your `PATH`. Install the npm tarball from the same release.

```sh
npm install https://github.com/byteflare-co/sumimask/releases/download/v0.2.0/byteflare-co-sumimask-0.2.0.tgz
```

```ts
import { maskBytes, maskFile, maskText } from "@byteflare-co/sumimask";

const text = await maskText("Contact: example@example.com");
const csv = await maskBytes(new TextEncoder().encode("label,contact\nDemo,example@example.com\n"), "csv");
const file = await maskFile("report.pdf", { ocrAll: true, lang: "eng" });
```

`maskText` returns the masked string. `maskBytes` takes a format supported by the
CLI, and `maskFile` infers the format from the extension. Both return
`{ text, format, counts, warnings }`.

All three functions accept `binary` to select a trusted CLI executable,
`termsFile` for a custom terms list, `fields` for an array of additional columns to mask (e.g. `["account"]`),
`ocrAll` to OCR every page, `encoding` for file and byte inputs (strings always use UTF-8), and `lang` to select the OCR language.
Use `strict: true` for broader matching of links, numbers, codes and names. Input is limited to 32 MiB and output text to 16 MiB and redacted binary files to 64 MiB, with additional
format-specific limits enforced by the CLI. Failures reject the promise.

## Redact images and PDFs

```ts
import { redactFile } from "@byteflare-co/sumimask";

const { format, counts, warnings } = await redactFile("scan.jpg", "redacted.png", {
  lang: "jpn+eng",
  wholeLine: true,
});
```

Use a Sumimask CLI that supports `--redact` and has its local OCR dependencies
installed. Both arguments are local file paths. PNG, JPEG, WebP, TIFF, and BMP
inputs produce PNGs. PDF inputs produce PDFs. Give the input its matching file
extension and use a new output path.

`redactFile` returns a `RedactionReport` with `format` (`"png"` or `"pdf"`),
`counts`, and `warnings`. It accepts `binary`, `termsFile`, `fields`, `lang`,
`strict` and `wholeLine`. Set `wholeLine` to redact entire matching lines.
Failures reject the promise with a message that omits file paths and CLI output.
Review the redacted file before sharing.

Run `cargo build` at the repository root before running `npm ci` and
`npm test` here. Run `npm pack` to build the installable tarball.

MIT licensed.
