# Porting `darkhttpd` to Blood `0.0.28`, tested over real TCP

To test Blood beyond pure compute benchmarks, I ported the core static-serving path of [`emikulic/darkhttpd`](https://github.com/emikulic/darkhttpd) (`darkhttpd/1.17.from.git` @ `71dd1e983d6b18b0d4cd6f80d07b7bb1e24c5df1`, ISC License) to Blood `0.0.28` (`#de7e0ab5`), verified it with `blood-anything`, and benchmarked six live HTTP/1.1 servers over TCP loopback: unmodified C `darkhttpd` (`gcc -O2`), Blood `0.0.28`, Rust (default `--release` and `x86-64-v3 + overflow-checks=yes` parity), Node.js v22 (`node:http`), and Python 3.12 (`ThreadingHTTPServer`).

All source code, fixtures, tests, and raw `bench_results.json` live in [`examples/darkhttpd-blood/`](../examples/darkhttpd-blood/README.md).

## What Blood's compiler caught on the first port

Writing `blood_server/darkhttpd.blood` with `std.os.tcp_listen`, `std.os.accept`, `std.os.set_option(TCP_NODELAY)`, `std.os.Fd.fstat`, `std.os.sendfile`, and `std.tasks.PoolTasks` took only a handful of small iterations — and two real compiler catches stood out:

1. **No leaking linear sockets across threads:** Trying to move `conn: std.os.Fd` into `fork { handle_client(move conn, root) }` failed with `worker_violation`, pointing straight to `Channel`. Switching to a fixed 32-worker `std.sync.Channel<std.os.Fd>` pool removed per-connection task allocation altogether. Then `if ch.send(move conn) is .Err(_)` failed with `linear_not_consumed` until both `.Err(.Closed { item })` and `.Err(.Full { item })` explicitly called `std.os.close(move item)`.
2. **Explicit `ffi: Ffi {}` capability boundary:** Providing `std.os.Libc` required declaring `ffi: Ffi {}` in `package.blood` (not `caps: [.Ffi]`).

`blood check` passed cleanly, `blood test` passed `3/3` unit tests, and `blood build --release --opt=3 --lto=thin` produced a `588 KB` standalone ELF linked only against `libc`.

On the extracted pure HTTP/1.1 core (`darkhttpd_core.py::handle_http_request` — percent-decoding, `..` traversal rejection, `Range` parsing, `If-Modified-Since`, and the 48-entry MIME table), `blood-anything` ran cleanly on Blood `0.0.28` without code changes:

- `blood-anything gate --release`: **PASS (`12/12` recorded cases matched)**
- `blood-anything fuzz --iterations 200 --shrink`: **`0` divergences**
- `blood-anything bench --iters 100 --samples 12`: Python p50 `22.0 µs` vs Blood p50 **`4.0 µs`** (`5.50×` faster, `linearity_ok = true`)

## E2E HTTP/1.1 parity tests

`pytest -q test_darkhttpd.py` passed **`7/7` in `1.14s`** across all six live TCP servers: keep-alive `GET` across HTML/CSS/JS/JSON/SVG/percent-encoded `%20`/unknown `.xyz` MIME types, `HEAD`, `Range: bytes=...` (`206` closed, open, suffix, and `416`), `404`, path traversal (`/../../etc/passwd`, `/%2e%2e/%2e%2e/etc/passwd`), and SHA-256 checksums on `256 KiB` `large.bin`.

## Benchmark results (Linux `x86_64`, 4 vCPU, loopback TCP)

| Server | Cold first `200 OK` p50 | `1 KB` KA p50 (req/s) | `64 KiB` KA p50 | `c=16` `1 KB` CPU ms / 1k reqs (`VmRSS`) | `c=16` `64 KiB` CPU ms / 1k reqs (`req/s`) | Stripped ELF (`gzip -9`) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `darkhttpd-blood` (`0.0.28`) | `5.81 ms` | **`186.9 µs`** (`4,856`) | `201.9 µs` | **`68.75 ms`** (`2.78 MB`) | **`79.17 ms`** (`2,072.5`) | `588.2 KB` (`280.7 KB`) |
| `darkhttpd-rust-parity` | `3.77 ms` | `188.9 µs` (`4,487`) | `207.0 µs` | `79.17 ms` (`1.84 MB`) | `100.00 ms` (`2,041.5`) | `389.7 KB` (`192.3 KB`) |
| `darkhttpd-rust-default` | `3.77 ms` | `191.5 µs` (`3,900`) | **`196.6 µs`** | `75.00 ms` (`1.83 MB`) | `100.00 ms` (`1,973.6`) | `387.2 KB` (`191.4 KB`) |
| `darkhttpd-c` (`gcc -O2`) | **`3.72 ms`** | `239.7 µs` (`3,796`) | `264.2 µs` | `87.50 ms` (`1.01 MB`) | `87.50 ms` (`1,978.8`) | **`55.6 KB`** (`23.0 KB`) |
| `darkhttpd_node.mjs` (Node v22) | `130.15 ms` | `709.0 µs` (`1,166`) | `838.9 µs` | `475.00 ms` (`61.79 MB`) | `520.83 ms` (`1,559.7`) | `5.8 KB` + Node |
| `darkhttpd_py.py` (Python 3.12) | `98.72 ms` | `44,008.1 µs` (`22.6`)* | `746.1 µs` | `687.50 ms` (`17.23 MB`) | `953.12 ms` (`1,255.1`) | `4.8 KB` + Python |

## Caveats (read before quoting any number)

- **\*Python `44 ms` latency is Nagle + delayed ACK:** `BaseHTTPRequestHandler` defaults to `disable_nagle_algorithm = False` and sends headers and body in separate `write()` calls, hitting Linux's ~`40 ms` delayed-ACK delay on small responses.
- **Blood vs C `darkhttpd` isn't feature-identical:** Both use `TCP_NODELAY` and zero-copy kernel `sendfile()`, which is why Blood (`120 ms` `sys`) and C (`150 ms` `sys`) both beat our Rust `read()`/`write()` server (`200 ms` `sys`) on `64 KiB` CPU. C `darkhttpd` runs a single-threaded `poll()` loop and still executes access-log formatting to `/dev/null` plus fuller RFC/directory features, while Blood skips logging and keeps a warm 32-worker `PoolTasks` pool — explaining Blood's lower latency/CPU, higher RSS (`2.78 MB` vs `1.01 MB`), and slower cold start (`5.81 ms` vs `3.72 ms`).
- **Loopback client cap:** Python `ThreadPoolExecutor` tops out near `2,750 req/s` (`16–22%` server CPU on C/Blood/Rust), so `CPU ms / 1k reqs` is the fairest metric.
- **Binary size:** `darkhttpd-blood` is `588 KB` stripped — `10.6×` larger than C `darkhttpd` (`55.6 KB`) and `1.52×` larger than Rust (`387.2 KB`).
- **Pre-alpha scope:** `darkhttpd-blood` is a benchmark and verification artifact, not a production HTTP server.
