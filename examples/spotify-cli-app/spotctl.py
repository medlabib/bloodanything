"""Full offline Spotify CLI (`spotctl.py`) mirroring `orig_librespot_cli`."""
from __future__ import annotations

import json
import sys
from pathlib import Path
from typing import Any

from spot_core import (
    MASK64,
    _bad_const,
    _is_int,
    b16_to_limbs,
    b62_to_limbs,
    fnv_u64,
    limbs_to_b62,
    rs_add,
    rs_minus,
    rs_sub,
    splitmix_next,
)

VERSION = "spotctl 1.0.0"
MAX_HISTORY = 64


def fnv_str(h: int, s: str) -> int:
    for b in s.encode("utf-8"):
        h = ((h ^ b) * 0x100000001B3) & MASK64
    return ((h ^ 0xFF) * 0x100000001B3) & MASK64


def default_cfg() -> dict[str, Any]:
    return {
        "bitrate_kbps": 320,
        "chunk_bytes": 65536,
        "read_ahead_sec": 5,
        "dedup_tracks": True,
        "only_playable": True,
    }


def load_config(path: str | None) -> dict[str, Any]:
    cfg = default_cfg()
    if path is None:
        return cfg
    try:
        text = Path(path).read_text(encoding="utf-8")
    except OSError as exc:
        raise ValueError(f"failed to read config {path}: {exc}") from exc
    try:
        obj = json.loads(text, parse_constant=_bad_const)
    except ValueError as exc:
        raise ValueError(f"invalid config JSON: {exc}") from exc
    if not isinstance(obj, dict):
        raise ValueError("config must be a JSON object")
    if "bitrate_kbps" in obj:
        v = obj["bitrate_kbps"]
        if not _is_int(v) or not (32 <= v <= 1000):
            raise ValueError("invalid bitrate_kbps")
        cfg["bitrate_kbps"] = v
    if "chunk_bytes" in obj:
        v = obj["chunk_bytes"]
        if not _is_int(v) or not (1024 <= v <= 1_048_576):
            raise ValueError("invalid chunk_bytes")
        cfg["chunk_bytes"] = v
    if "read_ahead_sec" in obj:
        v = obj["read_ahead_sec"]
        if not _is_int(v) or not (1 <= v <= 60):
            raise ValueError("invalid read_ahead_sec")
        cfg["read_ahead_sec"] = v
    if "dedup_tracks" in obj:
        if not isinstance(obj["dedup_tracks"], bool):
            raise ValueError("invalid dedup_tracks")
        cfg["dedup_tracks"] = obj["dedup_tracks"]
    if "only_playable" in obj:
        if not isinstance(obj["only_playable"], bool):
            raise ValueError("invalid only_playable")
        cfg["only_playable"] = obj["only_playable"]
    return cfg


def parse_uri(src: str) -> tuple[str, str, bool]:
    parts = src.split(":")
    if len(parts) < 3 or parts[0] != "spotify":
        raise ValueError("invalid spotify uri")
    if parts[1] == "user":
        if len(parts) < 5 or not parts[2] or parts[3] != "playlist":
            raise ValueError("invalid user playlist uri")
        return ("playlist", f"spotify:user:{parts[2]}:playlist:{limbs_to_b62(b62_to_limbs(parts[4]))}", False)
    kind = parts[1]
    if kind in ("track", "album", "artist", "episode", "show", "playlist"):
        if len(parts) != 3:
            raise ValueError("invalid spotify uri")
        return (kind, f"spotify:{kind}:{limbs_to_b62(b62_to_limbs(parts[2]))}", kind in ("track", "episode"))
    if kind == "local":
        if len(parts) != 6 or not parts[5].isdigit():
            raise ValueError("invalid local uri")
        return ("local", f"spotify:local:{parts[2]}:{parts[3]}:{parts[4]}:{int(parts[5])}", True)
    raise ValueError("unknown spotify uri kind")


def uri_from_b16(kind: str, hex_id: str) -> tuple[str, str, bool]:
    if kind not in ("track", "album", "artist", "episode", "show", "playlist"):
        raise ValueError("unknown spotify uri kind")
    return (kind, f"spotify:{kind}:{limbs_to_b62(b16_to_limbs(hex_id))}", kind in ("track", "episode"))


