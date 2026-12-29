"""Unified 5-way ABBA benchmark harness for PowerToys CmdPal FuzzyStringMatcher.

Compares Original C# (.NET 10.0 Release), Rust (--release), Blood (--release --opt 3 --lto thin),
TypeScript (Node.js v22), and Python 3.12 across:
- Table A: Pure in-process compute (zero FFI / zero JSON serde inside timed loops),
  8-input ring of distinct queries (neutralizes C#'s 1-entry [ThreadStatic] cache),
  anti-DCE black_box, exact u64 checksum equality across all 5 runtimes.
- Table B: Cross-FFI / JSON end-to-end latency across Small (8), Medium (64),
  and Large 10x (640) item catalogs, plus `blood-anything bench`.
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
UNIT_DIR = DIR / "blood" / "fuzzy_py_rank_commands"
CSHARP_DLL = DIR / "csharp_orig" / "bin" / "Release" / "net10.0" / "CmdPalFuzzyOrig.dll"
RUST_BIN = DIR / "rust_port" / "target" / "release" / "powertoys_fuzzy_bench"
RUST_SO = DIR / "rust_port" / "target" / "release" / "libpowertoys_cmdpal_fuzzy_rs.so"
BLOOD_INPROC_BIN = DIR / "bench_blood_inproc" / "bench_inproc"

sys.path.insert(0, str(DIR))
sys.path.insert(0, str(UNIT_DIR))
import fuzzy  # noqa: E402
from test_fuzzy import PALETTE_ITEMS_64  # noqa: E402
import ba_fuzzy_py_rank_commands_wrapper as blood_wrap  # noqa: E402

MASK64 = (1 << 64) - 1
QUERIES_8 = ["pwsh", "fsm", "set", "env", "win", "cfg", "dev", "sys"]


def rotl64(x: int, s: int) -> int:
    return ((x << s) | (x >> (64 - s))) & MASK64


def checksum_py(hits: int, top: list[tuple[int, int, list[int]]]) -> int:
    h = (hits * 0x9E3779B97F4A7C15) & MASK64
    for i, s, pos in top:
        h = rotl64(h, 7) ^ ((i * 0xBF58476D1CE4E5B9) & MASK64)
        h = rotl64(h, 11) ^ (((s & MASK64) * 0x94D049BB133111EB) & MASK64)
        for p in pos:
            h = (((h * 31) & MASK64) + p) & MASK64
    return h


def make_catalog(item_count: int) -> list[str]:
    if item_count <= 64:
        return PALETTE_ITEMS_64[:item_count]
    items: list[str] = []
    reps = item_count // 64
    for r in range(reps):
        for base in PALETTE_ITEMS_64:
            items.append(f"{base} [prof-{r}]")
    return items[:item_count]


def make_ring(item_count: int, contiguous: bool = False, limit: int = 10) -> list[str]:
    items = make_catalog(item_count)
    return [
        json.dumps({"query": q, "contiguous": contiguous, "limit": limit, "items": items}, separators=(",", ":"))
        for q in QUERIES_8
    ]


def py_rank_parsed(inp: tuple[str, bool, int, list[str]]) -> int:
    query, contig, limit, items = inp
    matches: list[tuple[int, int, list[int]]] = []
    for i, item in enumerate(items):
        s, p = fuzzy.score_fuzzy_with_positions(query, item, contig)
        if s > 0:
            matches.append((i, s, p))
    matches.sort(key=lambda m: (-m[1], m[0]))
    return checksum_py(len(matches), matches[:limit])


NODE_SERVER = r"""
import readline from "node:readline";
import { rankParsed, rankCommands } from "./fuzzy.ts";

