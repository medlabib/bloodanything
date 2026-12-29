"""Tests for spot_core unit (recorded by blood-anything) and 5-variant spotctl CLI parity."""
from __future__ import annotations

import json
import subprocess
from pathlib import Path

import pytest

from spot_core import limbs_to_b62, run_spot_core, splitmix_next

DIR = Path(__file__).resolve().parent
RUST_ORIG = DIR / "orig_librespot_cli" / "target" / "release" / "spotctl-orig"
RUST_PARITY = DIR / "orig_librespot_cli" / "target" / "release" / "spotctl-rust-parity"
BLOOD_BIN = DIR / "blood_cli" / "spotctl-blood"
TS_SCRIPT = DIR / "spotctl.ts"
PY_SCRIPT = DIR / "spotctl.py"


def _make_sample_uris(n: int, seed: int = 42) -> list[str]:
    uris: list[str] = []
    rng = seed
    for i in range(n):
        rng, hi = splitmix_next(rng)
        rng, lo = splitmix_next(rng)
        limbs = [(hi >> 32) & 0xFFFFFFFF, hi & 0xFFFFFFFF, (lo >> 32) & 0xFFFFFFFF, lo & 0xFFFFFFFF]
        b62 = limbs_to_b62(limbs)
        kind = "track" if i % 4 != 3 else "episode"
        uris.append(f"spotify:{kind}:{b62}")
    return uris


def test_01_core_realistic_batch() -> None:
    uris = _make_sample_uris(12, seed=99)
    evs = [
        {"op": "req", "s": 0, "l": 65536},
        {"op": "recv", "s": 0, "l": 40960},
        {"op": "recv", "s": 32768, "l": 32768},
        {"op": "req", "s": 65536, "l": 65536},
        {"op": "evict", "s": 8192, "l": 4096},
        {"op": "seek", "p": 0},
        {"op": "recv", "s": 65536, "l": 65536},
        {"op": "seek", "p": 16384},
    ]
    payload = json.dumps({"uris": uris, "seed": 123456789, "fs": 1_000_000, "evs": evs}, separators=(",", ":"))
    out = json.loads(run_spot_core(payload))
    assert out["n"] == 12
    assert out["dl"] > 0
    assert len(out["h"]) == 16
    assert out["hd"].startswith("spotify:")


def test_02_core_user_and_local_uris() -> None:
    payload = json.dumps({
        "uris": [
            "spotify:track:5sWHDYs0csV6RS48xBl0tH",
            "spotify:user:alice:playlist:4GNcXTGWmnZ3ySrqvol3o4",
            "spotify:local:Daft:Discovery:One:320",
        ],
        "seed": 7,
        "fs": 100_000,
        "evs": [],
    }, separators=(",", ":"))
    out = json.loads(run_spot_core(payload))
    assert out["n"] == 3
    assert out["dl"] == 0


def test_03_core_empty_and_zero_len() -> None:
    payload = json.dumps({"uris": [], "seed": 0, "fs": 100, "evs": [{"op": "recv", "s": 0, "l": 0}, {"op": "seek", "p": 100}]})
    out = json.loads(run_spot_core(payload))
    assert out["n"] == 0
    assert out["dl"] == 0
    assert out["g"] == 0


def test_04_core_invalid_json_and_fields() -> None:
    with pytest.raises(ValueError, match="^invalid JSON payload$"):
        run_spot_core("{bad")
    with pytest.raises(ValueError, match="^expected JSON object$"):
        run_spot_core("[]")
    with pytest.raises(ValueError, match="^invalid uris$"):
        run_spot_core('{"uris":[1],"seed":0,"fs":100,"evs":[]}')
    with pytest.raises(ValueError, match="^invalid seed$"):
        run_spot_core('{"uris":[],"seed":-1,"fs":100,"evs":[]}')
    with pytest.raises(ValueError, match="^invalid fs$"):
        run_spot_core('{"uris":[],"seed":0,"fs":0,"evs":[]}')
    with pytest.raises(ValueError, match="^invalid evs$"):
        run_spot_core('{"uris":[],"seed":0,"fs":100,"evs":"bad"}')
    with pytest.raises(ValueError, match="^invalid ev$"):
        run_spot_core('{"uris":[],"seed":0,"fs":100,"evs":[{"op":"recv","s":90,"l":20}]}')
    with pytest.raises(ValueError, match="^invalid base62 id$"):
        run_spot_core('{"uris":["spotify:track:bad"],"seed":0,"fs":100,"evs":[]}')


def _variants() -> list[tuple[str, list[str]]]:
    vs: list[tuple[str, list[str]]] = [
        ("python", ["python3", str(PY_SCRIPT)]),
        ("ts", ["node", "--experimental-strip-types", str(TS_SCRIPT)]),
    ]
    if RUST_ORIG.exists():
        vs.append(("orig", [str(RUST_ORIG)]))
    if RUST_PARITY.exists():
        vs.append(("rust_parity", [str(RUST_PARITY)]))
    if BLOOD_BIN.exists():
        vs.append(("blood", [str(BLOOD_BIN)]))
    return vs


