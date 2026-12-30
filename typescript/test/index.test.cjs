const assert = require("node:assert/strict");
const childProcess = require("node:child_process");
const { mkdtemp, readFile, rm, writeFile } = require("node:fs/promises");
const { tmpdir } = require("node:os");
const { join, resolve } = require("node:path");
const test = require("node:test");
const { maskText, maskBytes, maskFile, redactFile } = require("@byteflare-co/sumimask");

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

test("passes jp-appi to the CLI and returns review codes alongside masking results", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "sumimask-ts-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const file = join(dir, "example.txt");
  const appiOptions = { ...options, policy: "jp-appi" };
  const input = "病歴：架空値\n旅券番号：AB12345\n宿泊日\n顔認証\n宿泊日";
  const expected = "病歴：[JP_SENSITIVE]\n旅券番号：[JP_IDENTIFIER]\n宿泊日\n顔認証\n宿泊日";
  await writeFile(file, input);
  const result = await maskBytes(Buffer.from(input), "txt", appiOptions);
  assert.equal(result.text, expected);
  assert.equal(result.policy, "jp-appi");
  assert.deepEqual(result.review, ["BIOMETRIC", "LINKAGE", "SPECIAL_CARE"]);
  assert.equal(await maskText(input, appiOptions), expected);
  assert.deepEqual(await maskFile(file, appiOptions), result);

  const plain = await maskBytes(Buffer.from("plain"), "txt", appiOptions);
  assert.equal(plain.text, "plain");
  assert.equal(plain.policy, "jp-appi");
  assert.deepEqual(plain.review, []);
});

test("all entry points reject invalid policies before starting the CLI", async (t) => {
  const spawn = t.mock.method(childProcess, "spawn", () => assert.fail("Unexpected CLI call"));
  for (const policy of ["", "JP-APPI", "jp-appi ", null, false, ["jp-appi"]]) {
    const invalid = { binary, policy };
    const error = { name: "TypeError", message: 'The policy option must be "jp-appi".' };
    await assert.rejects(maskText(address, invalid), error);
    await assert.rejects(maskBytes(Buffer.from(address), "txt", invalid), error);
    await assert.rejects(maskFile("in.txt", invalid), error);
    await assert.rejects(redactFile("in.png", "out.png", invalid), error);
  }
  assert.equal(spawn.mock.callCount(), 0);
});

test("maskText rejects an old CLI response when jp-appi is requested", async (t) => {
  const spawn = childProcess.spawn;
  const report = { text: "plain", format: "txt", counts: {}, warnings: [] };
  const script = `
    process.stdin.resume();
    process.stdin.on("end", () => process.stdout.write(${JSON.stringify(JSON.stringify(report))}));
  `;
  t.mock.method(childProcess, "spawn", (command, args, spawnOptions) => {
    assert.equal(command, binary);
    assert.deepEqual(args, ["--json", "--policy=jp-appi", "--format=txt"]);
    return spawn(process.execPath, ["-e", script], spawnOptions);
  });
  await assert.rejects(maskText("plain", { ...options, policy: "jp-appi" }), {
    message: "The Sumimask CLI returned an invalid or oversized response.",
  });
});

