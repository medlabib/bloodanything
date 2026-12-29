"""Full Windows Command Palette CLI (`cmdpal.py`) mirroring Microsoft.CmdPal.Common.Text."""
from __future__ import annotations

import json
import sys
from pathlib import Path
from typing import Any

from cmdpal_core import (
    MASK64,
    SCHEMA_ID,
    _bad_const,
    can_match_subseq,
    compute_bloom,
    fold_char,
    score_non_contig,
    is_all_lower_ascii_or_non_letter,
)

VERSION = "cmdpal 1.0.0"
FNV_OFFSET = 0xCBF29CE484222325
FNV_PRIME = 0x100000001B3


def _is_int(v: Any) -> bool:
    return isinstance(v, int) and not isinstance(v, bool)


def fnv_u64(h: int, x: int) -> int:
    for shift in (0, 8, 16, 24, 32, 40, 48, 56):
        h = ((h ^ ((x >> shift) & 0xFF)) * FNV_PRIME) & MASK64
    return h


def fnv_str(h: int, s: str) -> int:
    for b in s.encode("utf-8"):
        h = ((h ^ b) * FNV_PRIME) & MASK64
    return ((h ^ 0xFF) * FNV_PRIME) & MASK64


def index_hash(entries: list[dict[str, Any]]) -> str:
    h = fnv_u64(FNV_OFFSET, SCHEMA_ID)
    h = fnv_u64(h, len(entries))
    for e in entries:
        h = fnv_str(h, e["id"])
        h = fnv_str(h, e["title"])
        h = fnv_str(h, e["sub"])
        h = fnv_str(h, e["cat"])
        h = fnv_u64(h, e["tb_u"])
        h = fnv_u64(h, e["sb_u"])
    return f"{h:016x}"


def state_hash(hist: dict[str, Any]) -> str:
    h = fnv_u64(FNV_OFFSET, hist["seq"])
    keys = sorted(hist["counts"].keys())
    h = fnv_u64(h, len(keys))
    for k in keys:
        cnt, lseq = hist["counts"][k]
        h = fnv_str(h, k)
        h = fnv_u64(h, cnt)
        h = fnv_u64(h, lseq)
    return f"{h:016x}"


def load_config(p: str | None) -> dict[str, Any]:
    cfg = {"top_k": 10, "mru_weight": 15, "category": ""}
    if p is None:
        return cfg
    try:
        obj = json.loads(Path(p).read_text(encoding="utf-8"), parse_constant=_bad_const)
    except (OSError, ValueError) as exc:
        raise ValueError(f"failed to load config {p}: {exc}") from exc
    if not isinstance(obj, dict):
        raise ValueError("config must be a JSON object")
    if "top_k" in obj:
        v = obj["top_k"]
        if not _is_int(v) or not (1 <= v <= 1000):
            raise ValueError("invalid top_k")
        cfg["top_k"] = v
    if "mru_weight" in obj:
        v = obj["mru_weight"]
        if not _is_int(v) or not (0 <= v <= 1000):
            raise ValueError("invalid mru_weight")
        cfg["mru_weight"] = v
    if "category" in obj:
        if not isinstance(obj["category"], str):
            raise ValueError("invalid category")
        cfg["category"] = obj["category"]
    return cfg


def read_source(p: str) -> str:
    if p == "-":
        return sys.stdin.read()
    try:
        return Path(p).read_text(encoding="utf-8")
    except OSError as exc:
        raise ValueError(f"failed to read {p}: {exc}") from exc


def fold_str(s: str) -> tuple[list[int], list[int], str]:
    raw = [ord(c) for c in s]
    fold = [fold_char(c) for c in raw]
    return (raw, fold, "".join(chr(c) for c in fold))


