"""End-to-end MCP 2.0 (2026-07-28) integration tests for `blood-anything mcp`."""
from __future__ import annotations

import hashlib
import json
import os
import shutil
import subprocess
import time
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BIN = os.environ.get("BLOOD_ANYTHING_BIN", str(ROOT / "target/debug" / ("blood-anything.exe" if os.name == "nt" else "blood-anything")))
PYEX = str(ROOT / "examples/py-json-normalizer")
META_2026 = {
    "io.modelcontextprotocol/protocolVersion": "2026-07-28",
    "io.modelcontextprotocol/clientInfo": {"name": "pytest-client", "version": "1.0.0"},
    "io.modelcontextprotocol/clientCapabilities": {
        "extensions": {
            "io.modelcontextprotocol/tasks": {},
            "io.modelcontextprotocol/ui": {"mimeTypes": ["text/html;profile=mcp-app"]},
            "io.modelcontextprotocol/skills": {},
        }
    },
}


def _stdio_exchange(requests: list[dict]) -> list[dict]:
    payload = "\n".join(json.dumps(r) for r in requests) + "\n"
    proc = subprocess.run(
        [BIN, "mcp", "--stdio"],
        input=payload,
        text=True,
        capture_output=True,
        timeout=30,
        check=True,
    )
    return [json.loads(line) for line in proc.stdout.strip().splitlines() if line.strip()]


def test_stdio_discover_skills_and_cockpit_with_live_blood_guide():
    resps = _stdio_exchange(
        [
            {"jsonrpc": "2.0", "id": 1, "method": "server/discover", "params": {"_meta": META_2026}},
            {"jsonrpc": "2.0", "id": 2, "method": "skills/list", "params": {"_meta": META_2026}},
            {
                "jsonrpc": "2.0",
                "id": 3,
                "method": "resources/read",
                "params": {"_meta": META_2026, "uri": "ui://blood-anything/cockpit"},
            },
            {
                "jsonrpc": "2.0",
                "id": 4,
                "method": "resources/read",
                "params": {"_meta": META_2026, "uri": "skill://missing"},
            },
            {
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/list",
                "params": {"_meta": META_2026},
            },
        ]
    )
    assert len(resps) == 5

    # 1. Stateless server/discover
    disc = resps[0]["result"]
    assert disc["supportedVersions"] == ["2026-07-28"]
    exts = disc["capabilities"]["extensions"]
    assert "io.modelcontextprotocol/tasks" in exts
    assert "io.modelcontextprotocol/ui" in exts
    assert exts["io.modelcontextprotocol/skills"]["directoryRead"] is True

    # 2. Dynamic skills with live blood guide cards & SHA-256 verification
    skills = resps[1]["result"]["skills"]
    assert len(skills) == 4
    core = skills[0]
    assert core["frontmatter"]["bloodVersion"] == "0.0.26"
    guide_uris = [r["uri"] for r in core["resources"] if "blood-guide-" in r["uri"]]
    assert len(guide_uris) >= 6, guide_uris

    # Verify every single skill resource digest via resources/read
    read_reqs = [
        {
            "jsonrpc": "2.0",
            "id": 100 + i,
            "method": "resources/read",
            "params": {"_meta": META_2026, "uri": r["uri"]},
        }
        for i, r in enumerate(core["resources"])
    ]
    read_resps = _stdio_exchange(read_reqs)
    for meta, rr in zip(core["resources"], read_resps):
        text = rr["result"]["contents"][0]["text"]
        assert len(text.encode("utf-8")) == meta["size"], meta["uri"]
        assert hashlib.sha256(text.encode("utf-8")).hexdigest() == meta["sha256"], meta["uri"]

    # 3. MCP App ui:// resource
    ui_content = resps[2]["result"]["contents"][0]
    assert ui_content["mimeType"] == "text/html;profile=mcp-app"
    assert "ui/initialize" in ui_content["text"]

    # 4. SEP-2164 missing resource error code == -32602
    assert resps[3]["error"]["code"] == -32602

    # 5. JSON Schema 2020-12 & explicit project_root
    tools = resps[4]["result"]["tools"]
    names = {t["name"] for t in tools}
    assert {"auto_port_project", "auto_port_file", "auto_port_recover", "auto_port", "doctor", "analyze", "plan", "register", "register_adapter", "record", "bridge", "audit", "gate", "fuzz", "bench", "lift", "rollback", "cockpit"} == names
    for t in tools:
        assert "project_root" in t["inputSchema"]["required"]


