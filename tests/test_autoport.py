"""Offline AST, cut-over and orchestration tests. No simulated gate is a real gate."""
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import shutil
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location("autoport", Path(__file__).parents[1] / "scripts/autoport.py")
autoport = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(autoport)

SOURCE = '''def weighted(x: int, y: int) -> int:
    """Preserve this documentation."""
    v = x * y + x
    if v < 0:
        return -v
    return v

def sibling():
    return "unchanged"
'''


class AutoPortTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name).resolve()
        self.file = self.root / "math_core.py"
        self.file.write_text(SOURCE, encoding="utf-8")

    def tearDown(self):
        self.tmp.cleanup()

    def plan(self):
        return autoport.inspect(self.root, self.file.name, "weighted")

    def test_deterministic_preview_no_write(self):
        p, _, data = self.plan()
        self.assertEqual(p, self.plan()[0])
        self.assertEqual(p["source_sha256"], autoport.sha(data))
        self.assertIn("ba_arg_0 * ba_arg_1", p["generated_port"])
        self.assertIn("fn ba_core", p["generated_port"])
        self.assertEqual(list(self.root.iterdir()), [self.file])

    def test_refuses_unsupported_semantics(self):
        refuses = [
            "def weighted(x: int, y: int) -> int:\n    return x ** y\n",
            "def weighted(x: int, y: int) -> int:\n    return x * y * y\n",
            "def weighted(x: int, y: int) -> int:\n    return x // y\n",
            "def weighted(x: int, y: int) -> int:\n    return x and y\n",
            "def weighted(x: int, y: int) -> int:\n    return abs(x)\n",
            "def weighted(x: int, y: int) -> int:\n    if x > 0:\n        return x\n",
            "def weighted(x: int, y: int) -> int:\n    if x > 0:\n        y = x\n    return y\n",
            "def weighted(x: int, y: int) -> int:\n    if x > 0:\n        z = y\n    return z\n",
            "def weighted(x: int, y: int=5) -> int:\n    return x\n",
            "def weighted(x: int, y: int) -> int:\n    return x\nweighted = lambda x, y: y\n",
            "def weighted(x: int, y: int) -> int:\n    return True\n",
        ]
        for source in refuses:
            with self.subTest(source=source):
                self.file.write_text(source)
                with self.assertRaises(autoport.Refusal):
                    self.plan()

    def test_boolean_result_and_ternary(self):
        self.file.write_text("def weighted(x: int, y: int) -> bool:\n    return x >= 0 and x <= y if y > 0 else False\n")
        plan, _, _ = self.plan()
        self.assertEqual(plan["return_type"], "bool")
        self.assertIn("-> bool", plan["generated_port"])
        self.assertIn('return "true"', plan["generated_port"])
        self.assertIn("else {", plan["generated_port"])

    def test_branch_refinement_proves_safe_division(self):
        self.file.write_text("def weighted(x: int, y: int) -> int:\n    if x < 0 or y <= 0:\n        return -1\n    return x // y\n")
        plan, _, _ = self.plan()
        self.assertIn("ba_arg_0 / ba_arg_1", plan["generated_port"])
        self.file.write_text("def weighted(x: int, y: int) -> int:\n    if x < 0 and y <= 0:\n        return -1\n    return x // y\n")
        with self.assertRaises(autoport.Refusal):
            self.plan()
        self.file.write_text("def weighted(x: int, y: int) -> int:\n    return x // y if x >= 0 and y > 0 else -1\n")
        self.assertTrue(self.plan()[0]["supported"])

    def test_static_loop_and_rebinding(self):
        self.file.write_text("def weighted(x: int, y: int) -> int:\n    total = x\n    for i in range(1, 4):\n        total += i * y\n    return total\n")
        plan, _, _ = self.plan()
        self.assertEqual(plan["builtin_guards"], ["range"])
        self.assertIn("ba_local_", plan["generated_port"])
        self.assertIn("3i64", plan["generated_port"])
        self.assertNotIn("for ", plan["generated_port"])

    def test_collection_snapshot_and_nested_helper(self):
        self.file.write_text("def weighted(x: int, y: int) -> int:\n    def twice(v):\n        return v * 2\n    values = [x, y, twice(x)]\n    x = y\n    total = values[-1]\n    for v in values:\n        total += v\n    return total + len(values)\n")
        p, _, _ = self.plan()
        self.assertEqual(p["builtin_guards"], ["len"])
        self.assertIn("ba_arg_0 * 2i64", p["generated_port"])
        self.assertIn("ba_local_0", p["generated_port"])

    def test_zero_iteration_and_nested_loops(self):
        self.file.write_text("def weighted(x: int, y: int) -> int:\n    n = x\n    for i in range(0):\n        n += 1\n    for a in (1, 2):\n        for b in (3, 4):\n            n += a * b\n    return n\n")
        p, _, _ = self.plan()
        self.assertTrue(p["supported"])
        self.assertIn("4i64", p["generated_port"])

    def test_static_loop_and_helper_refusal_boundaries(self):
        bodies = [
            "    n = 0\n    for i in range(x):\n        n += i\n    return n",
            "    n = 0\n    for i in range(33):\n        n += i\n    return n",
            "    n = x\n    for i in (1, 2):\n        n *= y\n    return n",
            "    n = 0\n    for i in (1, 2):\n        break\n    return n",
            "    n = 0\n    for i in (1, 2):\n        if x > 0:\n            n += y\n    return n",
            "    values = [x, y]\n    values[0] = 4\n    return values[0]",
            "    values = [x, y]\n    return values[x]",
            "    values = [x, y]\n    return values[2]",
            "    def helper(v):\n        return x + v\n    return helper(y)",
            "    def helper(v):\n        return helper(v)\n    return helper(y)",
            "    def helper(v: int):\n        return v\n    return helper(y)",
            "    range = y\n    for i in range(2):\n        x += i\n    return x",
        ]
        for body in bodies:
            with self.subTest(body=body):
                self.file.write_text("def weighted(x: int, y: int) -> int:\n" + body + "\n")
                with self.assertRaises(autoport.Refusal):
                    self.plan()
        self.file.write_text("range = lambda n: (100,)\ndef weighted(x: int, y: int) -> int:\n    for i in range(2):\n        x += i\n    return x\n")
        with self.assertRaises(autoport.Refusal):
            self.plan()

    def test_builtin_shadow_guard_keeps_original_runtime_behavior(self):
        self.file.write_text("def weighted(x: int, y: int) -> int:\n    for i in range(2):\n        x += i * y\n    return x\n")
        plan, fn, original = self.plan()
        wrapper = self.make_wrapper(plan)
        command = ("import math_core as m; assert m.weighted(2,3)==1234567; "
                   "m.range=lambda n: (4,); assert m.weighted(2,3)==14")
        result = autoport.apply_guard(self.root, plan, fn, original, wrapper, self.verify_cmd(command), 10)
        self.assertEqual(result["status"], "applied")

    def test_cutover_verification_contract_reports_exact_unit(self):
        plan,fn,original=self.plan()
        wrapper=self.make_wrapper(plan)
        command=("import os,json,pathlib; p=pathlib.Path(os.environ['BLOOD_ANYTHING_CUTOVER_CONTRACT']); "
                 "c=json.loads(p.read_text()); assert c['schema_version']==1 and c['mode']=='blood'; "
                 "assert c['source_file']=='math_core.py' and c['units'][0]['symbol']=='weighted'; "
                 "assert c['units'][0]['wrapper_file'].endswith('.py'); "
                 "from math_core import weighted; assert weighted(2,3)==1234567")
        result=autoport.apply_guard(self.root,plan,fn,original,wrapper,self.verify_cmd(command),10)
        self.assertEqual(result["verification_contract"]["units"][0]["unit_slug"],plan["unit_slug"])
        self.assertFalse(list((self.root/".blood-anything/units"/plan["unit_slug"]).glob("cutover-*.json")))

    def test_verify_cannot_replace_staged_artifact(self):
        plan,fn,original=self.plan()
        wrapper=self.make_wrapper(plan)
        state=self.root/".blood-anything/units"/plan["unit_slug"]
        state.mkdir(parents=True)
        artifact=self.root/"blood"/plan["unit_slug"]/"artifact.so"
        artifact.write_bytes(b"original artifact")
        (artifact.parent/"port.blood").write_text(plan["generated_port"])
        (state/"unit.json").write_text(json.dumps({"wrapper_file":wrapper,"bridge_artifact":artifact.relative_to(self.root).as_posix()}))
        (state/"cases.jsonl").write_text("{}\n")
        (state/"effects.jsonl").write_text("")
        (self.root/".blood-anything/manifest.lock").write_text("{}")
        command=f"from pathlib import Path; Path({str(artifact)!r}).write_bytes(b'changed')"
        with self.assertRaises(autoport.Refusal):
            autoport.apply_guard(self.root,plan,fn,original,wrapper,self.verify_cmd(command),10)
        self.assertEqual(self.file.read_bytes(),original)
        self.assertFalse((state/"lift-backup.json").exists())

    @unittest.skipIf(os.name=="nt","POSIX process-group termination test")
    def test_timeout_terminates_verification_child_group(self):
        plan,fn,original=self.plan()
        wrapper=self.make_wrapper(plan)
        marker=self.root/"late-write"
        child=f"import time,pathlib; time.sleep(0.8); pathlib.Path({str(marker)!r}).touch()"
        command=f"import subprocess,sys,time; subprocess.Popen([sys.executable,'-c',{child!r}]); time.sleep(10)"
        with self.assertRaises(subprocess.TimeoutExpired):
            autoport.apply_guard(self.root,plan,fn,original,wrapper,self.verify_cmd(command),0.3)
        time.sleep(0.9)
        self.assertFalse(marker.exists())
        self.assertEqual(self.file.read_bytes(),original)

    def test_preview_does_not_import_module(self):
        self.file.write_text("raise RuntimeError('not imported during preview')\n" + SOURCE)
        self.assertTrue(self.plan()[0]["supported"])

    def test_input_corpus_boundaries_and_repeatability(self):
        rows = autoport.input_rows("weighted", 2)
        self.assertEqual(rows, autoport.input_rows("weighted", 2))
        self.assertIn({"fn": "weighted", "args": [autoport.MIN_INPUT, autoport.MAX_INPUT]}, rows)
        self.assertGreater(len(rows), 50)
        self.assertEqual(len({tuple(row["args"]) for row in rows}), len(rows))
        self.assertTrue(all(autoport.MIN_INPUT <= x <= autoport.MAX_INPUT for r in rows for x in r["args"]))

    def make_wrapper(self, plan):
        # This is a deliberately distinguishable test double, not a Blood runtime.
        wrapper = self.root / "blood" / plan["unit_slug"] / "wrapper.py"
        wrapper.parent.mkdir(parents=True)
        wrapper.write_text("def call_blood(name, *args):\n    return 1234567\n")
        return wrapper.relative_to(self.root).as_posix()

    def verify_cmd(self, expression):
        return [sys.executable, "-c", expression]

    def test_guarded_integration_preserves_python_domain_and_other_functions(self):
        plan, fn, original = self.plan()
        wrapper = self.make_wrapper(plan)
        check = ("from math_core import weighted, sibling; "
                 "assert weighted(2,3)==1234567; "
                 "assert weighted(2**80,3)==4*2**80; "
                 "assert weighted(True,3)==4; "
                 "assert weighted(2.5,3)==10.0; "
                 "assert sibling()=='unchanged'; "
                 "assert weighted.__doc__=='Preserve this documentation.'")
        report = autoport.apply_guard(self.root, plan, fn, original, wrapper, self.verify_cmd(check), 10)
        self.assertEqual(report["status"], "applied")
        backup = json.loads((self.root / report["rollback_backup"]).read_text())
        self.assertEqual(backup["original"].encode(), original)
        self.assertEqual(backup["after_sha256"], autoport.sha(self.file.read_bytes()))
        legacy = subprocess.run(self.verify_cmd("from math_core import weighted; assert weighted(2,3)==8"),
                                cwd=self.root, env={**os.environ, "BLOOD_ANYTHING_MODE": "legacy"})
        self.assertEqual(legacy.returncode, 0)

    def test_verification_failure_automatically_restores_source(self):
        plan, fn, original = self.plan()
        wrapper = self.make_wrapper(plan)
        with self.assertRaises(autoport.Refusal):
            autoport.apply_guard(self.root, plan, fn, original, wrapper, self.verify_cmd("raise SystemExit(1)"), 10)
        self.assertEqual(self.file.read_bytes(), original)
        self.assertFalse(list(self.root.glob(".blood-anything/**/lift-backup.json")))

    def test_source_drift_refuses_before_cutover(self):
        plan, fn, original = self.plan()
        wrapper = self.make_wrapper(plan)
        self.file.write_text(SOURCE + "\n# edit\n")
        with self.assertRaises(autoport.Refusal):
            autoport.apply_guard(self.root, plan, fn, original, wrapper, self.verify_cmd("pass"), 10)
        self.assertTrue(self.file.read_text().endswith("# edit\n"))

    def simulated_pipeline(self, plan, *, divergence=False, stale=False, gate_pass=True):
        # Test orchestration order and stop conditions only; real Blood CI is separate.
        calls = []
        root = self.root
        slug = plan["unit_slug"]
        rows = autoport.input_rows(plan["symbol"], len(plan["parameters"]))
        def run(binary, project, step, *args, timeout):
            calls.append(step)
            if step == "analyze": return {"units": []}
            if step == "register":
                return {"slug":slug,"unit_id":plan["unit_id"],"source_file":plan["source_file"],
                        "lang":"python","target":"native","is_stateful":False,"detected_effects":[],
                        "functions":[{"name":plan["symbol"],"return_blood_type":plan["return_type"],
                        "params":[{"name":p,"blood_type":"i64"} for p in plan["parameters"]]}]}
            if step == "record": return {"cases_recorded":len(rows),"effects_recorded":0}
            if step == "bridge":
                wrapper = self.make_wrapper(plan) if not (root / "blood" / slug).exists() else f"blood/{slug}/wrapper.py"
                port = root / "blood" / slug / "port.blood"
                if not port.exists(): port.write_text("stub")
                return {"port_file":str(port),"wrapper_file":wrapper}
            if step == "gate":
                (root / ".blood-anything/manifest.lock").write_text(json.dumps({"units":{slug:{"gate_receipt":{"evidence_sha256":"receipt"}}}}))
                return {"passed":gate_pass,"cases_total":len(rows),"cases_matched":len(rows)}
            if step == "fuzz": return {"iterations":100,"divergences_found":int(divergence),"receipt_evidence_sha256":"receipt"}
            if step == "audit": return {"integrity_ok":True,"receipt_current":not stale}
            raise AssertionError(step)
        return calls, run

    def test_verify_stages_and_resume_do_not_edit_source(self):
        plan, fn, original = self.plan()
        calls, run = self.simulated_pipeline(plan)
        with patch.object(autoport, "run_json", run):
            report = autoport.execute("fake", self.root, plan, fn, original)
            self.assertEqual(report["status"], "verified")
            self.assertEqual(calls, ["analyze","register","record","bridge","gate","fuzz","audit"])
            self.assertEqual(self.file.read_bytes(), original)
            self.assertEqual(autoport.execute("fake", self.root, plan, fn, original, resume=True)["status"], "verified")
            (self.root / "blood" / plan["unit_slug"] / "port.blood").write_text("manual edit")
            with self.assertRaises(autoport.Refusal):
                autoport.execute("fake", self.root, plan, fn, original, resume=True)

    def test_gate_failure_stops_before_fuzz_or_apply(self):
        plan, fn, original = self.plan()
        calls, run = self.simulated_pipeline(plan, gate_pass=False)
        with patch.object(autoport, "run_json", run), self.assertRaises(autoport.Refusal):
            autoport.execute("fake", self.root, plan, fn, original, apply=True, verify_cmd=["nope"])
        self.assertEqual(calls[-1], "gate")
        self.assertEqual(self.file.read_bytes(), original)

    def test_fuzz_divergence_stops_before_apply(self):
        plan, fn, original = self.plan()
        calls, run = self.simulated_pipeline(plan, divergence=True)
        with patch.object(autoport, "run_json", run), self.assertRaises(autoport.Refusal):
            autoport.execute("fake", self.root, plan, fn, original, apply=True, verify_cmd=["nope"])
        self.assertEqual(calls[-1], "fuzz")
        self.assertEqual(self.file.read_bytes(), original)

    def test_project_scan_classifies_and_ignores_generated_directories(self):
        (self.root / "other.py").write_text("def supported(v: int) -> int:\n    return v + 1\n")
        (self.root / "tests").mkdir()
        (self.root / "tests" / "fixture.py").write_text(SOURCE)
        result = autoport.project_candidates(self.root)
        eligible = {c["symbol"] for c in result["candidates"] if c["status"] == "eligible"}
        refused = {c["symbol"] for c in result["candidates"] if c["status"] == "refused"}
        self.assertEqual(eligible, {"weighted", "supported"})
        self.assertIn("sibling", refused)
        self.assertEqual(result["files_scanned"], 2)
        self.assertFalse((self.root / ".blood-anything").exists())

    def test_project_staging_reports_failure_and_proceeds_to_next_unit(self):
        second = self.root / "z.py"
        second.write_text("def supported(v: int) -> int:\n    return v + 1\n")
        report = autoport.project_candidates(self.root)
        attempts = []
        def stage(binary, root, plan, fn, original, **kwargs):
            attempts.append(plan["symbol"])
            if plan["symbol"] == "weighted": raise autoport.Refusal("compiler error")
            return {"status":"verified","gate":{"cases_matched":50},
                    "fuzz":{"iterations":100},"audit":{"receipt_current":True}}
        with patch.object(autoport, "execute", stage):
            results = autoport.project_stage("fake", self.root, report, 2, 100, 10)
        self.assertEqual(attempts, ["weighted", "supported"])
        self.assertEqual([r["status"] for r in results], ["failed","verified"])
        self.assertEqual(self.file.read_text(), SOURCE)

    def test_project_scan_truncation_and_existing_manual_state(self):
        plan, _, _ = self.plan()
        (self.root / "blood" / plan["unit_slug"]).mkdir(parents=True)
        report = autoport.project_candidates(self.root)
        self.assertIn("existing_state", [c["status"] for c in report["candidates"]])
        self.assertTrue(autoport.project_candidates(self.root, unit_limit=1)["truncated"])

    def test_stale_receipt_stops_before_apply(self):
        plan, fn, original = self.plan()
        calls, run = self.simulated_pipeline(plan, stale=True)
        with patch.object(autoport, "run_json", run), self.assertRaises(autoport.Refusal):
            autoport.execute("fake", self.root, plan, fn, original, apply=True, verify_cmd=["nope"])
        self.assertEqual(calls[-1], "audit")
        self.assertEqual(self.file.read_bytes(), original)


class TypeScriptAutoPortTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name).resolve()
        self.file = self.root / "score.ts"
        (self.root / "package.json").write_text('{"type":"module"}')

    def plan(self, body, result="number"):
        self.file.write_text(f"export function score(x: number, y: number): {result} {{\n{body}\n}}\n", encoding="utf-8")
        return autoport.inspect(self.root, "score.ts", "score")

    def test_numeric_and_boolean_frontend(self):
        plan, _, _ = self.plan("const v = x * 3 + y; if (v < 0) { return 0; } return v;")
        self.assertEqual((plan["profile"], plan["lang"], plan["target"]), ("typescript-int32-v1", "typescript", "wasm"))
        self.assertIn("ba_arg_0 * 3i64", plan["generated_port"])
        self.assertIn("from TypeScript source;", plan["generated_port"])
        plan, _, _ = self.plan("return x >= 0 && x <= y;", "boolean")
        self.assertEqual(plan["return_type"], "bool")
        self.assertIn("-> bool", plan["generated_port"])
        self.assertTrue(self.plan("if (x < 0) { return -x; } return x;")[0]["supported"])

    def test_refuses_unsafe_or_unmodeled_semantics(self):
        for body in [
            "return x * y;", "return -x;", "return -0;", "return x * 9007199254740991;",
            "return 9007199254740992;", "return x / y;", "return x == y;", "return x + true;",
            "return x && y;", "return x++ + y;", "return 01;", "return 1e1;", "return 1.5;",
            "return\nx;", "return\u2028x;", "const x = y; return x;", "let v = x; return v;",
            "return helper(x);", "if (x) { return x; } return y;", "if (x > 0) { return x; }",
            "const q = x; const q = y; return q;", "const q = y + x; return q + missing;",
            "return x; return y;", "return x; } export function score(x: number): number { return x;",
        ]:
            with self.subTest(body=body), self.assertRaises(autoport.Refusal):
                self.plan(body)

    def test_module_requires_closed_esm_grammar(self):
        for source in [
            "function score(x: number): number { return x; }",
            "export function score(x: number = 1): number { return x; }",
            "export async function score(x: number): number { return x; }",
            "export function score(x: number): number { return x; } score = other;",
            "export function score(x: number): number { return x; } import foo from 'foo';",
            "export function score(x: number): number { return x; } export function other(): string { return 'a'; }",
        ]:
            with self.subTest(source=source):
                self.file.write_text(source)
                with self.assertRaises(autoport.Refusal):
                    autoport.inspect(self.root, "score.ts", "score")

    def test_mixed_project_discovery(self):
        self.plan("return x + y;")
        (self.root / "legacy.py").write_text("def add(x: int) -> int:\n    return x + 1\n")
        (self.root / "ignore.d.ts").write_text("unmodeled")
        report = autoport.project_candidates(self.root)
        self.assertEqual(report["functions_considered"], 2)
        self.assertEqual({x["profile"] for x in report["candidates"]}, {autoport.PROFILE, autoport.TS_PROFILE})
        self.assertTrue(all(x["status"] == "eligible" for x in report["candidates"]))

    @unittest.skipUnless(shutil.which("node"), "Node required for typed cut-over execution")
    def test_guard_real_node_dispatch_and_legacy_edge_cases(self):
        supported = subprocess.run(["node", "--version"], capture_output=True, text=True)
        if int(supported.stdout.strip().lstrip("v").split(".")[0]) < 22:
            self.skipTest("Node 22+ required for TypeScript stripping")
        plan, fn, original = self.plan("return x + y;")
        wrapper = self.root / "blood" / "fake.mjs"
        wrapper.parent.mkdir()
        wrapper.write_text("export function callBloodSync(fn, ...args) { return 1234567; }")
        check = self.root / "check.mjs"
        check.write_text('''import assert from "node:assert/strict";
import { score } from "./score.ts";
assert.equal(score(2, 3), 1234567);
assert.equal(score(2147483648, 3), 2147483651);
assert.ok(Object.is(score(-0, -0), -0));
assert.ok(Number.isNaN(score(NaN, 1)));
assert.equal(score(0.5, 1), 1.5);
assert.equal(score("2", 3), "23");
assert.equal(score(true, 3), 4);
process.env.BLOOD_ANYTHING_MODE = "legacy";
assert.equal(score(2, 3), 5);''')
        result = autoport.apply_guard(self.root, plan, fn, original, "blood/fake.mjs",
            ["node", "--experimental-strip-types", "check.mjs"], 20)
        self.assertEqual(result["status"], "applied")
        backup = json.loads((self.root / result["rollback_backup"]).read_text())
        self.assertEqual(backup["original"].encode(), original)


class JavaScriptAutoPortTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name).resolve()
        self.file = self.root / "core.mjs"

    def plan(self, body):
        self.file.write_text(f"export function score(x, y) {{\n{body}\n}}\n", encoding="utf-8")
        return autoport.inspect(self.root, self.file.name, "score")

    def test_infers_consistent_result_without_running_module(self):
        plan, _, _ = self.plan("const v = x + y * 3; return v;")
        self.assertEqual((plan["profile"], plan["return_type"], plan["target"]), ("javascript-int32-v1", "i64", "wasm"))
        self.assertIn("from JavaScript source;", plan["generated_port"])
        self.assertEqual(self.plan("return x >= 0 && x < y;")[0]["return_type"], "bool")
        self.assertEqual(self.plan("if (x < 0) { return false; } return x <= y;")[0]["return_type"], "bool")

    def test_refuses_mixed_result_types_coercion_and_effects(self):
        for body in ["if (x < 0) { return false; } return x;", "return x == y;",
                     "return x || y;", "return x * y;", "return -x;",
                     "return x + 'a';", "return x.toString();", "return x ?? y;",
                     "return Math.abs(x);", "return x; } globalThis.result = 1;"]:
            with self.subTest(body=body), self.assertRaises(autoport.Refusal):
                self.plan(body)

    def test_js_explicit_esm_boundary_and_mixed_discovery(self):
        self.file = self.root / "core.js"
        with self.assertRaises(autoport.Refusal):
            self.plan("return x + y;")
        (self.root / "package.json").write_text('{"type":"commonjs"}')
        with self.assertRaises(autoport.Refusal):
            self.plan("return x + y;")
        (self.root / "package.json").write_text('{"type":"module"}')
        self.assertTrue(self.plan("return x + y;")[0]["supported"])
        (self.root / "a.mts").write_text("export function add(x: number): number { return x + 1; }")
        (self.root / "a.py").write_text("def add(x: int) -> int:\n    return x + 1\n")
        report = autoport.project_candidates(self.root)
        self.assertEqual({x["profile"] for x in report["candidates"]}, {autoport.PROFILE, autoport.TS_PROFILE, autoport.JS_PROFILE})
        self.assertTrue(all(x["status"] == "eligible" for x in report["candidates"]))

    @unittest.skipUnless(shutil.which("node"), "Node required for JavaScript guard execution")
    def test_js_guard_has_no_typescript_syntax_and_preserves_fallback(self):
        plan, fn, original = self.plan("return x + y;")
        wrapper = self.root / "blood" / "fake.mjs"
        wrapper.parent.mkdir()
        wrapper.write_text("export function callBloodSync(fn, ...args) { return 1234567; }")
        check = self.root / "check.mjs"
        check.write_text('''import assert from "node:assert/strict";
import { score } from "./core.mjs";
assert.equal(score(2, 3), 1234567);
assert.equal(score("2", 3), "23");
assert.ok(Object.is(score(-0,-0),-0));
assert.ok(Number.isNaN(score(undefined,1)));
assert.equal(score(0.5, 1), 1.5);
process.env.BLOOD_ANYTHING_MODE = "legacy";
assert.equal(score(2, 3), 5);''')
        result = autoport.apply_guard(self.root, plan, fn, original, "blood/fake.mjs", ["node", "check.mjs"], 20)
        self.assertEqual(result["status"], "applied")
        self.assertNotIn("<number>", self.file.read_text())


class FileAutoPortTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name).resolve()
        self.file = self.root / "core.py"
        self.file.write_text("def add(x: int) -> int:\n    return x + 1\n\ndef pred(x: int) -> bool:\n    return x > 0\n\ndef unsupported(x):\n    return str(x)\n", encoding="utf-8")

    def entries(self):
        entries, refused, original = autoport.file_plan(self.root, self.file.name, 10)
        self.assertEqual([x["symbol"] for x in refused], ["unsupported"])
        guards = []
        for plan, fn in entries:
            wrapper = self.root / "blood" / plan["unit_slug"] / "wrapper.py"
            wrapper.parent.mkdir(parents=True)
            wrapper.write_text("def call_blood(fn, x):\n    return 123 if fn == 'add' else True\n", encoding="utf-8")
            guards.append((plan, fn, wrapper.relative_to(self.root).as_posix()))
        return guards, original

    def test_file_preview_is_read_only_and_limit_is_fail_closed(self):
        with self.assertRaises(autoport.Refusal):
            autoport.file_plan(self.root, self.file.name, 1)
        self.assertEqual(list(self.root.iterdir()), [self.file])
        entries, refused, _ = autoport.file_plan(self.root, self.file.name, 2)
        self.assertEqual([p["symbol"] for p, _ in entries], ["add","pred"])
        self.assertEqual(len(refused), 1)
        self.assertEqual(list(self.root.iterdir()), [self.file])

    def test_group_cutover_one_backup_and_preserved_fallback(self):
        guards, original = self.entries()
        check = "import core; assert core.add(2)==123 and core.pred(-2) is True; assert core.add(2**32)==2**32+1; assert core.unsupported(3)=='3'"
        result = autoport.apply_guard_group(self.root, guards, original, [sys.executable,"-c",check], 10)
        self.assertEqual(result["unit_slugs"], ["core_py_add","core_py_pred"])
        self.assertEqual(result["rollback_anchor"], "core_py_add")
        backup = json.loads((self.root / result["rollback_backup"]).read_text(encoding="utf-8"))
        self.assertEqual(backup["original"].encode(), original)
        self.assertEqual(len(list((self.root / ".blood-anything").rglob("lift-backup.json"))), 1)

    def test_group_failed_postcheck_restores_every_function(self):
        guards, original = self.entries()
        with self.assertRaises(autoport.Refusal):
            autoport.apply_guard_group(self.root, guards, original, [sys.executable, "-c", "raise SystemExit(1)"], 10)
        self.assertEqual(self.file.read_bytes(), original)
        self.assertEqual(list((self.root / ".blood-anything").rglob("lift-backup.json")), [])

    def test_second_failed_gate_leaves_entire_source_untouched(self):
        entries, _, original = autoport.file_plan(self.root, self.file.name, 10)
        with patch.object(autoport, "execute", side_effect=[
            {"gate": {}, "fuzz": {}, "audit": {}, "wrapper_file":"blood/fake.py"},
            autoport.Refusal("second gate failed")]):
            with self.assertRaises(autoport.Refusal):
                autoport.apply_file("fake", self.root, entries, original, ["unused"], 100, 10)
        self.assertEqual(self.file.read_bytes(), original)
        self.assertFalse((self.root / ".blood-anything").exists())

    @unittest.skipUnless(shutil.which("node"), "Node required for group ESM guard")
    def test_esm_multiple_guards_use_original_offsets(self):
        self.file = self.root / "core.mjs"
        self.file.write_text("export function z(x) { return x + 1; }\nexport function a(x) { return x > 0; }\n", encoding="utf-8")
        entries, refused, original = autoport.file_plan(self.root, self.file.name, 10)
        self.assertFalse(refused)
        guards = []
        for plan, fn in entries:
            wrapper = self.root / "blood" / plan["unit_slug"] / "wrapper.mjs"
            wrapper.parent.mkdir(parents=True)
            wrapper.write_text("export function callBloodSync(fn,x){ return fn==='z'?123:true; }", encoding="utf-8")
            guards.append((plan, fn, wrapper.relative_to(self.root).as_posix()))
        check = self.root / "check.mjs"
        check.write_text("import assert from 'node:assert/strict'; import {a,z} from './core.mjs'; assert.equal(a(-2),true); assert.equal(z(2),123); assert.equal(z(2**32),2**32+1);", encoding="utf-8")
        result = autoport.apply_guard_group(self.root, guards, original, ["node", "check.mjs"], 20)
        self.assertEqual(result["rollback_anchor"], "core_mjs_a")
        self.assertEqual(self.file.read_text().count("import { callBloodSync"), 2)


class ProjectApplyTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name).resolve()
        (self.root / "a.py").write_text("def add(x: int) -> int:\n    return x + 1\n\ndef pred(x: int) -> bool:\n    return x > 0\n", encoding="utf-8")
        (self.root / "b.mjs").write_text("export function add(x) { return x + 1; }", encoding="utf-8")

    def mock_apply(self, binary, root, entries, original, cmd, iterations, timeout):
        slugs = [p["unit_slug"] for p, _ in entries]
        return {"status":"applied","unit_slugs":slugs,"rollback_anchor":slugs[0],"source_modified":True}

    def run_apply(self, limit):
        return autoport.project_apply("fake", self.root, autoport.project_candidates(self.root), limit, ["unused"], 100, 10)

    def test_limit_never_splits_file(self):
        with patch.object(autoport, "apply_file", side_effect=self.mock_apply):
            report = self.run_apply(1)
        self.assertEqual(report["status"], "partial")
        self.assertEqual(report["applied_units"], 1)
        self.assertEqual(report["skipped_files"][0]["source_file"], "a.py")
        self.assertEqual(report["rollback_anchors"], [{"source_file":"b.mjs","unit_slug":"b_mjs_add"}])

    def test_grouped_project_report(self):
        with patch.object(autoport, "apply_file", side_effect=self.mock_apply):
            report = self.run_apply(3)
        self.assertEqual(report["status"], "applied")
        self.assertEqual(report["applied_files"], 2)
        self.assertEqual(report["applied_units"], 3)
        self.assertEqual(report["atomicity"], "per_file")
        self.assertEqual(len(report["rollback_anchors"]), 2)

    def test_fail_fast_and_retains_prior_rollback_anchors(self):
        (self.root / "c.py").write_text("def sub(x: int) -> int:\n    return x - 1\n", encoding="utf-8")
        result = {"status":"applied","unit_slugs":["a_py_add","a_py_pred"],"rollback_anchor":"a_py_add","source_modified":True}
        with patch.object(autoport,"apply_file",side_effect=[result,autoport.Refusal("second file failed")]) as mocked:
            report = self.run_apply(4)
        self.assertEqual(mocked.call_count, 2)
        self.assertEqual(report["status"], "partial")
        self.assertEqual(report["unattempted_files"], ["c.py"])
        self.assertEqual(len(report["rollback_anchors"]), 1)

    def test_manual_state_is_skipped_before_edit(self):
        (self.root / "blood" / "a_py_add").mkdir(parents=True)
        with patch.object(autoport, "apply_file", side_effect=self.mock_apply):
            report = self.run_apply(3)
        self.assertEqual(report["skipped_files"][0]["source_file"], "a.py")
        self.assertIn("manual", report["skipped_files"][0]["reason"])
        self.assertEqual(report["applied_files"], 1)

    def test_truncated_scan_and_missing_command_refuse(self):
        report = autoport.project_candidates(self.root, file_limit=1)
        self.assertTrue(report["truncated"])
        with self.assertRaises(autoport.Refusal):
            autoport.project_apply("fake",self.root,report,3,["unused"],100,10)
        with self.assertRaises(autoport.Refusal):
            autoport.project_apply("fake",self.root,autoport.project_candidates(self.root),3,[],100,10)


class ProjectRecoveryTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name).resolve()

    def make_backup(self, filename, symbols):
        source = self.root / filename
        source.write_text("".join(f"def {name}(x: int) -> int:\n    return x + 1\n\n" for name in symbols), encoding="utf-8")
        original = source.read_bytes()
        plans = [autoport.inspect(self.root, filename, name)[0] for name in symbols]
        slugs = [p["unit_slug"] for p in plans]
        next_bytes = original + b"# simulated guarded source\n"
        source.write_bytes(next_bytes)
        for plan in plans:
            state = self.root / ".blood-anything" / "units" / plan["unit_slug"]
            state.mkdir(parents=True)
            marker = {k:plan[k] for k in ("profile","unit_id","source_sha256","generated_sha256")}
            marker["schema_version"] = autoport.VERSION
            (state / "autoport.json").write_text(json.dumps(marker), encoding="utf-8")
        path = self.root / ".blood-anything" / "units" / slugs[0] / "lift-backup.json"
        path.write_text(json.dumps({"source_file":filename,"original":original.decode(),
                      "before_sha256":autoport.sha(original),"after_sha256":autoport.sha(next_bytes),
                      "unit_slugs":slugs,"rollback_anchor":slugs[0]}), encoding="utf-8")
        return source, original, path

    def test_inventory_recognizes_group_and_exact_source_hash(self):
        source, original, backup = self.make_backup("a.py", ["add","sub"])
        inventory = autoport.recovery_inventory(self.root, 10)
        self.assertEqual(len(inventory), 1)
        self.assertEqual(inventory[0]["status"], "ready")
        self.assertEqual(inventory[0]["unit_slugs"], ["a_py_add","a_py_sub"])
        self.assertNotEqual(source.read_bytes(), original)
        self.assertTrue(backup.exists())

    def test_conflict_blocks_every_rollback_before_writes(self):
        source, _, _ = self.make_backup("a.py", ["add"])
        self.make_backup("b.py", ["sub"])
        source.write_bytes(source.read_bytes() + b"# user edit")
        inventory = autoport.recovery_inventory(self.root, 10)
        with patch.object(autoport, "run_json") as runner:
            report = autoport.recover_project("fake", self.root, inventory, 10)
        runner.assert_not_called()
        self.assertEqual(report["status"], "blocked")
        self.assertEqual(len([r for r in inventory if r["status"]=="conflict"]), 1)

    def test_recovery_orchestrates_existing_rollback(self):
        a, ao, _ = self.make_backup("a.py", ["add","sub"])
        b, bo, _ = self.make_backup("b.py", ["score"])
        def simulate_rollback(binary, root, command, anchor, timeout):
            self.assertEqual(command,"rollback")
            backup = root / ".blood-anything" / "units" / anchor / "lift-backup.json"
            payload = json.loads(backup.read_text(encoding="utf-8"))
            (root / payload["source_file"]).write_bytes(payload["original"].encode())
            backup.unlink()
            return {"rolled_back":True}
        with patch.object(autoport,"run_json",side_effect=simulate_rollback):
            report = autoport.recover_project("fake",self.root,autoport.recovery_inventory(self.root,10),10)
        self.assertEqual(report["status"],"recovered")
        self.assertEqual(a.read_bytes(),ao)
        self.assertEqual(b.read_bytes(),bo)

    def test_manual_backup_skipped_and_tampered_identity_conflicts(self):
        _, _, backup = self.make_backup("a.py", ["add"])
        (backup.parent / "autoport.json").unlink()
        self.assertEqual(autoport.recovery_inventory(self.root,10)[0]["status"],"manual")
        _, _, backup = self.make_backup("b.py", ["pred"])
        marker = backup.parent / "autoport.json"
        marker.write_text("{}", encoding="utf-8")
        rows = autoport.recovery_inventory(self.root,10)
        self.assertEqual([r["status"] for r in rows], ["manual","conflict"])