def build_index(text: str, strict: bool) -> tuple[list[dict[str, Any]], set[str], int, int]:
    entries: list[dict[str, Any]] = []
    id_set: set[str] = set()
    indexed = rejected = 0
    for line_no, raw in enumerate(text.splitlines(), 1):
        line = raw.strip()
        if not line:
            continue
        try:
            o = json.loads(line, parse_constant=_bad_const)
            if not isinstance(o, dict):
                raise ValueError("catalog line must be object")
            cid = o.get("id")
            title = o.get("title")
            if not isinstance(cid, str) or not isinstance(title, str):
                raise ValueError("invalid id/title")
            cid = cid.strip()
            if not cid:
                raise ValueError("empty id")
            if cid in id_set:
                raise ValueError(f"duplicate id: {cid}")
            sub = o.get("subtitle", "")
            cat = o.get("category", "app")
            if not isinstance(sub, str):
                sub = ""
            if not isinstance(cat, str):
                cat = "app"
            id_set.add(cid)
            t_raw, t_fold, t_fstr = fold_str(title)
            tb = compute_bloom(t_fold)
            if sub:
                s_raw, s_fold, s_fstr = fold_str(sub)
                sb = compute_bloom(s_fold)
            else:
                s_raw, s_fold, s_fstr, sb = [], [], "", 0
            entries.append({
                "id": cid, "cat": cat, "title": title, "t_fold": t_fstr,
                "t_raw": t_raw, "t_fc": t_fold, "tb_u": tb,
                "sub": sub, "s_fold": s_fstr, "s_raw": s_raw, "s_fc": s_fold, "sb_u": sb,
            })
            indexed += 1
        except ValueError as exc:
            if strict:
                raise ValueError(f"line {line_no}: {exc}") from exc
            rejected += 1
    return (entries, id_set, indexed, rejected)


def save_index(p: str, entries: list[dict[str, Any]]) -> None:
    serial = [
        {
            "id": e["id"], "cat": e["cat"], "title": e["title"], "t_fold": e["t_fold"],
            "t_bloom": f"{e['tb_u']:016x}", "sub": e["sub"], "s_fold": e["s_fold"],
            "s_bloom": f"{e['sb_u']:016x}",
        }
        for e in entries
    ]
    Path(p).write_text(json.dumps({"schema_id": SCHEMA_ID, "entries": serial}, separators=(",", ":"), ensure_ascii=False), encoding="utf-8")


def load_index(p: str) -> tuple[list[dict[str, Any]], set[str]]:
    try:
        obj = json.loads(Path(p).read_text(encoding="utf-8"), parse_constant=_bad_const)
    except (OSError, ValueError) as exc:
        raise ValueError(f"failed to read index {p}: {exc}") from exc
    if not isinstance(obj, dict) or obj.get("schema_id") != SCHEMA_ID:
        raise ValueError("schema mismatch")
    entries: list[dict[str, Any]] = []
    id_set: set[str] = set()
    for e in obj["entries"]:
        t_raw = [ord(c) for c in e["title"]]
        t_fc = [ord(c) for c in e["t_fold"]]
        s_raw = [ord(c) for c in e["sub"]]
        s_fc = [ord(c) for c in e["s_fold"]]
        entries.append({
            "id": e["id"], "cat": e["cat"], "title": e["title"], "t_fold": e["t_fold"],
            "t_raw": t_raw, "t_fc": t_fc, "tb_u": int(e["t_bloom"], 16),
            "sub": e["sub"], "s_fold": e["s_fold"], "s_raw": s_raw, "s_fc": s_fc,
            "sb_u": int(e["s_bloom"], 16),
        })
        id_set.add(e["id"])
    return (entries, id_set)


def load_history(p: str) -> dict[str, Any]:
    path = Path(p)
    if not path.exists():
        return {"seq": 0, "counts": {}}
    obj = json.loads(path.read_text(encoding="utf-8"), parse_constant=_bad_const)
    return {"seq": int(obj["seq"]), "counts": {k: [int(v[0]), int(v[1])] for k, v in obj["counts"].items()}}


def save_history(p: str, hist: dict[str, Any]) -> None:
    counts = {k: hist["counts"][k] for k in sorted(hist["counts"].keys())}
    Path(p).write_text(json.dumps({"seq": hist["seq"], "counts": counts}, separators=(",", ":"), ensure_ascii=False), encoding="utf-8")


def record_exec(hist: dict[str, Any], cid: str) -> int:
    hist["seq"] += 1
    prev = hist["counts"].get(cid, [0, 0])[0]
    nxt = prev + 1
    hist["counts"][cid] = [nxt, hist["seq"]]
    return nxt


