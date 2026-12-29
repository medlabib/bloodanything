"""Tests for PowerToys CmdPal FuzzyStringMatcher ranker (also used by blood-anything record)."""
from __future__ import annotations

import json
import pytest

from fuzzy import rank_commands


PALETTE_ITEMS_64 = [
    r"C:\Windows\System32\cmd.exe",
    r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
    r"C:\Program Files\PowerShell\7\pwsh.exe",
    r"C:\Program Files\Microsoft VS Code\Code.exe",
    r"C:\Program Files\Windows Terminal\wt.exe",
    r"C:\Windows\explorer.exe",
    r"C:\Windows\notepad.exe",
    r"C:\Windows\regedit.exe",
    "Settings: System > Display Settings",
    "Settings: System > Sound Output Devices",
    "Settings: Network & Internet > Wi-Fi",
    "Settings: Personalization > Taskbar Behaviors",
    "Settings: Apps > Installed Apps",
    "Settings: Windows Update > Check for Updates",
    "Settings: Privacy & Security > Windows Security",
    "Settings: Time & Language > Date & Time",
    "PowerToys: Command Palette Settings",
    "PowerToys: FancyZones Editor",
    "PowerToys: Color Picker Tool",
    "PowerToys: Image Resizer Context Menu",
    "PowerToys: Keyboard Manager Remap Keys",
    "PowerToys: Text Extractor OCR",
    "PowerToys: Awake Keep System Running",
    "PowerToys: Always On Top Pin Window",
    "PowerToys: Workspaces Layout Launcher",
    "PowerToys: Quick Accent Character Picker",
    "PowerToys: Registry Preview Viewer",
    "PowerToys: Environment Variables Editor",
    "PowerToys: Hosts File Editor",
    "PowerToys: Peek File Previewer",
    "System: Restart Windows Explorer",
    "System: Lock Workstation Session",
    "System: Sleep Computer Now",
    "System: Shut Down Device",
    "System: Open Task Manager",
    "System: Open Device Manager",
    "System: Open Resource Monitor",
    "System: Open Disk Management",
    "System: Open Event Viewer",
    "System: Open Services Console",
    "Dev: Visual Studio 2022 Enterprise",
    "Dev: Windows Subsystem for Linux (WSL)",
    "Dev: Docker Desktop Dashboard",
    "Dev: Git Bash Terminal",
    "Dev: Open Command Prompt as Admin",
    "Dev: Edit System Environment Variables",
    "Dev: Clear DNS Resolver Cache",
    "Dev: Launch WinGet Package Manager",
    r"C:\Users\dev\source\repos\PowerToys\src\modules\cmdpal\FuzzyStringMatcher.cs",
    r"C:\Users\dev\source\repos\PowerToys\src\modules\launcher\Wox.Plugin",
    r"C:\Users\dev\source\repos\blood-anything\examples\spotify-audio-rangeset",
    r"C:\Users\dev\Documents\Quarterly_Report_2026-Q4.docx",
    "Browser: Open Microsoft Edge InPrivate",
    "Browser: Open Google Chrome DevTools",
    "Browser: Clear Cached Images and Files",
    "Media: Spotify Desktop Audio Player",
    "Media: Volume Mixer Per-App Audio",
    "Media: Sound Control Panel Legacy",
    "Search: Find Files by Extension",
    "Search: Recent PowerShell Commands",
    "Utility: Snipping Tool Screen Capture",
    "Utility: Calculator Standard Mode",
    "Utility: Character Map Unicode Table",
    "Utility: Remote Desktop Connection",
]


def test_01_palette_batch_64_items() -> None:
    assert len(PALETTE_ITEMS_64) == 64
    payload = json.dumps({"query": "pwsh", "contiguous": False, "limit": 10, "items": PALETTE_ITEMS_64}, separators=(",", ":"))
    out = json.loads(rank_commands(payload))
    assert out["hits"] > 0
    assert len(out["top"]) <= 10
    assert out["top"][0]["s"] >= out["top"][-1]["s"]
    # Exact positions match query length.
    for entry in out["top"]:
        assert len(entry["p"]) == 4


def test_02_camel_case_and_word_separator() -> None:
    payload = json.dumps({
        "query": "FSM",
        "contiguous": False,
        "limit": 5,
        "items": ["FuzzyStringMatcher.cs", "fuzzy_string_matcher", "fast stream mode", "unrelated"],
    })
    out = json.loads(rank_commands(payload))
    assert out["hits"] == 3
    # Word separator (+4 for '_' and ' ') beats CamelCase (+2): items 1 & 2 score 19 vs item 0's 18.
    assert out["top"][0]["i"] == 1
    assert out["top"][0]["s"] == 19
    assert out["top"][0]["p"] == [0, 6, 13]
    assert out["top"][1]["i"] == 2
    assert out["top"][1]["s"] == 19
    assert out["top"][2]["i"] == 0
    assert out["top"][2]["s"] == 18
    assert out["top"][2]["p"] == [0, 5, 11]


