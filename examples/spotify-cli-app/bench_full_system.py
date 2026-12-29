"""Full-system 5-dimensional benchmark harness for `examples/spotify-cli-app` (`spotctl`).

Measures all 5 full CLI variants across Small (200/400), Medium (2k/4k), Large-10x (20k/40k):
- D1: Cold `--version` startup + end-to-end `session` wall latency (p50/p95/p99), ops/sec, 10x linearity.
- D2: Warm persistent `serve` daemon throughput & latency (15 ABBA-interleaved samples).
- D3: CPU efficiency via `os.wait4(pid, 0)` (`ru_utime`, `ru_stime`, `cpu_ms_per_1k_ops`, avg %CPU)
      + 2ms `/proc/<pid>/stat` peak %CPU sampler.
- D4: Memory & page faults (`ru_maxrss`, `VmRSS`, `VmHWM`, `ru_minflt`, `ru_majflt`,
      marginal `bytes_per_track`, and Blood `std.perf.heap_*` / `buffer_copies` via `MEM`).
- D5: Binary, disk (`state.json` B/track), stripped & gzip-9 sizes + honest host runtime footprint.

Note: `/usr/bin/time` is not installed on this host; `os.wait4` (`wait4(2)`) provides
exact kernel `rusage` with zero wrapper fork/exec overhead.
"""
from __future__ import annotations

import gzip
import json
import os
import shutil
import subprocess
import tempfile
import threading
import time
from pathlib import Path
from typing import Any

DIR = Path(__file__).resolve().parent
WL_DIR = DIR / "workloads"

RUST_ORIG = DIR / "orig_librespot_cli" / "target" / "release" / "spotctl-orig"
RUST_PARITY = DIR / "orig_librespot_cli" / "target" / "release" / "spotctl-rust-parity"
BLOOD_BIN = DIR / "blood_cli" / "spotctl-blood"
TS_SCRIPT = DIR / "spotctl.ts"
PY_SCRIPT = DIR / "spotctl.py"

VARIANTS: list[tuple[str, list[str]]] = [
    ("orig", [str(RUST_ORIG)]),
    ("rust_parity", [str(RUST_PARITY)]),
    ("blood", [str(BLOOD_BIN)]),
    ("ts", ["node", "--experimental-strip-types", str(TS_SCRIPT)]),
    ("python", ["python3", str(PY_SCRIPT)]),
]

CLK_TCK = os.sysconf("SC_CLK_TCK")


def pct(vals: list[float], p: float) -> float:
    s = sorted(vals)
    return s[min(max(round((len(s) - 1) * p), 0), len(s) - 1)]


def read_proc_stat_ticks(pid: int) -> int | None:
    try:
        data = Path(f"/proc/{pid}/stat").read_text(encoding="utf-8")
        rp = data.rfind(")")
        if rp < 0:
            return None
        fields = data[rp + 2:].split()
        # fields[11] = utime (14th), fields[12] = stime (15th)
        return int(fields[11]) + int(fields[12])
    except OSError:
        return None


def read_proc_status_kb(pid: int) -> dict[str, int]:
    out: dict[str, int] = {}
    try:
        for line in Path(f"/proc/{pid}/status").read_text(encoding="utf-8").splitlines():
            for key in ("VmRSS:", "VmHWM:", "VmPeak:"):
                if line.startswith(key):
                    out[key[:-1]] = int(line.split()[1])
    except OSError:
        pass
    return out