class CapabilityInventoryTests(unittest.TestCase):
    def test_contract_lists_profiles_and_non_equivalence(self):
        manifest = autoport.autoport_capabilities()
        self.assertEqual({p["id"] for p in manifest["profiles"]}, {autoport.PROFILE, autoport.TS_PROFILE, autoport.JS_PROFILE, *autoport.NATIVE_PROFILES.values()})
        self.assertTrue(all(not p["automatic_equivalence_proven"] for p in manifest["profiles"]))
        self.assertEqual(manifest["modes"]["apply"]["atomicity"], "per_file")
        self.assertTrue(manifest["modes"]["apply"]["requires_verify_cmd"])
        self.assertFalse(manifest["modes"]["preview"]["executes_legacy"])

    def test_manual_language_files_are_visible_but_never_parsed(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            (root / "core.py").write_text("def add(x: int) -> int:\n    return x + 1\n", encoding="utf-8")
            (root / "native.h").write_text("invalid rust: not executed", encoding="utf-8")
            (root / "server.hpp").write_text("invalid go: not executed", encoding="utf-8")
            (root / "view.tsx").write_text("invalid tsx: not executed", encoding="utf-8")
            report = autoport.project_candidates(root)
            self.assertEqual(report["files_scanned"], 1)
            self.assertEqual(report["coverage"]["source_files_seen"], 4)
            self.assertEqual(report["coverage"]["manual_only_files"], 3)
            self.assertEqual({r["language"] for r in report["coverage"]["manual_only_examples"]}, {"c","cpp","typescript"})
            self.assertEqual([r["symbol"] for r in report["candidates"]], ["add"])
            self.assertFalse((root / ".blood-anything").exists())

    def test_inventory_budget_includes_unsupported_source_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp).resolve()
            for i in range(3):
                (root / f"code{i}.h").write_text("unparsed", encoding="utf-8")
            report = autoport.project_candidates(root,file_limit=2)
            self.assertTrue(report["truncated"])
            self.assertEqual(report["coverage"]["source_files_seen"], 2)



