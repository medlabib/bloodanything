"""Tests for Spotify librespot-audio RangeSet simulator (also used by blood-anything record)."""
from __future__ import annotations

import json
import pytest

from rangeset import simulate_audio_stream


def _make_realistic_96_event_payload() -> str:
    file_size = 4_404_019
    read_ahead = 262_144
    events: list[dict[str, object]] = []
    # Build 96 realistic streaming CDN operations: out-of-order chunks, overlaps,
    # stale request drops, LRU evictions, and seeks across the track.
    for i in range(16):
        base = (i * 212_992) % (file_size - 98_304)
        events.append({"op": "req", "start": base, "len": 65_536})
        events.append({"op": "req", "start": base + 49_152, "len": 49_152})
        events.append({"op": "recv", "start": base + 32_768, "len": 32_768})
        events.append({"op": "recv", "start": base, "len": 40_960})
        if i % 3 == 0:
            events.append({"op": "drop", "start": base + 65_536, "len": 16_384})
        elif i % 3 == 1:
            events.append({"op": "evict", "start": base + 8_192, "len": 12_288})
        else:
            events.append({"op": "recv", "start": base + 65_536, "len": 32_768})
        events.append({"op": "seek", "pos": (base + 16_384) % file_size})
    assert len(events) == 96
    return json.dumps({"file_size": file_size, "read_ahead": read_ahead, "events": events}, separators=(",", ":"))


def test_01_realistic_stream_session() -> None:
    out = json.loads(simulate_audio_stream(_make_realistic_96_event_payload()))
    assert out["dl"] > 0
    assert out["peak"] >= out["n"] >= 1
    assert len(out["iv"]) <= 8
    assert out["gaps"] > 0
    # Re-running is deterministic.
    assert json.dumps(out, separators=(",", ":")) == simulate_audio_stream(_make_realistic_96_event_payload())


def test_02_empty_events() -> None:
    payload = json.dumps({"file_size": 1000, "read_ahead": 256, "events": []})
    assert simulate_audio_stream(payload) == '{"dl":0,"req":0,"n":0,"avail":0,"gaps":0,"ready":0,"peak":0,"iv":[]}'


def test_03_zero_read_ahead_and_eof_seek() -> None:
    payload = json.dumps({
        "file_size": 100,
        "read_ahead": 0,
        "events": [
            {"op": "seek", "pos": 0},
            {"op": "recv", "start": 50, "len": 50},
            {"op": "seek", "pos": 100},
        ],
    })
    assert simulate_audio_stream(payload) == '{"dl":50,"req":0,"n":1,"avail":0,"gaps":0,"ready":2,"peak":1,"iv":[[50,50]]}'


def test_04_hole_punch_and_coalesce() -> None:
    payload = json.dumps({
        "file_size": 1000,
        "read_ahead": 100,
        "events": [
            {"op": "recv", "start": 0, "len": 300},
            {"op": "evict", "start": 100, "len": 50},
            {"op": "evict", "start": 200, "len": 20},
            {"op": "seek", "pos": 0},
            {"op": "recv", "start": 100, "len": 50},
            {"op": "recv", "start": 200, "len": 20},
            {"op": "seek", "pos": 0},
        ],
    })
    assert simulate_audio_stream(payload) == '{"dl":300,"req":0,"n":1,"avail":300,"gaps":0,"ready":2,"peak":3,"iv":[[0,300]]}'


def test_05_touching_ranges_merge_and_zero_len_noop() -> None:
    payload = json.dumps({
        "file_size": 500,
        "read_ahead": 150,
        "events": [
            {"op": "req", "start": 0, "len": 0},
            {"op": "recv", "start": 0, "len": 100},
            {"op": "recv", "start": 100, "len": 50},
            {"op": "evict", "start": 50, "len": 0},
            {"op": "drop", "start": 0, "len": 0},
            {"op": "seek", "pos": 0},
        ],
    })
    assert simulate_audio_stream(payload) == '{"dl":150,"req":0,"n":1,"avail":150,"gaps":0,"ready":1,"peak":1,"iv":[[0,150]]}'