def read_source(path: str) -> str:
    if path == "-":
        return sys.stdin.read()
    try:
        return Path(path).read_text(encoding="utf-8")
    except OSError as exc:
        raise ValueError(f"failed to read {path}: {exc}") from exc


def state_hash(st: dict[str, Any]) -> str:
    h = 0xCBF29CE484222325
    tracks = st["tracks"]
    h = fnv_u64(h, len(tracks))
    for t in tracks:
        h = fnv_str(h, t["uri"])
        h = fnv_u64(h, t["bytes"])
        h = fnv_u64(h, t["ra"])
        h = fnv_u64(h, t["pos"])
        h = fnv_u64(h, len(t["dl"]))
        for s, ln in t["dl"]:
            h = fnv_u64(fnv_u64(h, s), ln)
        h = fnv_u64(h, len(t["req"]))
        for s, ln in t["req"]:
            h = fnv_u64(fnv_u64(h, s), ln)
    q = st["q"]
    h = fnv_u64(h, 1 if q["shuffled"] else 0)
    h = fnv_u64(h, q["seed"])
    h = fnv_u64(h, q["cursor"])
    h = fnv_u64(h, (q["orig_first"] + 1) & MASK64)
    h = fnv_u64(h, len(q["order"]))
    for idx in q["order"]:
        h = fnv_u64(h, idx)
    h = fnv_u64(h, len(st["hist"]))
    for u in st["hist"]:
        h = fnv_str(h, u)
    return f"{h:016x}"


def contained_from(ranges: list[list[int]], value: int) -> int:
    for s, ln in ranges:
        if value < s:
            return 0
        if s <= value < s + ln:
            return s + ln - value
    return 0


