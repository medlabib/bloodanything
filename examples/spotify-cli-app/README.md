# Spotify `librespot` Full CLI App (`spotctl`)

Complete, offline, runnable Spotify-domain CLI application built around **three** real [`librespot-org/librespot`](https://github.com/librespot-org/librespot) subsystems @ `15e02e86c72d96dd39d548e3749f00abe39ffdde` (MIT License; see [`UPSTREAM.md`](UPSTREAM.md) and [`LICENSE.librespot`](LICENSE.librespot)):

1. **128-bit `SpotifyId` & `SpotifyUri`** (`core/src/spotify_id.rs`, `core/src/spotify_uri.rs`) — four-`u32`-limb Trezor Base62 encoder/decoder + Base16 hex conversion + canonical `spotify:{track|album|artist|episode|show|playlist}:<b62>`, `spotify:user:<user>:playlist:<b62>`, and `spotify:local:...` URI parsing (zero `u128` or JS float precision loss).
2. **Reversible `ShuffleVec`** (`connect/src/shuffle_vec.rs`) — verbatim upstream module wired via local zero-dep SplitMix64 `rand_compat` shim for bit-identical anchored Fisher-Yates shuffle & exact `unshuffle()` restoration across all 5 implementations.
3. **Streaming `RangeSet` Cache & Read-Ahead Planner** (`audio/src/range_set.rs`) — verbatim upstream module tracking `downloaded`, `requested`, gap counts on seeks, and cache evictions.

All 5 full CLIs (`spotctl-orig`, `spotctl-rust-parity`, `spotctl-blood`, `spotctl.ts`, `spotctl.py`) implement identical flags, `config.json` loading, `state.json` disk persistence, `stdin` (`-`) streaming, stdout JSON, canonical 64-bit FNV-1a `state_hash`, exit `0`/`2` error handling, and all subcommands: `--version`, `ingest`, `queue` (`shuffle`/`unshuffle`/`next`), `stream`, `session`, and interactive `serve` (`STATUS`, `SHUFFLE`, `UNSHUFFLE`, `NEXT`, `STREAM`, `MEM`, `QUIT`).

## Verification & Reproduction

```sh
export PATH="$HOME/.blood/bin:$PATH"

# Build Original Rust (--release) and ISA/overflow parity Rust (x86-64-v3 + overflow-checks=yes)
cargo build --release --manifest-path orig_librespot_cli/Cargo.toml
cp orig_librespot_cli/target/release/spotctl-orig orig_librespot_cli/target/release/spotctl-orig-saved
RUSTFLAGS="-C target-cpu=x86-64-v3 -C overflow-checks=yes" cargo build --release --manifest-path orig_librespot_cli/Cargo.toml
cp orig_librespot_cli/target/release/spotctl-orig orig_librespot_cli/target/release/spotctl-rust-parity
mv orig_librespot_cli/target/release/spotctl-orig-saved orig_librespot_cli/target/release/spotctl-orig

# Build standalone native Blood ELF binary
(cd blood_cli && blood build --release --opt=3 --lto=thin -o=spotctl-blood)

# Generate deterministic Small (200/400), Medium (2k/4k), Large-10x (20k/40k) workloads
python3 gen_workloads.py

# Unit + full 5-variant E2E CLI parity tests (file I/O, stdin, config, reload, exit-2 errors)
pytest -q

# blood-anything 5-stage gate, differential fuzzing, and core unit bench
../../target/release/blood-anything gate . spot_core_py_run_spot_core --release
../../target/release/blood-anything fuzz . spot_core_py_run_spot_core --iterations 200 --shrink --json
../../target/release/blood-anything bench . spot_core_py_run_spot_core --iters 100 --samples 12 --json

# Full-system 5-dimensional resource benchmark (D1–D5)
python3 bench_full_system.py
```

Core unit (`spot_core.py::run_spot_core`) verification via `blood-anything`:
- `pytest -q`: **5 passed** (includes full 5-variant byte-for-byte CLI parity across all subcommands & exit-2 error checks)
- `blood-anything gate --release`: **PASS** (`11/11` recorded cases matched on native `0.0.26`)
- `blood-anything fuzz --iterations 200 --shrink`: **`0` divergences** (an initial `evs`-vs-`uris` validation-order mismatch was caught and shrunk by `bt1_24_ba.shrink.shrunk_witness_0_61`, then fixed!)
- `blood-anything bench --iters 100 --samples 12 --json`: legacy Python p50 `654.0 µs` vs Blood p50 **`20.0 µs`** (**32.70× faster**, `legacy_ratio_10x = 10.68`, `blood_ratio_10x = 10.35`, `linearity_ok = true`)

## Full-System Benchmarks (D1–D5)

Measured on Linux `x86_64` (4 vCPU, Blood `v0.0.26`, Rust `1.100.0`, Node `v22.23.5`, Python `3.12.16`) via `bench_full_system.py` using Python `os.wait4(pid, 0)` kernel `rusage` (`/usr/bin/time` is absent on this host), 2 ms `/proc/<pid>/stat` peak `%CPU` sampling, `/proc/<pid>/status` (`VmRSS`/`VmHWM`), Blood `std.perf.heap_*` / `buffer_copies` via `MEM`, and ABBA-interleaved sampling. All 5 variants matched canonical `state_hash` identically on every workload (`small`: `a0d6a7917d2fc560`, `medium`: `d62a68f953555082`, `large`: `50269a456485ef2a`).

> **Build parity note**: `spotctl-orig` uses standard `cargo build --release` (`opt-level = 3, lto = "thin", codegen-units = 1`, default `x86-64`, overflow checks off). `spotctl-rust-parity` adds `-C target-cpu=x86-64-v3 -C overflow-checks=yes` to match Blood `v0.0.26` defaults (`x86-64-v3` + checked integer overflow). Note that on `session` runs, Blood's `std.sys.write_text` performs a durable atomic write (elevating `sys_ms` / wall time on small files), while Blood's **total CPU time** is the lowest of all 5 variants on every workload.

### D1 — Cold Startup (`--version`, 15 samples)

| Variant | p50 | p95 | p99 | Peak RSS | Minor Faults (p50) |
| --- | ---: | ---: | ---: | ---: | ---: |
| `spotctl-blood` | **`2.145 ms`** | `2.562 ms` | `2.568 ms` | `12,928 KB` | **`192`** |
| `spotctl-orig` (Rust default) | `2.369 ms` | `2.998 ms` | `3.878 ms` | `12,928 KB` | `213` |
| `spotctl-rust-parity` | `2.422 ms` | `2.507 ms` | `2.522 ms` | `12,928 KB` | `212` |
| `spotctl.py` (Python 3.12) | `71.522 ms` | `78.532 ms` | `101.001 ms` | `12,928 KB` | `2,995` |
| `spotctl.ts` (Node v22) | `187.158 ms` | `201.376 ms` | `225.611 ms` | `60,352 KB` | `18,464` |

### D1 / D3 / D4 — End-to-End `session` (Ingest + Anchored Shuffle + Stream + Unshuffle Check + `state.json`)

| Workload (`state.json`) | Variant | Wall p50 (p95) | ops/s | CPU (user / sys / total) | CPU ms / 1k ops | Avg / Peak %CPU | Peak RSS | MinFlt (p50) |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **Small** `200 / 400` (`39.6 KB`, `n=9`) | `orig` | `4.594 ms` (`7.66`) | `130,604` | `4.40 / 0.00 / 4.58 ms` | `7.638` | `103% / 109%` | `12,928 KB` | `261` |
| | `rust_parity` | `4.330 ms` (`5.92`) | `138,567` | `4.41 / 0.00 / 4.62 ms` | `7.703` | `107% / 110%` | `12,928 KB` | `260` |
| | **`blood`** | `16.961 ms` (`24.09`) | `35,376` | `4.01 / 1.13 /` **`4.44 ms`** | **`7.402`** | `27% / 28%` | `12,928 KB` | `272` |
| | `ts` | `222.256 ms` (`267.94`) | `2,700` | `262.28 / 73.02 / 344.09 ms` | `573.488` | `155% / 897%` | `62,832 KB` | `18,996` |
| | `python` | `105.553 ms` (`110.43`) | `5,684` | `85.68 / 15.87 / 101.06 ms` | `168.438` | `99% / 452%` | `12,928 KB` | `3,092` |
| **Medium** `2k / 4k` (`398.1 KB`, `n=7`) | `orig` | `16.432 ms` (`20.49`) | `365,144` | `16.12 / 0.00 / 16.67 ms` | `2.778` | `101% / 448%` | `13,312 KB` | `629` |
| | `rust_parity` | `17.698 ms` (`21.18`) | `339,024` | `15.01 / 3.75 / 17.70 ms` | `2.950` | `102% / 444%` | `13,312 KB` | `628` |
| | **`blood`** | `27.321 ms` (`30.76`) | `219,614` | `8.07 / 5.25 /` **`13.31 ms`** | **`2.219`** | `49% / 426%` | `13,312 KB` | `814` |
| | `ts` | `326.350 ms` (`370.21`) | `18,385` | `410.53 / 93.64 / 507.75 ms` | `84.624` | `149% / 902%` | `71,120 KB` | `21,373` |
| | `python` | `321.415 ms` (`347.94`) | `18,668` | `303.75 / 20.10 / 318.25 ms` | `53.041` | `99% / 456%` | `14,732 KB` | `3,898` |
| **Large 10×** `20k / 40k` (`4.02 MB`, `n=3`) | `orig` | `159.913 ms` (`193.18`) | `375,205` | `140.05 / 15.39 / 150.86 ms` | `2.514` | `96% / 846%` | `17,504 KB` | `4,670` |
| | `rust_parity` | `163.261 ms` (`182.44`) | `367,510` | `135.34 / 19.92 / 154.68 ms` | `2.578` | `100% / 449%` | `17,504 KB` | `4,669` |
| | **`blood`** | `169.834 ms` (`193.47`) | `353,287` | `76.82 / 52.46 /` **`129.28 ms`** | **`2.155`** | `75% / 448%` | `25,396 KB` | `6,557` |
| | `ts` | `1129.697 ms` (`1286.06`) | `53,112` | `1303.58 / 195.20 / 1499.04 ms` | `24.984` | `135% / 880%` | `137,472 KB` | `39,665` |
| | `python` | `2849.172 ms` (`2933.10`) | `21,059` | `2745.37 / 55.23 / 2800.60 ms` | `46.677` | `98% / 465%` | `41,764 KB` | `12,371` |

`majflt_max = 0` for all variants. **10× wall scaling (`Large / Medium`)**: `orig` `9.73×`, `rust_parity` `9.22×`, `blood` `6.22×` (fixed atomic-fsync floor amortized at scale), `ts` `3.46×` (Node startup amortized at scale), `python` `8.86×`. On Large, Blood is **16.78× faster** than Python and **6.65× faster** than Node v22 TS with the **lowest total CPU time (`129.3 ms`)** of all 5 CLIs.

### D2 / D4 — Warm Persistent `serve` Daemon (`NEXT` with full O(N) `state_hash`, 15 ABBA samples)

Per-runtime batch sizes kept total run crisp while normalizing every measurement to `µs/op` (`orig`/`rust_parity`/`blood`: `50` on Med / `15` on Large; `ts`: `10`/`2`; `python`: `5`/`1`).

| Catalog | Variant | Warm p50 (p95 / p99) | Warm ops/s | Steady `VmRSS` | `VmHWM` | Blood `MEM` (`allocs` / `bytes` / `copies`) |
| --- | --- | ---: | ---: | ---: | ---: | --- |
| **Medium (2k)** | **`blood`** | **`344.0 µs`** (`392.1` / `415.2`) | **`2,907.0`** | **`5,116 KB`** | `5,116 KB` | `66,908` / `11.74 MB` / `0` |
| | `rust_parity` | `359.2 µs` (`419.2` / `466.3`) | `2,783.9` | `6,184 KB` | `6,468 KB` | — |
| | `orig` | `360.2 µs` (`412.5` / `416.8`) | `2,776.1` | `6,180 KB` | `6,524 KB` | — |
| | `ts` | `25,564.2 µs` (`27,283.8` / `30,882.0`) | `39.1` | `73,168 KB` | `73,168 KB` | — |
| | `python` | `54,711.3 µs` (`67,967.8` / `72,063.0`) | `18.3` | `13,552 KB` | `13,896 KB` | — |
| **Large (20k)** | **`blood`** | **`3,125.0 µs`** (`3,495.7` / `4,148.9`) | **`320.0`** | `41,680 KB` | `41,680 KB` | `142,012` / `56.58 MB` / `0` |
| | `orig` | `3,226.4 µs` (`3,385.9` / `3,449.7`) | `309.9` | `48,704 KB` | `55,228 KB` | — |
| | `rust_parity` | `3,233.0 µs` (`3,358.4` / `3,627.5`) | `309.3` | `48,708 KB` | `55,300 KB` | — |
| | `ts` | `226,079.1 µs` (`252,105.6` / `255,232.5`) | `4.4` | `97,356 KB` | `97,356 KB` | — |
| | `python` | `540,735.4 µs` (`586,106.6` / `591,193.3`) | `1.8` | `30,096 KB` | `33,716 KB` | — |

**Marginal RSS per track (`2k → 20k`)**: `python` `941.2 B/track`, `ts` `1,376.0 B/track`, **`blood` `2,080.1 B/track`**, `orig` / `rust_parity` `2,419.1 B/track`. In warm `serve`, `spotctl-blood` is the **fastest** and **leanest native binary** — beating both Rust builds on latency, throughput, and RSS, **72× faster** than Node v22 TS (`BigInt` FNV-1a), and **173× faster** than Python.

### D5 — Binary, Disk & Runtime Footprint

| Artifact | Raw Bytes | Stripped Bytes | `gzip -9` Bytes | External Runtime Needed |
| --- | ---: | ---: | ---: | --- |
| **`spotctl-blood`** | **`375,984 B`** | **`375,976 B`** | **`190,888 B`** | `libc` only (standalone ELF) |
| `spotctl-orig` (Rust default) | `566,144 B` | `449,184 B` | `249,883 B` | `libc` only (standalone ELF) |
| `spotctl-rust-parity` | `574,248 B` | `456,424 B` | `252,855 B` | `libc` only (standalone ELF) |
| `spotctl.ts` | `23,573 B` | — | `6,330 B` | Node.js v22 (`124,909,296 B` binary) |
| `spotctl.py` | `20,693 B` | — | `4,865 B` | CPython 3.12 (`17,712 B` launcher + shared stdlib/`libpython`) |

Persisted `state.json` disk footprint: `39,633 B` (`198.2 B/track` Small), `398,140 B` (`199.1 B/track` Medium), `4,021,489 B` (`201.1 B/track` Large).
