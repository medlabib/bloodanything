# `darkhttpd` HTTP/1.1 Web Server Port (`darkhttpd-blood`)

Port of [`emikulic/darkhttpd`](https://github.com/emikulic/darkhttpd) (`darkhttpd/1.17.from.git` @ `71dd1e983d6b18b0d4cd6f80d07b7bb1e24c5df1`, ISC License; see [`UPSTREAM.md`](UPSTREAM.md) and [`LICENSE.darkhttpd`](LICENSE.darkhttpd)) to Blood `0.0.28`, tested and benchmarked over real TCP loopback alongside the unmodified C binary, Rust (default & ISA/overflow parity), Node.js v22, and Python 3.12.

## What is included

- **`c_orig/darkhttpd.c`**: unmodified 3,252-line upstream C server (`gcc -O2`, `poll()` + `TCP_NODELAY` + `sendfile()`).
- **`blood_server/darkhttpd.blood`**: standalone Blood `0.0.28` HTTP/1.1 server using `std.os.tcp_listen`, `std.os.accept`, `std.os.set_option(TCP_NODELAY)`, `std.os.sendfile` (zero-copy file bodies), `std.os.Fd.fstat`, and a fixed 32-worker `std.sync.Channel<std.os.Fd>` + `std.tasks.PoolTasks` pool.
- **`rust_server/`**: zero-dependency pure-Rust HTTP/1.1 static server built in both default `--release` and parity (`-C target-cpu=x86-64-v3 -C overflow-checks=yes`) modes.
- **`darkhttpd_node.mjs`** & **`darkhttpd_py.py`**: Node v22 (`node:http`) and Python 3.12 (`ThreadingHTTPServer`) parity servers.
- **`darkhttpd_core.py`** + **`blood/darkhttpd_core_py_handle_http_request/`**: pure HTTP/1.1 request parser, `urldecode`, traversal sanitizer, `Range` parser, and 48-entry MIME lookup verified through `blood-anything`.

All 6 servers pass identical checks for `GET`/`HEAD`, `index.html`, percent-decoding (`%20`), 48 MIME groups, `Range: bytes=...` (`206` closed/open/suffix and `416`), `404`, `Connection: keep-alive`/`close`, path-traversal rejection (`/../../etc/passwd`, `/%2e%2e/%2e%2e/etc/passwd`), and SHA-256 integrity on `256 KiB` `large.bin`.

## Verification & Reproduction

```sh
export PATH="$HOME/.blood/bin:$PATH"

# Build reference C darkhttpd and Rust (default + parity)
gcc -O2 -Wall -o c_orig/darkhttpd-c c_orig/darkhttpd.c
cargo build --release --manifest-path rust_server/Cargo.toml
cp rust_server/target/release/darkhttpd-rust rust_server/darkhttpd-rust-default
RUSTFLAGS="-C target-cpu=x86-64-v3 -C overflow-checks=yes" cargo build --release --manifest-path rust_server/Cargo.toml
cp rust_server/target/release/darkhttpd-rust rust_server/darkhttpd-rust-parity

# Build standalone Blood 0.0.28 server ELF
(cd blood_server && blood check && blood test && blood build --release --opt=3 --lto=thin -o=darkhttpd-blood)

# Generate deterministic wwwroot (index.html, small.txt, 64 KiB medium.bin, 256 KiB large.bin, etc.)
python3 gen_www.py

# Run 6-server E2E HTTP/1.1 parity suite
pytest -q test_darkhttpd.py

# blood-anything 5-stage gate, differential fuzzing, and core unit benchmark
../../target/release/blood-anything gate . darkhttpd_core_py_handle_http_request --release
../../target/release/blood-anything fuzz . darkhttpd_core_py_handle_http_request --iterations 200 --shrink --json
../../target/release/blood-anything bench . darkhttpd_core_py_handle_http_request --iters 100 --samples 12 --json

# Full D1-D5 TCP loopback benchmark (writes bench_results.json)
python3 bench_full_system.py
```

### Core unit (`darkhttpd_core_py_handle_http_request`) results

- `pytest -q test_darkhttpd.py`: **`7 passed in 1.14s`** (all 6 live TCP servers + core test)
- `blood_server`: `blood check` OK, `blood test` **`3/3 passed`**
- `blood-anything gate --release`: **PASS** (`12/12` recorded cases matched on native Blood `0.0.28`)
- `blood-anything fuzz --iterations 200 --shrink`: **`0` divergences**
- `blood-anything bench --iters 100 --samples 12`: Python p50 `22.0 µs` vs Blood p50 **`4.0 µs`** (**`5.50×` faster**, `linearity_ok = true`, `legacy_ratio_10x = 10.80`, `blood_ratio_10x = 12.30`)

## Full-System TCP Benchmarks (D1–D5)

Measured on Linux `x86_64` (4 vCPU, Blood `0.0.28 #de7e0ab5`, Rust `1.100.0`, GCC `darkhttpd -O2`, Node `v22`, Python `3.12`). Every response body was SHA-256 verified against the fixture files.

### D1 — Cold Start to First `200 OK` (`n=12`)

| Server | p50 | p95 |
| --- | ---: | ---: |
| `darkhttpd-c` (`gcc -O2`) | **`3.716 ms`** | `5.016 ms` |
| `darkhttpd-rust-parity` | `3.772 ms` | **`4.058 ms`** |
| `darkhttpd-rust-default` | `3.774 ms` | `4.290 ms` |
| `darkhttpd-blood` (32-worker pool) | `5.814 ms` | `7.060 ms` |
| `darkhttpd_py.py` (Python 3.12) | `98.724 ms` | `107.168 ms` |
| `darkhttpd_node.mjs` (Node v22) | `130.153 ms` | `146.640 ms` |

### D2 — Single-Connection Keep-Alive Latency (`n=400`; Python `n=150`)

| Server | `1 KB` `index.html` p50 (p95 / p99) | `1 KB` req/s | `64 KiB` `medium.bin` p50 | `4 KiB` `Range` `206` p50 |
| --- | ---: | ---: | ---: | ---: |
| `darkhttpd-blood` | **`186.9 µs`** (`289.1` / `361.0`) | **`4,856.2`** | `201.9 µs` (`4,513.9` req/s) | `217.7 µs` (`4,018.9` req/s) |
| `darkhttpd-rust-parity` | `188.9 µs` (`349.0` / `553.0`) | `4,486.6` | `207.0 µs` (`4,315.6` req/s) | `205.7 µs` (`4,368.2` req/s) |
| `darkhttpd-rust-default` | `191.5 µs` (`370.7` / `1,551.5`) | `3,899.7` | **`196.6 µs`** (**`4,662.5`** req/s) | **`197.5 µs`** (**`4,707.4`** req/s) |
| `darkhttpd-c` | `239.7 µs` (`339.7` / `437.6`) | `3,795.5` | `264.2 µs` (`3,565.3` req/s) | `255.5 µs` (`3,435.0` req/s) |
| `darkhttpd_node.mjs` | `709.0 µs` (`1,581.1` / `3,751.4`) | `1,165.5` | `838.9 µs` (`964.2` req/s) | `651.2 µs` (`1,370.5` req/s) |
| `darkhttpd_py.py`* | `44,008.1 µs` (`47,695.0` / `47,977.1`) | `22.6` | `746.1 µs` (`1,390.1` req/s) | `43,996.4 µs` (`22.6` req/s) |

### D3 / D4 — Concurrent `c=16` Keep-Alive Throughput, CPU & RSS

| Workload | Server | Total reqs | req/s | Server CPU (user / sys / total) | CPU ms / 1k reqs | Avg `%CPU` | `VmRSS` | `minflt` |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **`1 KB` `index.html`** | `darkhttpd-blood` | `4,800` | `2,747.1` | `60 / 270 /` **`330 ms`** | **`68.75`** | `18.9%` | `2,784 KB` | `103` |
| | `darkhttpd-rust-default` | `4,800` | **`2,777.5`** | `100 / 260 / 360 ms` | `75.00` | `20.8%` | `1,832 KB` | `253` |
| | `darkhttpd-rust-parity` | `4,800` | `2,620.2` | `120 / 260 / 380 ms` | `79.17` | `20.7%` | `1,836 KB` | `243` |
| | `darkhttpd-c` | `4,800` | `2,536.0` | `110 / 310 / 420 ms` | `87.50` | `22.2%` | **`1,012 KB`** | **`0`** |
| | `darkhttpd_node.mjs` | `4,800` | `2,286.5` | `1,300 / 980 / 2,280 ms` | `475.00` | `108.6%` | `61,792 KB` | `8,932` |
| | `darkhttpd_py.py` | `960` | `263.2` | `400 / 260 / 660 ms` | `687.50` | `18.1%` | `17,228 KB` | `79` |
| **`64 KiB` `medium.bin`** | `darkhttpd-blood` | `2,400` | **`2,072.5`** | `70 / 120 /` **`190 ms`** | **`79.17`** | `16.4%` | `2,808 KB` | **`0`** |
| | `darkhttpd-rust-parity` | `2,400` | `2,041.5` | `40 / 200 / 240 ms` | `100.00` | `20.4%` | `1,836 KB` | `192` |
| | `darkhttpd-rust-default` | `2,400` | `1,973.6` | `40 / 200 / 240 ms` | `100.00` | `19.7%` | `1,832 KB` | `192` |
| | `darkhttpd-c` | `2,400` | `1,978.8` | `60 / 150 / 210 ms` | `87.50` | `17.3%` | **`1,012 KB`** | **`0`** |
| | `darkhttpd_node.mjs` | `2,400` | `1,559.7` | `500 / 750 / 1,250 ms` | `520.83` | `81.2%` | `73,388 KB` | `3,245` |
| | `darkhttpd_py.py` | `640` | `1,255.1` | `160 / 450 / 610 ms` | `953.12` | `119.6%` | `18,108 KB` | `353` |

`majflt = 0` on all runs.

### D5 — Binary & Source Footprint

| Artifact | Raw Bytes | Stripped Bytes | `gzip -9` Bytes | Runtime Needed |
| --- | ---: | ---: | ---: | --- |
| **`darkhttpd-c`** | **`64,688 B`** | **`55,584 B`** | **`22,992 B`** | `libc` only |
| `darkhttpd-rust-default` | `499,040 B` | `387,248 B` | `191,358 B` | `libc` only |
| `darkhttpd-rust-parity` | `502,328 B` | `389,656 B` | `192,347 B` | `libc` only |
| `darkhttpd-blood` | `588,192 B` | `588,192 B` | `280,747 B` | `libc` only |
| `darkhttpd_node.mjs` | `5,771 B` | — | `1,901 B` | Node.js v22 runtime |
| `darkhttpd_py.py` | `4,760 B` | — | `1,469 B` | CPython 3.12 runtime |

## Honest Caveats

- **Python's `44 ms` small-response latency:** Python's `BaseHTTPRequestHandler` leaves `disable_nagle_algorithm = False` by default, sending response headers and body separately and hitting Linux's ~`40 ms` delayed-ACK timer on payloads smaller than one MSS (`1 KB` and `4 KiB` Range). That vanishes on `64 KiB` (`746.1 µs`).
- **Why Blood is slightly ahead of C `darkhttpd` on latency/CPU:** Both use `TCP_NODELAY` and `sendfile()`. However, C `darkhttpd` runs a single-threaded `poll()` loop and formats access logs to `/dev/null` per request, plus checks extra HTTP features (directory listing, `If-Modified-Since`, forwarding, MIME sorting). The Blood server skips access logging and dispatches directly into a warm 32-worker `PoolTasks` pool — which also explains Blood's higher RSS (`2.78 MB` vs `1.01 MB`) and slower cold start (`5.81 ms` vs `3.72 ms`).
- **Why Rust used more `sys` CPU on `64 KiB`:** `rust_server/src/main.rs` copies file bodies through a userspace `read()`/`write()` loop (`200 ms` `sys`), whereas Blood (`120 ms` `sys`) and C (`150 ms` `sys`) use zero-copy kernel `sendfile()`.
- **Client ceiling on `c=16`:** The Python `ThreadPoolExecutor` client tops out around `2,750 req/s` on loopback (server CPU sits at `16–22%` on C/Blood/Rust), so **`CPU ms / 1k reqs`** is the cleanest efficiency comparison here.
- **Binary size:** `darkhttpd-blood` is `588 KB` stripped (`281 KB` gzip) because linking `PoolTasks`, `Channel`, and `std.os.Libc` adds runtime weight — `10.6×` larger than C `darkhttpd` (`55.6 KB` stripped) and `1.52×` larger than Rust (`387.2 KB`).