def test_03_slash_normalization_and_path_bonus() -> None:
    payload = json.dumps({
        "query": "a/b",
        "contiguous": True,
        "limit": 5,
        "items": [r"c:\dir\a\b.txt", "c:/dir/a/b.txt", "xxa/bxx"],
    })
    out = json.loads(rank_commands(payload))
    assert out["hits"] == 3
    # '/' matches '\' after folding, and exact '/' earns +1 ExactCase bonus (31 vs 30).
    assert out["top"][0]["i"] == 1
    assert out["top"][0]["s"] == 31
    assert out["top"][1]["i"] == 0
    assert out["top"][1]["s"] == 30


def test_04_contiguous_rightmost_tiebreak() -> None:
    payload = json.dumps({
        "query": "ab",
        "contiguous": True,
        "limit": 5,
        "items": ["x_ab_ab", "ab_xx_ab"],
    })
    out = json.loads(rank_commands(payload))
    assert out["hits"] == 2
    # In "x_ab_ab", both occurrences score identically -> rightmost wins (index 5).
    assert out["top"][1]["p"] == [5, 6]
    # In "ab_xx_ab", string-start bonus (8) beats word-separator (4) -> index 0 wins.
    assert out["top"][0]["p"] == [0, 1]


def test_05_non_contiguous_rightmost_tiebreak() -> None:
    payload = json.dumps({
        "query": "aa",
        "contiguous": False,
        "limit": 5,
        "items": ["a_a_a", "baa"],
    })
    out = json.loads(rank_commands(payload))
    assert out["hits"] == 2
    assert len(out["top"][0]["p"]) == 2


def test_06_empty_query_and_empty_items() -> None:
    p1 = json.dumps({"query": "", "contiguous": False, "limit": 5, "items": ["abc", "def"]})
    assert rank_commands(p1) == '{"hits":0,"top":[]}'
    p2 = json.dumps({"query": "abc", "contiguous": False, "limit": 5, "items": []})
    assert rank_commands(p2) == '{"hits":0,"top":[]}'


def test_07_query_longer_than_item_and_limit_zero() -> None:
    p1 = json.dumps({"query": "abcdef", "contiguous": False, "limit": 5, "items": ["abc", "", "abcdefg"]})
    out = json.loads(rank_commands(p1))
    assert out["hits"] == 1
    assert out["top"][0]["i"] == 2
    p2 = json.dumps({"query": "a", "contiguous": False, "limit": 0, "items": ["alpha", "beta"]})
    assert rank_commands(p2) == '{"hits":2,"top":[]}'


def test_08_latin1_and_turkish_dotted_i() -> None:
    payload = json.dumps({
        "query": "İ",
        "contiguous": False,
        "limit": 5,
        "items": ["İstanbul", "aİb", "i", "café"],
    })
    out = json.loads(rank_commands(payload))
    assert out["hits"] == 2
    assert out["top"][0]["i"] == 0
    p2 = json.dumps({
        "query": "é",
        "contiguous": True,
        "limit": 5,
        "items": ["CAFÉ", "café", "cafe"],
    })
    out2 = json.loads(rank_commands(p2))
    assert out2["hits"] == 2


def test_09_invalid_json_and_non_object() -> None:
    with pytest.raises(ValueError, match="^invalid JSON payload$"):
        rank_commands("{broken")
    with pytest.raises(ValueError, match="^expected JSON object$"):
        rank_commands("[]")


def test_10_invalid_query_and_contiguous() -> None:
    with pytest.raises(ValueError, match="^invalid query$"):
        rank_commands('{"query":42,"contiguous":false,"limit":5,"items":[]}')
    with pytest.raises(ValueError, match="^invalid contiguous$"):
        rank_commands('{"query":"a","contiguous":"no","limit":5,"items":[]}')


def test_11_invalid_limit() -> None:
    with pytest.raises(ValueError, match="^invalid limit$"):
        rank_commands('{"query":"a","contiguous":false,"limit":true,"items":[]}')
    with pytest.raises(ValueError, match="^invalid limit$"):
        rank_commands('{"query":"a","contiguous":false,"limit":-1,"items":[]}')
    with pytest.raises(ValueError, match="^invalid limit$"):
        rank_commands('{"query":"a","contiguous":false,"limit":1001,"items":[]}')


def test_12_invalid_items() -> None:
    with pytest.raises(ValueError, match="^invalid items$"):
        rank_commands('{"query":"a","contiguous":false,"limit":5,"items":"bad"}')
    with pytest.raises(ValueError, match="^invalid items$"):
        rank_commands('{"query":"a","contiguous":false,"limit":5,"items":["ok",123]}')
