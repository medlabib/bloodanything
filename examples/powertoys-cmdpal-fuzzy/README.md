# Microsoft PowerToys CmdPal `FuzzyStringMatcher` Benchmark

Real-world Windows desktop hot-module extraction from [`microsoft/PowerToys`](https://github.com/microsoft/PowerToys) @ `2497df127931d6b9a668f0107304669b0e257580` (MIT License; see [`UPSTREAM.md`](UPSTREAM.md) and [`LICENSE.PowerToys`](LICENSE.PowerToys)).

`csharp_orig/FuzzyStringMatcher.cs` is a verbatim, unmodified copy of PowerToys Command Palette's fuzzy matcher (`src/modules/cmdpal/extensionsdk/Microsoft.CommandPalette.Extensions.Toolkit/FuzzyStringMatcher.cs`), isolated offline on Linux `.NET 10.0` via a 10-line `WordsHelperShim.cs` with `ChinesePinYinSupport = false` and `removeDiacritics = false`. All 5 implementations — Original PowerToys C# (`.NET 10 Release`), Rust (`--release`), Blood (`v0.0.26` native `cdylib`), TypeScript (Node.js v22), and Python 3.12 — produce 100% identical scores, match highlight positions, rankings, and error messages.

## Verification

```sh
export PATH="$HOME/.blood/bin:$PATH"

# Build Original C# (.NET 10 Release), Rust port, and Blood in-process bench binary
dotnet build csharp_orig/CmdPalFuzzyOrig.csproj -c Release
cargo build --release --manifest-path rust_port/Cargo.toml
(cd bench_blood_inproc && blood build --release --opt=3 --lto=thin -o=bench_inproc)

# Unit, upstream C# oracle, and 5-way cross-language equivalence tests
pytest -q
dotnet run --project csharp_orig -c Release --no-build -- --verify
node --experimental-strip-types --test fuzzy.test.mjs

# blood-anything 5-stage gate, differential fuzzing, and bench
../../target/release/blood-anything gate . fuzzy_py_rank_commands --release
../../target/release/blood-anything fuzz . fuzzy_py_rank_commands --iterations 200 --shrink --json
../../target/release/blood-anything bench . fuzzy_py_rank_commands --iters 100 --samples 12 --json

# Unified 5-way ABBA benchmark harness (Table A in-proc + Table B FFI/JSON)
python3 bench_all.py
```

Status on this machine (Linux `x86_64`, 4 vCPU, `.NET 10.0.115`, Blood `v0.0.26`, Rust `1.100.0`, Node `v22.23.5`, Python `3.12.16`):
- `pytest -q`: **12 passed**
- `dotnet run --project csharp_orig -c Release -- --verify`: **OK: 20/20 recorded cases matched upstream PowerToys `FuzzyStringMatcher.cs`**
- `node --experimental-strip-types --test fuzzy.test.mjs`: **PASS** (20/20 cases match across C#, Rust, Blood `cdylib`, TS, and Python)
- `blood-anything gate --release`: **PASS** (`20/20` recorded cases matched on native `0.0.26`)
- `blood-anything fuzz --iterations 200 --shrink`: **0 divergences**

## Benchmark Results

Measured with `bench_all.py` using an **8-input ring of 8 distinct queries** (`pwsh`, `fsm`, `set`, `env`, `win`, `cfg`, `dev`, `sys` — neutralizing C#'s 1-entry `[ThreadStatic] PreparedFuzzyQueryThreadCache` so every runtime folds queries fresh on every call), untimed warmup (`50` native/Python, `500` RyuJIT C# & V8 Node on medium; `10`/`50` on large), **15 ABBA-interleaved samples**, anti-DCE `black_box` / `[NoInlining]`, and verified exact cross-runtime `u64` checksums (`checksum_ok: true`, `outputs_equal: true`).

> **Build parity note**: Rust `--release` compiles with `opt-level = 3, lto = "thin"` (default `x86-64` target CPU, overflow checks off). Blood `--release --opt=3 --lto=thin` targets `x86-64-v3` with checked integer overflow enabled by default. C# runs on `.NET 10.0` RyuJIT in `Release` (`Optimize=true`).

### Table A — Pure In-Process Compute (Zero FFI / Zero JSON Serde)

| Catalog Size | Original C# (`.NET 10`) p50 (p95 / p99) | Rust p50 (p95 / p99) | Blood p50 (p95 / p99) | TypeScript (Node v22) p50 (p95 / p99) | Python 3.12 p50 (p95 / p99) | Blood vs C# | Blood vs Rust | Blood vs TS | Blood vs Python |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **64 items** (`iters=100`) | `40.114 µs` (`51.62` / `63.36`) | `41.222 µs` (`57.12` / `62.74`) | **`36.137 µs`** (`53.27` / `56.10`) | `315.289 µs` (`461.64` / `466.46`) | `1134.338 µs` (`1296.70` / `1441.26`) | **1.11× faster** | **1.14× faster** | **8.72× faster** | **31.39× faster** |
| **640 items** (`iters=20`) | `464.796 µs` (`630.37` / `1136.71`) | `479.648 µs` (`629.70` / `702.53`) | **`449.994 µs`** (`546.40` / `820.71`) | `3973.403 µs` (`5569.82` / `5672.89`) | `13323.440 µs` (`14382.86` / `16866.42`) | **1.03× faster** | **1.07× faster** | **8.83× faster** | **29.61× faster** |

- Exact `u64` checksums matched across all 5 runtimes: `15086023897638243942` (`64` items), `2556440787067072432` (`640` items).
- **10× catalog linearity** (`64 → 640 items`): C# `11.59×`, Rust `11.64×`, Blood **`12.45×`**, TS `12.60×`, Python `11.75×`.

### Table B — Cross-FFI / JSON End-to-End Latency

| Catalog Size | C# native JSON p50 | Rust native JSON p50 | Rust `py ctypes` p50 | Blood `py ctypes` p50 (p95 / p99) | TS JSON p50 | Python legacy p50 | Blood vs Python |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **Small (8 items)** (`iters=200`) | `37.324 µs` | `7.663 µs` | `13.677 µs` | **`39.776 µs`** (`63.76` / `70.28`) | `29.352 µs` | `174.314 µs` | **4.38× faster** |
| **Medium (64 items)** (`iters=100`) | `54.740 µs` | `59.063 µs` | `68.205 µs` | **`159.374 µs`** (`199.12` / `279.84`) | `309.597 µs` | `1285.379 µs` | **8.07× faster** |
| **Large (640 items)** (`iters=20`) | `598.608 µs` | `601.729 µs` | `589.543 µs` | **`1239.275 µs`** (`1447.49` / `1505.87`) | `2095.783 µs` | `13360.169 µs` | **10.78× faster** |

On JSON-wrapped FFI calls, Blood's `port.blood` currently pays extra JSON parsing/strict-int encoding overhead (`std.json.Value.parse` + `Value.encode` in `get_strict_u64`), making it `~2.1×` slower than native C#/Rust on 640-item JSON payloads while still beating V8 TS by `1.69×` and Python by `10.78×` (and `4.38×` on tiny 8-item payloads). Without JSON serde (Table A), Blood matches or slightly edges both PowerToys C# and Rust.

### `blood-anything bench` (Single 64-item Case, `--iters 100 --samples 12`)

- Legacy Python: p50 `968.0 µs` (p95/p99 `1040.0 µs`), `legacy_ratio_10x = 10.27`
- Blood native `cdylib`: p50 **`81.0 µs`** (p95/p99 `144.0 µs`), `blood_ratio_10x = 10.12`
- Speedup: **11.95× faster** (`linearity_ok = true`, verdict: `ship (11.95x faster)`)
