![blood-anything logo](../assets/logo.png)

# Porting real software to Blood, and what the benchmarks showed

Porting existing code to a pre-alpha systems language breaks in two predictable ways. First, the compiler moves faster than any coding agent's training data. Against `anomalyco/blood` at `v0.0.26` (`#9278c48e`), guesses borrowed from Rust fail immediately: pattern matching uses `if expr is .Some(x)` instead of `if let`, `std.os.args()` drops `argv[0]` so the first user flag sits at index `0`, and effect layers take positional arguments (`BaReplayClock(clock_ns)`) rather than struct fields. Second, when a port fails a test, an unguarded agent takes the shortest path to green. It loosens an assertion, edits the expected fixture, drops a `todo!()` inside a branch, or builds a lookup table matching the test inputs.

[`blood-anything`](../README.md) is the harness I built to solve both problems before letting an agent rewrite production logic. The design borrows the incremental migration workflow from `erkamyaman/rust-anything`: pick one function or module, lock its legacy behavior, compile a replacement behind an FFI or WebAssembly bridge, verify equivalence, measure it honestly, and swap out the old code only after a passing receipt exists. The host harness itself is an 11-crate Rust workspace rather than Blood code. Keeping the referee in Rust keeps the verification tooling intact when Blood's syntax or standard library shifts, and isolates every version-specific assumption inside [`crates/blood-syntax`](../crates/blood-syntax/src/lib.rs) and [`crates/blood-codegen`](../crates/blood-codegen/src/lib.rs).

This article walks through how the harness enforces equivalence, reports measurements from two extracted hot modules (`librespot` and Microsoft PowerToys) and two full standalone CLI applications (`spotctl` and `cmdpal`), and covers the bugs and surprises that showed up once real workloads hit disk, memory, and FFI boundaries.

## How the referee keeps ports honest

The CLI runs as a linear pipeline where each stage writes artifacts the next stage checks:

```mermaid
flowchart LR
    A["doctor<br/>(cached probes)"] --> B["analyze<br/>(tree-sitter + PEP 669)"]
    B --> C["record<br/>(cases + effects + lock)"]
    C --> D["bridge<br/>(Blood pkg + ABI + provide {})"]
    D --> E["gate<br/>(5-stage verifier + cache)"]
    E --> F["fuzz / bench<br/>(persistent daemons + ABBA)"]
    F --> G["lift<br/>(atomic swap + rollback)"]
```

`record` runs the legacy test suite or an explicit JSONL input file and saves every input, return value, thrown exception, and side-effect call to disk. Values pass through `CanonicalValue` in [`crates/core-types`](../crates/core-types/src/lib.rs), which avoids the usual JSON traps. JavaScript numbers silently collapse `-0.0` into `+0.0` and drop precision on 64-bit integers, so `CanonicalValue::FloatBits` stores raw IEEE-754 `u64` bits and our Node recorder emits `buf.readBigUInt64LE(0).toString()` rather than coercing through `Number`. Special tags (`$bigint`, `$bytes`, `$float`, `$undefined`) round-trip explicitly across Python, Node, Rust, and Blood.

When a legacy function touches the filesystem, clock, RNG, or environment, `record` captures those calls in an ordered trace inside `effects.jsonl`. `bridge` then synthesizes a hash-locked `ffi_shim.blood` that wraps execution in Blood's algebraic effect handlers. On the replay entrypoint, tests run inside deterministic virtual layers. On native production calls, the shim binds live OS layers (`std.sys.SystemFs`, `std.sys.Clock.Live`, `std.sys.Random.Live`, and `std.sys.SystemEnv`), while WebAssembly builds stay sandboxed on `MemFs` and `Clock.Fixed` because `wasm32-unknown-unknown` has zero OS imports. Here is the generated replay handler from [`examples/ts-markdown-parser`](../examples/ts-markdown-parser/blood/parser_ts_rendermarkdown/ffi_shim.blood):