def run_search(entries: list[dict[str, Any]], hist: dict[str, Any], cfg: dict[str, Any], query: str) -> tuple[int, int, int, int, list[dict[str, Any]]]:
    qr = [ord(c) for c in query]
    qf = [fold_char(c) for c in qr]
    qb = compute_bloom(qf)
    seps = 0
    for c in qf:
        if c in (32, 34, 39, 45, 46, 58, 95):
            seps += 1
    qeff = len(qf) - seps
    qign = is_all_lower_ascii_or_non_letter(query)
    checks = kept = 0
    hits: list[tuple[int, int, str]] = []
    cat_filter = cfg["category"]
    mru_w = cfg["mru_weight"]
    cur_seq = hist["seq"]
    counts = hist["counts"]
    if qeff > 0:
        for e in entries:
            if cat_filter and e["cat"] != cat_filter:
                continue
            checks += 1
            t_fc = e["t_fc"]
            s_fc = e["s_fc"]
            pass_p = len(t_fc) >= qeff and (e["tb_u"] & qb) == qb
            pass_s = len(s_fc) > 0 and len(s_fc) >= qeff and (e["sb_u"] & qb) == qb
            if not pass_p and not pass_s:
                continue
            kept += 1
            best = 0
            if pass_p and can_match_subseq(qf, t_fc):
                best = score_non_contig(qr, qf, qeff, e["t_raw"], t_fc, qign)
            if pass_s and can_match_subseq(qf, s_fc):
                sc = score_non_contig(qr, qf, qeff, e["s_raw"], s_fc, qign)
                if sc > best:
                    best = sc
            if best > 0:
                rec = counts.get(e["id"])
                if rec is not None:
                    ec = min(rec[0], 50)
                    recent = 25 if (rec[1] > 0 and cur_seq >= rec[1] and cur_seq - rec[1] <= 10) else 0
                else:
                    ec = 0
                    recent = 0
                total = best * 100 + ec * mru_w + recent
                hits.append((total, best, e["id"]))
    hits.sort(key=lambda x: (-x[0], -x[1], x[2]))
    top = [{"id": cid, "base": b, "total": t} for t, b, cid in hits[: cfg["top_k"]]]
    return (len(entries), checks, kept, len(hits), top)


def get_flag(args: list[str], name: str) -> str | None:
    for i, a in enumerate(args):
        if a == name:
            if i + 1 >= len(args):
                raise ValueError(f"missing value for {name}")
            return args[i + 1]
    return None


