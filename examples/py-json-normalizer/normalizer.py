"""Legacy Python JSON record normalizer (Phase 1 MVP demo for blood-anything)."""
from __future__ import annotations

import json


def normalize_record(raw_json: str) -> str:
    """Parse JSON object, lowercase/trim string keys, coerce numeric strings, sort keys.

    Raises:
        ValueError: if payload is not valid JSON object or lacks non-empty 'user' field.
    """
    try:
        data = json.loads(raw_json)
    except Exception as exc:
        raise ValueError("invalid JSON payload") from exc

    if not isinstance(data, dict):
        raise ValueError("expected JSON object")

    out: dict[str, object] = {}
    for k, v in data.items():
        nk = str(k).strip().lower()
        if isinstance(v, str):
            sv = v.strip()
            if sv.isdigit():
                out[nk] = int(sv)
            else:
                out[nk] = sv
        else:
            out[nk] = v

    user = out.get("user")
    if not isinstance(user, str) or len(user) == 0:
        raise ValueError("missing required field: user")

    return json.dumps(out, sort_keys=True, separators=(",", ":"), ensure_ascii=False)
