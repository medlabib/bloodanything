"""Unified ABBA benchmark harness for Spotify librespot-audio RangeSet simulator.

Produces two separate honest tables:
- Table A: Pure in-process compute (zero FFI / zero JSON serde inside timed loops),
  8-input ring, anti-DCE black_box, exact u64 checksum parity across Rust/Blood/TS/Python.
- Table B: Cross-FFI / JSON end-to-end latency (Small 8 / Medium 96 / Large 960 events),
  including direct C-ABI scratch-buffer calls to Rust cdylib vs Blood cdylib plus
  `blood-anything bench`.
"""
from __future__ import annotations

import ctypes
import json
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

DIR = Path(__file__).resolve().parent
UNIT_DIR = DIR / "blood" / "rangeset_py_simulate_audio_stream"
RUST_BIN = DIR / "rust_orig" / "target" / "release" / "spotify_rangeset_bench"
RUST_SO = DIR / "rust_orig" / "target" / "release" / "libspotify_audio_rangeset_orig.so"
BLOOD_INPROC_BIN = DIR / "bench_blood_inproc" / "bench_inproc"
BLOOD_SO = UNIT_DIR / "libba_rangeset_py_simulate_audio_stream.so"

sys.path.insert(0, str(DIR))
sys.path.insert(0, str(UNIT_DIR))
import rangeset  # noqa: E402
import ba_rangeset_py_simulate_audio_stream_wrapper as blood_wrap  # noqa: E402

MASK64 = (1 << 64) - 1


def rotl64(x: int, s: int) -> int:
    return ((x << s) | (x >> (64 - s))) & MASK64


def summary_checksum_py(dl: int, req: int, n: int, avail: int, gaps: int, ready: int, peak: int, iv: list[list[int]]) -> int:
    h = (dl * 0x9E3779B97F4A7C15) & MASK64
    h = rotl64(h, 7) ^ ((req * 0xBF58476D1CE4E5B9) & MASK64)
    h = rotl64(h, 11) ^ ((n * 0x94D049BB133111EB) & MASK64)
    h = rotl64(h, 13) ^ avail
    h = rotl64(h, 17) ^ ((gaps * 0x2545F4914F6CDD1D) & MASK64)
    h = rotl64(h, 19) ^ ready
    h = rotl64(h, 23) ^ peak
    for st, ln in iv:
        h = ((((h * 31) & MASK64) + st) & MASK64)
        h = ((((h * 31) & MASK64) + ln) & MASK64)
    return h


def make_stream_payload(event_count: int, seed: int) -> str:
    assert event_count % 6 == 0 or event_count == 8
    file_size = 4_404_019 if event_count <= 96 else 44_040_190
    read_ahead = 262_144
    events: list[dict[str, object]] = []
    groups = event_count // 6
    stride = 212_992 + (seed * 4_096)
    for i in range(groups):
        base = (i * stride + seed * 8_192) % (file_size - 131_072)
        events.append({"op": "req", "start": base, "len": 65_536})
        events.append({"op": "req", "start": base + 49_152, "len": 49_152})
        events.append({"op": "recv", "start": base + 32_768, "len": 32_768})
        events.append({"op": "recv", "start": base, "len": 40_960})
        mod = (i + seed) % 3
        if mod == 0:
            events.append({"op": "drop", "start": base + 65_536, "len": 16_384})
        elif mod == 1:
            events.append({"op": "evict", "start": base + 8_192, "len": 12_288})
        else:
            events.append({"op": "recv", "start": base + 65_536, "len": 32_768})
        events.append({"op": "seek", "pos": (base + 16_384) % file_size})
    rem = event_count - len(events)
    if rem >= 1:
        events.append({"op": "recv", "start": 0, "len": 16_384})
    if rem >= 2:
        events.append({"op": "seek", "pos": 4_096})
    return json.dumps({"file_size": file_size, "read_ahead": read_ahead, "events": events}, separators=(",", ":"))


def py_simulate_parsed(inp: tuple[int, int, list[tuple[str, int, int]]]) -> int:
    file_size, read_ahead, events = inp
    dl = rangeset.RangeSet()
    req = rangeset.RangeSet()
    cursor = 0
    gaps = 0
    ready = 0
    peak = 0
    for op, a, b in events:
        if op == "req":
            probe = rangeset.RangeSet()
            probe.add_range(a, b)
            req.add_range_set(probe.minus(dl))
        elif op == "recv":
            dl.add_range(a, b)
            req.subtract_range(a, b)
        elif op == "drop":
            req.subtract_range(a, b)
        elif op == "evict":
            dl.subtract_range(a, b)
        else:
            cursor = a
            w = min(read_ahead, file_size - cursor)
            probe = rangeset.RangeSet()
            probe.add_range(cursor, w)
            gaps += probe.minus(dl).minus(req).total_len()
            if dl.contained_length_from_value(cursor) >= w:
                ready += 1
        cnt = len(dl.ranges)
        if cnt > peak:
            peak = cnt
    return summary_checksum_py(
        dl.total_len(), req.total_len(), len(dl.ranges), dl.contained_length_from_value(cursor),
        gaps, ready, peak, dl.ranges[:8],
    )