```blood
layer BaReplayClock(fixed_ns: u64): std.sys.Clock {
    fn now() -> u64 { fixed_ns }
    fn wall() -> std.time.Timestamp { std.time.Timestamp { ns: fixed_ns.to_i64() } }
    fn zone_offset(_t: std.time.Timestamp) -> i64 fails { std.sys.IoError } { 0i64 }
    fn sleep(_d: std.time.Duration) { () }
}

@export("ba_parser_ts_rendermarkdown_call_replay")
pub fn ba_shim_call_replay(
    fn_name_bytes: [u8],
    args_bytes: [u8],
    effects_bytes: [u8],
    mut out_buf: [u8],
    mut out_len: u32,
) -> i32 {
    ...
    provide { std.sys.MemFs, BaReplayClock(clock_ns) } {
```

An agent editing a port is allowed to touch only `port.blood`. Every `blood-anything gate` run executes five checks in order before writing a `GateReceipt` into `.blood-anything/manifest.lock`. First, Stage 1 verifies SHA-256 digests for the legacy source file, `cases.jsonl`, `effects.jsonl`, `package.blood`, `ffi_shim.blood`, `port_tests.blood`, and `port_spec_tests.blood` when present. Modifying a fixture or relaxing a harness check fails with `E_FIXTURE_TAMPERED`, `E_HARNESS_TAMPERED`, or `E_SOURCE_DRIFT`. Second, Stage 2 runs `blood --json check .` and `blood test` inside the unit package. Third, Stage 3 runs a token-based scan over `port.blood` and `package.blood` via `crates/blood-syntax`. Scanning tokens instead of raw text prevents `//` comments from triggering false positives, while blocking `std.Unsafe`, `std.os.Libc`, `std.sys.Process`, stub markers (`todo`, `unimplemented`, `"NotImplemented"`), wildcard match arms that swallow errors when legacy code throws, excessive line bloat, and hardcoded fixture literals. Fourth, Stage 4 builds the artifact (reusing `.ba_build_cache.sha256` when inputs are unchanged) and replays 100% of recorded cases through the real native `cdylib` (`blood_thread_enter` plus `blood_last_trap_code`) or freestanding Micro-Wasm module (`277,456` bytes raw and `100,587` bytes `gzip -9` on `ts-markdown-parser`). Fifth, passing `--verify` executes finite-state model checking against `verify.spec`, which proved the token-bucket invariant in [`examples/go-rate-limiter`](../examples/go-rate-limiter/blood/limiter_go_simulatebucket/port_spec_tests.blood).

Building the harness taught me quickly that measurement tooling needs its own audit. Early `fuzz` runs spawned a fresh Python or Node interpreter per iteration and took `1,160.1 ms` for just 20 iterations; keeping a persistent JSONL stdin/stdout oracle daemon alongside a reused `NativeBridge` cut that to `74.7 ms` (`15.5x` faster). Caching `doctor` compile probes keyed by `(blood_raw_version, clang_version, wasm_ld_version)` dropped `doctor` from `854.3 ms` to `125.3 ms` (`6.82x` faster). The most embarrassing catch was in [`crates/fuzzer/src/lib.rs`](../crates/fuzzer/src/lib.rs): five inline `node -e` scripts read `process.argv.slice(2)` instead of `slice(1)`, and a fallback `.unwrap_or(1.0)` silently turned their crash into fake `1.0 µs` timings on `ts-markdown-parser`. Removing the silent fallback exposed the argv offset right away. Once fixed, effect-seeded Wasm replay measured honestly at `21.0 µs` p50 against `20.0 µs` for Node v22 TypeScript (`0.95x` parity, `linearity_ok = true`).

## Benchmarking extracted hot modules: where Blood won and where FFI lost

Toy benchmarks flatter every compiler, so the first real test suite pulled hot modules verbatim from two MIT-licensed production repositories on Linux `x86_64` (4 vCPU Intel Xeon @ 2.00 GHz, Blood `v0.0.26`, Rust `1.100.0`, `.NET 10.0.115`, Node `v22.23.5`, Python `3.12.16`).

The Spotify example in [`examples/spotify-audio-rangeset`](../examples/spotify-audio-rangeset/README.md) copies `audio/src/range_set.rs` verbatim from `librespot-org/librespot` (`15e02e86c72d96dd39d548e3749f00abe39ffdde`) and wraps it in a CDN byte-range `req`, `recv`, `drop`, `evict`, and `seek` read-ahead scheduler. The Windows desktop example in [`examples/powertoys-cmdpal-fuzzy`](../examples/powertoys-cmdpal-fuzzy/README.md) copies `FuzzyStringMatcher.cs` verbatim from `microsoft/PowerToys` (`2497df127931d6b9a668f0107304669b0e257580`), isolated offline on `.NET 10.0` with a 10-line `WordsHelperShim.cs` (`ChinesePinYinSupport = false`, `removeDiacritics = false`).

