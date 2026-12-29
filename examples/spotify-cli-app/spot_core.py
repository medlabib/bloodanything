"""Core Spotify librespot workflow unit for `blood-anything` record/bridge/gate/fuzz.

Combines 128-bit 4x-u32-limb Base16/Base62 SpotifyId/SpotifyUri normalization,
deterministic SplitMix64 ShuffleVec shuffle/unshuffle, and RangeSet stream replay.
"""
from __future__ import annotations

import json
from typing import Any

MASK64 = 0xFFFF_FFFF_FFFF_FFFF
MASK32 = 0xFFFF_FFFF
B62 = "0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ"
HEX = "0123456789abcdef"


def _is_int(v: Any) -> bool:
    return isinstance(v, int) and not isinstance(v, bool)


def _bad_const(tok: str) -> Any:
    raise ValueError(f"unexpected constant: {tok}")


def _b62_val(code: int) -> int:
    if 48 <= code <= 57:
        return code - 48
    if 97 <= code <= 122:
        return code - 97 + 10
    if 65 <= code <= 90:
        return code - 65 + 36
    return -1


def _hex_val(code: int) -> int:
    if 48 <= code <= 57:
        return code - 48
    if 97 <= code <= 102:
        return code - 97 + 10
    if 65 <= code <= 70:
        return code - 65 + 10
    return -1


def b62_to_limbs(src: str) -> list[int]:
    if len(src) != 22:
        raise ValueError("invalid base62 id")
    w = [0, 0, 0, 0]
    for ch in src:
        p = _b62_val(ord(ch))
        if p < 0:
            raise ValueError("invalid base62 id")
        carry = p
        for k in (3, 2, 1, 0):
            carry += w[k] * 62
            w[k] = carry & MASK32
            carry >>= 32
        if carry != 0:
            raise ValueError("invalid base62 id")
    return w


def b16_to_limbs(src: str) -> list[int]:
    if len(src) != 32:
        raise ValueError("invalid base16 id")
    limbs = [0, 0, 0, 0]
    for i in range(4):
        v = 0
        for j in range(8):
            d = _hex_val(ord(src[i * 8 + j]))
            if d < 0:
                raise ValueError("invalid base16 id")
            v = (v << 4) | d
        limbs[i] = v
    return limbs


def limbs_to_b62(limbs: list[int]) -> str:
    dst = [0] * 22
    length = 0
    for limb in limbs:
        carry = limb
        for j in range(length):
            carry += dst[j] << 32
            dst[j] = carry % 62
            carry //= 62
        while carry > 0:
            if length < 22:
                dst[length] = carry % 62
                length += 1
            carry //= 62
    return "".join(B62[dst[i]] for i in range(21, -1, -1))


def normalize_uri(src: str) -> tuple[str, bool]:
    parts = src.split(":")
    if len(parts) < 3 or parts[0] != "spotify":
        raise ValueError("invalid uri")
    if parts[1] == "user":
        if len(parts) < 5 or not parts[2] or parts[3] != "playlist":
            raise ValueError("invalid uri")
        b62 = limbs_to_b62(b62_to_limbs(parts[4]))
        return (f"spotify:user:{parts[2]}:playlist:{b62}", False)
    kind = parts[1]
    if kind in ("track", "album", "artist", "episode", "show", "playlist"):
        if len(parts) != 3:
            raise ValueError("invalid uri")
        b62 = limbs_to_b62(b62_to_limbs(parts[2]))
        return (f"spotify:{kind}:{b62}", kind in ("track", "episode"))
    if kind == "local":
        if len(parts) != 6 or not parts[5].isdigit():
            raise ValueError("invalid uri")
        return (f"spotify:local:{parts[2]}:{parts[3]}:{parts[4]}:{int(parts[5])}", True)
    raise ValueError("invalid uri")


def splitmix_next(state: int) -> tuple[int, int]:
    state = (state + 0x9E3779B97F4A7C15) & MASK64
    z = state
    z = ((z ^ (z >> 30)) * 0xBF58476D1CE4E5B9) & MASK64
    z = ((z ^ (z >> 27)) * 0x94D049BB133111EB) & MASK64
    return (state, z ^ (z >> 31))