test("invalid options cannot silently skip a requested field or change modes", async () => {
  const input = Buffer.from("account\nExample\n");
  await assert.rejects(maskBytes(input, "csv", { binary, field: "account" }), TypeError);
  await assert.rejects(maskText(address, { binary, wholeLine: true }), TypeError);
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

test("redaction rejects invalid paths and options before starting the CLI", async (t) => {
  const spawn = t.mock.method(childProcess, "spawn", () => assert.fail("Unexpected CLI call"));
  for (const path of ["-", "", undefined, 1, "bad\0path.png"]) {
    await assert.rejects(redactFile(path, "out.png"), TypeError);
    await assert.rejects(redactFile("in.png", path), TypeError);
  }
  await assert.rejects(redactFile("in.txt", "out.png"), TypeError);
  for (const invalid of [null, [], { binary: false }, { lang: 1 }, { termsFile: [] },
    { fields: [1] }, { wholeLine: "false" }, { ocrAll: true }, { encoding: "utf-8" },
    { check: true }, { json: true }]) {
    await assert.rejects(redactFile("in.png", "out.png", invalid), TypeError);
  }
  assert.equal(spawn.mock.callCount(), 0);
});

test("redaction rejects missing inputs and occupied output paths", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "sumimask-ts-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const spawn = t.mock.method(childProcess, "spawn", () => assert.fail("Unexpected CLI call"));
  const input = join(dir, "example.png");
  const output = join(dir, "output.png");
  await assert.rejects(redactFile(input, output), {
    message: "Redaction input must be an accessible regular file.",
  });
  await writeFile(input, "placeholder");
  await writeFile(output, "keep this");
  for (const path of [output, input, dir]) {
    await assert.rejects(redactFile(input, path), {
      message: "Redaction output path already exists.",
    });
  }
  assert.equal(await readFile(output, "utf8"), "keep this");
  assert.equal(spawn.mock.callCount(), 0);
});

test("redaction passes file arguments and reads only a valid stderr report", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "sumimask-ts-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const input = join(dir, "example input.JPG");
  const output = join(dir, "redacted output.png");
  await writeFile(input, "placeholder");
  const spawn = childProcess.spawn;
  const report = { format: "png", counts: { CUSTOM: 1 }, warnings: [] };
  let script = `
    require("node:fs").writeFileSync(process.argv[1], "redacted", { flag: "wx" });
    process.stderr.write(${JSON.stringify(JSON.stringify(report))});
  `;
  t.mock.method(childProcess, "spawn", (command, args, spawnOptions) => {
    assert.equal(command, binary);
    assert.deepEqual(args, [
      "--redact", "--report", "--terms-file=example terms.txt", "--field=--example",
      "--lang=jpn+eng", "--whole-line", "-o", output, "--", input,
    ]);
    assert.equal(spawnOptions.shell, false);
    return spawn(process.execPath, ["-e", script, output], spawnOptions);
  });
  const redactOptions = {
    binary, termsFile: "example terms.txt", fields: ["--example"], lang: "jpn+eng", wholeLine: true,
  };
  assert.deepEqual(await redactFile(input, output, redactOptions), report);
  assert.equal(await readFile(output, "utf8"), "redacted");
  await rm(output);

  for (const response of ['{}', JSON.stringify({ ...report, format: "pdf" }),
    JSON.stringify({ ...report, counts: { CUSTOM: -1 } }), JSON.stringify(report).repeat(2)]) {
    script = `process.stderr.write(${JSON.stringify(response)});`;
    await assert.rejects(redactFile(input, output, redactOptions), {
      message: "The Sumimask CLI returned an invalid or oversized response.",
    });
  }

  script = `process.stderr.write(process.argv[1]); process.exitCode = 2;`;
  await assert.rejects(redactFile(input, output, redactOptions), {
    message: "The Sumimask CLI failed.",
  });

  script = `process.stdout.write(process.argv[1]);`;
  await assert.rejects(redactFile(input, output, redactOptions), {
    message: "The Sumimask CLI returned an unexpected response.",
  });
});

test("redaction returns jp-appi review codes and rejects invalid policy reports", async (t) => {
  const dir = await mkdtemp(join(tmpdir(), "sumimask-ts-"));
  t.after(() => rm(dir, { recursive: true, force: true }));
  const input = join(dir, "example.png");
  const output = join(dir, "redacted.png");
  await writeFile(input, "placeholder");
  const spawn = childProcess.spawn;
  const legacyReport = { format: "png", counts: {}, warnings: [] };
  let report = { ...legacyReport, policy: "jp-appi", review: ["BIOMETRIC", "LINKAGE"] };
  t.mock.method(childProcess, "spawn", (command, args, spawnOptions) => {
    assert.equal(command, binary);
    assert.deepEqual(args, ["--redact", "--report", "--policy=jp-appi", "-o", output, "--", input]);
    const script = `process.stderr.write(${JSON.stringify(JSON.stringify(report))});`;
    return spawn(process.execPath, ["-e", script], spawnOptions);
  });
  const redactOptions = { ...options, policy: "jp-appi" };
  assert.deepEqual(await redactFile(input, output, redactOptions), report);

  for (const invalid of [
    legacyReport,
    { ...legacyReport, review: [] },
    { ...legacyReport, policy: "jp-appi" },
    { ...report, policy: "JP-APPI" },
    { ...report, review: "LINKAGE" },
    { ...report, review: [42] },
    { ...report, review: ["UNKNOWN"] },
    { ...report, review: ["LINKAGE", "LINKAGE"] },
    { ...report, review: ["LINKAGE", "BIOMETRIC"] },
  ]) {
    report = invalid;
    await assert.rejects(redactFile(input, output, redactOptions), {
      message: "The Sumimask CLI returned an invalid or oversized response.",
    });
  }
});