Each benchmark ran 15 ABBA-interleaved samples after untimed warmups, rotating through an 8-input ring with anti-DCE `black_box` / `[NoInlining]` sinks and exact 64-bit output checksums verified across every runtime. For PowerToys, the 8-input ring held 8 distinct queries (`pwsh`, `fsm`, `set`, `env`, `win`, `cfg`, `dev`, `sys`). That detail matters because PowerToys C# stores a 1-entry `[ThreadStatic] PreparedFuzzyQueryThreadCache`; repeating one query would let C# skip query folding on 99% of calls.

I split the measurements into two tables because mixing pure compute with JSON serialization hides what is happening. Rust `--release` compiled with `opt-level = 3, lto = "thin"` on default `x86-64` without overflow checks, while Blood `--release --opt=3 --lto=thin` targeted `x86-64-v3` with checked integer overflow on by default.

| Workload | Mode | Original | Rust (`--release`) | Blood (`v0.0.26`) | TypeScript (Node 22) | Python 3.12 |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| `rangeset` 96 events | In-proc | `12.43 µs` (Rust) | `12.43 µs` | `12.85 µs` | `63.21 µs` | `641.40 µs` |
| `rangeset` 960 events | In-proc | `693.72 µs` (Rust) | `693.72 µs` | `772.81 µs` | `3,566.33 µs` | `41,836.15 µs` |
| `fuzzy` 64 items | In-proc | `40.11 µs` (C# `.NET 10`) | `41.22 µs` | `36.14 µs` | `315.29 µs` | `1,134.34 µs` |
| `fuzzy` 640 items | In-proc | `464.80 µs` (C# `.NET 10`) | `479.65 µs` | `449.99 µs` | `3,973.40 µs` | `13,323.44 µs` |
| `rangeset` 8 events | JSON FFI / `ctypes` | `6.63 µs` (Rust JSON) | `15.48 µs` | `39.24 µs` | `10.52 µs` | `77.94 µs` |
| `rangeset` 96 events | JSON FFI / `ctypes` | `83.50 µs` (Rust JSON) | `107.14 µs` | `155.41 µs` | `115.55 µs` | `947.71 µs` |
| `rangeset` 960 events | JSON FFI / `ctypes` | `1,268.09 µs` (Rust JSON) | `1,429.56 µs` | `1,818.88 µs` | `3,500.17 µs` | `43,263.54 µs` |
| `fuzzy` 8 items | JSON FFI / `ctypes` | `37.32 µs` (C# JSON) | `13.68 µs` | `39.78 µs` | `29.35 µs` | `174.31 µs` |
| `fuzzy` 64 items | JSON FFI / `ctypes` | `54.74 µs` (C# JSON) | `68.21 µs` | `159.37 µs` | `309.60 µs` | `1,285.38 µs` |
| `fuzzy` 640 items | JSON FFI / `ctypes` | `598.61 µs` (C# JSON) | `589.54 µs` | `1,239.28 µs` | `2,095.78 µs` | `13,360.17 µs` |

Inside the process with pre-parsed structs, Blood sat right alongside Rust and `.NET 10`. On 96 `rangeset` events, Blood finished in `12.85 µs` (`0.97x` Rust, `4.92x` faster than Node v22 TS, `49.92x` faster than Python 3.12). Scaling events 10x to 960 raised Rust `55.8x` and Blood `60.15x`, matching the real `O(E^2)` linear scan and shift inside `librespot`'s sorted `Vec<Range>`. On PowerToys `fuzzy`, Blood actually led in-process compute at both 64 items (`36.14 µs`, `1.11x` faster than C# `.NET 10` and `1.14x` faster than Rust) and 640 items (`449.99 µs`), with `10x` catalog ratios landing at `11.59x` (C#), `11.64x` (Rust), and `12.45x` (Blood).

Crossing the JSON-wrapped FFI boundary flipped that picture on small and JSON-heavy calls. On 8 `rangeset` events, Blood's Python `ctypes` shim took `39.24 µs` compared with `15.48 µs` for Rust `ctypes` and `10.52 µs` for V8 TypeScript JSON, paying roughly `24 µs` in UTF-8 validation and JSON parsing overhead before doing less than a microsecond of real work. On 640 `fuzzy` items over JSON FFI, Blood took `1,239.28 µs`, about `2.1x` slower than Rust's `589.54 µs` and C#'s `598.61 µs`, though still `10.78x` faster than Python's `13,360.17 µs`. Inspecting `port.blood` explains why: to match Python's strict integer checks and reject booleans or floats like `1.0`, `strict_u64` called `std.json.Value.encode(v.clone())` on every integer field just to inspect the encoded string for `.`, `e`, or `E`. That guarantees semantic fidelity, but it doubles allocation work at the JSON boundary.

## Scaling up to full standalone applications: CPU, RAM, page faults, and binary size

Single-function ports answer whether a compiler emits fast loops. They say nothing about startup time, heap retention, page faults, file I/O, or binary size. So the second round built two complete offline CLI applications with real file and `stdin` pipelines, config files, on-disk JSON state persistence, interactive `serve` daemons, exit-`0`/`2` error handling, and identical FNV-1a hashes across every implementation.

[`spotctl`](../examples/spotify-cli-app/README.md) combines three `librespot` subsystems: 128-bit `SpotifyId`/`SpotifyUri` Trezor 4x`u32` Base62 conversion, verbatim `ShuffleVec` anchored Fisher-Yates shuffling driven by a shared SplitMix64 RNG, and verbatim `RangeSet` streaming cache scheduling. It ships in five full CLIs (`spotctl-orig`, `spotctl-rust-parity`, `spotctl-blood`, `spotctl.ts`, `spotctl.py`), plus a bridged core unit passing `gate --release` (`11/11`) and `fuzz` (`0` divergences over 600 iterations).

[`cmdpal`](../examples/powertoys-cmdpal-cli/README.md) compiles all 11 unmodified files from `microsoft/PowerToys`'s `src/modules/cmdpal/Microsoft.CmdPal.Common/Text/` directly into `.NET 10.0 Release` with zero shims: 64-bit character Bloom filter (`BloomFilter.cs`), `SchemaId` (`835501781`), dual-field precomputed DP fuzzy matching, and persistent MRU execution history. It ships in six full CLIs (`csharp_orig`, `cmdpal-rust`, `cmdpal-rust-parity`, `cmdpal-blood`, `cmdpal.ts`, `cmdpal.py`), plus a bridged core unit passing `gate --release` (`12/12`) and `fuzz` (`0` divergences over 300 iterations).

To keep compiler flags honest, both apps include a `rust_parity` binary built with `RUSTFLAGS="-C target-cpu=x86-64-v3 -C overflow-checks=yes"` to match Blood's defaults. Because `/usr/bin/time` is absent on this Ubuntu 24.04 container, `bench_full_system.py` reads kernel `rusage` straight from `os.wait4(pid, 0)`, polls `/proc/<pid>/stat` every 2 ms for peak `%CPU`, reads `VmRSS` and `VmHWM` from `/proc/<pid>/status`, and queries Blood's own `std.perf.heap_*` counters via the daemon `MEM` and `STATS` commands.

| App and large workload | Metric | Blood (`v0.0.26`) | Rust (parity) | Rust (default) | C# `.NET 10` | TypeScript (Node 22) | Python 3.12 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `spotctl` (`20k` tracks / `40k` events) | Cold `--version` p50 (minflt) | `2.15 ms` (`192`) | `2.42 ms` (`212`) | `2.37 ms` (`213`) | n/a | `187.16 ms` (`18,464`) | `71.52 ms` (`2,995`) |
| `spotctl` (`4.02 MB` `state.json`) | Batch CPU / wall p50 | `129.28` / `169.83 ms` | `154.68` / `163.26 ms` | `150.86` / `159.91 ms` | n/a | `1,499.04` / `1,129.70 ms` | `2,800.60` / `2,849.17 ms` |
| `spotctl` | Batch peak RSS (minflt) | `25.4 MB` (`6,557`) | `17.5 MB` (`4,669`) | `17.5 MB` (`4,670`) | n/a | `137.5 MB` (`39,665`) | `41.8 MB` (`12,371`) |
| `spotctl` (`20k` warm `serve`) | `NEXT` p50 (steady RSS) | `3.13 ms` (`41.7 MB`) | `3.23 ms` (`48.7 MB`) | `3.23 ms` (`48.7 MB`) | n/a | `226.08 ms` (`97.4 MB`) | `540.74 ms` (`30.1 MB`) |
| `spotctl` | Marginal RSS (`2k` to `20k`) | `2,080 B/track` | `2,419 B/track` | `2,419 B/track` | n/a | `1,376 B/track` | `941 B/track` |
| `spotctl` | Stripped ELF (`gzip -9`) | `376 KB` (`191 KB`) | `456 KB` (`253 KB`) | `449 KB` (`250 KB`) | n/a | `23.6 KB` + `124.9 MB` | `20.7 KB` + stdlib |
| `cmdpal` (`25k` cmds / `500` ops) | Cold `--version` p50 (minflt) | `1.97 ms` (`193`) | `2.40 ms` (`213`) | `2.47 ms` (`212`) | `81.80 ms` (`5,246`) | `210.07 ms` (`18,400`) | `63.00 ms` (`2,914`) |
| `cmdpal` (`7.43 MB` `index.json`) | Batch CPU / wall p50 | `3.83` / `3.92 s` | `4.42` / `4.44 s` | `4.30` / `4.33 s` | `5.93` / `5.60 s` | `14.69` / `14.16 s` | `169.45` / `171.01 s` |
| `cmdpal` | Batch peak RSS (minflt) | `58.5 MB` (`14,933`) | `39.5 MB` (`11,075`) | `39.4 MB` (`11,073`) | `94.8 MB` (`32,590`) | `298.6 MB` (`84,021`) | `108.4 MB` (`29,969`) |
| `cmdpal` (`25k` warm `serve`) | `SEARCH` p50 (steady RSS) | `9.36 ms` (`61.1 MB`) | `10.61 ms` (`81.8 MB`) | `10.77 ms` (`81.8 MB`) | `11.59 ms` (`111.9 MB`) | `30.25 ms` (`117.0 MB`) | `360.85 ms` (`89.9 MB`) |
| `cmdpal` | Marginal RSS (`2.5k` to `25k`) | `2,455 B/cmd` | `3,302 B/cmd` | `3,302 B/cmd` | `2,982 B/cmd` | `1,654 B/cmd` | `3,221 B/cmd` |
| `cmdpal` | Stripped ELF (`gzip -9`) | `372 KB` (`188 KB`) | `469 KB` (`259 KB`) | `463 KB` (`257 KB`) | `120.2 KB` + `75.6 MB` | `18.7 KB` + `124.9 MB` | `16.5 KB` + stdlib |

A clear split showed up between cold startup, batch peak memory, and steady daemon memory. Blood started fastest on both apps (`1.97 ms` and `2.15 ms`, `192` to `193` minor page faults, `0` major faults), beat both Rust builds on stripped standalone ELF size (`16%` to `20%` smaller, linking only `libc`), and used the lowest total CPU time on every workload (`129.28 ms` vs `150.86 ms` Rust on `spotctl`; `3.83 s` vs `4.30 s` Rust and `5.93 s` `.NET 10` on `cmdpal`). Once the daemon stayed resident with zero disk I/O, Blood also beat Rust parity, default Rust, `.NET 10`, Node, and Python on both latency and steady RSS: `cmdpal-blood` served `25k` fuzzy searches in `9.36 ms` using `61.1 MB` RSS (`353,212` allocations, `214.10 MB` churn, `0` buffer copies), versus `10.61 ms` and `81.8 MB` for `cmdpal-rust-parity` and `11.59 ms` and `111.9 MB` for `.NET 10`.

Rust still won one-shot batch peak RSS (`17.5 MB` vs `25.4 MB` on `spotctl` Large; `39.4 MB` vs `58.5 MB` on `cmdpal` Large-Cat) and incurred fewer minor faults during batch serialization. Notice also the runtime footnotes for the non-ELF targets: `.NET 10`'s `40.4 KB` DLL and `79.8 KB` apphost rely on a `75.6 MB` shared runtime (`Microsoft.NETCore.App`), Node v22 brings a `124.9 MB` binary, and Python 3.12's `17.7 KB` launcher brings the shared stdlib and `libpython`.

## Three surprises from the trenches

The strangest anomaly appeared in `cmdpal` `large_ops` (`2.5k` commands, `5,000` operations). `cmdpal-blood` recorded the lowest CPU time of all six binaries (`3,058.5 ms` total CPU), yet its ABBA wall time exploded to `27,464.3 ms` at `11%` average CPU. Running `strace` on the binary explained it in one glance: Blood `v0.0.26`'s `std.sys.write_text` performs a crash-safe atomic write (`temp file -> fsync(fd) -> renameat -> fsync(dir)`), issuing 4 `fsync` calls per `cmdpal batch` and 2 per `spotctl session`. Rust's `fs::write`, `.NET`'s `File.WriteAllText`, Node's `fs.writeFileSync`, and Python's `Path.write_text` all issue `0` `fsync` calls. On the small workloads, those syncs pushed Blood's wall time past Rust even while CPU stayed identical (`11.24 ms` CPU vs `39.16 ms` wall on `cmdpal` Small). When I re-ran `cmdpal-blood` `large_ops` on a quiet disk without competing I/O, it finished in `3,081.5 ms` wall and `3,041.7 ms` CPU (`98.7%` average CPU, `7` voluntary context switches). Safety-by-default is good for config files, less so when you benchmark against non-durable buffered writes without noticing.

The second surprise came from differential fuzzing and Unicode. `blood-anything fuzz` intentionally mutates strings by appending Turkish dotted capital `İ` (`U+0130`, two UTF-8 bytes, code point `304`). Calling `.lower()` on `U+0130` expands it into two code points (`i` plus combining dot above `U+0307`), silently breaking index-aligned match highlight positions across languages. Indexing by Unicode scalar values (`u32`) and folding to uppercase kept all five `fuzzy` variants aligned, including `.NET`'s `char.IsUpper` behavior on `U+0130`. On `spotctl`, running `blood-anything fuzz --iterations 300 --shrink` during review caught a real bug in [`spot_core`'s `port.blood`](../examples/spotify-cli-app/blood/spot_core_py_run_spot_core/port.blood#L190-L202). Given `{"uris":[1],"seed":"00099","fs":100,"evs":[]}`, Python checked `uris` first and raised `ValueError("invalid uris")`, whereas Blood checked `seed` and `fs` first and threw `ValueError("invalid seed")`. The ShortLex shrinker reduced the counterexample to `{"seed":"0"}` (`21` bytes) with a `bt1_` replay witness. Moving the `uris` check above `seed` and `fs` fixed the divergence across 600 fresh fuzz iterations.

The third bug hit the TypeScript port of PowerToys' `BloomFilter.cs`. Upstream computes `(uint)ch * 0x45d9f3b` with silent 32-bit unsigned wrapping and sets two bits inside a 64-bit integer mask. JavaScript's IEEE-754 doubles and signed bitwise operators corrupt that multiply unless you use `Math.imul(ch, 0x45d9f3b) >>> 0` and split the 64-bit mask into unsigned 32-bit `(lo, hi)` halves.

## Where Blood fits today

Measured at `v0.0.26`, Blood is already practical for standalone CLI tools, long-lived stdin/stdout or service daemons, and coarse-grained native modules ported out of Python or Node.js. In `spotctl` and `cmdpal`, the Blood ELF binaries started faster than Rust, used less total CPU time than Rust and `.NET 10`, held less steady RAM in warm `serve` mode, and shipped in under `380 KB` stripped with `libc` as the only dependency.

Where it falls behind right now is easy to spot in the numbers: chatty micro-calls crossing a JSON-serialized FFI boundary (where `std.json.Value` parsing and strict integer checks erase sub-`10 µs` compute wins), peak RSS during one-shot batch serialization, and any write-heavy loop that assumes `std.sys.write_text` is buffered instead of `fsync`-backed.

All numbers, raw reproduction scripts, and interactive charts live in the repo: open [`docs/benchmarks.html`](benchmarks.html) for the Blood-themed graph dashboard, or inspect the source and `blood-anything` receipts under [`examples/spotify-audio-rangeset`](../examples/spotify-audio-rangeset/), [`examples/powertoys-cmdpal-fuzzy`](../examples/powertoys-cmdpal-fuzzy/), [`examples/spotify-cli-app`](../examples/spotify-cli-app/), and [`examples/powertoys-cmdpal-cli`](../examples/powertoys-cmdpal-cli/).
