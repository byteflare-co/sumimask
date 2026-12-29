import { spawn, type ChildProcess } from "node:child_process";
import { TextDecoder, types } from "node:util";

const MAX_INPUT = 32 * 1024 * 1024;
const MAX_OUTPUT = 16 * 1024 * 1024;
// A single input byte can expand into a six-byte JSON escape (e.g. \u0000).
const MAX_JSON = 6 * MAX_OUTPUT + 1024 * 1024;

export interface MaskOptions {
  binary?: string;
  termsFile?: string;
  fields?: readonly string[];
  ocrAll?: boolean;
  lang?: string;
  encoding?: string;
}

export interface MaskResult {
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
  if (typeof options !== "object" || options === null || Array.isArray(options)) {
    throw new TypeError("Masking options must be an object.");
  }
  for (const key of ["binary", "termsFile", "lang", "encoding"] as const) {
    if (options[key] !== undefined && typeof options[key] !== "string") {
      throw new TypeError(`The ${key} option must be a string.`);
    }
  }
  if (options.ocrAll !== undefined && typeof options.ocrAll !== "boolean") {
    throw new TypeError("The ocrAll option must be a boolean.");
  }
  if (options.fields !== undefined && !Array.isArray(options.fields)) {
    throw new TypeError("The fields option must be an array of strings.");
  }
  const args = ["--json"];
  // Attached values cannot become separate flags, even when they start with "-".
  if (options.termsFile !== undefined) args.push(`--terms-file=${options.termsFile}`);
  for (const field of options.fields ?? []) {
    if (typeof field !== "string") throw new TypeError("Each field must be a string.");
    args.push(`--field=${field}`);
  }
  if (options.ocrAll) args.push("--ocr-all");
  if (options.lang !== undefined) args.push(`--lang=${options.lang}`);
  if (options.encoding !== undefined && typeof input !== "string") {
    args.push("--encoding=" + options.encoding);
  }
  args.push(...inputArgs);

  return new Promise((resolve, reject) => {
    let child: ChildProcess;
    try {
      child = spawn(options.binary ?? "sumimask", args, {
        shell: false,
        windowsHide: true,
        stdio: [input === undefined ? "ignore" : "pipe", "pipe", "ignore"],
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
    child.stdout?.on("data", (chunk: Buffer) => {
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
        resolve(parseResult(Buffer.concat(chunks, size)));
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

function parseResult(bytes: Buffer): MaskResult {
  const result: unknown = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes));
  if (typeof result !== "object" || result === null) throw new Error();

  const { text, format, counts, warnings } = result as Partial<MaskResult>;
  if (
    typeof text !== "string" ||
    Buffer.byteLength(text, "utf8") > MAX_OUTPUT ||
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
  return { text, format, counts, warnings };
}