class NativeFrontendTests(unittest.TestCase):
    def test_examples_all_native_profiles_preview(self):
        root=Path(__file__).parents[1].joinpath("examples/autoport-native").resolve()
        report=autoport.project_candidates(root)
        self.assertEqual(len(report["candidates"]),10)
        for row in report["candidates"]:
            self.assertEqual(row["status"],"eligible",row)
            plan,fn,data=autoport.inspect(root,row["source_file"],row["symbol"])
            self.assertTrue(plan["automatic_apply_supported"])
            self.assertEqual(plan["target"],"native")
            self.assertEqual(plan["source_sha256"],autoport.sha(data))
            contract=autoport.native_contract(plan,fn,{"oracle_cmd":["oracle"]})
            self.assertEqual(contract["functions"][0]["return_blood_type"],plan["return_type"])
            self.assertIn("let ba_local_",plan["generated_port"])

    def test_go_requires_root_module_and_grouped_imports_are_unique(self):
        with tempfile.TemporaryDirectory() as tmp:
            root=Path(tmp).resolve()
            src=root/"score.go"
            src.write_text("package scoring\nfunc Score(x int64) int64 { return x + 1 }\nfunc Valid(x int64) bool { return x >= 0 }\n")
            plan,fn,data=autoport.inspect(root,src.name,"Score")
            self.assertFalse(plan["automatic_apply_supported"])
            (root/"go.mod").write_text("module example.com/score\n\ngo 1.23\n")
            entries=[]
            for symbol in ("Score","Valid"):
                plan,fn,data=autoport.inspect(root,src.name,symbol)
                self.assertTrue(plan["automatic_apply_supported"])
                wrapper=f'blood/{plan["unit_slug"]}/ba_{plan["unit_slug"]}_cgo.go'
                entries.append((plan,fn,wrapper))
            guarded=autoport.compose_guards(data,entries).decode()
            self.assertEqual(guarded.count('"encoding/json"'),1)
            self.assertEqual(guarded.count("bounded verified dispatch"),2)
            self.assertIn("return x + 1",guarded)
            self.assertIn("return x >= 0",guarded)

    @unittest.skipUnless(shutil.which("gcc") and shutil.which("g++"),"requires actual GCC/G++")
    def test_generated_c_guards_compile_and_preserve_legacy_fallback(self):
        # A deliberately distinguishable ABI stub tests code insertion and route
        # selection only. The real Blood gate and host linking are tested in CI.
        for lang,suffix in (("c",".c"),("cpp",".cpp")):
            with tempfile.TemporaryDirectory() as tmp:
                root=Path(tmp).resolve()
                src=root/("score"+suffix)
                src.write_text("#include <stdint.h>\nint64_t score(int64_t x) { return x + 1; }\n")
                plan,fn,data=autoport.inspect(root,src.name,"score")
                slug=plan["unit_slug"]
                prefix="ba_"+slug
                rel=f"blood/{slug}/{prefix}_host.h"
                header=root/rel
                header.parent.mkdir(parents=True)
                header.write_text(f"""#include <stdint.h>
#include <stddef.h>
static int32_t blood_thread_enter(void) {{ return 0; }}
static void blood_thread_leave(void) {{}}
static int32_t blood_last_trap_code(void) {{ return 0; }}
static int32_t {prefix}_call(const uint8_t*n,size_t nl,const uint8_t*a,size_t al,uint8_t*o,size_t cap,uint32_t*l) {{
    if (cap<2) return 2; o[0]='7'; o[1]='7'; *l=2; return 0;
}}
""")
                src.write_bytes(autoport.guarded_source(data,fn,plan,rel))
                driver=root/("run"+suffix)
                driver.write_text("""#include <stdint.h>
#include <stdio.h>
#include <errno.h>
int64_t score(int64_t);
int main(void) {
    errno=17;
    long long a=(long long)score(4);
    if (errno!=17) return 2;
    long long b=(long long)score(2147483648LL);
    if (errno!=17) return 3;
    printf("%lld %lld\n",a,b); return 0;
}
""")
                # Escape the newline in the C string literal.
                driver.write_text(driver.read_text().replace('%lld %lld\n"', '%lld %lld\\n"'))
                exe=root/("run.exe" if os.name=="nt" else "run")
                subprocess.run(["gcc" if lang=="c" else "g++",str(src),str(driver),"-o",str(exe)],check=True,capture_output=True)
                for mode,expected in (("blood","77 2147483649"),("legacy","5 2147483649")):
                    result=subprocess.run([str(exe)],env={**os.environ,"BLOOD_ANYTHING_MODE":mode},check=True,capture_output=True,text=True)
                    self.assertEqual(result.stdout.strip(),expected)

    def test_reject_unsafe_native_constructs(self):
        samples={
            "bad.c":"#define X 3\nint64_t f(int64_t x) { return x + X; }",
            "overflow.cpp":"int64_t f(int64_t x) { return x + (2000000000 + 2000000000); }",
            "unsafe.rs":"pub fn f(x: i64) -> i64 { return x * x * x; }",
            "call.cs":"public static class Core { public static long F(long x) { return Math.Abs(x); } }",
            "bad.go":"package core\nfunc F(x int64) int64 { for x > 0 { return x }; return 0 }",
            "convert.c":"int64_t f(int64_t x) { bool v = x; return x; }",
            "immutable.rs":"pub fn f(x: i64) -> i64 { let v: i64 = x; v += 1; return v; }",
            "division.cpp":"int64_t f(int64_t x) { return x / 2; }",
            "branch.cs":"public static class Core { public static long F(long x) { long v = x; if (x < 0) { v = 0; } return v; } }",
        }
        with tempfile.TemporaryDirectory() as tmp:
            root=Path(tmp).resolve()
            for name,source in samples.items():
                with self.subTest(name=name):
                    (root/name).write_text(source,encoding="utf-8")
                    with self.assertRaises(autoport.Refusal):
                        autoport.inspect(root,name,"F" if name.endswith((".cs",".go")) else "f")
            self.assertFalse((root/".blood-anything").exists())

    @unittest.skipUnless(shutil.which("gcc") and shutil.which("g++"),"requires actual GCC/G++")
    def test_c_and_cpp_original_oracles_and_tamper(self):
        examples=Path(__file__).parents[1].joinpath("examples/autoport-native")
        for lang,suffix in (("c",".c"),("cpp",".cpp")):
            with tempfile.TemporaryDirectory() as tmp:
                root=Path(tmp).resolve()
                src=root/("score"+suffix)
                shutil.copyfile(examples/lang/("score"+suffix),src)
                for symbol,inputs,values in (("score","[4,3]\n[-4,3]\n",[11,9]),("valid","[9]\n[-1]\n",[True,False])):
                    plan,fn,data=autoport.inspect(root,src.name,symbol)
                    state=root/".blood-anything/units"/plan["unit_slug"]
                    state.mkdir(parents=True)
                    manifest=autoport.prepare_native_oracle(root,plan,fn,data,state,90,False)
                    proc=subprocess.run(manifest["oracle_cmd"],cwd=root,input=inputs,text=True,capture_output=True,check=True)
                    self.assertEqual([json.loads(l)["v"] for l in proc.stdout.splitlines()],values)
                    path=state/"autoport-oracle.json"
                    self.assertEqual(autoport.validate_native_oracle(root,plan,path),manifest)
                    extra=state/"oracle/undeclared.txt"
                    extra.write_text("untracked")
                    with self.assertRaises(autoport.Refusal):
                        autoport.validate_native_oracle(root,plan,path)
                    extra.unlink()
                    with patch.object(autoport,"atomic_write",side_effect=OSError("simulated manifest write failure")):
                        with self.assertRaises(OSError):
                            autoport.prepare_native_oracle(root,plan,fn,data,state,90,True)
                    self.assertEqual(autoport.validate_native_oracle(root,plan,path),manifest)
                    with (state/"oracle/driver.py").open("a") as out:
                        out.write("# changed\n")
                    with self.assertRaises(autoport.Refusal):
                        autoport.validate_native_oracle(root,plan,path)


if __name__ == "__main__":
    unittest.main()
