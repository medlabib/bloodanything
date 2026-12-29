# Spotify `librespot` Audio RangeSet Benchmark

Real-world hot-module extraction from [`librespot-org/librespot`](https://github.com/librespot-org/librespot) @ `15e02e86c72d96dd39d548e3749f00abe39ffdde` (MIT License; see [`UPSTREAM.md`](UPSTREAM.md) and [`LICENSE.librespot`](LICENSE.librespot)).

`rust_orig/src/range_set.rs` is a verbatim copy of `librespot`'s `audio/src/range_set.rs` (zero external deps, pure `std`). `simulate_audio_stream(payload_json: str) -> str` replays streaming CDN byte-range `req`, `recv`, `drop`, `evict`, and `seek` read-ahead gap events with identical semantics and error handling across Original Rust, Blood (`v0.0.26` native `cdylib`), TypeScript (Node.js v22), and Python 3.12.

## Verification

```sh
export PATH="$HOME/.blood/bin:$PATH"

# Build Original Rust (rlib + cdylib + bench binary) and Blood in-process bench binary
cargo build --release --manifest-path rust_orig/Cargo.toml
(cd bench_blood_inproc && blood build --release --opt=3 --lto=thin -o=bench_inproc)

# Unit & 4-way cross-language equivalence tests (all 20 recorded cases incl. errors)
pytest -q
node --experimental-strip-types --test rangeset.test.mjs

# blood-anything 5-stage gate, differential fuzzing, and bench
../../target/release/blood-anything gate . rangeset_py_simulate_audio_stream --release
../../target/release/blood-anything fuzz . rangeset_py_simulate_audio_stream --iterations 200 --shrink --json
../../target/release/blood-anything bench . rangeset_py_simulate_audio_stream --iters 100 --samples 12 --json

# Unified ABBA benchmark harness (Table A in-proc + Table B FFI/JSON)
python3 bench_all.py
```

Status on this machine (Linux `x86_64`, 4 vCPU, Blood `v0.0.26`, Rust `1.100.0`, Node `v22.23.5`, Python `3.12.16`):
- `pytest -q`: **12 passed**
- `node --experimental-strip-types --test rangeset.test.mjs`: **PASS** (20/20 cases match across TS, Python, Original Rust, and Blood `cdylib`)
- `blood-anything gate --release`: **PASS** (`20/20` recorded cases matched on native `0.0.26`)
- `blood-anything fuzz --iterations 200 --shrink`: **0 divergences**

## Benchmark Results

Measured with `bench_all.py` using an 8-input ring, untimed warmup (`50` native/Python, `500` V8 Node on medium; `10`/`50` on large), **15 ABBA-interleaved samples**, anti-DCE `black_box` / sink consumption, and verified exact cross-runtime `u64` checksums (`checksum_ok: true`, `outputs_equal: true`).

> **Build parity note**: Rust `--release` compiles with `opt-level = 3, lto = "thin"` (default `x86-64` target CPU, overflow checks off). Blood `--release --opt=3 --lto=thin` targets `x86-64-v3` with checked integer overflow enabled by default.

### Table A — Pure In-Process Compute (Zero FFI / Zero JSON Serde)

| Workload | Original Rust p50 (p95 / p99) | Blood p50 (p95 / p99) | TypeScript (Node v22) p50 (p95 / p99) | Python 3.12 p50 (p95 / p99) | Blood vs Rust | Blood vs TS | Blood vs Python |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **96 events** (`iters=100`) | `12.432 µs` (`13.25` / `13.53`) | **`12.848 µs`** (`15.26` / `16.08`) | `63.213 µs` (`70.02` / `71.64`) | `641.395 µs` (`740.60` / `815.66`) | `0.97×` (`1.03×` latency) | **4.92× faster** | **49.92× faster** |
| **96 events** (`iters=1000`, 10× iters) | `12.603 µs` (`14.51` / `15.64`) | **`12.822 µs`** (`22.19` / `32.83`) | `56.932 µs` (`71.00` / `77.56`) | `690.738 µs` (`768.46` / `791.82`) | `0.98×` (`1.02×` latency) | **4.44× faster** | **53.87× faster** |
| **960 events** (`iters=20`) | `693.715 µs` (`960.32` / `1039.86`) | **`772.811 µs`** (`957.94` / `1109.59`) | `3566.334 µs` (`4608.91` / `5424.25`) | `41836.154 µs` (`45029.49` / `45753.90`) | `0.90×` (`1.11×` latency) | **4.61× faster** | **54.14× faster** |

- Exact `u64` checksums matched across all 4 runtimes: `11131829890776642921` (`96`, `100` iters), `2397893452616934089` (`96`, `1000` iters), `17734907761532003970` (`960`, `20` iters).
- **10× iteration linearity** (`iters=100 → 1000`): Rust `10.14×`, Blood **`9.98×`**, TS `9.01×`, Python `10.77×`.
- **96 → 960 event scaling** (10× more events): Rust `55.8×`, Blood `60.15×`, TS `56.42×`, Python `65.23×` — reflecting the genuine `O(E²)` cost of `librespot`'s sorted `Vec<Range>` linear scan/shift.

### Table B — Cross-FFI / JSON End-to-End Latency

| Payload Size | Rust native JSON p50 | Rust `py ctypes` p50 | Blood `py ctypes` p50 (p95 / p99) | TS JSON p50 | Python legacy p50 | Blood vs Python |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| **Small (8 events)** (`iters=200`) | `6.632 µs` | `15.484 µs` | **`39.242 µs`** (`49.37` / `58.66`) | `10.522 µs` | `77.943 µs` | **1.99× faster** |
| **Medium (96 events)** (`iters=100`) | `83.503 µs` | `107.138 µs` | **`155.411 µs`** (`183.15` / `187.46`) | `115.552 µs` | `947.713 µs` | **6.10× faster** |
| **Large (960 events)** (`iters=20`) | `1268.093 µs` | `1429.558 µs` | **`1818.879 µs`** (`2160.97` / `2501.46`) | `3500.165 µs` | `43263.542 µs` | **23.79× faster** |

On the tiny 8-event payload, Blood's JSON/UTF-8 bridge shim adds `~24 µs` over Rust `ctypes` (and `~29 µs` over V8 TS JSON), yet still beats Python by `1.99×`. As payload work grows (960 events), Blood pulls ahead of V8 TS by `1.92×` and Python by `23.79×`.

### `blood-anything bench` (Single 96-event Case, `--iters 100 --samples 12`)

- Legacy Python: p50 `878.0 µs` (p95/p99 `959.0 µs`), `legacy_ratio_10x = 10.03`
- Blood native `cdylib`: p50 **`90.0 µs`** (p95/p99 `136.0 µs`), `blood_ratio_10x = 10.37`
- Speedup: **9.76× faster** (`linearity_ok = true`, verdict: `ship (9.76x faster)`)