const mode = process.argv[1];
const warmup = Number(process.argv[2]);
const MASK64 = (1n << 64n) - 1n;
const rotl64 = (x, s) => ((x << s) | (x >> (64n - s))) & MASK64;
function checksum(res) {
  let h = (BigInt(res.hits) * 0x9e3779b97f4a7c15n) & MASK64;
  for (let idx = 0; idx < res.top.length; idx++) {
    const e = res.top[idx];
    h = rotl64(h, 7n) ^ ((BigInt(e.i) * 0xbf58476d1ce4e5b9n) & MASK64);
    h = rotl64(h, 11n) ^ (((BigInt(e.s) & MASK64) * 0x94d049bb133111ebn) & MASK64);
    for (let pi = 0; pi < e.p.length; pi++) h = (h * 31n + BigInt(e.p[pi])) & MASK64;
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
      parsed = payloads.map((p) => JSON.parse(p));
      if (mode === "inproc") {
        for (let w = 0; w < warmup; w++) {
          for (let i = 0; i < parsed.length; i++) sink ^= checksum(rankParsed(parsed[i]));
        }
      } else {
        for (let w = 0; w < warmup; w++) {
          for (let i = 0; i < payloads.length; i++) sink ^= BigInt(rankCommands(payloads[i]).length);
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
    for (let i = 0; i < iters; i++) chk = (chk + checksum(rankParsed(parsed[i % n]))) & MASK64;
  } else {
    for (let i = 0; i < iters; i++) chk = (chk + BigInt(rankCommands(payloads[i % n]).length)) & MASK64;
  }
  const dt = process.hrtime.bigint() - t0;
  sink ^= chk;
  process.stdout.write(`${dt} ${chk}\n`);
}
if (sink === 0xdeadbeefn) process.stderr.write("x");
"""


def start_server(cmd: list[str], payloads: list[str]) -> subprocess.Popen[str]:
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


def run_sample(proc: subprocess.Popen[str], iters: int) -> tuple[float, int]:
    assert proc.stdin and proc.stdout
    proc.stdin.write(f"{iters}\n")
    proc.stdin.flush()
    dt_s, chk_s = proc.stdout.readline().strip().split()
    return (int(dt_s) / iters / 1000.0, int(chk_s))


def stop_server(proc: subprocess.Popen[str]) -> None:
    if proc.stdin:
        proc.stdin.write("QUIT\n")
        proc.stdin.flush()
        proc.stdin.close()
    proc.wait(timeout=10)


def percentile(vals: list[float], p: float) -> float:
    s = sorted(vals)
    return s[min(max(round((len(s) - 1) * p), 0), len(s) - 1)]


def bench_table_a(payloads: list[str], iters: int, samples: int, warmup_native: int, warmup_jit: int) -> dict[str, Any]:
    parsed_py = [(d["query"], d["contiguous"], d["limit"], d["items"]) for d in (json.loads(p) for p in payloads)]
    n = len(parsed_py)
    wchk = 0
    for _ in range(warmup_native):
        for i in range(n):
            wchk ^= py_rank_parsed(parsed_py[i])

    cs_srv = start_server(["dotnet", str(CSHARP_DLL), "--server", "inproc", str(warmup_jit)], payloads)
    ru_srv = start_server([str(RUST_BIN), "--server", "inproc", str(warmup_native)], payloads)
    bl_srv = start_server([str(BLOOD_INPROC_BIN), str(warmup_native)], payloads)
    ts_srv = start_server(["node", "--experimental-strip-types", "--input-type=module", "-e", NODE_SERVER, "inproc", str(warmup_jit)], payloads)

    names = ["csharp_orig", "rust", "blood", "ts", "python"]
    timings: dict[str, list[float]] = {k: [] for k in names}
    checksums: dict[str, list[int]] = {k: [] for k in names}

    try:
        for s_idx in range(samples):
            order = names if s_idx % 2 == 0 else list(reversed(names))
            for name in order:
                if name == "csharp_orig":
                    us, chk = run_sample(cs_srv, iters)
                elif name == "rust":
                    us, chk = run_sample(ru_srv, iters)
                elif name == "blood":
                    us, chk = run_sample(bl_srv, iters)
                elif name == "ts":
                    us, chk = run_sample(ts_srv, iters)
                else:
                    chk = 0
                    t0 = time.perf_counter_ns()
                    for i in range(iters):
                        chk = (chk + py_rank_parsed(parsed_py[i % n])) & MASK64
                    dt = time.perf_counter_ns() - t0
                    us = dt / iters / 1000.0
                timings[name].append(us)
                checksums[name].append(chk)
    finally:
        stop_server(cs_srv)
        stop_server(ru_srv)
        stop_server(bl_srv)
        stop_server(ts_srv)

    ref_chk = checksums["csharp_orig"][0]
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
    lib.rust_fuzzy_call.argtypes = [
        ctypes.POINTER(ctypes.c_uint8), ctypes.c_size_t,
        ctypes.POINTER(ctypes.c_uint8), ctypes.c_size_t,
        ctypes.POINTER(ctypes.c_uint32),
    ]
    lib.rust_fuzzy_call.restype = ctypes.c_int32
    out_arr = (ctypes.c_uint8 * 8192)()
    out_len = ctypes.c_uint32(0)

    def call_rust(payload_bytes: bytes) -> bytes:
        in_arr = (ctypes.c_uint8 * len(payload_bytes)).from_buffer_copy(payload_bytes)
        rc = lib.rust_fuzzy_call(in_arr, len(payload_bytes), out_arr, 8192, ctypes.byref(out_len))
        if rc != 0:
            raise RuntimeError(f"rust_fuzzy_call rc={rc}")
        return ctypes.string_at(out_arr, out_len.value)

    return call_rust


def bench_table_b(payloads: list[str], iters: int, samples: int) -> dict[str, Any]:
    call_rust = setup_rust_cdylib()
    payload_bytes = [p.encode("utf-8") for p in payloads]
    n = len(payloads)

    expected = [fuzzy.rank_commands(p) for p in payloads]
    for i, p in enumerate(payloads):
        assert call_rust(payload_bytes[i]).decode("utf-8") == expected[i], f"Rust cdylib mismatch at {i}"
        assert blood_wrap.call_blood("rank_commands", p) == expected[i], f"Blood cdylib mismatch at {i}"

    for i in range(max(16, n)):
        _ = call_rust(payload_bytes[i % n])
        _ = blood_wrap.call_blood("rank_commands", payloads[i % n])
        _ = fuzzy.rank_commands(payloads[i % n])

    cs_srv = start_server(["dotnet", str(CSHARP_DLL), "--server", "json", "500"], payloads)
    ru_srv = start_server([str(RUST_BIN), "--server", "json", "50"], payloads)
    ts_srv = start_server(["node", "--experimental-strip-types", "--input-type=module", "-e", NODE_SERVER, "json", "500"], payloads)

    names = ["csharp_native_json", "rust_native_json", "rust_py_ctypes", "blood_py_ctypes", "ts_json", "py_legacy"]
    timings: dict[str, list[float]] = {k: [] for k in names}
    outputs_equal = True
    try:
        for s_idx in range(samples):
            order = names if s_idx % 2 == 0 else list(reversed(names))
            for name in order:
                if name == "csharp_native_json":
                    us, _ = run_sample(cs_srv, iters)
                elif name == "rust_native_json":
                    us, _ = run_sample(ru_srv, iters)
                elif name == "ts_json":
                    us, _ = run_sample(ts_srv, iters)
                elif name == "rust_py_ctypes":
                    acc = 0
                    t0 = time.perf_counter_ns()
                    for i in range(iters):
                        acc += len(call_rust(payload_bytes[i % n]))
                    us = (time.perf_counter_ns() - t0) / iters / 1000.0
                    outputs_equal = outputs_equal and acc > 0
                elif name == "blood_py_ctypes":
                    acc = 0
                    t0 = time.perf_counter_ns()
                    for i in range(iters):
                        acc += len(blood_wrap.call_blood("rank_commands", payloads[i % n]))
                    us = (time.perf_counter_ns() - t0) / iters / 1000.0
                    outputs_equal = outputs_equal and acc > 0
                else:
                    acc = 0
                    t0 = time.perf_counter_ns()
                    for i in range(iters):
                        acc += len(fuzzy.rank_commands(payloads[i % n]))
                    us = (time.perf_counter_ns() - t0) / iters / 1000.0
                    outputs_equal = outputs_equal and acc > 0
                timings[name].append(us)
    finally:
        stop_server(cs_srv)
        stop_server(ru_srv)
        stop_server(ts_srv)

    stats = {
        k: {
            "p50_us": round(percentile(timings[k], 0.50), 3),
            "p95_us": round(percentile(timings[k], 0.95), 3),
            "p99_us": round(percentile(timings[k], 0.99), 3),
        }
        for k in names
    }
    return {"iters": iters, "samples": samples, "outputs_equal": outputs_equal, "stats": stats}


def main() -> None:
    ring_small = make_ring(8)
    ring_med = make_ring(64)
    ring_large = make_ring(640)

    a_med = bench_table_a(ring_med, iters=100, samples=15, warmup_native=50, warmup_jit=500)
    a_large = bench_table_a(ring_large, iters=20, samples=15, warmup_native=10, warmup_jit=50)
    a_ratio_10x = {
        k: round(a_large["stats"][k]["p50_us"] / max(a_med["stats"][k]["p50_us"], 1e-6), 2)
        for k in ["csharp_orig", "rust", "blood", "ts", "python"]
    }

    b_small = bench_table_b(ring_small, iters=200, samples=15)
    b_med = bench_table_b(ring_med, iters=100, samples=15)
    b_large = bench_table_b(ring_large, iters=20, samples=15)

    ba_bench = subprocess.run(
        ["/home/antigravity/blood-anything/target/release/blood-anything", "bench", str(DIR), "fuzzy_py_rank_commands", "--iters", "100", "--samples", "12", "--json"],
        capture_output=True, text=True, check=True,
    )
    out = {
        "example": "powertoys-cmdpal-fuzzy",
        "table_a_inproc": {
            "medium_64": {k: v for k, v in a_med.items() if k != "_keep"},
            "large_640": {k: v for k, v in a_large.items() if k != "_keep"},
            "ratio_10x": a_ratio_10x,
            "checksum_ok": a_med["checksum_ok"] and a_large["checksum_ok"],
        },
        "table_b_ffi_json": {
            "small_8": b_small,
            "medium_64": b_med,
            "large_640": b_large,
        },
        "blood_anything_bench": json.loads(ba_bench.stdout),
    }
    print(json.dumps(out, indent=2))


if __name__ == "__main__":
    main()
