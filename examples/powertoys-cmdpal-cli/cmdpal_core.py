"""Core PowerToys Microsoft.CmdPal.Common.Text matcher unit for `blood-anything`.

Mirrors `BloomFilter.cs`, `SymbolClassifier.cs`, `StringFolder.cs`, and
`PrecomputedFuzzyMatcher.cs` @ 2497df127931d6b9a668f0107304669b0e257580 with
`RemoveDiacritics = false`, `SkipWordSeparators = true`, and
`IgnoreSameCaseBonusIfQueryIsAllLowercase = true`.
"""
from __future__ import annotations

import json
from typing import Any

MASK32 = 0xFFFF_FFFF
MASK64 = 0xFFFF_FFFF_FFFF_FFFF
# FNV-1a(offset=2166136261, prime=16777619) over (FolderSchema=1, BloomSchema=1, RemoveDiacritics=0)
SCHEMA_ID = ((((((2166136261 ^ 1) * 16777619) & MASK32) ^ 1) * 16777619) & MASK32) * 16777619 & MASK32


def _bad_const(tok: str) -> Any:
    raise ValueError(f"unexpected constant: {tok}")


def classify(c: int) -> int:
    if c == 47 or c == 92:
        return 1  # PathSeparator
    if c in (32, 34, 39, 45, 46, 58, 95):
        return 2  # WordSeparator
    return 0  # Other


def fold_char(c: int) -> int:
    if c == 92:
        return 47
    if 97 <= c <= 122 or (0xE0 <= c <= 0xFE and c != 0xF7):
        return c - 32
    return c


def is_upper(c: int) -> bool:
    return (65 <= c <= 90) or (0xC0 <= c <= 0xDE and c != 0xD7) or c == 304


def is_all_lower_ascii_or_non_letter(s: str) -> bool:
    for ch in s:
        if 65 <= ord(ch) <= 90:
            return False
    return True


def compute_bloom(folded: list[int]) -> int:
    bloom = 0
    for c in folded:
        if classify(c) == 2:
            continue
        h = (c * 0x045D9F3B) & MASK32
        bloom |= 1 << (h & 31)
        bloom |= 1 << (((h >> 16) & 31) + 32)
        if bloom == MASK64:
            break
    return bloom


def can_match_subseq(qf: list[int], tf: list[int]) -> bool:
    qi = 0
    ti = 0
    ql = len(qf)
    tl = len(tf)
    while qi < ql and ti < tl:
        qc = qf[qi]
        if classify(qc) == 2:
            qi += 1
            continue
        if qc == tf[ti]:
            qi += 1
        ti += 1
    while qi < ql and classify(qf[qi]) == 2:
        qi += 1
    return qi == ql


def score_non_contig(q_raw: list[int], q_fold: list[int], q_eff: int, t_raw: list[int], t_fold: list[int], ignore_same_case: bool) -> int:
    ql = len(q_fold)
    tl = len(t_fold)
    same_case_bonus = 0 if ignore_same_case else 1
    scores = [0] * tl
    seq_lens = [0] * tl
    qi_eff = 0
    for qi in range(ql):
        qcf = q_fold[qi]
        qck = classify(qcf)
        if qck == 2:
            continue
        q_is_up = is_upper(q_raw[qi])
        left = 0
        diag = 0
        diag_seq = 0
        ti_max = tl - q_eff + qi_eff
        for ti in range(ti_max + 1):
            up = scores[ti]
            up_seq = seq_lens[ti]
            cs = 0
            if diag != 0 or qi_eff == 0:
                tcf = t_fold[ti]
                matched = (qcf == tcf) or (qck == 2 and classify(tcf) == 2)
                if matched:
                    sc = 1 + (diag_seq * 5 if diag_seq > 0 else 0)
                    if same_case_bonus != 0 and q_is_up == is_upper(t_raw[ti]):
                        sc += 1
                    if ti == 0:
                        cs = sc + 8
                    else:
                        tpf = t_fold[ti - 1]
                        tpk = classify(tpf)
                        if tpk != 0:
                            sc += 5 if tpk == 1 else 4
                            if diag_seq == 0 and qi > 0:
                                qpf = q_fold[qi - 1]
                                qpk = classify(qpf)
                                if qpk == 2:
                                    sc += 2
                                    if tpk == 2 and qpf == tpf:
                                        sc += 1
                            cs = sc
                        elif diag_seq == 0 and is_upper(t_raw[ti]):
                            cs = sc + 2
                        else:
                            cs = sc
            cand = diag + cs
            if cs != 0 and cand >= left:
                scores[ti] = cand
                seq_lens[ti] = diag_seq + 1
                left = cand
            else:
                scores[ti] = left
                seq_lens[ti] = 0
            diag = up
            diag_seq = up_seq
        if left == 0:
            return 0
        qi_eff += 1
        if qi_eff == q_eff:
            return left
    return scores[tl - 1]


