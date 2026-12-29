"""Spotify librespot-audio RangeSet & streaming read-ahead gap simulator.

Python reference and `blood-anything` host unit modeled on
`librespot/audio/src/range_set.rs` @ 15e02e86c72d96dd39d548e3749f00abe39ffdde.
"""
from __future__ import annotations

import json
from typing import Any

MAX_FILE_SIZE = 1_073_741_824


def _is_int(value: Any) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


def _reject_constant(token: str) -> Any:
    raise ValueError(f"unexpected constant: {token}")


class RangeSet:
    """Sorted list of non-overlapping, non-touching [start, start + length) spans."""

    __slots__ = ("ranges",)

    def __init__(self, initial: list[list[int]] | None = None) -> None:
        self.ranges: list[list[int]] = [list(r) for r in initial] if initial else []

    def total_len(self) -> int:
        return sum(r[1] for r in self.ranges)

    def contained_length_from_value(self, value: int) -> int:
        for start, length in self.ranges:
            if value < start:
                return 0
            if start <= value < start + length:
                return start + length - value
        return 0

    def add_range(self, start: int, length: int) -> None:
        if length == 0:
            return
        end = start + length
        for i in range(len(self.ranges)):
            rs, rl = self.ranges[i]
            re = rs + rl
            if end < rs:
                self.ranges.insert(i, [start, length])
                return
            if start <= re and rs <= end:
                ns, ne = start, end
                while i < len(self.ranges) and self.ranges[i][0] <= ne:
                    cs, cl = self.ranges.pop(i)
                    if cs < ns:
                        ns = cs
                    if cs + cl > ne:
                        ne = cs + cl
                self.ranges.insert(i, [ns, ne - ns])
                return
        self.ranges.append([start, length])

    def add_range_set(self, other: RangeSet) -> None:
        for start, length in other.ranges:
            self.add_range(start, length)

    def subtract_range(self, start: int, length: int) -> None:
        if length == 0:
            return
        end = start + length
        for i in range(len(self.ranges)):
            rs, rl = self.ranges[i]
            re = rs + rl
            if end <= rs:
                return
            if start <= rs < end:
                while i < len(self.ranges) and self.ranges[i][0] + self.ranges[i][1] <= end:
                    self.ranges.pop(i)
                if i < len(self.ranges) and self.ranges[i][0] < end:
                    cur = self.ranges[i]
                    cur[1] -= end - cur[0]
                    cur[0] = end
                return
            if end < re:
                self.ranges[i] = [end, re - end]
                self.ranges.insert(i, [rs, start - rs])
                return
            if start < re:
                self.ranges[i][1] = start - rs

    def subtract_range_set(self, other: RangeSet) -> None:
        for start, length in other.ranges:
            self.subtract_range(start, length)

    def minus(self, other: RangeSet) -> RangeSet:
        res = RangeSet(self.ranges)
        res.subtract_range_set(other)
        return res


def simulate_audio_stream(payload_json: str) -> str:
    """Replay byte-range fetch, drop, evict, and seek events and summarize buffer state."""
    try:
        data = json.loads(payload_json, parse_constant=_reject_constant)
    except ValueError as exc:
        raise ValueError("invalid JSON payload") from exc
    if not isinstance(data, dict):
        raise ValueError("expected JSON object")

    file_size = data.get("file_size")
    if not _is_int(file_size) or file_size < 1 or file_size > MAX_FILE_SIZE:
        raise ValueError("invalid file_size")
    read_ahead = data.get("read_ahead")
    if not _is_int(read_ahead) or read_ahead < 0 or read_ahead > file_size:
        raise ValueError("invalid read_ahead")
    events = data.get("events")
    if not isinstance(events, list):
        raise ValueError("invalid events")

    downloaded = RangeSet()
    requested = RangeSet()
    cursor = 0
    gaps = 0
    ready = 0
    peak = 0

    for ev in events:
        if not isinstance(ev, dict):
            raise ValueError("invalid events")
        op = ev.get("op")
        if op in ("req", "recv", "drop", "evict"):
            start = ev.get("start")
            length = ev.get("len")
            if not _is_int(start) or not _is_int(length) or start < 0 or length < 0:
                raise ValueError("invalid event")
            if start > file_size or length > file_size - start:
                raise ValueError("invalid event")
            if op == "req":
                probe = RangeSet()
                probe.add_range(start, length)
                requested.add_range_set(probe.minus(downloaded))
            elif op == "recv":
                downloaded.add_range(start, length)
                requested.subtract_range(start, length)
            elif op == "drop":
                requested.subtract_range(start, length)
            else:
                downloaded.subtract_range(start, length)
        elif op == "seek":
            pos = ev.get("pos")
            if not _is_int(pos) or pos < 0 or pos > file_size:
                raise ValueError("invalid event")
            cursor = pos
            window = min(read_ahead, file_size - cursor)
            probe = RangeSet()
            probe.add_range(cursor, window)
            unfetched = probe.minus(downloaded).minus(requested)
            gaps += unfetched.total_len()
            if downloaded.contained_length_from_value(cursor) >= window:
                ready += 1
        else:
            raise ValueError("invalid event")
        count = len(downloaded.ranges)
        if count > peak:
            peak = count

    result = {
        "dl": downloaded.total_len(),
        "req": requested.total_len(),
        "n": len(downloaded.ranges),
        "avail": downloaded.contained_length_from_value(cursor),
        "gaps": gaps,
        "ready": ready,
        "peak": peak,
        "iv": downloaded.ranges[:8],
    }
    return json.dumps(result, separators=(",", ":"))