def rs_add(ranges: list[list[int]], s: int, length: int) -> None:
    if length == 0:
        return
    e = s + length
    for i in range(len(ranges)):
        rs, rl = ranges[i]
        re = rs + rl
        if e < rs:
            ranges.insert(i, [s, length])
            return
        if s <= re and rs <= e:
            ns, ne = s, e
            while i < len(ranges) and ranges[i][0] <= ne:
                cs, cl = ranges.pop(i)
                if cs < ns:
                    ns = cs
                if cs + cl > ne:
                    ne = cs + cl
            ranges.insert(i, [ns, ne - ns])
            return
    ranges.append([s, length])


def rs_sub(ranges: list[list[int]], s: int, length: int) -> None:
    if length == 0:
        return
    e = s + length
    for i in range(len(ranges)):
        rs, rl = ranges[i]
        re = rs + rl
        if e <= rs:
            return
        if s <= rs < e:
            while i < len(ranges) and ranges[i][0] + ranges[i][1] <= e:
                ranges.pop(i)
            if i < len(ranges) and ranges[i][0] < e:
                ranges[i][1] -= e - ranges[i][0]
                ranges[i][0] = e
            return
        if e < re:
            ranges[i] = [e, re - e]
            ranges.insert(i, [rs, s - rs])
            return
        if s < re:
            ranges[i][1] = s - rs


def rs_minus(a: list[list[int]], b: list[list[int]]) -> list[list[int]]:
    out = [list(r) for r in a]
    for s, length in b:
        rs_sub(out, s, length)
    return out


def fnv_u64(h: int, x: int) -> int:
    for shift in (0, 8, 16, 24, 32, 40, 48, 56):
        h = ((h ^ ((x >> shift) & 0xFF)) * 0x100000001B3) & MASK64
    return h


def run_spot_core(payload_json: str) -> str:
    """Normalize URIs, shuffle with SplitMix64, replay RangeSet ops, and return FNV-1a hash."""
    try:
        d = json.loads(payload_json, parse_constant=_bad_const)
    except ValueError as exc:
        raise ValueError("invalid JSON payload") from exc
    if not isinstance(d, dict):
        raise ValueError("expected JSON object")
    uris = d.get("uris")
    seed = d.get("seed")
    fs = d.get("fs")
    evs = d.get("evs")
    if not isinstance(uris, list) or not all(isinstance(u, str) for u in uris):
        raise ValueError("invalid uris")
    if not _is_int(seed) or seed < 0 or seed > MASK64:
        raise ValueError("invalid seed")
    if not _is_int(fs) or fs < 1 or fs > 1_073_741_824:
        raise ValueError("invalid fs")
    if not isinstance(evs, list):
        raise ValueError("invalid evs")

    norm = [normalize_uri(u) for u in uris]
    order = list(range(len(norm)))
    rng = seed
    for i in range(len(order) - 1, 0, -1):
        rng, r = splitmix_next(rng)
        j = r % (i + 1)
        order[i], order[j] = order[j], order[i]

    dl: list[list[int]] = []
    req: list[list[int]] = []
    gaps = 0
    for ev in evs:
        if not isinstance(ev, dict):
            raise ValueError("invalid ev")
        op = ev.get("op")
        if op == "recv" or op == "req" or op == "evict":
            s, length = ev.get("s"), ev.get("l")
            if not _is_int(s) or not _is_int(length) or s < 0 or length < 0 or s > fs or length > fs - s:
                raise ValueError("invalid ev")
            if op == "recv":
                rs_add(dl, s, length)
                rs_sub(req, s, length)
            elif op == "req":
                for ms, ml in rs_minus([[s, length]], dl):
                    rs_add(req, ms, ml)
            else:
                rs_sub(dl, s, length)
        elif op == "seek":
            p = ev.get("p")
            if not _is_int(p) or p < 0 or p > fs:
                raise ValueError("invalid ev")
            w = min(65536, fs - p)
            un = rs_minus(rs_minus([[p, w]], dl), req) if w > 0 else []
            gaps += sum(r[1] for r in un)
        else:
            raise ValueError("invalid ev")

    h = 0xCBF29CE484222325
    for idx in order:
        h = fnv_u64(h, idx)
    dl_b = sum(r[1] for r in dl)
    h = fnv_u64(fnv_u64(h, dl_b), gaps)
    head = norm[order[0]][0] if order else ""
    return json.dumps({"n": len(norm), "dl": dl_b, "g": gaps, "h": f"{h:016x}", "hd": head}, separators=(",", ":"))
