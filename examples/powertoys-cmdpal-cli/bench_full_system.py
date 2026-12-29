"""Full-system 5-dimensional benchmark harness for `examples/powertoys-cmdpal-cli` (`cmdpal`).

Measures all 6 CLI binaries (Original C# .NET 10, Rust default, Rust parity, Blood, TS, Python)
across Small (250/100), Medium (2.5k/500), Large-Ops-10x (2.5k/5k), and Large-Cat-10x (25k/500):
- D1: Cold `--version` startup + end-to-end `batch` wall latency (p50/p95/p99), ops/sec, 10x linearity.
- D2: Warm persistent `serve` daemon throughput & latency (15 ABBA-interleaved samples).
- D3: CPU efficiency via `os.wait4(pid, 0)` + 2ms `/proc/<pid>/stat` peak %CPU sampler.
- D4: Memory & page faults (`ru_maxrss`, `VmRSS`, `VmHWM`, `ru_minflt`, `ru_majflt`,
      marginal `bytes_per_command`, and Blood `std.perf.heap_*` / `buffer_copies` via `STATS`).
- D5: Binary, disk (`index.json` B/cmd), stripped & gzip-9 sizes + honest host runtime footprint
      (including `.NET 10` shared runtime size alongside apphost+.dll).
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

CS_DLL = DIR / "csharp_orig" / "bin" / "Release" / "net10.0" / "CmdPalCliOrig.dll"
CS_APP = DIR / "csharp_orig" / "bin" / "Release" / "net10.0" / "CmdPalCliOrig"
RUST_BIN = DIR / "rust_cli" / "target" / "release" / "cmdpal-rust"
RUST_PARITY = DIR / "rust_cli" / "target" / "release" / "cmdpal-rust-parity"
BLOOD_BIN = DIR / "blood_cli" / "cmdpal-blood"
TS_SCRIPT = DIR / "cmdpal.ts"
PY_SCRIPT = DIR / "cmdpal.py"

VARIANTS: list[tuple[str, list[str]]] = [
    ("csharp_orig", ["dotnet", str(CS_DLL)]),
    ("rust", [str(RUST_BIN)]),
    ("rust_parity", [str(RUST_PARITY)]),
    ("blood", [str(BLOOD_BIN)]),
    ("ts", ["node", "--experimental-strip-types", str(TS_SCRIPT)]),
    ("python", ["python3", str(PY_SCRIPT)]),
]

CLK_TCK = os.sysconf("SC_CLK_TCK")
QUERIES = [
    "pwsh", "fsm", "env", "disp", "win up", "kb mgr", "git b", "fz ed",
    "term", "regedit", "task m", "ocr", "wifi", "dock", "wsl", "cargo",
]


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
        "rc": rc, "stdout": out_b.decode("utf-8", "replace").strip(), "stderr": err_b.decode("utf-8", "replace").strip(),
        "wall_ms": wall_ms, "user_ms": user_ms, "sys_ms": sys_ms, "total_cpu_ms": total_cpu_ms,
        "avg_cpu_pct": avg_cpu_pct, "peak_cpu_pct": peak_cpu_pct,
        "max_rss_kb": rusage.ru_maxrss, "minflt": rusage.ru_minflt, "majflt": rusage.ru_majflt,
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
        rs = [run_with_rusage([*base_cmd, "--version"]) for _ in range(samples)]
        for r in rs:
            assert r["rc"] == 0 and r["stdout"] == "cmdpal 1.0.0", f"{name} --version failed: {r}"
        walls = [r["wall_ms"] for r in rs]
        out[name] = {
            "p50_ms": round(pct(walls, 0.50), 3),
            "p95_ms": round(pct(walls, 0.95), 3),
            "p99_ms": round(pct(walls, 0.99), 3),
            "max_rss_kb": max(r["max_rss_kb"] for r in rs),
            "minflt_p50": round(pct([float(r["minflt"]) for r in rs], 0.50), 1),
        }
    return out


def bench_batch(wl_name: str, samples: int, total_ops: int, py_samples: int | None = None) -> dict[str, Any]:
    wl = WL_DIR / wl_name
    cat, ops, cfg = wl / "commands.jsonl", wl / "ops.jsonl", wl / "config.json"
    with tempfile.TemporaryDirectory() as td:
        tdp = Path(td)
        hashes: dict[str, tuple[str, str]] = {}
        index_bytes = 0
        timings: dict[str, list[dict[str, Any]]] = {name: [] for name, _ in VARIANTS}
        for name, base_cmd in VARIANTS:
            idx_f, st_f = tdp / f"w_i_{name}.bench.tmp.json", tdp / f"w_h_{name}.bench.tmp.json"
            r = run_with_rusage([*base_cmd, "batch", "--catalog", str(cat), "--ops", str(ops), "--index", str(idx_f), "--state", str(st_f), "--config", str(cfg)])
            assert r["rc"] == 0, f"{name} {wl_name} failed: {r['stderr']}"
            p = json.loads(r["stdout"])
            hashes[name] = (p["result_hash"], p["state_hash"])
            if name == "csharp_orig":
                index_bytes = idx_f.stat().st_size
            # When py_samples == 1, reuse the single verified Python run rather than paying 2x ~170s.
            if name == "python" and py_samples == 1:
                timings["python"].append(r)
            idx_f.unlink(missing_ok=True)
            st_f.unlink(missing_ok=True)
        assert len(set(hashes.values())) == 1, f"{wl_name} hash mismatch: {hashes}"

        for s_idx in range(samples):
            order = VARIANTS if s_idx % 2 == 0 else list(reversed(VARIANTS))
            for name, base_cmd in order:
                if name == "python" and py_samples is not None and len(timings["python"]) >= py_samples:
                    continue
                idx_f, st_f = tdp / f"i_{name}_{s_idx}.bench.tmp.json", tdp / f"h_{name}_{s_idx}.bench.tmp.json"
                r = run_with_rusage([*base_cmd, "batch", "--catalog", str(cat), "--ops", str(ops), "--index", str(idx_f), "--state", str(st_f), "--config", str(cfg)])
                assert r["rc"] == 0
                p = json.loads(r["stdout"])
                assert (p["result_hash"], p["state_hash"]) == hashes["csharp_orig"]
                timings[name].append(r)
                idx_f.unlink(missing_ok=True)
                st_f.unlink(missing_ok=True)

        stats: dict[str, Any] = {}
        for name, _ in VARIANTS:
            rs = timings[name]
            p50 = pct([x["wall_ms"] for x in rs], 0.50)
            cpu_p50 = pct([x["total_cpu_ms"] for x in rs], 0.50)
            stats[name] = {
                "samples": len(rs),
                "p50_ms": round(p50, 3),
                "p95_ms": round(pct([x["wall_ms"] for x in rs], 0.95), 3),
                "p99_ms": round(pct([x["wall_ms"] for x in rs], 0.99), 3),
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
        return {"workload": wl_name, "total_ops": total_ops, "result_hash": hashes["csharp_orig"][0], "state_hash": hashes["csharp_orig"][1], "hash_parity": True, "index_bytes": index_bytes, "stats": stats}


def bench_serve(wl_name: str, batch_ops: int = 32, samples: int = 15, py_batch_ops: int | None = None) -> dict[str, Any]:
    wl = WL_DIR / wl_name
    active = VARIANTS
    with tempfile.TemporaryDirectory() as td:
        idx_f = Path(td) / "serve_idx.json"
        subprocess.run(
            ["dotnet", str(CS_DLL), "index", "--catalog", str(wl / "commands.jsonl"), "--index", str(idx_f), "--config", str(wl / "config.json")],
            check=True, capture_output=True, text=True,
        )
        procs: dict[str, subprocess.Popen[str]] = {}
        try:
            for name, base_cmd in active:
                p = subprocess.Popen(
                    [*base_cmd, "serve", "--index", str(idx_f), "--config", str(wl / "config.json")],
                    stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, cwd=str(DIR),
                )
                assert p.stdin and p.stdout
                procs[name] = p
                warm_n = 4 if name == "python" else 32
                for i in range(warm_n):
                    p.stdin.write(f"SEARCH {QUERIES[i % len(QUERIES)]}\n")
                p.stdin.flush()
                for _ in range(warm_n):
                    assert p.stdout.readline().strip()

            timings: dict[str, list[float]] = {name: [] for name, _ in active}
            for s_idx in range(samples):
                order = active if s_idx % 2 == 0 else list(reversed(active))
                for name, _ in order:
                    p = procs[name]
                    assert p.stdin and p.stdout
                    ops_n = py_batch_ops if (name == "python" and py_batch_ops is not None) else batch_ops
                    t0 = time.perf_counter_ns()
                    for i in range(ops_n):
                        p.stdin.write(f"SEARCH {QUERIES[i % len(QUERIES)]}\n")
                    p.stdin.flush()
                    for _ in range(ops_n):
                        line = p.stdout.readline()
                        assert '"cmd":"search"' in line
                    dt = time.perf_counter_ns() - t0
                    timings[name].append(dt / ops_n / 1000.0)

            rss_info: dict[str, dict[str, int]] = {}
            stats_cmd: dict[str, dict[str, Any]] = {}
            for name, _ in active:
                p = procs[name]
                assert p.stdin and p.stdout
                rss_info[name] = read_proc_status_kb(p.pid)
                p.stdin.write("STATS\n")
                p.stdin.flush()
                stats_cmd[name] = json.loads(p.stdout.readline().strip())
                p.stdin.write("QUIT\n")
                p.stdin.flush()
                p.stdin.close()
                p.wait(timeout=10)
        finally:
            for p in procs.values():
                if p.poll() is None:
                    p.kill()

        stats = {}
        for name, _ in active:
            p50 = pct(timings[name], 0.50)
            stats[name] = {
                "warm_p50_us": round(p50, 3),
                "warm_p95_us": round(pct(timings[name], 0.95), 3),
                "warm_p99_us": round(pct(timings[name], 0.99), 3),
                "warm_ops_per_sec": round(1e6 / p50, 1) if p50 > 0 else 0.0,
                "steady_rss_kb": rss_info[name].get("VmRSS", 0),
                "vm_hwm_kb": rss_info[name].get("VmHWM", 0),
                "stats_cmd": stats_cmd[name],
            }
        return {"workload": wl_name, "batch_ops": batch_ops, "py_batch_ops": py_batch_ops or batch_ops, "samples": samples, "stats": stats}


def dir_size_bytes(p: Path) -> int:
    if not p.exists():
        return 0
    return sum(f.stat().st_size for f in p.rglob("*") if f.is_file())


def runtime_footprint() -> dict[str, Any]:
    node_bin = shutil.which("node")
    py_bin = shutil.which("python3")
    dotnet_shared = next(Path("/usr/lib/dotnet/shared/Microsoft.NETCore.App").glob("10.0.*"), Path("/none"))
    return {
        "csharp_dll": artifact_sizes(CS_DLL),
        "csharp_apphost": artifact_sizes(CS_APP) if CS_APP.exists() else {},
        "dotnet10_shared_runtime_bytes": dir_size_bytes(dotnet_shared),
        "cmdpal_rust": artifact_sizes(RUST_BIN),
        "cmdpal_rust_parity": artifact_sizes(RUST_PARITY),
        "cmdpal_blood": artifact_sizes(BLOOD_BIN),
        "cmdpal_ts": artifact_sizes(TS_SCRIPT),
        "cmdpal_py": artifact_sizes(PY_SCRIPT),
        "node_runtime_bin_bytes": Path(node_bin).stat().st_size if node_bin else 0,
        "python_runtime_bin_bytes": Path(py_bin).stat().st_size if py_bin else 0,
    }


def main() -> None:
    import sys
    part = "all"
    if len(sys.argv) >= 3 and sys.argv[1] == "--part":
        part = sys.argv[2]

    if part in ("all", "a"):
        cold = bench_cold_startup(samples=15)
        small = bench_batch("small", samples=9, total_ops=100)
        med = bench_batch("medium", samples=7, total_ops=500, py_samples=3)
        serve_med = bench_serve("medium", batch_ops=32, samples=15, py_batch_ops=8)
        serve_large = bench_serve("large_cat", batch_ops=16, samples=15, py_batch_ops=2)
        bytes_per_cmd = {
            name: round((serve_large["stats"][name]["steady_rss_kb"] - serve_med["stats"][name]["steady_rss_kb"]) * 1024.0 / 22_500.0, 1)
            for name, _ in VARIANTS
        }
        part_a = {
            "d1_cold_startup": cold,
            "small_250_100": small,
            "medium_2500_500": med,
            "d2_d4_serve": {
                "medium_2500": serve_med,
                "large_cat_25000": serve_large,
                "marginal_bytes_per_cmd": bytes_per_cmd,
            },
            "d5_footprint": runtime_footprint(),
        }
        if part == "a":
            print(json.dumps(part_a, indent=2))
            return
    if part == "b":
        print(json.dumps(bench_batch("large_ops", samples=3, total_ops=5_000, py_samples=1), indent=2))
        return
    if part == "c":
        print(json.dumps(bench_batch("large_cat", samples=3, total_ops=500, py_samples=1), indent=2))
        return

    large_ops = bench_batch("large_ops", samples=3, total_ops=5_000, py_samples=1)
    large_cat = bench_batch("large_cat", samples=3, total_ops=500, py_samples=1)
    med = part_a["medium_2500_500"]
    ratio_ops_10x = {
        name: round(large_ops["stats"][name]["p50_ms"] / max(med["stats"][name]["p50_ms"], 1e-6), 2)
        for name, _ in VARIANTS
    }
    ratio_cat_10x = {
        name: round(large_cat["stats"][name]["p50_ms"] / max(med["stats"][name]["p50_ms"], 1e-6), 2)
        for name, _ in VARIANTS
    }
    out = {
        "example": "powertoys-cmdpal-cli",
        "d1_cold_startup": part_a["d1_cold_startup"],
        "d1_d3_d4_batch": {
            "small_250_100": part_a["small_250_100"],
            "medium_2500_500": med,
            "large_ops_2500_5000": large_ops,
            "large_cat_25000_500": large_cat,
            "ratio_ops_10x": ratio_ops_10x,
            "ratio_cat_10x": ratio_cat_10x,
        },
        "d2_d4_serve": part_a["d2_d4_serve"],
        "d5_footprint": part_a["d5_footprint"],
    }
    print(json.dumps(out, indent=2))


if __name__ == "__main__":
    main()
