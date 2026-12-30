import { spawn, type ChildProcess } from "node:child_process";
import { lstat, stat } from "node:fs/promises";
import { extname, sep } from "node:path";
import { TextDecoder, types } from "node:util";

const MAX_INPUT = 32 * 1024 * 1024;
const MAX_OUTPUT = 16 * 1024 * 1024;
// A single input byte can expand into a six-byte JSON escape (e.g. \u0000).
const MAX_JSON = 6 * MAX_OUTPUT + 1024 * 1024;

export type Policy = "jp-appi";
const REVIEW_CODES = ["BIOMETRIC", "LINKAGE", "SPECIAL_CARE"] as const;
export type ReviewCode = (typeof REVIEW_CODES)[number];

interface CommonOptions {
  binary?: string;
  termsFile?: string;
  fields?: readonly string[];
  strict?: boolean;
  lang?: string;
  policy?: Policy;
}

export interface MaskOptions extends CommonOptions {
  ocrAll?: boolean;
  encoding?: string;
}

export interface RedactOptions extends CommonOptions {
  wholeLine?: boolean;
}

interface PolicyReport {
  policy?: Policy;
  review?: ReviewCode[];
}

export interface RedactionReport extends PolicyReport {
  format: "png" | "pdf";
  counts: Record<string, number>;
  warnings: string[];
}

export interface MaskResult extends PolicyReport {
  text: string;
  format: string;
  counts: Record<string, number>;
  warnings: string[];
}

export async function maskText(text: string, options?: MaskOptions): Promise<string> {
  if (typeof text !== "string") throw new Error("Masking input must be a string.");
  checkInputSize(Buffer.byteLength(text, "utf8"));
  return (await run(["--format=txt"], options, text)).text;
}

export async function maskBytes(
  bytes: Uint8Array,
  format: string,
  options?: MaskOptions,
): Promise<MaskResult> {
  if (!types.isUint8Array(bytes)) throw new Error("Masking input must be a Uint8Array.");
  if (typeof format !== "string") throw new Error("Masking format must be a string.");
  checkInputSize(bytes.byteLength);
  return run([`--format=${format}`], options, bytes);
}

export async function maskFile(path: string, options?: MaskOptions): Promise<MaskResult> {
  // The CLI enforces the file size limit on the input it actually reads.
  if (typeof path !== "string" || !path || path === "-") {
    throw new TypeError("Provide a file path with an extension.");
  }
  return run(["--", path], options);
}

export async function redactFile(
  input: string,
  output: string,
  options: RedactOptions = {},
): Promise<RedactionReport> {
  for (const path of [input, output]) {
    if (typeof path !== "string" || !path || path === "-" || path.includes("\0")) {
      throw new TypeError("Provide local input and output file paths.");
    }
  }
  const extension = extname(input).toLowerCase();
  const format = extension === ".pdf" ? "pdf" : "png";
  if (format === "png" && !/^\.(png|jpe?g|webp|tiff?|bmp)$/.test(extension)) {
    throw new TypeError("Redaction input must be a PNG, JPEG, WebP, TIFF, BMP, or PDF file.");
  }

  const { args: flags, policy } = commonArgs(options);
  const args = ["--redact", "--report", ...flags];
  if (Object.keys(options).some((key) =>
    !["binary", "termsFile", "fields", "lang", "wholeLine", "strict", "policy"].includes(key)
  )) {
    throw new TypeError("Unsupported redaction option.");
  }
  if (options.wholeLine !== undefined && typeof options.wholeLine !== "boolean") {
    throw new TypeError("The wholeLine option must be a boolean.");
  }
  if (options.wholeLine) args.push("--whole-line");
  // Keep a flag-shaped output name from being parsed as a CLI option.
  args.push("-o", output.startsWith("-") ? `.${sep}${output}` : output, "--", input);
  const binary = options.binary;

  const source = await stat(input).catch(() => undefined);
  if (!source?.isFile()) throw new Error("Redaction input must be an accessible regular file.");
  const destination = await lstat(output).catch((error: NodeJS.ErrnoException) => {
    if (error.code !== "ENOENT") throw new Error("Could not check the redaction output path.");
    return undefined;
  });
  if (destination) throw new Error("Redaction output path already exists.");

  // The CLI also refuses to overwrite a destination created after the check.
  return runCli(args, binary, (bytes) => {
    const { text: _, ...report } = parseReport(bytes, policy);
    if (report.format !== format) throw new Error();
    return { ...report, format };
  }, undefined, "stderr");
}

function checkInputSize(size: number): void {
  if (size > MAX_INPUT) {
    throw new Error("Masking input exceeds 32 MiB.");
  }
}

function run(
  inputArgs: string[],
  options: MaskOptions = {},
  input?: Uint8Array | string,
): Promise<MaskResult> {
  const { args: flags, policy } = commonArgs(options);
  const args = ["--json", ...flags];
  if (Object.keys(options).some((key) =>
    !["binary", "termsFile", "fields", "lang", "ocrAll", "encoding", "strict", "policy"].includes(key)
  )) {
    throw new TypeError("Unsupported masking option.");
  }
  if (options.encoding !== undefined && typeof options.encoding !== "string") {
    throw new TypeError("The encoding option must be a string.");
  }
  if (options.ocrAll !== undefined && typeof options.ocrAll !== "boolean") {
    throw new TypeError("The ocrAll option must be a boolean.");
  }
  if (options.ocrAll) args.push("--ocr-all");
  if (options.encoding !== undefined && typeof input !== "string") {
    args.push("--encoding=" + options.encoding);
  }
  args.push(...inputArgs);
  return runCli(args, options.binary, (bytes) => {
    const { text, ...report } = parseReport(bytes, policy);
    if (typeof text !== "string" || Buffer.byteLength(text, "utf8") > MAX_OUTPUT) {
      throw new Error();
    }
    return { text, ...report };
  }, input);
}

