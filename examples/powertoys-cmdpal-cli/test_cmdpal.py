"""Tests for cmdpal_core unit (blood-anything) and 5-variant cmdpal CLI E2E parity."""
from __future__ import annotations

import json
import subprocess
from pathlib import Path

import pytest

from cmdpal_core import score_cmdpal_batch

DIR = Path(__file__).resolve().parent
CS_DLL = DIR / "csharp_orig" / "bin" / "Release" / "net10.0" / "CmdPalCliOrig.dll"
RUST_BIN = DIR / "rust_cli" / "target" / "release" / "cmdpal-rust"
RUST_PARITY = DIR / "rust_cli" / "target" / "release" / "cmdpal-rust-parity"
BLOOD_BIN = DIR / "blood_cli" / "cmdpal-blood"
TS_SCRIPT = DIR / "cmdpal.ts"
PY_SCRIPT = DIR / "cmdpal.py"

COMMANDS_24 = [
    ["Settings: Display Settings", r"ms-settings:display"],
    ["Settings: Sound Output Devices", r"ms-settings:sound"],
    ["Settings: Network & Wi-Fi", r"ms-settings:network-wifi"],
    ["Settings: Windows Update", r"ms-settings:windowsupdate"],
    ["PowerToys: Command Palette", r"C:\Program Files\PowerToys\CmdPal.exe"],
    ["PowerToys: FancyZones Editor", r"C:\Program Files\PowerToys\FancyZonesEditor.exe"],
    ["PowerToys: Color Picker", r"C:\Program Files\PowerToys\ColorPickerUI.exe"],
    ["PowerToys: Keyboard Manager", r"C:\Program Files\PowerToys\KeyboardManagerEditor.exe"],
    ["PowerToys: Text Extractor OCR", r"C:\Program Files\PowerToys\PowerOCR.exe"],
    ["PowerToys: Environment Variables", r"C:\Program Files\PowerToys\EnvironmentVariables.exe"],
    ["App: PowerShell 7", r"C:\Program Files\PowerShell\7\pwsh.exe"],
    ["App: Windows Terminal", r"C:\Program Files\Windows Terminal\wt.exe"],
    ["App: Visual Studio Code", r"C:\Program Files\Microsoft VS Code\Code.exe"],
    ["App: Task Manager", r"C:\Windows\System32\Taskmgr.exe"],
    ["App: Registry Editor", r"C:\Windows\regedit.exe"],
    ["App: Device Manager", r"C:\Windows\System32\devmgmt.msc"],
    ["Dev: Git Bash Terminal", r"C:\Program Files\Git\git-bash.exe"],
    ["Dev: Docker Desktop", r"C:\Program Files\Docker\Docker Desktop.exe"],
    ["Dev: WSL Ubuntu Shell", r"C:\Windows\System32\wsl.exe"],
    ["Dev: Cargo Build Release", r"C:\Users\dev\.cargo\bin\cargo.exe"],
    ["File: FuzzyStringMatcher.cs", r"C:\src\PowerToys\cmdpal\FuzzyStringMatcher.cs"],
    ["File: PrecomputedFuzzyMatcher.cs", r"C:\src\PowerToys\cmdpal\PrecomputedFuzzyMatcher.cs"],
    ["Locale: İstanbul Map", r"C:\Maps\tr\istanbul.map"],
    ["Locale: Café Notes", r"C:\Docs\cafe\notes.txt"],
]


def test_01_core_realistic_24_commands() -> None:
    payload = json.dumps({"q": "pwsh", "items": COMMANDS_24, "lim": 10}, separators=(",", ":"))
    out = json.loads(score_cmdpal_batch(payload))
    assert out["k"] >= 1
    assert out["m"] >= 1
    assert len(out["t"]) >= 1


def test_02_core_separator_skip_and_alignment() -> None:
    payload = json.dumps({
        "q": "kb mgr",
        "items": [["Keyboard Manager", ""], ["kb_mgr", ""], ["kb-mgr", ""], ["unrelated", ""]],
        "lim": 5,
    }, separators=(",", ":"))
    out = json.loads(score_cmdpal_batch(payload))
    assert out["m"] == 3
    assert out["t"][0][0] == 1  # space vs _ vs - alignment check


def test_03_core_case_and_unicode() -> None:
    payload = json.dumps({"q": "FSM", "items": [["FuzzyStringMatcher.cs", ""], ["fuzzy_string_matcher", ""], ["İstanbul", ""]], "lim": 5}, separators=(",", ":"))
    out = json.loads(score_cmdpal_batch(payload))
    assert out["m"] == 2
    p2 = json.dumps({"q": "İ", "items": [["İstanbul", ""], ["aİb", ""], ["i", ""]], "lim": 5}, separators=(",", ":"))
    assert json.loads(score_cmdpal_batch(p2))["m"] == 2


def test_04_core_empty_and_limit_zero() -> None:
    assert score_cmdpal_batch('{"q":"","items":[["abc",""]],"lim":5}') == '{"k":0,"m":0,"t":[]}'
    assert score_cmdpal_batch('{"q":"   ","items":[["abc",""]],"lim":5}') == '{"k":0,"m":0,"t":[]}'
    assert json.loads(score_cmdpal_batch('{"q":"a","items":[["alpha",""]],"lim":0}'))["t"] == []


