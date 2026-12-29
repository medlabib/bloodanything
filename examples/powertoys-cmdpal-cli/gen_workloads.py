"""Deterministic Small/Medium/Large-Ops/Large-Cat generator for PowerToys cmdpal CLI."""
from __future__ import annotations

import json
from pathlib import Path

DIR = Path(__file__).resolve().parent
OUT_DIR = DIR / "workloads"

BASES = [
    ("Settings", "Display Settings", r"ms-settings:display", "settings"),
    ("Settings", "Sound Output Devices", r"ms-settings:sound", "settings"),
    ("Settings", "Network & Wi-Fi", r"ms-settings:network-wifi", "settings"),
    ("Settings", "Bluetooth & Devices", r"ms-settings:bluetooth", "settings"),
    ("Settings", "Windows Update", r"ms-settings:windowsupdate", "settings"),
    ("Settings", "Privacy & Security", r"ms-settings:privacy", "settings"),
    ("PowerToys", "Command Palette", r"C:\Program Files\PowerToys\CmdPal.exe", "tool"),
    ("PowerToys", "FancyZones Editor", r"C:\Program Files\PowerToys\FancyZonesEditor.exe", "tool"),
    ("PowerToys", "Color Picker", r"C:\Program Files\PowerToys\ColorPickerUI.exe", "tool"),
    ("PowerToys", "Keyboard Manager", r"C:\Program Files\PowerToys\KeyboardManagerEditor.exe", "tool"),
    ("PowerToys", "Text Extractor OCR", r"C:\Program Files\PowerToys\PowerOCR.exe", "tool"),
    ("PowerToys", "Environment Variables", r"C:\Program Files\PowerToys\EnvironmentVariables.exe", "tool"),
    ("App", "PowerShell 7", r"C:\Program Files\PowerShell\7\pwsh.exe", "app"),
    ("App", "Windows Terminal", r"C:\Program Files\Windows Terminal\wt.exe", "app"),
    ("App", "Visual Studio Code", r"C:\Program Files\Microsoft VS Code\Code.exe", "app"),
    ("App", "Microsoft Edge", r"C:\Program Files\Microsoft\Edge\msedge.exe", "app"),
    ("App", "Task Manager", r"C:\Windows\System32\Taskmgr.exe", "system"),
    ("App", "Registry Editor", r"C:\Windows\regedit.exe", "system"),
    ("App", "Device Manager", r"C:\Windows\System32\devmgmt.msc", "system"),
    ("App", "Resource Monitor", r"C:\Windows\System32\resmon.exe", "system"),
    ("Dev", "Git Bash Terminal", r"C:\Program Files\Git\git-bash.exe", "dev"),
    ("Dev", "Docker Desktop", r"C:\Program Files\Docker\Docker Desktop.exe", "dev"),
    ("Dev", "WSL Ubuntu Shell", r"C:\Windows\System32\wsl.exe", "dev"),
    ("Dev", "Cargo Build Release", r"C:\Users\dev\.cargo\bin\cargo.exe", "dev"),
    ("File", "FuzzyStringMatcher.cs", r"C:\src\PowerToys\cmdpal\FuzzyStringMatcher.cs", "file"),
]

QUERIES = [
    "pwsh", "fsm", "env", "disp", "win up", "kb mgr", "git b", "fz ed",
    "term", "regedit", "task m", "ocr", "wifi", "dock", "wsl", "cargo",
    "vs code", "color p", "priv", "resmon", "cmd pal", "sound", "blue", "devmgr",
]


def gen_dataset(name: str, n_cmds: int, n_ops: int) -> None:
    d = OUT_DIR / name
    d.mkdir(parents=True, exist_ok=True)
    cat_lines: list[str] = []
    ids: list[str] = []
    for i in range(n_cmds):
        grp, title, sub, cat = BASES[i % len(BASES)]
        cid = f"cmd.{i:05d}.{cat}"
        ids.append(cid)
        cat_lines.append(json.dumps({
            "id": cid,
            "title": f"{grp}: {title} #{i}",
            "subtitle": f"{sub} --profile={i % 16}",
            "category": cat,
        }, separators=(",", ":")))

    ops_lines: list[str] = []
    for oi in range(n_ops):
        if oi % 10 == 9:
            ops_lines.append(json.dumps({"op": "exec", "id": ids[(oi * 37) % n_cmds]}, separators=(",", ":")))
        else:
            ops_lines.append(json.dumps({"op": "search", "q": QUERIES[oi % len(QUERIES)]}, separators=(",", ":")))

    (d / "commands.jsonl").write_text("\n".join(cat_lines) + "\n", encoding="utf-8")
    (d / "ops.jsonl").write_text("\n".join(ops_lines) + "\n", encoding="utf-8")
    (d / "config.json").write_text('{"top_k":10,"mru_weight":15,"category":""}', encoding="utf-8")
    print(f"Generated {name}: {len(cat_lines)} commands, {len(ops_lines)} ops")


def main() -> None:
    gen_dataset("small", 250, 100)
    gen_dataset("medium", 2_500, 500)
    gen_dataset("large_ops", 2_500, 5_000)
    gen_dataset("large_cat", 25_000, 500)


if __name__ == "__main__":
    main()