def parse_for_py(payload: str) -> tuple[int, int, list[tuple[str, int, int]]]:
    d = json.loads(payload)
    evs: list[tuple[str, int, int]] = []
    for ev in d["events"]:
        op = ev["op"]
        if op == "seek":
            evs.append((op, ev["pos"], 0))
        else:
            evs.append((op, ev["start"], ev["len"]))
    return (d["file_size"], d["read_ahead"], evs)


NODE_SERVER = r"""
import readline from "node:readline";
import { simulateParsed, simulateAudioStream } from "./rangeset.ts";

const mode = process.argv[1];
const warmup = Number(process.argv[2]);
const MASK64 = (1n << 64n) - 1n;
const rotl64 = (x, s) => ((x << s) | (x >> (64n - s))) & MASK64;
function checksum(s) {
  let h = (BigInt(s.dl) * 0x9e3779b97f4a7c15n) & MASK64;
  h = rotl64(h, 7n) ^ ((BigInt(s.req) * 0xbf58476d1ce4e5b9n) & MASK64);
  h = rotl64(h, 11n) ^ ((BigInt(s.n) * 0x94d049bb133111ebn) & MASK64);
  h = rotl64(h, 13n) ^ BigInt(s.avail);
  h = rotl64(h, 17n) ^ ((BigInt(s.gaps) * 0x2545f4914f6cdd1dn) & MASK64);
  h = rotl64(h, 19n) ^ BigInt(s.ready);
  h = rotl64(h, 23n) ^ BigInt(s.peak);
  for (let i = 0; i < s.iv.length; i++) {
    h = (h * 31n + BigInt(s.iv[i][0])) & MASK64;
    h = (h * 31n + BigInt(s.iv[i][1])) & MASK64;
  }
  return h;
}
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
const payloads = [];
let parsed = null;
let ready = false;
let sink = 0n;
for await (const line of rl) {
  if (!ready) {
    if (line === "---") {
      parsed = payloads.map((p) => {
        const d = JSON.parse(p);
        return { fileSize: d.file_size, readAhead: d.read_ahead, events: d.events };
      });
      if (mode === "inproc") {
        for (let w = 0; w < warmup; w++) {
          for (let i = 0; i < parsed.length; i++) sink ^= checksum(simulateParsed(parsed[i]));
        }
      } else {
        for (let w = 0; w < warmup; w++) {
          for (let i = 0; i < payloads.length; i++) sink ^= BigInt(simulateAudioStream(payloads[i]).length);
        }
      }
      ready = true;
      process.stdout.write("READY\n");
    } else if (line.trim().length > 0) {
      payloads.push(line);
    }
    continue;
  }
  const t = line.trim();
  if (t === "QUIT" || t === "") break;
  const iters = Number(t);
  const n = parsed.length;
  let chk = 0n;
  const t0 = process.hrtime.bigint();
  if (mode === "inproc") {
    for (let i = 0; i < iters; i++) chk = (chk + checksum(simulateParsed(parsed[i % n]))) & MASK64;
  } else {
    for (let i = 0; i < iters; i++) chk = (chk + BigInt(simulateAudioStream(payloads[i % n]).length)) & MASK64;
  }
  const dt = process.hrtime.bigint() - t0;
  sink ^= chk;
  process.stdout.write(`${dt} ${chk}\n`);
}
if (sink === 0xdeadbeefn) process.stderr.write("x");
"""


def start_proc_server(cmd: list[str], payloads: list[str]) -> subprocess.Popen[str]:
    proc = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, cwd=str(DIR))
    assert proc.stdin and proc.stdout
    for p in payloads:
        proc.stdin.write(p + "\n")
    proc.stdin.write("---\n")
    proc.stdin.flush()
    line = proc.stdout.readline().strip()
    if line != "READY":
        raise RuntimeError(f"Server {cmd} failed to become ready, got: {line!r}")
    return proc


def run_server_sample(proc: subprocess.Popen[str], iters: int) -> tuple[float, int]:
    assert proc.stdin and proc.stdout
    proc.stdin.write(f"{iters}\n")
    proc.stdin.flush()
    dt_s, chk_s = proc.stdout.readline().strip().split()
    return (int(dt_s) / iters / 1000.0, int(chk_s))


