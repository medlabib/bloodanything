"""D1-D5 TCP loopback benchmark comparing real C darkhttpd, Blood 0.0.28, Rust (default & parity), Node v22, and Python 3.12."""
from __future__ import annotations

import concurrent.futures
import gzip
import hashlib
import http.client
import json
import os
from pathlib import Path
import shutil
import socket
import statistics
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parent
WWW = ROOT / "www"
CLK_TCK = os.sysconf("SC_CLK_TCK")


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def wait_http(port: int, timeout: float = 5.0) -> bytes:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            conn = http.client.HTTPConnection("127.0.0.1", port, timeout=1.0)
            conn.request("GET", "/index.html", headers={"Connection": "close"})
            resp = conn.getresponse()
            body = resp.read()
            conn.close()
            if resp.status == 200:
                return body
        except OSError:
            time.sleep(0.002)
    raise RuntimeError(f"server on port {port} did not become ready")


def proc_stat(pid: int) -> dict[str, int]:
    raw = Path(f"/proc/{pid}/stat").read_text()
    after = raw[raw.rfind(")") + 2 :].split()
    return {
        "minflt": int(after[7]),
        "majflt": int(after[9]),
        "utime": int(after[11]),
        "stime": int(after[12]),
    }


def proc_rss_kb(pid: int) -> tuple[int, int]:
    vm_rss = 0
    vm_hwm = 0
    for line in Path(f"/proc/{pid}/status").read_text().splitlines():
        if line.startswith("VmRSS:"):
            vm_rss = int(line.split()[1])
        elif line.startswith("VmHWM:"):
            vm_hwm = int(line.split()[1])
    return vm_rss, vm_hwm


def pct(vals: list[float], p: float) -> float:
    s = sorted(vals)
    idx = min(len(s) - 1, max(0, int(round((p / 100.0) * (len(s) - 1)))))
    return s[idx]


def bench_cold_start(cmd_prefix: list[str], samples: int = 12) -> dict[str, float]:
    times: list[float] = []
    for _ in range(samples):
        port = free_port()
        t0 = time.perf_counter_ns()
        proc = subprocess.Popen(cmd_prefix + [str(port)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            wait_http(port)
            t1 = time.perf_counter_ns()
            times.append((t1 - t0) / 1e6)
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=3)
    return {
        "p50_ms": round(statistics.median(times), 3),
        "p95_ms": round(pct(times, 95), 3),
    }


def bench_keepalive_latency(port: int, path: str, headers: dict[str, str], count: int, expected_sha: str) -> dict[str, float]:
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=5.0)
    # Warmup
    for _ in range(15):
        conn.request("GET", path, headers=headers)
        r = conn.getresponse()
        b = r.read()
        assert r.status in (200, 206)
        assert hashlib.sha256(b).hexdigest() == expected_sha
    lats: list[float] = []
    t_start = time.perf_counter_ns()
    for _ in range(count):
        t0 = time.perf_counter_ns()
        conn.request("GET", path, headers=headers)
        r = conn.getresponse()
        b = r.read()
        t1 = time.perf_counter_ns()
        assert r.status in (200, 206) and len(b) > 0
        lats.append((t1 - t0) / 1e3)
    elapsed_s = (time.perf_counter_ns() - t_start) / 1e9
    conn.close()
    return {
        "p50_us": round(statistics.median(lats), 1),
        "p95_us": round(pct(lats, 95), 1),
        "p99_us": round(pct(lats, 99), 1),
        "rps": round(count / elapsed_s, 1),
    }


def bench_concurrent(pid: int, port: int, path: str, concurrency: int, per_client: int, expected_len: int) -> dict[str, float]:
    def worker() -> int:
        c = http.client.HTTPConnection("127.0.0.1", port, timeout=10.0)
        ok = 0
        for _ in range(per_client):
            c.request("GET", path)
            r = c.getresponse()
            b = r.read()
            if r.status == 200 and len(b) == expected_len:
                ok += 1
        c.close()
        return ok

    # Warmup
    with concurrent.futures.ThreadPoolExecutor(max_workers=concurrency) as ex:
        list(ex.map(lambda _: worker_warm(port, path), range(concurrency)))

    s0 = proc_stat(pid)
    t0 = time.perf_counter_ns()
    with concurrent.futures.ThreadPoolExecutor(max_workers=concurrency) as ex:
        counts = list(ex.map(lambda _: worker(), range(concurrency)))
    wall_s = (time.perf_counter_ns() - t0) / 1e9
    s1 = proc_stat(pid)
    rss_kb, hwm_kb = proc_rss_kb(pid)

    total = sum(counts)
    assert total == concurrency * per_client, f"only {total} ok"
    user_ms = (s1["utime"] - s0["utime"]) * 1000.0 / CLK_TCK
    sys_ms = (s1["stime"] - s0["stime"]) * 1000.0 / CLK_TCK
    cpu_ms = user_ms + sys_ms
    return {
        "total_reqs": total,
        "wall_s": round(wall_s, 3),
        "rps": round(total / wall_s, 1),
        "user_ms": round(user_ms, 1),
        "sys_ms": round(sys_ms, 1),
        "cpu_ms": round(cpu_ms, 1),
        "cpu_ms_per_1k": round(cpu_ms * 1000.0 / total, 2),
        "avg_cpu_pct": round((cpu_ms / 1000.0) / wall_s * 100.0, 1),
        "rss_kb": rss_kb,
        "hwm_kb": hwm_kb,
        "minflt": s1["minflt"] - s0["minflt"],
        "majflt": s1["majflt"] - s0["majflt"],
    }


