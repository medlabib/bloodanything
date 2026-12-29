"""Microsoft PowerToys CmdPal FuzzyStringMatcher ranker (Python reference & host unit).

Mirrors `FuzzyStringMatcher.cs` @ 2497df127931d6b9a668f0107304669b0e257580 with
`removeDiacritics = false` and `ChinesePinYinSupport = false`.
"""
from __future__ import annotations

import json
from typing import Any

MAX_LIMIT = 1000
MAX_DP_AREA = 2_147_483_647


def _is_int(v: Any) -> bool:
    return isinstance(v, int) and not isinstance(v, bool)


def _reject_constant(token: str) -> Any:
    raise ValueError(f"unexpected constant: {token}")


def fold_char(c: int) -> int:
    if c == 92:
        return 47
    if 97 <= c <= 122 or (0xE0 <= c <= 0xFE and c != 0xF7):
        return c - 32
    return c


def is_upper(c: int) -> bool:
    return (65 <= c <= 90) or (0xC0 <= c <= 0xDE and c != 0xD7) or c == 304


def compute_char_score(q_raw: int, has_prev: bool, t_prev: int, t_curr: int, seq_len: int) -> int:
    score = 1 + (seq_len * 5 if seq_len > 0 else 0) + (1 if q_raw == t_curr else 0)
    if not has_prev:
        return score + 8
    if t_prev == 47 or t_prev == 92:
        return score + 5
    if t_prev in (95, 45, 46, 32, 39, 34, 58):
        return score + 4
    if seq_len == 0 and is_upper(t_curr):
        return score + 2
    return score


def can_match_subsequence(q_fold: list[int], t_fold: list[int]) -> bool:
    qi = 0
    q_len = len(q_fold)
    for tc in t_fold:
        if qi < q_len and q_fold[qi] == tc:
            qi += 1
    return qi == q_len


def score_non_contiguous(q_raw: list[int], q_fold: list[int], t_raw: list[int], t_fold: list[int]) -> tuple[int, list[int]]:
    q_len = len(q_raw)
    t_len = len(t_raw)
    if q_len == 0 or t_len < q_len or not can_match_subsequence(q_fold, t_fold):
        return (0, [])
    area = q_len * t_len
    if area <= 0 or area > MAX_DP_AREA:
        return (0, [])
    bits = [0] * ((area + 63) >> 6)
    scores = [0] * t_len
    seq_lens = [0] * t_len

    for qi in range(q_len):
        q_ch = q_raw[qi]
        q_cf = q_fold[qi]
        left_score = 0
        diag_score = 0
        diag_seq = 0
        first_row = qi == 0
        row_base = qi * t_len
        for ti in range(t_len):
            up_score = scores[ti]
            up_seq = seq_lens[ti]
            char_score = 0
            if (diag_score != 0 or first_row) and q_cf == t_fold[ti]:
                char_score = compute_char_score(q_ch, ti != 0, t_raw[ti - 1] if ti != 0 else 0, t_raw[ti], diag_seq)
            cand = diag_score + char_score
            if char_score != 0 and cand >= left_score:
                scores[ti] = cand
                seq_lens[ti] = diag_seq + 1
                idx = row_base + ti
                bits[idx >> 6] |= 1 << (idx & 63)
            else:
                scores[ti] = left_score
                seq_lens[ti] = 0
            left_score = scores[ti]
            diag_score = up_score
            diag_seq = up_seq
        if left_score == 0:
            return (0, [])

    final_score = scores[t_len - 1]
    if final_score == 0:
        return (0, [])
    positions: list[int] = []
    q = q_len - 1
    t = t_len - 1
    while True:
        idx = q * t_len + t
        if ((bits[idx >> 6] >> (idx & 63)) & 1) == 0:
            if t == 0:
                break
            t -= 1
        else:
            positions.append(t)
            if q == 0 or t == 0:
                break
            q -= 1
            t -= 1
    positions.reverse()
    return (final_score, positions)


def score_contiguous(q_raw: list[int], q_fold: list[int], t_raw: list[int], t_fold: list[int]) -> tuple[int, list[int]]:
    q_len = len(q_raw)
    t_len = len(t_raw)
    if q_len == 0 or t_len < q_len:
        return (0, [])
    best_score = 0
    best_start = -1
    max_start = t_len - q_len
    for start in range(max_start + 1):
        if t_fold[start:start + q_len] != q_fold:
            continue
        score = 0
        for i in range(q_len):
            ti = start + i
            score += compute_char_score(q_raw[i], ti != 0, t_raw[ti - 1] if ti != 0 else 0, t_raw[ti], i)
        if score >= best_score:
            best_score = score
            best_start = start
    if best_start < 0 or best_score == 0:
        return (0, [])
    return (best_score, list(range(best_start, best_start + q_len)))


def score_fuzzy_with_positions(query: str, item: str, contiguous: bool) -> tuple[int, list[int]]:
    q_raw = [ord(ch) for ch in query]
    t_raw = [ord(ch) for ch in item]
    q_fold = [fold_char(c) for c in q_raw]
    t_fold = [fold_char(c) for c in t_raw]
    if contiguous:
        return score_contiguous(q_raw, q_fold, t_raw, t_fold)
    return score_non_contiguous(q_raw, q_fold, t_raw, t_fold)


def rank_commands(payload_json: str) -> str:
    """Rank Command Palette entries with PowerToys FuzzyStringMatcher rules."""
    try:
        data = json.loads(payload_json, parse_constant=_reject_constant)
    except ValueError as exc:
        raise ValueError("invalid JSON payload") from exc
    if not isinstance(data, dict):
        raise ValueError("expected JSON object")
    query = data.get("query")
    if not isinstance(query, str):
        raise ValueError("invalid query")
    contiguous = data.get("contiguous")
    if not isinstance(contiguous, bool):
        raise ValueError("invalid contiguous")
    limit = data.get("limit")
    if not _is_int(limit) or limit < 0 or limit > MAX_LIMIT:
        raise ValueError("invalid limit")
    items = data.get("items")
    if not isinstance(items, list) or not all(isinstance(x, str) for x in items):
        raise ValueError("invalid items")

    matches: list[tuple[int, int, list[int]]] = []
    for i, item in enumerate(items):
        score, pos = score_fuzzy_with_positions(query, item, contiguous)
        if score > 0:
            matches.append((i, score, pos))
    matches.sort(key=lambda m: (-m[1], m[0]))
    top = [{"i": i, "s": s, "p": p} for i, s, p in matches[:limit]]
    return json.dumps({"hits": len(matches), "top": top}, separators=(",", ":"))