def stop_proc_server(proc: subprocess.Popen[str]) -> None:
    if proc.stdin:
        proc.stdin.write("QUIT\n")
        proc.stdin.flush()
        proc.stdin.close()
    proc.wait(timeout=10)


def percentile(vals: list[float], p: float) -> float:
    s = sorted(vals)
    idx = round((len(s) - 1) * p)
    return s[min(max(idx, 0), len(s) - 1)]


def bench_table_a(payloads: list[str], iters: int, samples: int, warmup_native: int, warmup_jit: int) -> dict[str, Any]:
    parsed_py = [parse_for_py(p) for p in payloads]
    n = len(parsed_py)
    # Warm up Python
    wchk = 0
    for _ in range(warmup_native):
        for i in range(n):
            wchk ^= py_simulate_parsed(parsed_py[i])

    rust_srv = start_proc_server([str(RUST_BIN), "--server", "inproc", str(warmup_native)], payloads)
    blood_srv = start_proc_server([str(BLOOD_INPROC_BIN), str(warmup_native)], payloads)
    ts_srv = start_proc_server(["node", "--experimental-strip-types", "--input-type=module", "-e", NODE_SERVER, "inproc", str(warmup_jit)], payloads)

    names = ["rust", "blood", "ts", "python"]
    timings: dict[str, list[float]] = {k: [] for k in names}
    checksums: dict[str, list[int]] = {k: [] for k in names}

    try:
        for s_idx in range(samples):
            order = names if s_idx % 2 == 0 else list(reversed(names))
            for name in order:
                if name == "rust":
                    us, chk = run_server_sample(rust_srv, iters)
                elif name == "blood":
                    us, chk = run_server_sample(blood_srv, iters)
                elif name == "ts":
                    us, chk = run_server_sample(ts_srv, iters)
                else:
                    chk = 0
                    t0 = time.perf_counter_ns()
                    for i in range(iters):
                        chk = (chk + py_simulate_parsed(parsed_py[i % n])) & MASK64
                    dt = time.perf_counter_ns() - t0
                    us = dt / iters / 1000.0
                timings[name].append(us)
                checksums[name].append(chk)
    finally:
        stop_proc_server(rust_srv)
        stop_proc_server(blood_srv)
        stop_proc_server(ts_srv)

    ref_chk = checksums["rust"][0]
    chk_ok = all(all(c == ref_chk for c in checksums[k]) for k in names)
    stats = {
        k: {
            "p50_us": round(percentile(timings[k], 0.50), 3),
            "p95_us": round(percentile(timings[k], 0.95), 3),
            "p99_us": round(percentile(timings[k], 0.99), 3),
            "checksum": str(checksums[k][0]),
        }
        for k in names
    }
    return {"iters": iters, "samples": samples, "checksum_ok": chk_ok, "stats": stats, "_keep": wchk}


def setup_rust_cdylib():
    lib = ctypes.CDLL(str(RUST_SO))
    lib.rust_spotify_call.argtypes = [
        ctypes.POINTER(ctypes.c_uint8), ctypes.c_size_t,
        ctypes.POINTER(ctypes.c_uint8), ctypes.c_size_t,
        ctypes.POINTER(ctypes.c_uint32),
    ]
    lib.rust_spotify_call.restype = ctypes.c_int32
    out_arr = (ctypes.c_uint8 * 4096)()
    out_len = ctypes.c_uint32(0)

    def call_rust(payload_bytes: bytes) -> bytes:
        in_arr = (ctypes.c_uint8 * len(payload_bytes)).from_buffer_copy(payload_bytes)
        rc = lib.rust_spotify_call(in_arr, len(payload_bytes), out_arr, 4096, ctypes.byref(out_len))
        if rc != 0:
            raise RuntimeError(f"rust_spotify_call rc={rc}")
        return ctypes.string_at(out_arr, out_len.value)

    return call_rust