def test_06_multi_interval_subtract_and_req_minus_dl() -> None:
    payload = json.dumps({
        "file_size": 1000,
        "read_ahead": 200,
        "events": [
            {"op": "recv", "start": 100, "len": 100},
            {"op": "recv", "start": 250, "len": 100},
            {"op": "recv", "start": 400, "len": 100},
            {"op": "req", "start": 50, "len": 500},
            {"op": "evict", "start": 150, "len": 300},
            {"op": "drop", "start": 200, "len": 50},
            {"op": "seek", "pos": 100},
        ],
    })
    assert simulate_audio_stream(payload) == '{"dl":100,"req":150,"n":2,"avail":50,"gaps":150,"ready":0,"peak":3,"iv":[[100,50],[450,50]]}'


def test_07_interval_truncation_at_eight() -> None:
    events = [{"op": "recv", "start": i * 20, "len": 10} for i in range(12)]
    payload = json.dumps({"file_size": 1000, "read_ahead": 10, "events": events})
    out = json.loads(simulate_audio_stream(payload))
    assert out["dl"] == 120
    assert out["n"] == 12
    assert out["peak"] == 12
    assert len(out["iv"]) == 8
    assert out["iv"][0] == [0, 10]
    assert out["iv"][7] == [140, 10]


def test_08_seek_partial_downloaded_and_requested() -> None:
    payload = json.dumps({
        "file_size": 400,
        "read_ahead": 200,
        "events": [
            {"op": "recv", "start": 100, "len": 50},
            {"op": "req", "start": 150, "len": 60},
            {"op": "seek", "pos": 100},
            {"op": "recv", "start": 150, "len": 150},
            {"op": "seek", "pos": 100},
        ],
    })
    assert simulate_audio_stream(payload) == '{"dl":200,"req":0,"n":1,"avail":200,"gaps":90,"ready":1,"peak":1,"iv":[[100,200]]}'


def test_09_invalid_json_and_non_object() -> None:
    with pytest.raises(ValueError, match="^invalid JSON payload$"):
        simulate_audio_stream("{not json")
    with pytest.raises(ValueError, match="^expected JSON object$"):
        simulate_audio_stream("[1,2,3]")


def test_10_invalid_file_size_and_read_ahead() -> None:
    with pytest.raises(ValueError, match="^invalid file_size$"):
        simulate_audio_stream('{"file_size":0,"read_ahead":0,"events":[]}')
    with pytest.raises(ValueError, match="^invalid file_size$"):
        simulate_audio_stream('{"file_size":true,"read_ahead":0,"events":[]}')
    with pytest.raises(ValueError, match="^invalid read_ahead$"):
        simulate_audio_stream('{"file_size":100,"read_ahead":101,"events":[]}')


def test_11_invalid_events_type() -> None:
    with pytest.raises(ValueError, match="^invalid events$"):
        simulate_audio_stream('{"file_size":100,"read_ahead":10,"events":"bad"}')
    with pytest.raises(ValueError, match="^invalid events$"):
        simulate_audio_stream('{"file_size":100,"read_ahead":10,"events":[123]}')


def test_12_invalid_event_fields() -> None:
    with pytest.raises(ValueError, match="^invalid event$"):
        simulate_audio_stream('{"file_size":100,"read_ahead":10,"events":[{"op":"bogus"}]}')
    with pytest.raises(ValueError, match="^invalid event$"):
        simulate_audio_stream('{"file_size":100,"read_ahead":10,"events":[{"op":"recv","start":90,"len":20}]}')
    with pytest.raises(ValueError, match="^invalid event$"):
        simulate_audio_stream('{"file_size":100,"read_ahead":10,"events":[{"op":"seek","pos":101}]}')
    with pytest.raises(ValueError, match="^invalid event$"):
        simulate_audio_stream('{"file_size":100,"read_ahead":10,"events":[{"op":"req","start":0,"len":false}]}')
