"""Deterministic Small (200/400), Medium (2k/4k), and Large-10x (20k/40k) generator for spotctl."""
from __future__ import annotations

import json
from pathlib import Path

from spot_core import limbs_to_b62, splitmix_next

DIR = Path(__file__).resolve().parent
OUT_DIR = DIR / "workloads"

ARTISTS = ["Daft Punk", "Radiohead", "Nujabes", "Khruangbin", "Bonobo", "Four Tet", "Tame Impala", "Boards of Canada"]
ALBUMS = ["Discovery", "In Rainbows", "Modal Soul", "Con Todo El Mundo", "Black Sands", "There Is Love", "Currents", "Geogaddi"]


def make_b16(rng: int) -> tuple[int, str]:
    rng, hi = splitmix_next(rng)
    rng, lo = splitmix_next(rng)
    return (rng, f"{hi:016x}{lo:016x}")


def gen_dataset(name: str, n_tracks: int, n_events: int, seed: int) -> None:
    d = OUT_DIR / name
    d.mkdir(parents=True, exist_ok=True)
    rng = seed
    cat_lines: list[str] = []
    byte_lens: list[int] = []
    bitrate = 320
    # Generate tracks (with ~5% duplicates, ~3% non-playable albums/playlists, ~2% invalid lines for realism)
    valid_uris: list[str] = []
    i = 0
    while len(byte_lens) < n_tracks:
        rng, hx = make_b16(rng)
        limbs = [int(hx[k * 8:(k + 1) * 8], 16) for k in range(4)]
        b62 = limbs_to_b62(limbs)
        ms = 120_000 + (i * 3_137) % 240_000
        art = ARTISTS[i % len(ARTISTS)]
        alb = ALBUMS[(i // 3) % len(ALBUMS)]
        title = f"{alb} Track {i}"
        if i % 2 == 0:
            uri = f"spotify:track:{b62}"
            cat_lines.append(json.dumps({"uri": uri, "title": title, "artist": art, "duration_ms": ms}, separators=(",", ":")))
        else:
            uri = f"spotify:track:{b62}"
            cat_lines.append(json.dumps({"id": hx, "kind": "track", "title": title, "artist": art, "duration_ms": ms}, separators=(",", ":")))
        valid_uris.append(uri)
        byte_lens.append((ms * bitrate) // 8)
        if i % 20 == 19:
            cat_lines.append(json.dumps({"uri": uri, "title": title, "artist": art, "duration_ms": ms}, separators=(",", ":")))
        if i % 35 == 34:
            cat_lines.append(json.dumps({"uri": f"spotify:album:{b62}", "title": alb, "artist": art, "duration_ms": 2_400_000}, separators=(",", ":")))
        if i % 50 == 49:
            cat_lines.append(json.dumps({"uri": "https://invalid.example/x", "title": "Bad", "artist": "Bad", "duration_ms": 1000}, separators=(",", ":")))
        i += 1

    ev_lines: list[str] = []
    # Spread events across tracks (keeping RangeSet sizes realistic: ~8-32 intervals per hot track)
    hot_tracks = min(n_tracks, max(16, n_tracks // 4))
    for ei in range(n_events):
        rng, r = splitmix_next(rng)
        ti = r % hot_tracks
        bl = byte_lens[ti]
        rng, r2 = splitmix_next(rng)
        chunk = 65_536
        max_start = max(0, bl - chunk)
        start = ((r2 % max(1, (max_start // 16_384) + 1)) * 16_384) if max_start > 0 else 0
        ln = min(chunk, bl - start)
        kind = ei % 6
        if kind == 0:
            ev_lines.append(json.dumps({"op": "req", "track": ti, "start": start, "len": ln}, separators=(",", ":")))
        elif kind in (1, 2):
            ev_lines.append(json.dumps({"op": "recv", "track": ti, "start": start, "len": ln}, separators=(",", ":")))
        elif kind == 3:
            ev_lines.append(json.dumps({"op": "drop", "track": ti, "start": start, "len": min(ln, 16_384)}, separators=(",", ":")))
        elif kind == 4:
            ev_lines.append(json.dumps({"op": "evict", "track": ti, "start": start, "len": min(ln, 12_288)}, separators=(",", ":")))
        else:
            ev_lines.append(json.dumps({"op": "seek", "track": ti, "pos": start}, separators=(",", ":")))

    (d / "catalog.jsonl").write_text("\n".join(cat_lines) + "\n", encoding="utf-8")
    (d / "events.jsonl").write_text("\n".join(ev_lines) + "\n", encoding="utf-8")
    (d / "config.json").write_text(json.dumps({
        "bitrate_kbps": bitrate,
        "chunk_bytes": 65536,
        "read_ahead_sec": 5,
        "dedup_tracks": True,
        "only_playable": True,
    }, separators=(",", ":")), encoding="utf-8")
    print(f"Generated {name}: {len(cat_lines)} catalog lines ({n_tracks} unique), {len(ev_lines)} events")


def main() -> None:
    gen_dataset("small", 200, 400, seed=101)
    gen_dataset("medium", 2_000, 4_000, seed=202)
    gen_dataset("large", 20_000, 40_000, seed=303)


if __name__ == "__main__":
    main()