def test_05_cli_e2e_5way_parity(tmp_path: Path) -> None:
    vs = _variants()
    if len(vs) < 5:
        pytest.skip("all 5 spotctl binaries not yet built")

    cat = tmp_path / "catalog.jsonl"
    evs = tmp_path / "events.jsonl"
    cfg = tmp_path / "config.json"
    cat.write_text("\n".join([
        '{"uri":"spotify:track:5sWHDYs0csV6RS48xBl0tH","title":"One More Time","artist":"Daft Punk","duration_ms":320000}',
        '{"id":"9a1b1cfbc6f244569ae0356c77bbe9d8","kind":"track","title":"  Aerodynamic  ","artist":"Daft Punk","duration_ms":212000}',
        '{"uri":"spotify:track:5sWHDYs0csV6RS48xBl0tH","title":"Duplicate","artist":"Daft Punk","duration_ms":320000}',
        '{"uri":"spotify:album:5sWHDYs0csV6RS48xBl0tH","title":"Discovery","artist":"Daft Punk","duration_ms":3600000}',
        '{"uri":"spotify:local:Nujabes:Modal:Feather:175","title":"Feather","artist":"Nujabes","duration_ms":175000}',
        '{"uri":"spotify:episode:4GNcXTGWmnZ3ySrqvol3o4","title":"Ep 1","artist":"Host","duration_ms":180000}',
        '{"uri":"http://not-spotify/x","title":"Bad","artist":"Bad","duration_ms":1000}',
    ]) + "\n", encoding="utf-8")
    evs.write_text("\n".join([
        '{"op":"req","track":0,"start":0,"len":65536}',
        '{"op":"recv","track":0,"start":0,"len":32768}',
        '{"op":"recv","track":1,"start":0,"len":65536}',
        '{"op":"seek","track":0,"pos":0}',
        '{"op":"drop","track":0,"start":49152,"len":16384}',
        '{"op":"evict","track":1,"start":8192,"len":8192}',
        '{"op":"seek","track":1,"pos":0}',
    ]) + "\n", encoding="utf-8")
    cfg.write_text('{"bitrate_kbps":160,"chunk_bytes":32768,"read_ahead_sec":3,"dedup_tracks":true,"only_playable":true}', encoding="utf-8")

    outputs: dict[str, list[str]] = {}
    for name, base_cmd in vs:
        st_file = tmp_path / f"state_{name}.json"
        # --version
        r_ver = subprocess.run([*base_cmd, "--version"], capture_output=True, text=True, check=True)
        assert r_ver.stdout.strip() == "spotctl 1.0.0"

        # ingest via stdin (-)
        r_ing = subprocess.run(
            [*base_cmd, "ingest", "--input", "-", "--state", str(st_file), "--config", str(cfg)],
            input=cat.read_text(encoding="utf-8"), capture_output=True, text=True, check=True,
        )
        # queue shuffle with anchor, next, unshuffle
        r_sh = subprocess.run(
            [*base_cmd, "queue", "shuffle", "--state", str(st_file), "--seed", "987654321", "--anchor", "spotify:track:4GNcXTGWmnZ3ySrqvol3o4"],
            capture_output=True, text=True, check=True,
        )
        r_nx = subprocess.run(
            [*base_cmd, "queue", "next", "--state", str(st_file), "--steps", "2"],
            capture_output=True, text=True, check=True,
        )
        r_st = subprocess.run(
            [*base_cmd, "stream", "--state", str(st_file), "--events", str(evs)],
            capture_output=True, text=True, check=True,
        )
        r_un = subprocess.run(
            [*base_cmd, "queue", "unshuffle", "--state", str(st_file)],
            capture_output=True, text=True, check=True,
        )
        # session end-to-end
        st_sess = tmp_path / f"sess_{name}.json"
        r_ses = subprocess.run(
            [*base_cmd, "session", "--catalog", str(cat), "--events", str(evs), "--state", str(st_sess), "--config", str(cfg), "--seed", "42"],
            capture_output=True, text=True, check=True,
        )
        assert json.loads(r_ses.stdout)["unshuffle_ok"] is True

        # serve interactive check
        r_srv = subprocess.run(
            [*base_cmd, "serve", "--state", str(st_sess)],
            input="STATUS\nSHUFFLE 7\nNEXT 3\nUNSHUFFLE\nMEM\nQUIT\n",
            capture_output=True, text=True, check=True,
        )
        srv_lines = r_srv.stdout.strip().splitlines()
        assert len(srv_lines) == 6
        assert json.loads(srv_lines[4])["ok"] is True

        outputs[name] = [
            r_ing.stdout.strip(), r_sh.stdout.strip(), r_nx.stdout.strip(),
            r_st.stdout.strip(), r_un.stdout.strip(), r_ses.stdout.strip(),
            *srv_lines[:4],
        ]

        # Error exit-2 checks
        assert subprocess.run([*base_cmd, "ingest", "--input", str(cat), "--state", str(tmp_path / "x.json"), "--strict"], capture_output=True, text=True).returncode == 2
        assert subprocess.run([*base_cmd, "bogus"], capture_output=True, text=True).returncode == 2
        assert subprocess.run([*base_cmd, "queue", "shuffle", "--state", str(tmp_path / "missing.json"), "--seed", "1"], capture_output=True, text=True).returncode == 2

    ref = outputs["orig"]
    for name, vals in outputs.items():
        assert vals == ref, f"CLI parity mismatch for {name}:\n  ref={ref}\n  got={vals}"
