const assert = require("node:assert/strict");
const { mkdtemp, rm, writeFile } = require("node:fs/promises");
const { tmpdir } = require("node:os");
const { join, resolve } = require("node:path");
const test = require("node:test");
const { maskText, maskBytes, maskFile } = require("@byteflare-co/sumimask");

const binary = resolve(__dirname, "../../target/debug", process.platform === "win32" ? "sumimask.exe" : "sumimask");
const options = { binary };
const address = "demo@example.com";

test("masks UTF-8 text through the Rust CLI", async () => {
  const text = await maskText(`連絡先: ${address}`, options);
  assert.match(text, /^連絡先: /u);
  assert.ok(!text.includes(address));
});

test("masks CSV bytes and additional fields", async () => {
  const input = Buffer.from(`label,contact,account,note\nDemo,${address},Example account,Example note\n`);
  const result = await maskBytes(input, "csv", {
    ...options,
    fields: ["account", "note"],
  });
  assert.equal(result.format, "csv");
  assert.match(result.text, /^label,contact,account,note\r?\nDemo,/u);
  for (const value of [address, "Example account", "Example note"]) {
    assert.ok(!result.text.includes(value));
  }
  assert.ok(Object.values(result.counts).some((count) => count > 0));
  assert.ok(Array.isArray(result.warnings));
});

test("infers a file format and accepts a terms path with spaces", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "sumimask-ts-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const file = join(dir, "example input.txt");
  const termsFile = join(dir, "example terms.txt");
  await writeFile(file, "Demo Project: SampleTermExample");
  await writeFile(termsFile, "SampleTermExample\n");
  const result = await maskFile(file, { ...options, termsFile });
  assert.equal(result.format, "txt");
  assert.match(result.text, /^Demo Project: /u);
  assert.ok(!result.text.includes("SampleTermExample"));
});

test("rejects a flag-shaped format and keeps the input out of errors", async () => {
  await assert.rejects(
    maskBytes(Buffer.from(address), "--help", options),
    /^(Error: )?(The Sumimask CLI failed\.|Could not write input to the Sumimask CLI\.)$/,
  );
});

test("reports missing executables without exposing their paths", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "sumimask-ts-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  await assert.rejects(
    maskText(address, { binary: join(dir, "missing executable") }),
    { message: "Could not run the Sumimask CLI." },
  );
});

test("rejects input larger than 32 MiB before starting the CLI", async () => {
  const maxInput = 32 * 1024 * 1024;
  await assert.rejects(maskBytes(new Uint8Array(maxInput + 1), "txt", options), {
    message: "Masking input exceeds 32 MiB.",
  });
  await assert.rejects(maskText("あ".repeat(Math.floor(maxInput / 3) + 1), options), {
    message: "Masking input exceeds 32 MiB.",
  });
});

test("shares the same structured result as Python and Rust", async () => {
  const csv = Buffer.from("氏名,email,visit_code\n見本 太郎,demo@example.org,private\n", "utf16le");
  const result = await maskBytes(csv, "csv", { binary, fields: ["visitCode"], encoding: "utf-16le" });
  assert.deepEqual(result, {
    text: "氏名,email,visit_code\n[NAME],[EMAIL],[CUSTOM]\n",
    counts: { NAME: 1, EMAIL: 1, CUSTOM: 1 },
    warnings: [],
    format: "csv",
  });
});

test("a text string is UTF-8 even when a file encoding is configured", async () => {
  assert.equal(await maskText(address, { binary, encoding: "utf-16le" }), "[EMAIL]");
});

test("invalid options cannot silently skip a requested field or change modes", async () => {
  const input = Buffer.from("account\nExample\n");
  for (const fields of ["account", ["account", 0], Array(1), null]) {
    await assert.rejects(maskBytes(input, "csv", { binary, fields }), TypeError);
  }
  for (const invalid of [null, "account", [], { binary: 1 }, { termsFile: [] },
    { ocrAll: "false" }, { lang: false }, { encoding: null }]) {
    await assert.rejects(maskText(address, invalid), TypeError);
  }
});

test("file input never treats a dash as empty stdin", async () => {
  for (const path of ["-", "", undefined, 1]) {
    await assert.rejects(maskFile(path, options), TypeError);
  }
});
