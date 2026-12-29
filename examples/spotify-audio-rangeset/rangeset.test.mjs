import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import { simulateAudioStream } from "./rangeset.ts";

const DIR = path.dirname(fileURLToPath(import.meta.url));
const CASES_PATH = path.join(
  DIR,
  ".blood-anything",
  "units",
  "rangeset_py_simulate_audio_stream",
  "cases.jsonl",
);
const RUST_BIN = path.join(
  DIR,
  "rust_orig",
  "target",
  "release",
  "spotify_rangeset_bench",
);

function loadCases() {
  const lines = fs.readFileSync(CASES_PATH, "utf8").trim().split("\n");
  return lines.map((line) => JSON.parse(line));
}

function decodeCanonicalStr(val) {
  assert.equal(val.t, "Str");
  return val.v;
}

test("TS, Python, Original Rust, and Blood cdylib match on all recorded cases", () => {
  const cases = loadCases();
  assert.ok(cases.length >= 10, `expected >= 10 recorded cases, got ${cases.length}`);

  const payloads = cases.map((c) => decodeCanonicalStr(c.args_before[0]));

  // 1. Original Rust oracle
  const rustInput = payloads.map((p) => JSON.stringify(p)).join("\n") + "\n";
  const rustRes = spawnSync(RUST_BIN, ["--verify-jsonl"], {
    input: rustInput,
    encoding: "utf8",
  });
  assert.equal(rustRes.status, 0, rustRes.stderr);
  const rustOut = rustRes.stdout.trim().split("\n").map((l) => JSON.parse(l));
  assert.equal(rustOut.length, cases.length);

  // 2. Python + Blood cdylib wrapper oracle
  const pyScript = [
    "import json, sys",
    `sys.path.insert(0, ${JSON.stringify(DIR)})`,
    `sys.path.insert(0, ${JSON.stringify(path.join(DIR, "blood", "rangeset_py_simulate_audio_stream"))})`,
    "from rangeset import simulate_audio_stream",
    "from ba_rangeset_py_simulate_audio_stream_wrapper import call_blood, BloodPortedError",
    "for line in sys.stdin:",
    "    p = json.loads(line)",
    "    try:",
    "        py = {'ok': True, 'value': simulate_audio_stream(p)}",
    "    except Exception as e:",
    "        py = {'ok': False, 'error_type': type(e).__name__, 'message': str(e)}",
    "    try:",
    "        bl = {'ok': True, 'value': call_blood('simulate_audio_stream', p)}",
    "    except BloodPortedError as e:",
    "        bl = {'ok': False, 'error_type': e.error_type, 'message': e.message}",
    "    print(json.dumps({'py': py, 'bl': bl}, separators=(',', ':')))",
  ].join("\n");
  const pyRes = spawnSync("python3", ["-c", pyScript], {
    input: rustInput,
    encoding: "utf8",
  });
  assert.equal(pyRes.status, 0, pyRes.stderr);
  const pyBlOut = pyRes.stdout.trim().split("\n").map((l) => JSON.parse(l));
  assert.equal(pyBlOut.length, cases.length);

  for (let i = 0; i < cases.length; i++) {
    const c = cases[i];
    const payload = payloads[i];
    let ts;
    try {
      ts = { ok: true, value: simulateAudioStream(payload) };
    } catch (e) {
      ts = { ok: false, error_type: "ValueError", message: e instanceof Error ? e.message : String(e) };
    }
    const { py, bl } = pyBlOut[i];
    const ru = rustOut[i];

    if (c.outcome.status === "return") {
      const expected = decodeCanonicalStr(c.outcome.value);
      assert.deepEqual(ts, { ok: true, value: expected }, `TS mismatch on case ${i + 1}`);
      assert.deepEqual(py, { ok: true, value: expected }, `Python mismatch on case ${i + 1}`);
      assert.deepEqual(ru, { ok: true, value: expected }, `Rust mismatch on case ${i + 1}`);
      assert.deepEqual(bl, { ok: true, value: expected }, `Blood mismatch on case ${i + 1}`);
    } else {
      const expErr = { ok: false, error_type: c.outcome.value.error_type, message: c.outcome.value.message };
      assert.deepEqual(ts, expErr, `TS error mismatch on case ${i + 1}`);
      assert.deepEqual(py, expErr, `Python error mismatch on case ${i + 1}`);
      assert.deepEqual(ru, expErr, `Rust error mismatch on case ${i + 1}`);
      assert.deepEqual(bl, expErr, `Blood error mismatch on case ${i + 1}`);
    }
  }
});