def run_with_rusage(cmd: list[str]) -> dict[str, Any]:
    """Run command capturing stdout/stderr, exact wall ns, wait4 rusage, and 2ms peak %CPU."""
    stop_evt = threading.Event()
    peak_cpu_pct = 0.0

    proc = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, cwd=str(DIR))
    t0 = time.perf_counter_ns()

    def sampler() -> None:
        nonlocal peak_cpu_pct
        prev_ticks = read_proc_stat_ticks(proc.pid)
        prev_t = time.perf_counter_ns()
        while not stop_evt.wait(0.002):
            cur_ticks = read_proc_stat_ticks(proc.pid)
            cur_t = time.perf_counter_ns()
            if prev_ticks is not None and cur_ticks is not None and cur_t > prev_t:
                dt_s = (cur_t - prev_t) / 1e9
                cpu_s = (cur_ticks - prev_ticks) / CLK_TCK
                if dt_s > 0:
                    val = 100.0 * cpu_s / dt_s
                    if val > peak_cpu_pct:
                        peak_cpu_pct = val
            prev_ticks = cur_ticks
            prev_t = cur_t

    thr = threading.Thread(target=sampler, daemon=True)
    thr.start()
    _, status, rusage = os.wait4(proc.pid, 0)
    t1 = time.perf_counter_ns()
    stop_evt.set()
    thr.join(timeout=1.0)

    out_b = proc.stdout.read() if proc.stdout else b""
    err_b = proc.stderr.read() if proc.stderr else b""
    if proc.stdout:
        proc.stdout.close()
    if proc.stderr:
        proc.stderr.close()
    rc = os.waitstatus_to_exitcode(status)
    wall_ms = (t1 - t0) / 1e6
    user_ms = rusage.ru_utime * 1000.0
    sys_ms = rusage.ru_stime * 1000.0
    total_cpu_ms = user_ms + sys_ms
    avg_cpu_pct = (100.0 * total_cpu_ms / wall_ms) if wall_ms > 0 else 0.0
    if peak_cpu_pct == 0.0:
        peak_cpu_pct = avg_cpu_pct
    return {
        "rc": rc,
        "stdout": out_b.decode("utf-8", "replace").strip(),
        "stderr": err_b.decode("utf-8", "replace").strip(),
        "wall_ms": wall_ms,
        "user_ms": user_ms,
        "sys_ms": sys_ms,
        "total_cpu_ms": total_cpu_ms,
        "avg_cpu_pct": avg_cpu_pct,
        "peak_cpu_pct": peak_cpu_pct,
        "max_rss_kb": rusage.ru_maxrss,
        "minflt": rusage.ru_minflt,
        "majflt": rusage.ru_majflt,
    }


def artifact_sizes(path: Path) -> dict[str, Any]:
    raw = path.stat().st_size
    with tempfile.TemporaryDirectory() as td:
        gz_bytes = len(gzip.compress(path.read_bytes(), compresslevel=9))
        stripped = None
        if path.suffix == "":
            cp = Path(td) / path.name
            shutil.copy2(path, cp)
            if subprocess.run(["strip", str(cp)], capture_output=True).returncode == 0:
                stripped = cp.stat().st_size
    return {"raw_bytes": raw, "stripped_bytes": stripped, "gzip9_bytes": gz_bytes}


def bench_cold_startup(samples: int = 15) -> dict[str, Any]:
    out: dict[str, Any] = {}
    for name, base_cmd in VARIANTS:
        res_list = [run_with_rusage([*base_cmd, "--version"]) for _ in range(samples)]
        for r in res_list:
            assert r["rc"] == 0 and r["stdout"] == "spotctl 1.0.0", f"{name} --version failed: {r}"
        walls = [r["wall_ms"] for r in res_list]
        out[name] = {
            "p50_ms": round(pct(walls, 0.50), 3),
            "p95_ms": round(pct(walls, 0.95), 3),
            "p99_ms": round(pct(walls, 0.99), 3),
            "max_rss_kb": max(r["max_rss_kb"] for r in res_list),
            "minflt_p50": round(pct([float(r["minflt"]) for r in res_list], 0.50), 1),
        }
    return out