def worker_warm(port: int, path: str) -> None:
    c = http.client.HTTPConnection("127.0.0.1", port, timeout=5.0)
    for _ in range(5):
        c.request("GET", path)
        r = c.getresponse()
        r.read()
    c.close()


def bin_footprint(path: Path | None) -> dict[str, int | None]:
    if path is None or not path.exists():
        return {"raw": None, "stripped": None, "gzip": None}
    raw = path.stat().st_size
    with tempfile.TemporaryDirectory() as td:
        cp = Path(td) / path.name
        shutil.copy2(path, cp)
        stripped = raw
        if shutil.which("strip") and path.suffix == "":
            subprocess.run(["strip", str(cp)], check=False, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            stripped = cp.stat().st_size
        gz = len(gzip.compress(cp.read_bytes(), compresslevel=9))
    return {"raw": raw, "stripped": stripped, "gzip": gz}


def main() -> None:
    index_b = (WWW / "index.html").read_bytes()
    med_b = (WWW / "medium.bin").read_bytes()
    large_b = (WWW / "large.bin").read_bytes()
    sha_index = hashlib.sha256(index_b).hexdigest()
    sha_med = hashlib.sha256(med_b).hexdigest()
    sha_rng = hashlib.sha256(large_b[4096:8192]).hexdigest()

    servers = [
        ("c", [str(ROOT / "c_orig" / "darkhttpd-c"), str(WWW), "--addr", "127.0.0.1", "--log", "/dev/null", "--port"], ROOT / "c_orig" / "darkhttpd-c"),
        ("blood", [str(ROOT / "blood_server" / "darkhttpd-blood"), str(WWW), "--port"], ROOT / "blood_server" / "darkhttpd-blood"),
        ("rust_default", [str(ROOT / "rust_server" / "darkhttpd-rust-default"), str(WWW), "--port"], ROOT / "rust_server" / "darkhttpd-rust-default"),
        ("rust_parity", [str(ROOT / "rust_server" / "darkhttpd-rust-parity"), str(WWW), "--port"], ROOT / "rust_server" / "darkhttpd-rust-parity"),
        ("node", ["node", str(ROOT / "darkhttpd_node.mjs"), str(WWW), "--port"], ROOT / "darkhttpd_node.mjs"),
        ("python", [sys.executable, str(ROOT / "darkhttpd_py.py"), str(WWW), "--port"], ROOT / "darkhttpd_py.py"),
    ]

    results: dict[str, dict] = {}
    for name, prefix, artifact in servers:
        print(f"=== Benchmarking {name} ===", flush=True)
        cold = bench_cold_start(prefix, samples=12)
        port = free_port()
        proc = subprocess.Popen(prefix + [str(port)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            wait_http(port)
            ka_n = 400 if name != "python" else 150
            c_per = 300 if name != "python" else 60
            cm_per = 150 if name != "python" else 40

            lat_1k = bench_keepalive_latency(port, "/index.html", {}, ka_n, sha_index)
            lat_64k = bench_keepalive_latency(port, "/medium.bin", {}, ka_n, sha_med)
            lat_rng = bench_keepalive_latency(port, "/large.bin", {"Range": "bytes=4096-8191"}, ka_n, sha_rng)
            conc_1k = bench_concurrent(proc.pid, port, "/index.html", 16, c_per, len(index_b))
            conc_64k = bench_concurrent(proc.pid, port, "/medium.bin", 16, cm_per, len(med_b))
        finally:
            proc.terminate()
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=3)

        fp = bin_footprint(artifact)
        results[name] = {
            "cold_first_200": cold,
            "lat_1k": lat_1k,
            "lat_64k": lat_64k,
            "lat_range_4k": lat_rng,
            "conc16_1k": conc_1k,
            "conc16_64k": conc_64k,
            "footprint": fp,
        }
        print(json.dumps({name: results[name]}), flush=True)

    out = ROOT / "bench_results.json"
    out.write_text(json.dumps(results, indent=2) + "\n", encoding="utf-8")
    print(f"Saved {out}")


if __name__ == "__main__":
    main()