def test_http_stateless_tasks_extension_end_to_end(tmp_path):
    project = tmp_path / "project"
    shutil.copytree(PYEX, project)
    port = 18789
    proc = subprocess.Popen(
        [BIN, "mcp", "--http", f"127.0.0.1:{port}"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    try:
        url = f"http://127.0.0.1:{port}/mcp"

        def post(body: dict) -> dict:
            req = urllib.request.Request(
                url,
                data=json.dumps(body).encode("utf-8"),
                headers={"Content-Type": "application/json"},
                method="POST",
            )
            with urllib.request.urlopen(req, timeout=15) as r:
                return json.loads(r.read().decode("utf-8"))

        # Wait until bound
        for _ in range(30):
            try:
                disc = post({"jsonrpc": "2.0", "id": 1, "method": "server/discover", "params": {"_meta": META_2026}})
                assert disc["result"]["resultType"] == "complete"
                break
            except Exception:
                time.sleep(0.1)
        else:
            raise AssertionError("HTTP MCP server did not bind")

        # A browser origin or a DNS-rebinding Host must be rejected before dispatch.
        for headers in [
            {"Origin": "https://untrusted.invalid"},
            {"Host": "untrusted.invalid:18789"},
        ]:
            req = urllib.request.Request(url,
                data=json.dumps({"jsonrpc":"2.0","id":9,"method":"server/discover"}).encode(),
                headers={"Content-Type":"application/json", **headers}, method="POST")
            try:
                urllib.request.urlopen(req, timeout=5)
                raise AssertionError("untrusted HTTP request was accepted")
            except urllib.error.HTTPError as error:
                assert error.code == 403

        # Async task creation via `tools/call` on `gate`
        created = post(
            {
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "_meta": META_2026,
                    "name": "gate",
                    "arguments": {
                        "project_root": str(project),
                        "unit_slug": "normalizer_py_normalize_record",
                    },
                },
            }
        )
        assert created["result"]["resultType"] == "task"
        task_id = created["result"]["taskId"]
        assert task_id.startswith("ba_task_")

        # Poll `tasks/get` until completed
        final = None
        for _ in range(80):
            st = post(
                {
                    "jsonrpc": "2.0",
                    "id": 3,
                    "method": "tasks/get",
                    "params": {"_meta": META_2026, "taskId": task_id},
                }
            )
            state = st["result"]["state"]
            if state in ("completed", "failed", "input_required", "cancelled"):
                final = st["result"]
                break
            time.sleep(0.25)

        assert final is not None and final["state"] == "completed", final
        assert final["result"]["structuredContent"]["passed"] is True
        assert final["result"]["_meta"]["ui"]["resourceUri"] == "ui://blood-anything/cockpit"
    finally:
        proc.terminate()
        proc.wait(timeout=5)


def test_http_tasks_input_required_and_update():
    import shutil
    import tempfile

    tmp_dir = Path(tempfile.mkdtemp(prefix="ba_mcp_drift_"))
    port = 18791
    proc = subprocess.Popen(
        [BIN, "mcp", "--http", f"127.0.0.1:{port}"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    try:
        proj = tmp_dir / "py_proj"
        shutil.copytree(PYEX, proj)
        # Induce upstream source drift so `gate` pauses in `input_required`
        src_file = proj / "normalizer.py"
        src_file.write_text(src_file.read_text() + "\n# simulated upstream drift\n")

        url = f"http://127.0.0.1:{port}/mcp"

        def post(body: dict) -> dict:
            req = urllib.request.Request(
                url,
                data=json.dumps(body).encode("utf-8"),
                headers={"Content-Type": "application/json"},
                method="POST",
            )
            with urllib.request.urlopen(req, timeout=15) as r:
                return json.loads(r.read().decode("utf-8"))

        for _ in range(30):
            try:
                post({"jsonrpc": "2.0", "id": 1, "method": "server/discover", "params": {"_meta": META_2026}})
                break
            except Exception:
                time.sleep(0.1)

        created = post(
            {
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "_meta": META_2026,
                    "name": "gate",
                    "arguments": {
                        "project_root": str(proj),
                        "unit_slug": "normalizer_py_normalize_record",
                    },
                },
            }
        )
        assert created["result"]["resultType"] == "task"
        task_id = created["result"]["taskId"]

        paused = None
        for _ in range(80):
            st = post(
                {
                    "jsonrpc": "2.0",
                    "id": 3,
                    "method": "tasks/get",
                    "params": {"_meta": META_2026, "taskId": task_id, "project_root": str(proj)},
                }
            )
            if st["result"]["state"] == "input_required":
                paused = st["result"]
                break
            time.sleep(0.2)

        assert paused is not None, "expected gate task to pause in input_required on source drift"
        assert "resolve_drift" in paused["inputRequests"]

        # A bare re-record decision cannot create valid evidence.
        incomplete = post({
            "jsonrpc": "2.0", "id": 40, "method": "tasks/update",
            "params": {"_meta": META_2026, "taskId": task_id,
                       "project_root": str(proj),
                       "inputResponses": {"resolve_drift": "re_record"}}
        })
        assert incomplete["error"]["code"] == -32602
        still_paused = post({
            "jsonrpc": "2.0", "id": 41, "method": "tasks/get",
            "params": {"_meta": META_2026, "taskId": task_id, "project_root": str(proj)}
        })["result"]
        assert still_paused["state"] == "input_required"
        inputs = proj / "re_record_inputs.jsonl"
        inputs.write_text(json.dumps({"fn": "normalize_record", "args": ['{"user":"Ada"}']}) + "\n")
        # Resume with an explicit new evidence source.
        post(
            {
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tasks/update",
                "params": {
                    "_meta": META_2026,
                    "taskId": task_id,
                    "project_root": str(proj),
                    "inputResponses": {"resolve_drift": "re_record", "inputs_jsonl": inputs.name},
                },
            }
        )
        done = post(
            {
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tasks/get",
                "params": {"_meta": META_2026, "taskId": task_id, "project_root": str(proj)},
            }
        )["result"]
        assert done["state"] == "completed", done
        assert done["result"]["resolvedDecision"] == "re_record"
        assert done["result"]["casesRecorded"] == 1
        assert not json.loads(subprocess.run([BIN, "audit", str(proj), "normalizer_py_normalize_record", "--json"], text=True, capture_output=True).stdout)["receipt_current"]
    finally:
        proc.terminate()
        proc.wait(timeout=5)
        shutil.rmtree(tmp_dir, ignore_errors=True)



def test_offline_audit_cli_and_mcp(tmp_path):
    project = tmp_path / "project"
    shutil.copytree(PYEX, project)
    slug = "normalizer_py_normalize_record"
    manifest = project / ".blood-anything" / "manifest.lock"
    before = manifest.read_bytes()
    cli = subprocess.run(
        [BIN, "audit", str(project), slug, "--json"], capture_output=True, text=True, check=True
    )
    report = json.loads(cli.stdout)
    assert report["integrity_ok"] is True
    assert report["receipt_current"] is False
    assert manifest.read_bytes() == before

    (project / ".blood-anything" / "units" / slug / "effects.jsonl").unlink()
    failed = subprocess.run(
        [BIN, "audit", str(project), slug, "--json"], capture_output=True, text=True
    )
    assert failed.returncode == 1
    report = json.loads(failed.stdout)
    assert report["integrity_ok"] is False
    assert any(f["code"] == "E_FIXTURE_TAMPERED" for f in report["failures"])
    resps = _stdio_exchange([{
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": "audit", "arguments": {
            "project_root": str(project), "unit_slug": slug
        }}
    }])
    assert resps[0]["result"]["structuredContent"] == report
    assert manifest.read_bytes() == before