def score_cmdpal_pair(q_raw: list[int], q_fold: list[int], q_bloom: int, q_eff: int, q_ign: bool, t_raw: list[int], t_fold: list[int], t_bloom: int, s_raw: list[int], s_fold: list[int], s_bloom: int) -> tuple[bool, int]:
    if q_eff == 0:
        return (False, 0)
    pass_p = len(t_fold) >= q_eff and (t_bloom & q_bloom) == q_bloom
    pass_s = len(s_fold) >= q_eff and len(s_fold) > 0 and (s_bloom & q_bloom) == q_bloom
    if not pass_p and not pass_s:
        return (False, 0)
    best = 0
    if pass_p and can_match_subseq(q_fold, t_fold):
        best = score_non_contig(q_raw, q_fold, q_eff, t_raw, t_fold, q_ign)
    if pass_s and can_match_subseq(q_fold, s_fold):
        sc = score_non_contig(q_raw, q_fold, q_eff, s_raw, s_fold, q_ign)
        if sc > best:
            best = sc
    return (True, best)


def score_cmdpal_batch(payload_json: str) -> str:
    """Bloom-filter and rank dual-field (title, subtitle) command entries."""
    try:
        d = json.loads(payload_json, parse_constant=_bad_const)
    except ValueError as exc:
        raise ValueError("invalid JSON payload") from exc
    if not isinstance(d, dict):
        raise ValueError("expected JSON object")
    q = d.get("q")
    items = d.get("items")
    lim = d.get("lim")
    if not isinstance(q, str):
        raise ValueError("invalid q")
    if not isinstance(items, list):
        raise ValueError("invalid items")
    if not isinstance(lim, int) or isinstance(lim, bool) or lim < 0 or lim > 1000:
        raise ValueError("invalid lim")

    qr = [ord(c) for c in q]
    qf = [fold_char(c) for c in qr]
    qb = compute_bloom(qf)
    qeff = len(qf) - sum(1 for c in qf if classify(c) == 2)
    qign = is_all_lower_ascii_or_non_letter(q)
    kept = 0
    hits: list[tuple[int, int]] = []
    for i, it in enumerate(items):
        if not isinstance(it, list) or len(it) != 2 or not isinstance(it[0], str) or not isinstance(it[1], str):
            raise ValueError("invalid items")
        tr = [ord(c) for c in it[0]]
        tf = [fold_char(c) for c in tr]
        tb = compute_bloom(tf)
        sr = [ord(c) for c in it[1]]
        sf = [fold_char(c) for c in sr]
        sb = compute_bloom(sf) if sf else 0
        passed, sc = score_cmdpal_pair(qr, qf, qb, qeff, qign, tr, tf, tb, sr, sf, sb)
        if passed:
            kept += 1
        if sc > 0:
            hits.append((i, sc))
    hits.sort(key=lambda x: (-x[1], x[0]))
    top = [[i, s] for i, s in hits[:lim]]
    return json.dumps({"k": kept, "m": len(hits), "t": top}, separators=(",", ":"))