def bench_session(wl_name: str, samples: int, total_ops: int) -> dict[str, Any]:
    wl = WL_DIR / wl_name
    cat = wl / "catalog.jsonl"
    evs = wl / "events.jsonl"
    cfg = wl / "config.json"

    with tempfile.TemporaryDirectory() as td:
        tdp = Path(td)
        timings: dict[str, list[dict[str, Any]]] = {name: [] for name, _ in VARIANTS}
        state_hashes: dict[str, str] = {}
        state_bytes = 0

        # Untimed warmup run per variant (also validates parity & captures state size)
        for name, base_cmd in VARIANTS:
            st_f = tdp / f"warm_{name}.bench.tmp.json"
            r = run_with_rusage([*base_cmd, "session", "--catalog", str(cat), "--events", str(evs), "--state", str(st_f), "--config", str(cfg), "--seed", "2026"])
            assert r["rc"] == 0, f"{name} {wl_name} failed: {r['stderr']}"
            parsed = json.loads(r["stdout"])
            assert parsed["unshuffle_ok"] is True
            state_hashes[name] = parsed["state_hash"]
            if name == "orig":
                state_bytes = st_f.stat().st_size

        assert len(set(state_hashes.values())) == 1, f"{wl_name} state_hash mismatch: {state_hashes}"

        for s_idx in range(samples):
            order = VARIANTS if s_idx % 2 == 0 else list(reversed(VARIANTS))
            for name, base_cmd in order:
                st_f = tdp / f"s_{name}_{s_idx}.bench.tmp.json"
                r = run_with_rusage([*base_cmd, "session", "--catalog", str(cat), "--events", str(evs), "--state", str(st_f), "--config", str(cfg), "--seed", "2026"])
                assert r["rc"] == 0
                assert json.loads(r["stdout"])["state_hash"] == state_hashes["orig"]
                timings[name].append(r)
                st_f.unlink(missing_ok=True)

        stats: dict[str, Any] = {}
        for name, _ in VARIANTS:
            rs = timings[name]
            walls = [x["wall_ms"] for x in rs]
            p50 = pct(walls, 0.50)
            cpu_p50 = pct([x["total_cpu_ms"] for x in rs], 0.50)
            stats[name] = {
                "p50_ms": round(p50, 3),
                "p95_ms": round(pct(walls, 0.95), 3),
                "p99_ms": round(pct(walls, 0.99), 3),
                "ops_per_sec": round((total_ops / (p50 / 1000.0)) if p50 > 0 else 0.0, 1),
                "user_ms_p50": round(pct([x["user_ms"] for x in rs], 0.50), 3),
                "sys_ms_p50": round(pct([x["sys_ms"] for x in rs], 0.50), 3),
                "total_cpu_ms_p50": round(cpu_p50, 3),
                "cpu_ms_per_1k_ops": round(cpu_p50 / (total_ops / 1000.0), 3),
                "avg_cpu_pct": round(pct([x["avg_cpu_pct"] for x in rs], 0.50), 1),
                "peak_cpu_pct": round(max(x["peak_cpu_pct"] for x in rs), 1),
                "max_rss_kb": max(x["max_rss_kb"] for x in rs),
                "minflt_p50": round(pct([float(x["minflt"]) for x in rs], 0.50), 1),
                "majflt_max": max(x["majflt"] for x in rs),
            }
        return {"workload": wl_name, "total_ops": total_ops, "state_hash": state_hashes["orig"], "hash_parity": True, "state_bytes": state_bytes, "stats": stats}


