# Microsoft PowerToys Command Palette Full CLI (`cmdpal`)

Complete, offline, runnable Windows Command Palette utility built around **11 verbatim, unmodified upstream files** from [`microsoft/PowerToys`](https://github.com/microsoft/PowerToys) @ `2497df127931d6b9a668f0107304669b0e257580` (`src/modules/cmdpal/Microsoft.CmdPal.Common/Text/*.cs`, MIT License; see [`UPSTREAM.md`](UPSTREAM.md) and [`LICENSE.PowerToys`](LICENSE.PowerToys)): zero shims, zero upstream edits.

Features implemented across all 6 CLI binaries (`csharp_orig` on `.NET 10.0 Release`, `cmdpal-rust`, `cmdpal-rust-parity`, `cmdpal-blood`, `cmdpal.ts`, `cmdpal.py`):
- **64-bit Character Bloom Filter** (`BloomFilter.cs`, skipping `SymbolKind.WordSeparator`) and **`SchemaId`** (`2166136261` FNV-1a → `835501781`).
- **Dual-field Precomputed Fuzzy Matcher** (`Primary` title + `Secondary` subtitle/path, `RemoveDiacritics = false`, `SkipWordSeparators = true`, `IgnoreSameCaseBonusIfQueryIsAllLowercase = true`, exact separator-alignment bonuses).
- **Persistent Index (`index.json`) & MRU Execution History (`history.json`)** — `total_score = base * 100 + min(exec_count, 50) * mru_weight + (25 if last_seq within 10 else 0)`.
- **Full CLI subcommands**: `--version`, `index` (file or `stdin` `-`, `--strict`), `search`, `exec`, `batch`, and persistent interactive `serve` (`SEARCH`, `EXEC`, `STATS`, `QUIT`), with identical stdout JSON, `index_hash`/`result_hash`/`state_hash`, and exit `0`/`2` errors.

## Verification & Reproduction

```sh
export PATH="$HOME/.blood/bin:$PATH"

# Build Original C# (.NET 10 Release), Rust default, Rust parity, and standalone Blood ELF
dotnet build csharp_orig/CmdPalCliOrig.csproj -c Release
cargo build --release --manifest-path rust_cli/Cargo.toml
cp rust_cli/target/release/cmdpal-rust rust_cli/target/release/cmdpal-rust-saved
RUSTFLAGS="-C target-cpu=x86-64-v3 -C overflow-checks=yes" cargo build --release --manifest-path rust_cli/Cargo.toml
cp rust_cli/target/release/cmdpal-rust rust_cli/target/release/cmdpal-rust-parity
mv rust_cli/target/release/cmdpal-rust-saved rust_cli/target/release/cmdpal-rust
(cd blood_cli && blood build --release --opt=3 --lto=thin -o=cmdpal-blood)

# Generate deterministic Small (250/100), Medium (2.5k/500), Large-Ops (2.5k/5k), Large-Cat (25k/500)
python3 gen_workloads.py

# Unit + full 6-binary E2E CLI parity tests (file I/O, stdin, config, MRU, exit-2 errors)
pytest -q

# blood-anything 5-stage gate, differential fuzzing, and core unit bench
../../target/release/blood-anything gate . cmdpal_core_py_score_cmdpal_batch --release
../../target/release/blood-anything fuzz . cmdpal_core_py_score_cmdpal_batch --iterations 200 --shrink --json
../../target/release/blood-anything bench . cmdpal_core_py_score_cmdpal_batch --iters 100 --samples 12 --json

# Full-system 5-dimensional resource benchmark (D1–D5; accepts optional --part a|b|c)
python3 bench_full_system.py
```

Verification status:
- `dotnet build csharp_orig/CmdPalCliOrig.csproj -c Release`: **0 Warning(s), 0 Error(s)** (11 unmodified upstream Microsoft `.cs` files)
- `pytest -q`: **6 passed** (full 6-binary byte-for-byte CLI parity across all subcommands & exit-2 error checks)
- `blood-anything gate --release`: **PASS** (`12/12` recorded cases matched on native `0.0.26`)
- `blood-anything fuzz --iterations 200 --shrink`: **`0` divergences**
- `blood-anything bench --iters 100 --samples 12 --json`: legacy Python p50 `1,501.0 µs` vs Blood p50 **`60.0 µs`** (**25.02× faster**, `legacy_ratio_10x = 10.02`, `blood_ratio_10x = 10.40`, `linearity_ok = true`)

## Full-System Benchmarks (D1–D5)

Measured on Linux `x86_64` (4 vCPU, `.NET 10.0.115`, Blood `v0.0.26`, Rust `1.100.0`, Node `v22.23.5`, Python `3.12.16`) via `bench_full_system.py` (`--part a`, `b`, `c`) using Python `os.wait4(pid, 0)` kernel `rusage`, 2 ms `/proc/<pid>/stat` peak `%CPU` sampling, `/proc/<pid>/status` (`VmRSS`/`VmHWM`), Blood `std.perf.heap_*` / `buffer_copies` via `STATS`, and ABBA-interleaved sampling. All 6 binaries matched canonical `result_hash` and `state_hash` identically on every workload (`small`: `d4f4157494eb82c5`/`546f37c6d24ebae0`, `medium`: `b817d524b22f0e1b`/`5e02f864246741a4`, `large_ops`: `b3ca287844cee454`/`2be008fe908dbc41`, `large_cat`: `43efa13343535f61`/`b6f17ffe0b51b420`).

> **Build & Durability Parity Note**:
> - `cmdpal-rust` uses standard `cargo build --release` (`opt-level = 3, lto = "thin", codegen-units = 1`, default `x86-64`, overflow checks off); `cmdpal-rust-parity` adds `-C target-cpu=x86-64-v3 -C overflow-checks=yes` to match Blood `v0.0.26` defaults. C# runs on `.NET 10.0` RyuJIT (`Release`, `Optimize=true`).
> - **`strace`-verified I/O durability difference**: Blood's `std.sys.write_text` performs a **crash-safe atomic write** (`temp file → fsync(file) → renameat → fsync(dir)` = **4 `fsync` syscalls per `batch`** writing `index.json` + `history.json`), whereas Rust `fs::write`, `.NET` `File.WriteAllText`, Node `fs.writeFileSync`, and Python `Path.write_text` issue **0 `fsync`s**. That accounts for Blood's higher wall time on `small` (`39.2 ms` wall vs `11.2 ms` CPU) and the `large_ops` ABBA wall stall (`27,464 ms` wall vs **`3,058.5 ms` CPU** — lowest of all 6 binaries!). Re-running `cmdpal-blood` `large_ops` on a quiet disk (`task-413`) gave **`3,081.5 ms` wall / `3,041.7 ms` CPU** (`98.7%` avg CPU, `7` voluntary context switches; `BLOOD_THREADS=1`: `3,020.9 ms` wall / `2,976.1 ms` CPU).

### D1 — Cold Startup (`--version`, 15 samples)

| Variant | p50 | p95 | p99 | Peak RSS | Minor Faults (p50) |
| --- | ---: | ---: | ---: | ---: | ---: |
| **`cmdpal-blood`** | **`1.973 ms`** | `2.081 ms` | `2.111 ms` | `13,184 KB` | **`193`** |
| `cmdpal-rust-parity` | `2.400 ms` | `2.959 ms` | `3.178 ms` | `13,184 KB` | `213` |
| `cmdpal-rust` (default) | `2.474 ms` | `2.689 ms` | `2.760 ms` | `13,184 KB` | `212` |
| `cmdpal.py` (Python 3.12) | `62.998 ms` | `71.931 ms` | `72.999 ms` | `13,184 KB` | `2,914` |
| `CmdPalCliOrig` (`.NET 10`) | `81.798 ms` | `94.795 ms` | `98.465 ms` | `19,088 KB` | `5,246` |
| `cmdpal.ts` (Node v22) | `210.072 ms` | `221.934 ms` | `228.932 ms` | `60,140 KB` | `18,400` |

### D1 / D3 / D4 — End-to-End `batch` (Index + `index.json` + Searches/Execs + `history.json`)

| Workload (`index.json`) | Variant | Wall p50 (p95) | ops/s | CPU (user / sys / total) | CPU ms / 1k ops | Avg / Peak %CPU | Peak RSS | MinFlt (p50) |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **Small** `250 / 100` (`73.3 KB`, `n=9`) | `csharp_orig` | `195.071 ms` (`236.09`) | `512.6` | `141.42 / 36.54 / 178.59 ms` | `1,785.9` | `92% / 873%` | `23,200 KB` | `6,383` |
| | `rust` | `11.306 ms` (`14.66`) | `8,844.6` | `7.36 / 3.68 / 11.14 ms` | `111.4` | `103% / 436%` | `13,568 KB` | `324` |
| | `rust_parity` | `10.779 ms` (`15.53`) | `9,277.7` | `10.91 / 0.00 /` **`11.06 ms`** | **`110.6`** | `103% / 103%` | `13,568 KB` | `326` |
| | **`blood`** | `39.158 ms` (`55.01`) | `2,553.8` | `10.58 / 0.43 / 11.24 ms` | `112.4` | `31% / 459%` | `13,568 KB` | `351` |
| | `ts` | `295.090 ms` (`341.56`) | `338.9` | `344.63 / 63.55 / 404.63 ms` | `4,046.3` | `138% / 891%` | `65,016 KB` | `19,655` |
| | `python` | `442.434 ms` (`503.00`) | `226.0` | `405.28 / 16.12 / 428.92 ms` | `4,289.2` | `99% / 899%` | `13,568 KB` | `3,165` |
| **Medium** `2.5k / 500` (`737.9 KB`, `n=7`, `py n=3`) | `csharp_orig` | `816.819 ms` (`926.88`) | `612.1` | `881.01 / 64.52 / 951.83 ms` | `1,903.7` | `117% / 866%` | `41,488 KB` | `11,058` |
| | `rust` | `380.368 ms` (`515.23`) | `1,314.5` | `368.25 / 7.98 / 373.11 ms` | `746.2` | `95% / 897%` | `13,784 KB` | `1,295` |
| | `rust_parity` | `346.510 ms` (`454.74`) | `1,443.0` | `337.71 / 7.94 / 344.52 ms` | `689.0` | `99% / 461%` | `13,784 KB` | `1,297` |
| | **`blood`** | `360.554 ms` (`434.17`) | `1,386.8` | `319.26 / 9.40 /` **`329.46 ms`** | **`658.9`** | `90% / 461%` | `13,784 KB` | `1,701` |
| | `ts` | `1,576.064 ms` (`1,746.79`) | `317.2` | `1,671.36 / 93.00 / 1,768.27 ms` | `3,536.5` | `110% / 901%` | `84,744 KB` | `24,758` |
| | `python` | `17,709.409 ms` (`18,519.30`) | `28.2` | `17,351.32 / 31.99 / 17,366.92 ms` | `34,733.8` | `98% / 465%` | `20,636 KB` | `5,590` |
| **Large-Ops 10×** `2.5k / 5k` (`737.9 KB`, `n=3`, `py n=1`) | `csharp_orig` | `4,259.969 ms` (`4,327.91`) | `1,173.7` | `4,488.87 / 103.84 / 4,592.72 ms` | `918.5` | `108% / 847%` | `60,564 KB` | `15,979` |
| | `rust` | `3,136.884 ms` (`3,334.58`) | `1,593.9` | `3,094.02 / 4.00 / 3,098.02 ms` | `619.6` | `98% / 459%` | `14,084 KB` | `1,337` |
| | `rust_parity` | `3,226.419 ms` (`3,595.36`) | `1,549.7` | `3,184.87 / 7.69 / 3,184.87 ms` | `637.0` | `99% / 466%` | `14,084 KB` | `1,337` |
| | **`blood`** | `27,464.322 ms`\* (`39,109.86`) | `182.1`\* | `3,050.49 / 8.01 /` **`3,058.49 ms`** | **`611.7`** | `11%`\* `/ 872%` | `14,084 KB` | `1,791` |
| | `ts` | `11,948.391 ms` (`12,144.29`) | `418.5` | `12,052.91 / 103.08 / 12,138.48 ms` | `2,427.7` | `101% / 894%` | `85,436 KB` | `25,002` |
| | `python` | `172,217.337 ms` (`n=1`) | `29.0` | `170,503.97 / 29.96 / 170,533.93 ms` | `34,106.8` | `99% / 464%` | `20,636 KB` | `5,629` |
| **Large-Cat 10×** `25k / 500` (`7.43 MB`, `n=3`, `py n=1`) | `csharp_orig` | `5,600.424 ms` (`6,019.45`) | `89.3` | `5,760.22 / 134.77 / 5,933.81 ms` | `11,867.6` | `105% / 889%` | `94,756 KB` | `32,590` |
| | `rust` | `4,328.679 ms` (`4,520.18`) | `115.5` | `4,234.26 / 55.88 / 4,302.90 ms` | `8,605.8` | `99% / 884%` | `39,444 KB` | `11,073` |
| | `rust_parity` | `4,444.201 ms` (`4,455.42`) | `112.5` | `4,327.89 / 44.01 / 4,415.86 ms` | `8,831.7` | `100% / 462%` | `39,464 KB` | `11,075` |
| | **`blood`** | **`3,924.124 ms`** (`10,972.08`\*) | **`127.4`** | `3,781.03 / 67.06 /` **`3,833.02 ms`** | **`7,666.0`** | `96% / 466%` | `58,548 KB` | `14,933` |
| | `ts` | `14,160.193 ms` (`14,411.80`) | `35.3` | `14,233.41 / 415.61 / 14,687.30 ms` | `29,374.6` | `104% / 897%` | `298,560 KB` | `84,021` |
| | `python` | `171,013.080 ms` (`n=1`) | `2.9` | `169,271.60 / 175.18 / 169,446.77 ms` | `338,893.5` | `99% / 466%` | `108,424 KB` | `29,969` |

`majflt_max = 0` for all variants. \*`fsync` durability stall in `std.sys.write_text` (see note above; quiet-disk `large_ops` repeat measured **`3,081.5 ms` wall / `3,041.7 ms` CPU**). **10× CPU scaling (`Large / Medium`)**: `large_ops` CPU ratios are `4.83×` (C#), `8.30×` (Rust), `9.24×` (Rust parity), `9.28×` (Blood), `6.86×` (TS), `9.82×` (Python); `large_cat` wall ratios are `6.86×` (C#), `11.38×` (Rust), `12.83×` (Rust parity), `10.88×` (Blood), `8.98×` (TS), `9.66×` (Python).

### D2 / D4 — Warm Persistent `serve` Daemon (`SEARCH`, 15 ABBA samples, zero disk I/O)

`batch_ops`: `32` on Medium / `16` on Large-Cat (`python`: `8` / `2`).

| Catalog | Variant | Warm p50 (p95 / p99) | Warm ops/s | Steady `VmRSS` | `VmHWM` | Blood `STATS` (`allocs` / `bytes` / `copies`) |
| --- | --- | ---: | ---: | ---: | ---: | --- |
| **Medium (2.5k)** | **`blood`** | **`805.0 µs`** (`916.9` / `1,066.3`) | **`1,242.3`** | **`7,160 KB`** | `7,160 KB` | `44,542` / `40.07 MB` / `0` |
| | `rust_parity` | `836.3 µs` (`951.6` / `1,042.3`) | `1,195.8` | `9,232 KB` | `9,932 KB` | — |
| | `rust` | `855.3 µs` (`1,002.1` / `1,052.1`) | `1,169.1` | `9,232 KB` | `9,864 KB` | — |
| | `csharp_orig` | `1,119.0 µs` (`1,665.0` / `1,675.5`) | `893.7` | `46,384 KB` | `46,384 KB` | — |
| | `ts` | `2,833.1 µs` (`3,472.3` / `6,068.9`) | `353.0` | `80,680 KB` | `81,128 KB` | — |
| | `python` | `26,605.0 µs` (`29,396.6` / `35,898.3`) | `37.6` | `19,100 KB` | `19,100 KB` | — |
| **Large-Cat (25k)** | **`blood`** | **`9,362.6 µs`** (`9,776.2` / `10,102.0`) | **`106.8`** | **`61,112 KB`** | `62,132 KB` | `353,212` / `214.10 MB` / `0` |
| | `rust_parity` | `10,608.8 µs` (`11,353.4` / `11,447.3`) | `94.3` | `81,780 KB` | `90,324 KB` | — |
| | `rust` | `10,774.3 µs` (`11,742.6` / `12,229.8`) | `92.8` | `81,780 KB` | `90,324 KB` | — |
| | `csharp_orig` | `11,585.7 µs` (`13,788.5` / `16,142.1`) | `86.3` | `111,900 KB` | `111,900 KB` | — |
| | `ts` | `30,246.1 µs` (`31,262.7` / `34,837.8`) | `33.1` | `117,016 KB` | `151,984 KB` | — |
| | `python` | `360,851.7 µs` (`419,713.7` / `427,334.9`) | `2.8` | `89,864 KB` | `89,864 KB` | — |

**Marginal RSS per command (`2.5k → 25k`)**: `ts` `1,653.7 B/cmd`, **`blood` `2,455.4 B/cmd`**, `csharp_orig` `2,981.7 B/cmd`, `python` `3,220.5 B/cmd`, `rust` / `rust_parity` `3,301.7 B/cmd`. With zero disk I/O in the loop, `cmdpal-blood` is **#1 fastest AND #1 lowest steady RSS of all 6 binaries** on both 2.5k and 25k command catalogs (`1.13×` faster than Rust parity, `1.24×` faster than `.NET 10`, `3.23×` faster than Node v22 TS, **`38.5×` faster than Python**).

### D5 — Binary, Disk & Runtime Footprint

| Artifact | Raw Bytes | Stripped Bytes | `gzip -9` Bytes | External Runtime Needed |
| --- | ---: | ---: | ---: | --- |
| **`cmdpal-blood`** | **`371,912 B`** | **`371,904 B`** | **`188,246 B`** | `libc` only (standalone ELF) |
| `cmdpal-rust` (default) | `583,576 B` | `463,312 B` | `256,781 B` | `libc` only (standalone ELF) |
| `cmdpal-rust-parity` | `589,640 B` | `468,720 B` | `259,212 B` | `libc` only (standalone ELF) |
| `CmdPalCliOrig.dll` + apphost | `40,448 B` + `79,800 B` | `—` + `79,800 B` | `18,454 B` + `32,970 B` | `.NET 10.0` (`75,581,566 B` shared runtime) |
| `cmdpal.ts` | `18,697 B` | — | `5,323 B` | Node.js v22 (`124,909,296 B` binary) |
| `cmdpal.py` | `16,462 B` | — | `4,062 B` | CPython 3.12 (`17,712 B` launcher + shared stdlib/`libpython`) |

Persisted `index.json` disk footprint: `73,315 B` (`293.3 B/cmd` Small), `737,887 B` (`295.2 B/cmd` Medium), `7,428,559 B` (`297.1 B/cmd` Large-Cat).