def test_05_core_errors() -> None:
    with pytest.raises(ValueError, match="^invalid JSON payload$"):
        score_cmdpal_batch("{bad")
    with pytest.raises(ValueError, match="^expected JSON object$"):
        score_cmdpal_batch("[]")
    with pytest.raises(ValueError, match="^invalid q$"):
        score_cmdpal_batch('{"q":123,"items":[],"lim":5}')
    with pytest.raises(ValueError, match="^invalid items$"):
        score_cmdpal_batch('{"q":"a","items":["bad"],"lim":5}')
    with pytest.raises(ValueError, match="^invalid lim$"):
        score_cmdpal_batch('{"q":"a","items":[],"lim":1001}')


def _variants() -> list[tuple[str, list[str]]]:
    vs: list[tuple[str, list[str]]] = [
        ("python", ["python3", str(PY_SCRIPT)]),
        ("ts", ["node", "--experimental-strip-types", str(TS_SCRIPT)]),
    ]
    if CS_DLL.exists():
        vs.append(("csharp_orig", ["dotnet", str(CS_DLL)]))
    if RUST_BIN.exists():
        vs.append(("rust", [str(RUST_BIN)]))
    if RUST_PARITY.exists():
        vs.append(("rust_parity", [str(RUST_PARITY)]))
    if BLOOD_BIN.exists():
        vs.append(("blood", [str(BLOOD_BIN)]))
    return vs


def test_06_cli_e2e_5way_parity(tmp_path: Path) -> None:
    vs = _variants()
    if len(vs) < 6:
        pytest.skip("all 6 cmdpal binaries not yet built")

    cat = tmp_path / "commands.jsonl"
    ops = tmp_path / "ops.jsonl"
    cfg = tmp_path / "config.json"
    cat.write_text("\n".join(
        json.dumps({"id": f"cmd.{i:03d}", "title": t, "subtitle": s, "category": "app" if i % 2 == 0 else "tool"}, separators=(",", ":"))
        for i, (t, s) in enumerate(COMMANDS_24)
    ) + "\n", encoding="utf-8")
    ops.write_text("\n".join([
        '{"op":"search","q":"pwsh"}',
        '{"op":"exec","id":"cmd.011"}',
        '{"op":"search","q":"win t"}',
        '{"op":"search","q":"FSM"}',
        '{"op":"exec","id":"cmd.020"}',
        '{"op":"exec","id":"cmd.020"}',
        '{"op":"search","q":"İ"}',
        '{"op":"search","q":"cmdpal"}',
    ]) + "\n", encoding="utf-8")
    cfg.write_text('{"top_k":5,"mru_weight":20,"category":""}', encoding="utf-8")

    outputs: dict[str, list[str]] = {}
    for name, base_cmd in vs:
        idx_f = tmp_path / f"idx_{name}.json"
        st_f = tmp_path / f"hist_{name}.json"
        assert subprocess.run([*base_cmd, "--version"], capture_output=True, text=True, check=True).stdout.strip() == "cmdpal 1.0.0"

        r_idx = subprocess.run(
            [*base_cmd, "index", "--catalog", "-", "--index", str(idx_f), "--config", str(cfg)],
            input=cat.read_text(encoding="utf-8"), capture_output=True, text=True, check=True,
        )
        r_s1 = subprocess.run(
            [*base_cmd, "search", "--index", str(idx_f), "--query", "kb mgr", "--config", str(cfg)],
            capture_output=True, text=True, check=True,
        )
        r_ex = subprocess.run(
            [*base_cmd, "exec", "--index", str(idx_f), "--state", str(st_f), "--id", "cmd.007"],
            capture_output=True, text=True, check=True,
        )
        r_s2 = subprocess.run(
            [*base_cmd, "search", "--index", str(idx_f), "--state", str(st_f), "--query", "kb mgr", "--config", str(cfg)],
            capture_output=True, text=True, check=True,
        )
        idx_b = tmp_path / f"idxb_{name}.json"
        st_b = tmp_path / f"histb_{name}.json"
        r_bat = subprocess.run(
            [*base_cmd, "batch", "--catalog", str(cat), "--ops", str(ops), "--index", str(idx_b), "--state", str(st_b), "--config", str(cfg)],
            capture_output=True, text=True, check=True,
        )
        r_srv = subprocess.run(
            [*base_cmd, "serve", "--index", str(idx_b), "--state", str(st_b), "--config", str(cfg)],
            input="SEARCH pwsh\nEXEC cmd.010\nSTATS\nQUIT\n",
            capture_output=True, text=True, check=True,
        )
        srv_lines = r_srv.stdout.strip().splitlines()
        assert len(srv_lines) == 4
        assert json.loads(srv_lines[2])["ok"] is True

        outputs[name] = [
            r_idx.stdout.strip(), r_s1.stdout.strip(), r_ex.stdout.strip(),
            r_s2.stdout.strip(), r_bat.stdout.strip(), srv_lines[0], srv_lines[1],
        ]

        # Error exit-2 checks
        assert subprocess.run([*base_cmd, "bogus"], capture_output=True, text=True).returncode == 2
        assert subprocess.run([*base_cmd, "exec", "--index", str(idx_f), "--state", str(st_f), "--id", "nope"], capture_output=True, text=True).returncode == 2
        bad_cat = tmp_path / "bad.jsonl"
        bad_cat.write_text('{"id":"x","title":"ok"}\n{"id":"x","title":"dup"}\n', encoding="utf-8")
        assert subprocess.run([*base_cmd, "index", "--catalog", str(bad_cat), "--index", str(tmp_path / "bi.json"), "--strict"], capture_output=True, text=True).returncode == 2

    ref = outputs["csharp_orig"]
    for name, vals in outputs.items():
        assert vals == ref, f"CLI parity mismatch for {name}:\n  ref={ref}\n  got={vals}"