def test_adapter_protocol_and_plan(tmp_path):
    import sys
    project = tmp_path / "adapter"
    project.mkdir()
    (project / "legacy.c").write_text("int work(int x) { return x + 1; }\n")
    (project / "oracle.py").write_text(
        "import json, sys\nfor line in sys.stdin:\n"
        "    print(json.dumps({'status':'return','v':json.loads(line)[0]+1}),flush=True)\n"
    )
    # A deliberately tiny protocol test double, not a native-language parity claim.
    cfg = {
        "unit_id":"legacy.c::work","slug":"legacy_c_work","lang":"c","source_file":"legacy.c",
        "symbol":"work","target":"native","functions":[{"name":"work","start_line":1,"end_line":1,
        "params":[{"name":"x","source_type":"int","blood_type":"i64"}],"return_source_type":"int",
        "return_blood_type":"i64","is_async":False,"is_method":False,"class_name":None,
        "detected_effects":[],"can_throw":False}],"detected_effects":[],"legacy_loc":1,
        "bridge_artifact":None,"wrapper_file":None,"is_stateful":False,
        "oracle_cmd":[sys.executable,"-u","oracle.py"]
    }
    contract = project / "contract.json"
    contract.write_text(json.dumps(cfg))
    inputs = project / "inputs.jsonl"
    inputs.write_text('{"fn":"work","args":[4]}\n')
    subprocess.run([BIN,"register-adapter",str(project),str(contract)],check=True,capture_output=True)
    def plan():
        return json.loads(subprocess.check_output([BIN,"plan",str(project)],text=True))["units"][0]
    assert plan()["status"]=="needs_record"
    recorded=subprocess.check_output([BIN,"record",str(project),cfg["slug"],"--inputs",str(inputs),"--json"],text=True)
    assert json.loads(recorded)["cases_recorded"]==1
    assert plan()["status"]=="recorded"
    subprocess.run([BIN,"bridge",str(project),cfg["slug"]],check=True,capture_output=True)
    assert plan()["status"]=="needs_gate"
    assert (project/"blood"/cfg["slug"]/("ba_"+cfg["slug"]+"_host.h")).is_file()