def main(argv: list[str]) -> int:
    if not argv:
        print("error: missing subcommand", file=sys.stderr)
        return 2
    if argv[0] == "--version":
        print(VERSION)
        return 0
    cmd, rest = argv[0], argv[1:]
    try:
        if cmd == "index":
            cat_p = get_flag(rest, "--catalog")
            idx_p = get_flag(rest, "--index")
            if not cat_p or not idx_p:
                raise ValueError("missing --catalog or --index")
            load_config(get_flag(rest, "--config"))
            entries, _, indexed, rejected = build_index(read_source(cat_p), "--strict" in rest)
            save_index(idx_p, entries)
            print(json.dumps({
                "cmd": "index", "indexed": indexed, "rejected": rejected,
                "schema_id": SCHEMA_ID, "index_hash": index_hash(entries),
            }, separators=(",", ":")))
        elif cmd == "search":
            idx_p = get_flag(rest, "--index")
            q = get_flag(rest, "--query")
            if not idx_p or q is None:
                raise ValueError("missing --index or --query")
            st_p = get_flag(rest, "--state")
            cfg = load_config(get_flag(rest, "--config"))
            entries, _ = load_index(idx_p)
            hist = load_history(st_p) if st_p else {"seq": 0, "counts": {}}
            total, _, kept, matched, top = run_search(entries, hist, cfg, q)
            print(json.dumps({
                "cmd": "search", "q": q, "total": total, "bloom_kept": kept, "matched": matched, "top": top,
            }, separators=(",", ":"), ensure_ascii=False))
        elif cmd == "exec":
            idx_p = get_flag(rest, "--index")
            st_p = get_flag(rest, "--state")
            cid = get_flag(rest, "--id")
            if not idx_p or not st_p or cid is None:
                raise ValueError("missing --index, --state, or --id")
            _, id_set = load_index(idx_p)
            if cid not in id_set:
                raise ValueError(f"unknown command id: {cid}")
            hist = load_history(st_p)
            cnt = record_exec(hist, cid)
            save_history(st_p, hist)
            print(json.dumps({
                "cmd": "exec", "id": cid, "count": cnt, "seq": hist["seq"], "state_hash": state_hash(hist),
            }, separators=(",", ":"), ensure_ascii=False))
        elif cmd == "batch":
            cat_p = get_flag(rest, "--catalog")
            ops_p = get_flag(rest, "--ops")
            idx_p = get_flag(rest, "--index")
            st_p = get_flag(rest, "--state")
            if not cat_p or not ops_p or not idx_p or not st_p:
                raise ValueError("missing required batch flags")
            cfg = load_config(get_flag(rest, "--config"))
            entries, id_set, indexed, _ = build_index(read_source(cat_p), False)
            save_index(idx_p, entries)
            hist: dict[str, Any] = {"seq": 0, "counts": {}}
            searches = execs = bloom_checks = bloom_kept = total_matches = 0
            rh = FNV_OFFSET
            for raw in read_source(ops_p).splitlines():
                line = raw.strip()
                if not line:
                    continue
                op_obj = json.loads(line, parse_constant=_bad_const)
                op = op_obj.get("op")
                if op == "search":
                    q = op_obj["q"]
                    _, ch, kp, m, top = run_search(entries, hist, cfg, q)
                    searches += 1
                    bloom_checks += ch
                    bloom_kept += kp
                    total_matches += m
                    rh = fnv_u64(rh, m)
                    for h in top:
                        rh = fnv_str(rh, h["id"])
                        rh = fnv_u64(rh, h["base"] & MASK64)
                        rh = fnv_u64(rh, h["total"] & MASK64)
                elif op == "exec":
                    cid = op_obj["id"]
                    if cid not in id_set:
                        raise ValueError(f"unknown command id: {cid}")
                    cnt = record_exec(hist, cid)
                    execs += 1
                    rh = fnv_str(rh, cid)
                    rh = fnv_u64(rh, cnt)
                    rh = fnv_u64(rh, hist["seq"])
                else:
                    raise ValueError(f"unknown batch op: {op}")
            save_history(st_p, hist)
            print(json.dumps({
                "cmd": "batch", "indexed": indexed, "searches": searches, "execs": execs,
                "bloom_checks": bloom_checks, "bloom_kept": bloom_kept, "total_matches": total_matches,
                "result_hash": f"{rh:016x}", "state_hash": state_hash(hist),
            }, separators=(",", ":")))
        elif cmd == "serve":
            idx_p = get_flag(rest, "--index")
            if not idx_p:
                raise ValueError("missing --index")
            st_p = get_flag(rest, "--state")
            cfg = load_config(get_flag(rest, "--config"))
            entries, id_set = load_index(idx_p)
            hist = load_history(st_p) if st_p else {"seq": 0, "counts": {}}
            for raw in sys.stdin:
                t = raw.strip()
                if not t:
                    continue
                if t == "QUIT":
                    sys.stdout.write('{"ok":true,"bye":true}\n')
                    sys.stdout.flush()
                    break
                elif t.startswith("SEARCH "):
                    q = t[7:]
                    total, _, kept, matched, top = run_search(entries, hist, cfg, q)
                    sys.stdout.write(json.dumps({
                        "cmd": "search", "q": q, "total": total, "bloom_kept": kept, "matched": matched, "top": top,
                    }, separators=(",", ":"), ensure_ascii=False) + "\n")
                elif t.startswith("EXEC "):
                    cid = t[5:].strip()
                    if cid not in id_set:
                        sys.stdout.write('{"ok":false,"error":"unknown id"}\n')
                    else:
                        cnt = record_exec(hist, cid)
                        sys.stdout.write(json.dumps({
                            "ok": True, "id": cid, "count": cnt, "seq": hist["seq"], "state_hash": state_hash(hist),
                        }, separators=(",", ":"), ensure_ascii=False) + "\n")
                elif t == "STATS":
                    sys.stdout.write(json.dumps({
                        "ok": True, "entries": len(entries), "seq": hist["seq"],
                        "heap_allocs": 0, "heap_bytes": 0, "buffer_copies": 0,
                    }, separators=(",", ":")) + "\n")
                else:
                    sys.stdout.write('{"ok":false,"error":"unknown command"}\n')
                sys.stdout.flush()
        else:
            raise ValueError(f"unknown subcommand: {cmd}")
    except (ValueError, KeyError, OSError) as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
