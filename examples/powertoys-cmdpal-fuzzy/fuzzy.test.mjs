import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import { rankCommands } from "./fuzzy.ts";

const DIR = path.dirname(fileURLToPath(import.meta.url));
const CASES_PATH = path.join(DIR, ".blood-anything", "units", "fuzzy_py_rank_commands", "cases.jsonl");
const RUST_BIN = path.join(DIR, "rust_port", "target", "release", "powertoys_fuzzy_bench");
const CSHARP_DLL = path.join(DIR, "csharp_orig", "bin", "Release", "net10.0", "CmdPalFuzzyOrig.dll");

function loadCases() {
  return fs.readFileSync(CASES_PATH, "utf8").trim().split("\n").map((l) => JSON.parse(l));
}

test("Original C#, Rust, Blood cdylib, TS, and Python match on all recorded cases", () => {
  const cases = loadCases();
  assert.ok(cases.length >= 12, `expected >= 12 recorded cases, got ${cases.length}`);
  const payloads = cases.map((c) => c.args_before[0].v);
  const jsonlInput = payloads.map((p) => JSON.stringify(p)).join("\n") + "\n";

  // 1. Original PowerToys C# oracle
  const csRes = spawnSync("dotnet", [CSHARP_DLL, "--verify-jsonl"], { input: jsonlInput, encoding: "utf8" });
  assert.equal(csRes.status, 0, csRes.stderr);
  const csOut = csRes.stdout.trim().split("\n").map((l) => JSON.parse(l));

  // 2. Rust port oracle
  const ruRes = spawnSync(RUST_BIN, ["--verify-jsonl"], { input: jsonlInput, encoding: "utf8" });
  assert.equal(ruRes.status, 0, ruRes.stderr);
  const ruOut = ruRes.stdout.trim().split("\n").map((l) => JSON.parse(l));

  // 3. Python + Blood cdylib wrapper oracle
  const pyScript = [
    "import json, sys",
    `sys.path.insert(0, ${JSON.stringify(DIR)})`,
    `sys.path.insert(0, ${JSON.stringify(path.join(DIR, "blood", "fuzzy_py_rank_commands"))})`,
    "from fuzzy import rank_commands",
    "from ba_fuzzy_py_rank_commands_wrapper import call_blood, BloodPortedError",
    "for line in sys.stdin:",
    "    p = json.loads(line)",
    "    try:",
    "        py = {'ok': True, 'value': rank_commands(p)}",
    "    except Exception as e:",
    "        py = {'ok': False, 'error_type': type(e).__name__, 'message': str(e)}",
    "    try:",
    "        bl = {'ok': True, 'value': call_blood('rank_commands', p)}",
    "    except BloodPortedError as e:",
    "        bl = {'ok': False, 'error_type': e.error_type, 'message': e.message}",
    "    print(json.dumps({'py': py, 'bl': bl}, separators=(',', ':')))",
  ].join("\n");
  const pyRes = spawnSync("python3", ["-c", pyScript], { input: jsonlInput, encoding: "utf8" });
  assert.equal(pyRes.status, 0, pyRes.stderr);
  const pyBlOut = pyRes.stdout.trim().split("\n").map((l) => JSON.parse(l));

  for (let i = 0; i < cases.length; i++) {
    const c = cases[i];
    let ts;
    try {
      ts = { ok: true, value: rankCommands(payloads[i]) };
    } catch (e) {
      ts = { ok: false, error_type: "ValueError", message: e instanceof Error ? e.message : String(e) };
    }
    const { py, bl } = pyBlOut[i];
    const cs = csOut[i];
    const ru = ruOut[i];

    if (c.outcome.status === "return") {
      const exp = { ok: true, value: c.outcome.value.v };
      assert.deepEqual(cs, exp, `C# mismatch on case ${i + 1}`);
      assert.deepEqual(ru, exp, `Rust mismatch on case ${i + 1}`);
      assert.deepEqual(bl, exp, `Blood mismatch on case ${i + 1}`);
      assert.deepEqual(ts, exp, `TS mismatch on case ${i + 1}`);
      assert.deepEqual(py, exp, `Python mismatch on case ${i + 1}`);
    } else {
      const exp = { ok: false, error_type: c.outcome.value.error_type, message: c.outcome.value.message };
      assert.deepEqual(cs, exp, `C# error mismatch on case ${i + 1}`);
      assert.deepEqual(ru, exp, `Rust error mismatch on case ${i + 1}`);
      assert.deepEqual(bl, exp, `Blood error mismatch on case ${i + 1}`);
      assert.deepEqual(ts, exp, `TS error mismatch on case ${i + 1}`);
      assert.deepEqual(py, exp, `Python error mismatch on case ${i + 1}`);
    }
  }
});