def ingest_text(text: str, cfg: dict[str, Any], strict: bool) -> tuple[dict[str, Any], int, int, int, int, int, int]:
    tracks: list[dict[str, Any]] = []
    seen: set[str] = set()
    accepted = rejected = deduped = playable = total_ms = total_bytes = 0
    for idx, raw in enumerate(text.splitlines(), 1):
        line = raw.strip()
        if not line:
            continue
        try:
            obj = json.loads(line, parse_constant=_bad_const)
            if not isinstance(obj, dict):
                raise ValueError("catalog line must be object")
            if "uri" in obj:
                if not isinstance(obj["uri"], str):
                    raise ValueError("invalid uri")
                _, canon, is_play = parse_uri(obj["uri"])
            elif "id" in obj:
                if not isinstance(obj["id"], str):
                    raise ValueError("invalid id")
                kind = obj.get("kind", "track")
                if not isinstance(kind, str):
                    raise ValueError("invalid kind")
                _, canon, is_play = uri_from_b16(kind, obj["id"])
            else:
                raise ValueError("missing uri or id")
            title = obj.get("title")
            artist = obj.get("artist")
            ms = obj.get("duration_ms")
            if not isinstance(title, str) or not isinstance(artist, str):
                raise ValueError("invalid title/artist")
            if not _is_int(ms) or not (1 <= ms <= 86_400_000):
                raise ValueError("invalid duration_ms")
        except ValueError as exc:
            if strict:
                raise ValueError(f"line {idx}: {exc}") from exc
            rejected += 1
            continue
        if cfg["only_playable"] and not is_play:
            continue
        if cfg["dedup_tracks"]:
            if canon in seen:
                deduped += 1
                continue
            seen.add(canon)
        b_len = max(1, (ms * cfg["bitrate_kbps"]) // 8)
        ra = min(b_len, (cfg["read_ahead_sec"] * cfg["bitrate_kbps"] * 1000) // 8)
        total_ms += ms
        total_bytes += b_len
        if is_play:
            playable += 1
        accepted += 1
        tracks.append({
            "uri": canon, "title": title.strip(), "artist": artist.strip(),
            "ms": ms, "bytes": b_len, "ra": ra, "play": is_play,
            "dl": [], "req": [], "pos": 0,
        })
    st = {
        "cfg": dict(cfg),
        "tracks": tracks,
        "q": {"order": list(range(len(tracks))), "orig_first": -1, "shuffled": False, "seed": 0, "anchor": "", "cursor": 0},
        "hist": [],
    }
    return (st, accepted, rejected, deduped, playable, total_ms, total_bytes)


def compute_shuffle(n: int, seed: int, anchor_idx: int | None) -> tuple[list[int], int]:
    order = list(range(n))
    if n <= 1:
        return (order, -1)
    rng = seed
    for i in range(n - 1, 0, -1):
        rng, r = splitmix_next(rng)
        j = r % (i + 1)
        order[i], order[j] = order[j], order[i]
    orig_first = -1
    if anchor_idx is not None:
        orig_first = order.index(anchor_idx)
        order[0], order[orig_first] = order[orig_first], order[0]
    return (order, orig_first)


def unshuffle_order(n: int, seed: int, orig_first: int, cur_order: list[int]) -> list[int]:
    indices: list[int] = []
    rng = seed
    for i in range(n - 1, 0, -1):
        rng, r = splitmix_next(rng)
        indices.append(r % (i + 1))
    cur = list(cur_order)
    if orig_first >= 0:
        cur[0], cur[orig_first] = cur[orig_first], cur[0]
    for i in range(1, n):
        idx = indices[n - i - 1]
        cur[idx], cur[i] = cur[i], cur[idx]
    return cur


def do_shuffle(st: dict[str, Any], seed: int, anchor: str) -> None:
    tracks = st["tracks"]
    n = len(tracks)
    anchor_idx: int | None = None
    if anchor:
        for i, t in enumerate(tracks):
            if t["uri"] == anchor:
                anchor_idx = i
                break
        if anchor_idx is None:
            raise ValueError(f"anchor URI not found: {anchor}")
    order, orig_first = compute_shuffle(n, seed, anchor_idx)
    st["q"] = {
        "order": order,
        "orig_first": orig_first,
        "shuffled": n > 1,
        "seed": seed,
        "anchor": anchor,
        "cursor": 0,
    }


def do_unshuffle(st: dict[str, Any]) -> None:
    q = st["q"]
    if q["shuffled"]:
        n = len(st["tracks"])
        st["q"] = {"order": list(range(n)), "orig_first": -1, "shuffled": False, "seed": 0, "anchor": "", "cursor": 0}


def do_next(st: dict[str, Any], steps: int) -> None:
    q = st["q"]
    order = q["order"]
    if not order:
        return
    q["cursor"] = (q["cursor"] + steps) % len(order)
    st["hist"].append(st["tracks"][order[q["cursor"]]]["uri"])
    if len(st["hist"]) > MAX_HISTORY:
        del st["hist"][: len(st["hist"]) - MAX_HISTORY]


def apply_event(st: dict[str, Any], line: str) -> tuple[int, int]:
    try:
        ev = json.loads(line, parse_constant=_bad_const)
    except ValueError as exc:
        raise ValueError(f"invalid event JSON: {exc}") from exc
    if not isinstance(ev, dict):
        raise ValueError("event must be object")
    op = ev.get("op")
    ti = ev.get("track")
    if not _is_int(ti) or not (0 <= ti < len(st["tracks"])):
        raise ValueError(f"track index out of range: {ti}")
    tr = st["tracks"][ti]
    if op in ("req", "recv", "drop", "evict"):
        s, ln = ev.get("start"), ev.get("len")
        if not _is_int(s) or not _is_int(ln) or s < 0 or ln < 0 or s > tr["bytes"] or ln > tr["bytes"] - s:
            raise ValueError("range out of bounds")
        if op == "req":
            for ms, ml in rs_minus([[s, ln]], tr["dl"]):
                rs_add(tr["req"], ms, ml)
        elif op == "recv":
            rs_add(tr["dl"], s, ln)
            rs_sub(tr["req"], s, ln)
        elif op == "drop":
            rs_sub(tr["req"], s, ln)
        else:
            rs_sub(tr["dl"], s, ln)
        return (0, 0)
    if op == "seek":
        pos = ev.get("pos")
        if not _is_int(pos) or pos < 0 or pos > tr["bytes"]:
            raise ValueError("seek pos out of bounds")
        tr["pos"] = pos
        w = min(tr["ra"], tr["bytes"] - pos)
        un = rs_minus(rs_minus([[pos, w]], tr["dl"]), tr["req"]) if w > 0 else []
        gaps = sum(r[1] for r in un)
        ready = 1 if contained_from(tr["dl"], pos) >= w else 0
        return (gaps, ready)
    raise ValueError(f"unknown stream op: {op}")


def agg_stream(st: dict[str, Any]) -> tuple[int, int, int]:
    dl = req = spans = 0
    for t in st["tracks"]:
        dl += sum(r[1] for r in t["dl"])
        req += sum(r[1] for r in t["req"])
        spans += len(t["dl"])
    return (dl, req, spans)


def save_state(path: str, st: dict[str, Any]) -> None:
    try:
        Path(path).write_text(json.dumps(st, separators=(",", ":"), ensure_ascii=False), encoding="utf-8")
    except OSError as exc:
        raise ValueError(f"failed to write state {path}: {exc}") from exc


def load_state(path: str) -> dict[str, Any]:
    try:
        text = Path(path).read_text(encoding="utf-8")
        st = json.loads(text, parse_constant=_bad_const)
    except (OSError, ValueError) as exc:
        raise ValueError(f"failed to load state {path}: {exc}") from exc
    if not isinstance(st, dict) or "cfg" not in st or "tracks" not in st or "q" not in st or "hist" not in st:
        raise ValueError("invalid state schema")
    return st


def head_uri(st: dict[str, Any]) -> str:
    order = st["q"]["order"]
    return st["tracks"][order[st["q"]["cursor"]]]["uri"] if order else ""


def get_flag(args: list[str], name: str) -> str | None:
    for i, a in enumerate(args):
        if a == name:
            if i + 1 >= len(args):
                raise ValueError(f"missing value for {name}")
            return args[i + 1]
    return None


def parse_u64(s: str, label: str) -> int:
    try:
        v = int(s, 10)
    except ValueError as exc:
        raise ValueError(f"invalid {label}") from exc
    if v < 0 or v > MASK64:
        raise ValueError(f"invalid {label}")
    return v


def main(argv: list[str]) -> int:
    if not argv:
        print("error: missing subcommand", file=sys.stderr)
        return 2
    if argv[0] == "--version":
        print(VERSION)
        return 0
    cmd, rest = argv[0], argv[1:]
    try:
        if cmd == "ingest":
            in_p = get_flag(rest, "--input")
            st_p = get_flag(rest, "--state")
            if not in_p or not st_p:
                raise ValueError("missing --input or --state")
            cfg = load_config(get_flag(rest, "--config"))
            st, acc, rej, ded, play, tms, tb = ingest_text(read_source(in_p), cfg, "--strict" in rest)
            save_state(st_p, st)
            print(json.dumps({
                "cmd": "ingest", "accepted": acc, "rejected": rej, "deduped": ded,
                "playable": play, "total_ms": tms, "total_bytes": tb, "state_hash": state_hash(st),
            }, separators=(",", ":")))
        elif cmd == "queue":
            st_p = get_flag(rest, "--state")
            if not st_p:
                raise ValueError("missing --state")
            st = load_state(st_p)
            if "shuffle" in rest:
                seed_s = get_flag(rest, "--seed")
                if seed_s is None:
                    raise ValueError("missing --seed")
                do_shuffle(st, parse_u64(seed_s, "--seed"), get_flag(rest, "--anchor") or "")
                act = "shuffle"
            elif "unshuffle" in rest:
                do_unshuffle(st)
                act = "unshuffle"
            elif "next" in rest:
                steps_s = get_flag(rest, "--steps")
                do_next(st, parse_u64(steps_s, "--steps") if steps_s is not None else 1)
                act = "next"
            else:
                raise ValueError("unknown queue action")
            save_state(st_p, st)
            print(json.dumps({
                "cmd": "queue", "act": act, "len": len(st["q"]["order"]), "cursor": st["q"]["cursor"],
                "head": head_uri(st), "shuffled": st["q"]["shuffled"], "hist": len(st["hist"]),
                "state_hash": state_hash(st),
            }, separators=(",", ":")))
        elif cmd == "stream":
            st_p = get_flag(rest, "--state")
            ev_p = get_flag(rest, "--events")
            if not st_p or not ev_p:
                raise ValueError("missing --state or --events")
            st = load_state(st_p)
            cfg_p = get_flag(rest, "--config")
            if cfg_p is not None:
                st["cfg"] = load_config(cfg_p)
            ev_cnt = gaps = ready = 0
            for raw in read_source(ev_p).splitlines():
                line = raw.strip()
                if not line:
                    continue
                g, r = apply_event(st, line)
                gaps += g
                ready += r
                ev_cnt += 1
            save_state(st_p, st)
            dl, req, spans = agg_stream(st)
            print(json.dumps({
                "cmd": "stream", "events": ev_cnt, "dl": dl, "req": req,
                "gaps": gaps, "ready": ready, "spans": spans, "state_hash": state_hash(st),
            }, separators=(",", ":")))
        elif cmd == "session":
            cat_p = get_flag(rest, "--catalog")
            ev_p = get_flag(rest, "--events")
            st_p = get_flag(rest, "--state")
            seed_s = get_flag(rest, "--seed")
            if not cat_p or not ev_p or not st_p or seed_s is None:
                raise ValueError("missing required session flags")
            cfg = load_config(get_flag(rest, "--config"))
            seed = parse_u64(seed_s, "--seed")
            st, acc, rej, ded, _, _, _ = ingest_text(read_source(cat_p), cfg, False)
            anchor = st["tracks"][len(st["tracks"]) // 2]["uri"] if len(st["tracks"]) > 1 else ""
            do_shuffle(st, seed, anchor)
            ev_cnt = gaps = ready = 0
            for raw in read_source(ev_p).splitlines():
                line = raw.strip()
                if not line:
                    continue
                g, r = apply_event(st, line)
                gaps += g
                ready += r
                ev_cnt += 1
            n = len(st["tracks"])
            unshuffle_ok = (unshuffle_order(n, seed, st["q"]["orig_first"], st["q"]["order"]) == list(range(n))) if st["q"]["shuffled"] else True
            save_state(st_p, st)
            dl, req, spans = agg_stream(st)
            print(json.dumps({
                "cmd": "session", "accepted": acc, "rejected": rej, "deduped": ded,
                "events": ev_cnt, "dl": dl, "req": req, "gaps": gaps, "ready": ready,
                "spans": spans, "unshuffle_ok": unshuffle_ok, "head": head_uri(st),
                "state_hash": state_hash(st),
            }, separators=(",", ":")))
        elif cmd == "serve":
            st_p = get_flag(rest, "--state")
            if not st_p:
                raise ValueError("missing --state")
            st = load_state(st_p)
            cfg_p = get_flag(rest, "--config")
            if cfg_p is not None:
                st["cfg"] = load_config(cfg_p)
            for raw in sys.stdin:
                t = raw.strip()
                if not t:
                    continue
                if t == "QUIT":
                    sys.stdout.write('{"ok":true,"bye":true}\n')
                    sys.stdout.flush()
                    break
                elif t == "STATUS":
                    sys.stdout.write(json.dumps({
                        "ok": True, "tracks": len(st["tracks"]), "cursor": st["q"]["cursor"],
                        "head": head_uri(st), "shuffled": st["q"]["shuffled"], "state_hash": state_hash(st),
                    }, separators=(",", ":")) + "\n")
                elif t.startswith("SHUFFLE "):
                    do_shuffle(st, parse_u64(t[8:].strip(), "seed"), "")
                    sys.stdout.write(json.dumps({
                        "ok": True, "act": "shuffle", "head": head_uri(st), "state_hash": state_hash(st),
                    }, separators=(",", ":")) + "\n")
                elif t == "UNSHUFFLE":
                    do_unshuffle(st)
                    sys.stdout.write(json.dumps({
                        "ok": True, "act": "unshuffle", "head": head_uri(st), "state_hash": state_hash(st),
                    }, separators=(",", ":")) + "\n")
                elif t.startswith("NEXT "):
                    do_next(st, parse_u64(t[5:].strip(), "steps"))
                    sys.stdout.write(json.dumps({
                        "ok": True, "act": "next", "cursor": st["q"]["cursor"],
                        "head": head_uri(st), "state_hash": state_hash(st),
                    }, separators=(",", ":")) + "\n")
                elif t.startswith("STREAM "):
                    g, _ = apply_event(st, t[7:].strip())
                    dl, _, _ = agg_stream(st)
                    sys.stdout.write(json.dumps({"ok": True, "act": "stream", "dl": dl, "gaps": g}, separators=(",", ":")) + "\n")
                elif t == "MEM":
                    sys.stdout.write(json.dumps({
                        "ok": True, "tracks": len(st["tracks"]), "heap_allocs": 0, "heap_bytes": 0, "buffer_copies": 0,
                    }, separators=(",", ":")) + "\n")
                else:
                    sys.stdout.write('{"ok":false,"error":"unknown command"}\n')
                sys.stdout.flush()
        else:
            raise ValueError(f"unknown subcommand: {cmd}")
    except ValueError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