def bench_serve(wl_name: str, batch_ops: int = 50, samples: int = 15, ops_by_variant: dict[str, int] | None = None) -> dict[str, Any]:
    wl = WL_DIR / wl_name
    with tempfile.TemporaryDirectory() as td:
        st_f = Path(td) / "serve_state.json"
        subprocess.run(
            [str(RUST_ORIG), "session", "--catalog", str(wl / "catalog.jsonl"), "--events", str(wl / "events.jsonl"), "--state", str(st_f), "--config", str(wl / "config.json"), "--seed", "2026"],
            check=True, capture_output=True, text=True,
        )
        procs: dict[str, subprocess.Popen[str]] = {}
        try:
            for name, base_cmd in VARIANTS:
                p = subprocess.Popen(
                    [*base_cmd, "serve", "--state", str(st_f), "--config", str(wl / "config.json")],
                    stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, cwd=str(DIR),
                )
                assert p.stdin and p.stdout
                procs[name] = p
                warm_n = 2 if name in ("python", "ts") else 20
                for i in range(warm_n):
                    p.stdin.write(f"NEXT {(i % 7) + 1}\n")
                p.stdin.write("STATUS\n")
                p.stdin.flush()
                for _ in range(warm_n + 1):
                    assert p.stdout.readline().strip()

            timings: dict[str, list[float]] = {name: [] for name, _ in VARIANTS}
            for s_idx in range(samples):
                order = VARIANTS if s_idx % 2 == 0 else list(reversed(VARIANTS))
                for name, _ in order:
                    p = procs[name]
                    assert p.stdin and p.stdout
                    ops_n = ops_by_variant.get(name, batch_ops) if ops_by_variant else batch_ops
                    t0 = time.perf_counter_ns()
                    for i in range(ops_n):
                        p.stdin.write(f"NEXT {(i % 11) + 1}\n")
                    p.stdin.flush()
                    for _ in range(ops_n):
                        line = p.stdout.readline()
                        assert '"ok":true' in line
                    dt = time.perf_counter_ns() - t0
                    timings[name].append(dt / ops_n / 1000.0)

            rss_info: dict[str, dict[str, int]] = {}
            mem_info: dict[str, dict[str, Any]] = {}
            for name, _ in VARIANTS:
                p = procs[name]
                assert p.stdin and p.stdout
                rss_info[name] = read_proc_status_kb(p.pid)
                p.stdin.write("MEM\n")
                p.stdin.flush()
                mem_info[name] = json.loads(p.stdout.readline().strip())
                p.stdin.write("QUIT\n")
                p.stdin.flush()
                p.stdin.close()
                p.wait(timeout=10)
        finally:
            for p in procs.values():
                if p.poll() is None:
                    p.kill()

        stats = {}
        for name, _ in VARIANTS:
            p50 = pct(timings[name], 0.50)
            stats[name] = {
                "batch_ops": ops_by_variant.get(name, batch_ops) if ops_by_variant else batch_ops,
                "warm_p50_us": round(p50, 3),
                "warm_p95_us": round(pct(timings[name], 0.95), 3),
                "warm_p99_us": round(pct(timings[name], 0.99), 3),
                "warm_ops_per_sec": round(1e6 / p50, 1) if p50 > 0 else 0.0,
                "steady_rss_kb": rss_info[name].get("VmRSS", 0),
                "vm_hwm_kb": rss_info[name].get("VmHWM", 0),
                "mem_cmd": mem_info[name],
            }
        return {"workload": wl_name, "samples": samples, "stats": stats}


def runtime_footprint() -> dict[str, Any]:
    node_bin = shutil.which("node")
    py_bin = shutil.which("python3")
    return {
        "spotctl_orig": artifact_sizes(RUST_ORIG),
        "spotctl_rust_parity": artifact_sizes(RUST_PARITY),
        "spotctl_blood": artifact_sizes(BLOOD_BIN),
        "spotctl_ts": artifact_sizes(TS_SCRIPT),
        "spotctl_py": artifact_sizes(PY_SCRIPT),
        "node_runtime_bin_bytes": Path(node_bin).stat().st_size if node_bin else 0,
        "python_runtime_bin_bytes": Path(py_bin).stat().st_size if py_bin else 0,
    }


def main() -> None:
    cold = bench_cold_startup(samples=15)
    small = bench_session("small", samples=9, total_ops=600)
    med = bench_session("medium", samples=7, total_ops=6_000)
    large = bench_session("large", samples=3, total_ops=60_000)

    ratio_10x = {
        name: round(large["stats"][name]["p50_ms"] / max(med["stats"][name]["p50_ms"], 1e-6), 2)
        for name, _ in VARIANTS
    }

    serve_med = bench_serve("medium", batch_ops=50, samples=15, ops_by_variant={"ts": 10, "python": 5})
    serve_large = bench_serve("large", batch_ops=15, samples=15, ops_by_variant={"ts": 2, "python": 1})
    bytes_per_track = {
        name: round((serve_large["stats"][name]["steady_rss_kb"] - serve_med["stats"][name]["steady_rss_kb"]) * 1024.0 / 18_000.0, 1)
        for name, _ in VARIANTS
    }

    out = {
        "example": "spotify-cli-app",
        "d1_cold_startup": cold,
        "d1_d3_d4_session": {
            "small_200_400": small,
            "medium_2k_4k": med,
            "large_20k_40k": large,
            "ratio_10x_large_over_med": ratio_10x,
        },
        "d2_d4_serve": {
            "medium_2k": serve_med,
            "large_20k": serve_large,
            "marginal_bytes_per_track": bytes_per_track,
        },
        "d5_footprint": runtime_footprint(),
    }
    print(json.dumps(out, indent=2))


if __name__ == "__main__":
    main()