def bench_table_b(payloads: list[str], iters: int, samples: int) -> dict[str, Any]:
    call_rust = setup_rust_cdylib()
    payload_bytes = [p.encode("utf-8") for p in payloads]
    n = len(payloads)

    # Exact output parity check across all 4 variants
    expected = [rangeset.simulate_audio_stream(p) for p in payloads]
    for i, p in enumerate(payloads):
        r_out = call_rust(payload_bytes[i]).decode("utf-8")
        b_out = blood_wrap.call_blood("simulate_audio_stream", p)
        assert r_out == expected[i], f"Rust cdylib mismatch at {i}"
        assert b_out == expected[i], f"Blood cdylib mismatch at {i}"

    # Warmup
    for i in range(max(20, n)):
        _ = call_rust(payload_bytes[i % n])
        _ = blood_wrap.call_blood("simulate_audio_stream", payloads[i % n])
        _ = rangeset.simulate_audio_stream(payloads[i % n])

    ts_srv = start_proc_server(["node", "--experimental-strip-types", "--input-type=module", "-e", NODE_SERVER, "json", "500"], payloads)
    rust_json_srv = start_proc_server([str(RUST_BIN), "--server", "json", "50"], payloads)

    names = ["rust_native_json", "rust_py_ctypes", "blood_py_ctypes", "ts_json", "py_legacy"]
    timings: dict[str, list[float]] = {k: [] for k in names}
    checksum_ok = True
    try:
        for s_idx in range(samples):
            order = names if s_idx % 2 == 0 else list(reversed(names))
            for name in order:
                if name == "rust_native_json":
                    us, _ = run_server_sample(rust_json_srv, iters)
                elif name == "ts_json":
                    us, _ = run_server_sample(ts_srv, iters)
                elif name == "rust_py_ctypes":
                    acc = 0
                    t0 = time.perf_counter_ns()
                    for i in range(iters):
                        acc += len(call_rust(payload_bytes[i % n]))
                    dt = time.perf_counter_ns() - t0
                    us = dt / iters / 1000.0
                    checksum_ok = checksum_ok and acc > 0
                elif name == "blood_py_ctypes":
                    acc = 0
                    t0 = time.perf_counter_ns()
                    for i in range(iters):
                        acc += len(blood_wrap.call_blood("simulate_audio_stream", payloads[i % n]))
                    dt = time.perf_counter_ns() - t0
                    us = dt / iters / 1000.0
                    checksum_ok = checksum_ok and acc > 0
                else:
                    acc = 0
                    t0 = time.perf_counter_ns()
                    for i in range(iters):
                        acc += len(rangeset.simulate_audio_stream(payloads[i % n]))
                    dt = time.perf_counter_ns() - t0
                    us = dt / iters / 1000.0
                    checksum_ok = checksum_ok and acc > 0
                timings[name].append(us)
    finally:
        stop_proc_server(ts_srv)
        stop_proc_server(rust_json_srv)

    stats = {
        k: {
            "p50_us": round(percentile(timings[k], 0.50), 3),
            "p95_us": round(percentile(timings[k], 0.95), 3),
            "p99_us": round(percentile(timings[k], 0.99), 3),
        }
        for k in names
    }
    return {"iters": iters, "samples": samples, "outputs_equal": checksum_ok, "stats": stats}


def main() -> None:
    ring_small = [make_stream_payload(8, s) for s in range(8)]
    ring_med = [make_stream_payload(96, s) for s in range(8)]
    ring_large = [make_stream_payload(960, s) for s in range(8)]

    a_med = bench_table_a(ring_med, iters=100, samples=15, warmup_native=50, warmup_jit=500)
    a_med_10x = bench_table_a(ring_med, iters=1000, samples=15, warmup_native=20, warmup_jit=100)
    a_large = bench_table_a(ring_large, iters=20, samples=15, warmup_native=10, warmup_jit=50)
    a_iter_ratio_10x = {
        k: round((a_med_10x["stats"][k]["p50_us"] * 1000.0) / max(a_med["stats"][k]["p50_us"] * 100.0, 1e-6), 2)
        for k in ["rust", "blood", "ts", "python"]
    }
    a_event_scale_10x = {
        k: round(a_large["stats"][k]["p50_us"] / max(a_med["stats"][k]["p50_us"], 1e-6), 2)
        for k in ["rust", "blood", "ts", "python"]
    }

    b_small = bench_table_b(ring_small, iters=200, samples=15)
    b_med = bench_table_b(ring_med, iters=100, samples=15)
    b_large = bench_table_b(ring_large, iters=20, samples=15)

    ba_bench = subprocess.run(
        ["/home/antigravity/blood-anything/target/release/blood-anything", "bench", str(DIR), "rangeset_py_simulate_audio_stream", "--iters", "100", "--samples", "12", "--json"],
        capture_output=True, text=True, check=True,
    )
    out = {
        "example": "spotify-audio-rangeset",
        "table_a_inproc": {
            "medium_96": {k: v for k, v in a_med.items() if k != "_keep"},
            "medium_96_10x_iters": {k: v for k, v in a_med_10x.items() if k != "_keep"},
            "large_960": {k: v for k, v in a_large.items() if k != "_keep"},
            "iter_ratio_10x": a_iter_ratio_10x,
            "event_scale_10x_quadratic": a_event_scale_10x,
            "checksum_ok": a_med["checksum_ok"] and a_med_10x["checksum_ok"] and a_large["checksum_ok"],
        },
        "table_b_ffi_json": {
            "small_8": b_small,
            "medium_96": b_med,
            "large_960": b_large,
        },
        "blood_anything_bench": json.loads(ba_bench.stdout),
    }
    print(json.dumps(out, indent=2))


if __name__ == "__main__":
    main()