function commonArgs(options: CommonOptions): { args: string[]; policy: Policy | undefined } {
  if (typeof options !== "object" || options === null || Array.isArray(options)) {
    throw new TypeError("Masking options must be an object.");
  }
  for (const key of ["binary", "termsFile", "lang"] as const) {
    if (options[key] !== undefined && typeof options[key] !== "string") {
      throw new TypeError(`The ${key} option must be a string.`);
    }
  }
  if (options.fields !== undefined && !Array.isArray(options.fields)) {
    throw new TypeError("The fields option must be an array of strings.");
  }
  if (options.strict !== undefined && typeof options.strict !== "boolean") {
    throw new TypeError("The strict option must be a boolean.");
  }
  const policy = options.policy;
  if (policy !== undefined && policy !== "jp-appi") {
    throw new TypeError('The policy option must be "jp-appi".');
  }
  const args: string[] = options.strict ? ["--strict"] : [];
  // Attached values cannot become separate flags, even when they start with "-".
  if (policy !== undefined) args.push(`--policy=${policy}`);
  if (options.termsFile !== undefined) args.push(`--terms-file=${options.termsFile}`);
  for (const field of options.fields ?? []) {
    if (typeof field !== "string") throw new TypeError("Each field must be a string.");
    args.push(`--field=${field}`);
  }
  if (options.lang !== undefined) args.push(`--lang=${options.lang}`);
  return { args, policy };
}

function runCli<T>(
  args: string[],
  binary: string | undefined,
  parse: (bytes: Buffer) => T,
  input?: Uint8Array | string,
  responseStream: "stdout" | "stderr" = "stdout",
): Promise<T> {
  return new Promise((resolve, reject) => {
    let child: ChildProcess;
    try {
      child = spawn(binary ?? "sumimask", args, {
        shell: false,
        windowsHide: true,
        stdio: [input === undefined ? "ignore" : "pipe", "pipe", responseStream === "stderr" ? "pipe" : "ignore"],
      });
    } catch {
      reject(new Error("Could not start the Sumimask CLI."));
      return;
    }

    const chunks: Buffer[] = [];
    let size = 0;
    let failure: Error | undefined;

    function fail(message: string): void {
      if (failure) return;
      failure = new Error(message);
      chunks.length = 0;
      if (child.pid !== undefined) {
        child.kill("SIGKILL");
      }
    }

    child.on("error", () => fail("Could not run the Sumimask CLI."));
    child.stdin?.on("error", () => fail("Could not write input to the Sumimask CLI."));
    child.stdout?.on("error", () => fail("Could not read output from the Sumimask CLI."));
    if (responseStream === "stderr") {
      child.stderr?.on("error", () => fail("Could not read output from the Sumimask CLI."));
      child.stdout?.on("data", () => fail("The Sumimask CLI returned an unexpected response."));
    }
    child[responseStream]?.on("data", (chunk: Buffer) => {
      if (failure) return;
      size += chunk.length;
      if (size > MAX_JSON) {
        fail("Sumimask CLI output exceeds the response size limit.");
        return;
      }
      chunks.push(chunk);
    });
    child.once("close", (code) => {
      if (failure) {
        reject(failure);
        return;
      }
      if (code !== 0) {
        reject(new Error("The Sumimask CLI failed."));
        return;
      }
      if (child.stdin && !child.stdin.writableFinished) {
        reject(new Error("Could not write input to the Sumimask CLI."));
        return;
      }
      try {
        resolve(parse(Buffer.concat(chunks, size)));
      } catch {
        reject(new Error("The Sumimask CLI returned an invalid or oversized response."));
      }
    });

    try {
      if (input !== undefined) child.stdin?.end(input);
    } catch {
      fail("Could not write input to the Sumimask CLI.");
    }
  });
}

function parseReport(bytes: Buffer, expectedPolicy: Policy | undefined): Omit<MaskResult, "text"> & { text?: unknown } {
  const result: unknown = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes));
  if (typeof result !== "object" || result === null) throw new Error();

  const { text, format, counts, warnings, policy, review } = result as Partial<MaskResult>;
  if (
    typeof format !== "string" ||
    typeof counts !== "object" ||
    counts === null ||
    Array.isArray(counts) ||
    !Object.values(counts).every((count) => Number.isSafeInteger(count) && count >= 0) ||
    !Array.isArray(warnings) ||
    !warnings.every((warning) => typeof warning === "string")
  ) {
    throw new Error();
  }
  const report = { text, format, counts, warnings };
  if (expectedPolicy === undefined) return report;

  if (policy !== expectedPolicy || !Array.isArray(review) || !review.every((code, index) =>
    REVIEW_CODES.includes(code) && (index === 0 || review[index - 1] < code)
  )) {
    throw new Error();
  }
  return { ...report, policy, review };
}