def test_offline_cockpit_projection():
    response=_stdio_exchange([{"jsonrpc":"2.0","id":1,"method":"tools/call",
        "params":{"name":"cockpit","arguments":{"project_root":PYEX,"unit_slug":"normalizer_py_normalize_record"}}}])[0]["result"]
    plan=response["structuredContent"]
    assert plan["selected_unit"]=="normalizer_py_normalize_record"
    assert plan["unit_count"]>=1
    assert response["_meta"]["ui"]["resourceUri"]=="ui://blood-anything/cockpit"

def test_offline_autoport_mcp_preview(tmp_path):
    source = tmp_path / "math_core.py"
    source.write_text("def score(a: int, b: int) -> int:\n    return a * b + 1\n")
    res = _stdio_exchange([{"jsonrpc":"2.0","id":1,"method":"tools/call",
        "params":{"name":"auto_port","arguments":{"project_root":str(tmp_path),"source_file":source.name,"symbol":"score"}}}])[0]["result"]
    assert res["structuredContent"]["status"] == "preview"
    assert "ba_core" in res["structuredContent"]["generated_port"]
    assert list(tmp_path.iterdir()) == [source]

def test_offline_autoport_project_preview(tmp_path):
    source = tmp_path / "math.py"
    source.write_text("def score(a: int, b: int) -> int:\n    return a * b\n\ndef unsupported(a):\n    return str(a)\n")
    result = _stdio_exchange([{"jsonrpc":"2.0","id":1,"method":"tools/call",
        "params":{"name":"auto_port_project","arguments":{"project_root":str(tmp_path)}}}])[0]["result"]["structuredContent"]
    assert result["status"] == "preview"
    assert result["counts"] == {"eligible":1,"refused":1,"existing_state":0}
    assert {profile["id"] for profile in result["capabilities"]["profiles"]} == {"python-int32-v1","typescript-int32-v1","javascript-int32-v1","go-int32-v1","c-int32-v1","cpp-int32-v1","rust-int32-v1","csharp-int32-v1"}
    assert result["coverage"]["partial_frontend_coverage"] is True
    assert result["coverage"]["complete_automatic_port_claim"] is False
    assert list(tmp_path.iterdir()) == [source]

def test_offline_autoport_file_preview(tmp_path):
    source = tmp_path / "math.py"
    source.write_text("def add(x: int) -> int:\n    return x + 1\n\ndef test(a: int) -> bool:\n    return a > 0\n")
    report = _stdio_exchange([{"jsonrpc":"2.0","id":1,"method":"tools/call",
        "params":{"name":"auto_port_file","arguments":{"project_root":str(tmp_path),"source_file":source.name}}}])[0]["result"]["structuredContent"]
    assert report["status"] == "preview"
    assert {u["symbol"] for u in report["eligible"]} == {"add", "test"}
    assert list(tmp_path.iterdir()) == [source]

def test_offline_autoport_recovery_preview_empty(tmp_path):
    report = _stdio_exchange([{"jsonrpc":"2.0","id":1,"method":"tools/call",
        "params":{"name":"auto_port_recover","arguments":{"project_root":str(tmp_path)}}}])[0]["result"]["structuredContent"]
    assert report["status"] == "preview"
    assert report["inventory"] == []
    assert list(tmp_path.iterdir()) == []
