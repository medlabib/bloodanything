<p align="center">
  <img src="assets/logo.png" alt="blood-anything logo" width="160" />
</p>

<h1 align="center">blood-anything</h1>

<p align="center">
  Evidence-gated incremental migration from existing codebases to <a href="https://github.com/anomalyco/blood">Blood</a>.
</p>

<p align="center">
  <a href="https://github.com/medlabib/bloodanything/actions/workflows/host-ci.yml"><img src="https://github.com/medlabib/bloodanything/actions/workflows/host-ci.yml/badge.svg" alt="Host harness CI" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-dc2626.svg" alt="License: MIT" /></a>
  <img src="https://img.shields.io/badge/rust-edition%202024-b7410e.svg" alt="Rust Edition 2024" />
  <img src="https://img.shields.io/badge/blood-v0.0.26%20%7C%20v0.0.28-991b1b.svg" alt="Blood v0.0.26 | v0.0.28" />
  <img src="https://img.shields.io/badge/targets-native%20cdylib%20%7C%20wasm32-7f1d1d.svg" alt="Targets: native cdylib | wasm32" />
  <img src="https://img.shields.io/badge/MCP-2026--07--28-450a0a.svg" alt="MCP 2026-07-28" />
</p>

<p align="center">
  <a href="https://medlabib.github.io/bloodanything/">Live site</a> ·
  <a href="https://github.com/medlabib/bloodanything/releases">Releases</a> ·
  <a href="#quickstart">Quickstart</a> ·
  <a href="#architecture">Architecture</a> ·
  <a href="#benchmarks">Benchmarks</a> ·
  <a href="https://medlabib.github.io/bloodanything/benchmarks.html">Interactive graph</a> ·
  <a href="https://medlabib.github.io/bloodanything/article.html">Benchmark article</a> ·
  <a href="https://medlabib.github.io/bloodanything/darkhttpd.html">darkhttpd port</a> ·
  <a href="#examples">Examples</a> ·
  <a href="docs/cli-reference.md">CLI</a> ·
  <a href="docs/mcp-and-skills.md">MCP 2.0</a> ·
  <a href="docs/architecture.md">Architecture docs</a>
</p>

---

`blood-anything` lets you port a codebase to Blood one function or module at a time while keeping legacy callers working. The idea comes from `erkamyaman/rust-anything`. It records legacy inputs, outputs, errors, and effect traces, scaffolds Blood packages with SHA-256-locked FFI shims and `provide {}` harnesses, checks every port through a 5-stage verifier, fuzzes for edge-case drift, measures comparable latency with explicitly scoped reports, and supports guarded cut-over of eligible legacy functions only after a current passing receipt exists.

## Automatic porting (experimental)

Deterministic frontends cover Python, typed TypeScript, ESM JavaScript, Go, C, C++, Rust, and C# for bounded pure scalar functions. They can preview, generate, record, verify and fuzz eligible integer-input functions with integer or boolean results. All eight profiles support opt-in guarded source cut-over when their integration requirements are met. Native verification compiles an original-source oracle and exposes the required link/load paths; Go cut-over needs a root module and cgo.
It does not translate unsupported constructs or claim arbitrary language coverage. Project previews expose supported profiles, limits, unsupported languages and manual next actions for agents.

```sh
blood-anything auto-port-project .
blood-anything auto-port-project . --verify --limit 10
blood-anything auto-port-project . --apply --limit 10 -- python3 check.py
# Inspect recovery anchors, then explicitly restore unchanged sources:
blood-anything auto-port-recover .
blood-anything auto-port-recover . --apply
# Apply every eligible function in one file as a guarded transaction:
blood-anything auto-port-file . math_core.py --apply -- python3 check.py
# Or target one function:
blood-anything auto-port . math_core.py weighted_score
blood-anything auto-port . math_core.py weighted_score --verify
blood-anything auto-port . math_core.py weighted_score --apply --resume -- python3 check.py
```

See the [automatic porting guide](docs/automatic-porting.md) and
reproducible [Python](examples/autoport-int/) [TypeScript](examples/autoport-ts/) and [JavaScript](examples/autoport-js/) showcases, plus the [compiled native language showcase](examples/autoport-native/). Native cut-over requires a link-aware application verification command; no arbitrary build-system configuration is rewritten. The command receives a versioned JSON cut-over contract with exact artifact paths and link/load requirements. The native showcase also demonstrates one-command project migration across all eight profiles.

## What it does

- Rust host harness across 11 crates. Compiler version details stay inside `crates/blood-syntax` and `crates/blood-codegen`, so Blood pre-alpha changes do not spill across the rest of the codebase.
- Native C ABI bridge (`cdylib`) for Python (`ctypes` with `_FN_CACHE` and a thread-local output buffer) and Go (`cgo`). Both call `blood_thread_enter()` and check `blood_last_trap_code()`.
- Micro-Wasm bridge (`wasm32-unknown-unknown --emit cdylib`) for TypeScript and JavaScript with zero imports, a reused scratch arena, and both `callBloodSync` and `callBlood` exports.
- Generated `provide {}` effect harnesses. Recorded filesystem, clock, random, and env calls replay deterministically under `MemFs` and `Clock.Fixed`. Native production calls bind live `std.sys.SystemFs`, `Clock.Live`, `Random.Live`, and `SystemEnv`.
- Read-only `plan` and `audit` in CLI and MCP: inspect candidates, dependency hints, evidence and next steps without a Blood installation.
- Manual JSONL oracle contracts for Rust, C, C++, C# and Go; verify and fuzz actual legacy behavior before manually integrating a generated native ABI.
- Syntax-aware lift for eligible Python and TS/JS functions, with a mandatory verification command and conflict-aware rollback.
- Five-stage `gate`: SHA-256 lockfile checks (including `port_spec_tests.blood`), `blood --json check` and `blood test`, token-based anti-cheat scans, 100% replay equality, and optional `verify.spec` model checking.
- Stateless MCP 2.0 (`2026-07-28`) server with `server/discover`, on-disk tasks (`io.modelcontextprotocol/tasks`), the `ui://blood-anything/cockpit` UI, and `io.modelcontextprotocol/skills` backed by live `blood guide` output and SHA-256 manifests.
- Lossless canonical JSON encoding that preserves IEEE-754 float bits (`-0.0 != +0.0`), `$bigint`, `$bytes`, `$float`, and `$undefined` across Python, Node, Rust, and Blood.

## Architecture

```mermaid
flowchart LR
    A["doctor<br/>(cached probes)"] --> B["analyze<br/>(tree-sitter + PEP 669)"]
    B --> C["record<br/>(cases + effects + lock)"]
    C --> D["bridge<br/>(Blood pkg + ABI + provide {})"]
    D --> E["gate<br/>(5-stage verifier + cache)"]
    E --> F["fuzz / bench<br/>(persistent daemons + ABBA)"]
    F --> G["lift<br/>(atomic swap + rollback)"]
```

| Crate | Path | Responsibility |
| --- | --- | --- |
| `blood-anything-core` | `crates/core-types` | Canonical values, lossless JSON/float-bits serde, lockfiles, state paths |
| `blood-anything-toolchain` | `crates/blood-toolchain` | Blood discovery, cached `doctor` compile probes, `check`/`test`/`build` runners |
| `blood-anything-syntax` | `crates/blood-syntax` | Token-based Blood parser, capability checks, stub scan |
| `blood-anything-codegen` | `crates/blood-codegen` | Versioned Blood package, `ffi_shim.blood`, `port_tests.blood`, and `verify.spec` generators |
| `blood-anything-analyzer` | `crates/analyzer` | Tree-sitter static ranker (Python, TS, Go) and thread-local PEP 669 profiler |
| `blood-anything-recorder` | `crates/recorder` | Captures inputs, return/throw outcomes, and Fs/Clock/Random/Env effect traces |
| `blood-anything-bridge` | `crates/bridge` | Scaffolds Blood workspace, compiles `cdylib`/Wasm, emits Python/TS/Go wrappers |
| `blood-anything-gate` | `crates/gate` | 5-stage verifier with `.ba_build_cache.sha256` build caching |
| `blood-anything-fuzzer` | `crates/fuzzer` | Persistent-daemon fuzzing, shrinking (`bt1_`), ABBA benchmarking, and guarded `lift` |
| `blood-anything-mcp` | `crates/mcp-server` | Stateless MCP 2.0 (`2026-07-28`) server over stdio and HTTP with task index and Cockpit UI |
| `blood-anything-cli` | `crates/cli` | `blood-anything` binary (`doctor` through `lift`, plus `mcp`) |

More detail is in [`docs/architecture.md`](docs/architecture.md).

## Prerequisites

- Rust (Edition 2024)
- Blood compiler (`v0.0.26` tested; on `PATH`, `~/.blood/bin/blood`, or `BLOOD_BIN`)
- Clang 16+ for native `cdylib` builds
- LLD / `wasm-ld` (`sudo apt-get install -y lld`) for `--target wasm`
- Python 3.12+, Node.js 22+, or Go 1.22+ depending on the repo you are porting

## Extending beyond built-in languages

Explicit native JSONL adapters can migrate pure functions from Rust, C, C++, C#, and Go through the same recorder, gate and differential harness. The bounded automatic frontends generate these contracts and isolated compiled oracles. More complex native functions still require manually supplied contracts.

## Install and build

Visit [Releases](https://github.com/medlabib/bloodanything/releases) for published host archives when available, or build from source. Verify downloaded archives against their matching `.sha256` file. Host packages do not bundle Blood; install a supported Blood compiler separately for compiler-dependent steps.

```sh
git clone https://github.com/medlabib/bloodanything.git
cd bloodanything
cargo build --release --locked --bin blood-anything
```

This outputs `./target/release/blood-anything`.

## Quickstart

```sh
BIN=./target/release/blood-anything

# 1. Probe the local Blood toolchain (cached after the first run)
$BIN doctor

# 2. Rank candidate functions (add --profile -- <cmd> to weight hot paths)
$BIN analyze examples/py-json-normalizer

# 3. Inspect the project and register the selected unit
$BIN plan examples/py-json-normalizer
$BIN register examples/py-json-normalizer normalizer_py_normalize_record

# Record deterministic cases and effect traces into manifest.lock
$BIN record examples/py-json-normalizer normalizer_py_normalize_record --from-tests -- pytest -q

# 4. Scaffold the Blood package, locked ABI shim, and host wrapper
$BIN bridge examples/py-json-normalizer normalizer_py_normalize_record

# 5. Inspect the locked evidence, implement port.blood, then run the 5-stage gate
$BIN audit examples/py-json-normalizer normalizer_py_normalize_record
$BIN gate examples/py-json-normalizer normalizer_py_normalize_record --release

# 6. Fuzz legacy vs Blood with ShortLex shrinking and std.Tape bt1_ tokens
$BIN fuzz examples/py-json-normalizer normalizer_py_normalize_record --iterations 100 --shrink

# 7. Run an ABBA benchmark with a 10x linearity check
$BIN bench examples/py-json-normalizer normalizer_py_normalize_record --iters 100 --samples 10

# 8. Dry-run first; real lift requires an explicit verify command
$BIN lift examples/py-json-normalizer normalizer_py_normalize_record --dry-run
```

A real lift requires `-- <command...>`; `rollback` restores the guarded backup without overwriting unrelated edits. Generic lift is limited to eligible Python and TypeScript/JavaScript functions. Use guarded `auto-port --apply` for all eight automatic profiles, never generic lift. An audit checks evidence integrity, not behavioral equivalence. A passing gate is still required before lift; receipts from earlier versions must be regenerated with the updated gate.

Every flag is listed in [`docs/cli-reference.md`](docs/cli-reference.md).

## Benchmarks

The tables below document earlier measured runs, not new 0.2.0 measurements. Comparison boundaries matter: IPC, FFI, and live/replayed effects are not equivalent in-process workloads. Current `bench` reports state their measurement scope and omit unmeasured resource metrics.

Open [`docs/benchmarks.html`](docs/benchmarks.html) in a browser for the interactive Blood-themed chart dashboard (CPU, wall time, cold start, warm `serve` p50/p99, peak and steady RSS, page faults, binary footprint, and 10x scaling).

Numbers below come from the release binary on Linux `x86_64` (4 vCPU, Blood `v0.0.26`, Rust `1.100.0`, `.NET 10.0.115`, Node `v22.23.5`, Python `3.12.16`):

| Stage / benchmark | Result |
| --- | --- |
| `doctor` (full probes, cached) | `125.3 ms` (6.82x faster than uncached `854.3 ms`) |
| `gate` (TS Wasm, release cached) | `1618.4 ms` (2.91x faster than `4703.6 ms`) |
| `fuzz` 20 iters (Python native) | `74.7 ms` (15.5x faster than `1160.1 ms`) |
| `bench` 100x10 (TS Wasm) | `435.4 ms` (5.86x faster than `2550.6 ms`) |
| `py-json-normalizer` (native) | legacy p50 `11.0µs` vs Blood p50 `2.0µs` (5.50x faster, `linearity_ok=true`) |
| `ts-markdown-parser` (Wasm, effect-seeded) | legacy p50 `20.0µs` vs Blood p50 `21.0µs` (0.95x parity, `linearity_ok=true`) |
| `spotify-audio-rangeset` (96-event session, native) | FFI: Python `878.0µs` vs Blood `90.0µs` (9.76x faster, `linearity_ok=true`); in-proc: Rust `12.43µs`, Blood `12.85µs`, TS `63.21µs`, Python `641.40µs` |
| `powertoys-cmdpal-fuzzy` (64-item palette, native) | FFI: Python `968.0µs` vs Blood `81.0µs` (11.95x faster, `linearity_ok=true`); in-proc: Blood `36.14µs`, C# `.NET 10` `40.11µs`, Rust `41.22µs`, TS `315.29µs`, Python `1134.34µs` |

### Full-app end-to-end benchmarks (`spotctl` and `cmdpal`, D1-D5)

Both apps are full runnable CLIs with file/`stdin`/`stdout` I/O, config parsing, on-disk state or index persistence, interactive `serve` daemons, and exit `0`/`2` error handling. Every variant matches canonical `state_hash` and `result_hash` output. Resource numbers come from `os.wait4` (`rusage`), 2 ms `/proc/<pid>` sampling, `strip`/`gzip -9`, and `blood-anything gate/fuzz/bench`:

| Full CLI app | Cold startup (`--version`) | Large end-to-end CPU / wall | Warm `serve` p50 (steady RSS) | Standalone ELF (stripped / `gzip -9`) | Core unit (`blood-anything`) |
| --- | ---: | ---: | ---: | ---: | --- |
| [`spotctl`](examples/spotify-cli-app/) (`librespot`, 20k tracks / 40k events) | Blood `2.15 ms` vs Rust `2.37 ms`, Python `71.5 ms`, Node `187.2 ms` | Blood `129.3 ms` CPU (`169.8 ms` wall\*) vs Rust `150.9 ms` (`159.9 ms`), Node `1.50 s`, Python `2.80 s` | Blood `3.13 ms` (`41.7 MB`) vs Rust `3.23 ms` (`48.7 MB`), Node `226.1 ms`, Python `540.7 ms` | Blood `376 KB` (`191 KB` gz) vs Rust `449 KB` (`250 KB` gz) | `11/11` PASS, `0` fuzz div., 32.70x (`20µs` vs `654µs`) |
| [`cmdpal`](examples/powertoys-cmdpal-cli/) (PowerToys `Text/`, 25k cmds / 500 ops) | Blood `1.97 ms` vs Rust `2.47 ms`, Python `63.0 ms`, `.NET 10` `81.8 ms`, Node `210.1 ms` | Blood `3.83 s` CPU (`3.92 s` wall) vs Rust `4.30 s` (`4.33 s`), `.NET 10` `5.93 s`, Node `14.69 s`, Python `169.45 s` | Blood `9.36 ms` (`61.1 MB`) vs Rust `10.77 ms` (`81.8 MB`), `.NET 10` `11.59 ms` (`111.9 MB`), Node `30.25 ms`, Python `360.85 ms` | Blood `372 KB` (`188 KB` gz) vs Rust `463 KB` (`257 KB` gz) | `12/12` PASS, `0` fuzz div., 25.02x (`60µs` vs `1501µs`) |

\*Blood `v0.0.26`'s `std.sys.write_text` performs atomic durable writes (`temp -> fsync -> renameat -> fsync`), verified with `strace`. Rust, `.NET`, Node, and Python use buffered writes with 0 `fsync` calls. On `cmdpal` `large_ops`, Blood's ABBA run stalled on disk `fsync` contention (`27,464 ms` wall, `3,058.5 ms` CPU); a quiet-disk repeat finished in `3,081.5 ms` wall and `3,041.7 ms` CPU. Default Blood builds target `x86-64-v3` with checked overflow; parity Rust builds add `-C target-cpu=x86-64-v3 -C overflow-checks=yes`. Shared runtime sizes: `.NET 10` `75.6 MB`, Node v22 `124.9 MB`, Python 3.12 `17.7 KB` launcher plus shared stdlib/`libpython`. Full tables are in each example's README.

### HTTP/1.1 static web server (`darkhttpd-blood`, Blood `v0.0.28`, D1-D5 loopback TCP)

Ported the core static-serving path of [`emikulic/darkhttpd`](https://github.com/emikulic/darkhttpd) (`darkhttpd/1.17.from.git` @ `71dd1e983d6b18b0d4cd6f80d07b7bb1e24c5df1`, ISC License) to Blood `0.0.28`, passing `7/7` E2E HTTP/1.1 parity tests across all six servers (plus `12/12` `gate --release`, `0` fuzz divergences, and `5.50x` core unit speedup: `4.0 µs` vs `22.0 µs`). See [`docs/darkhttpd.md`](https://medlabib.github.io/bloodanything/darkhttpd.html) for compiler catches (`worker_violation`, `linear_not_consumed`, `ffi: Ffi {}`) and caveats.

| Server | Cold first `200 OK` | `1 KB` KA p50 (req/s) | `64 KiB` KA p50 | `c=16` `1 KB` CPU ms/1k (`VmRSS`) | `c=16` `64 KiB` CPU ms/1k (`req/s`) | Stripped ELF (`gzip -9`) |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `darkhttpd-blood` (`0.0.28`) | `5.81 ms` | `186.9 µs` (`4,856`) | `201.9 µs` | `68.75 ms` (`2.78 MB`) | `79.17 ms` (`2,072.5`) | `588.2 KB` (`280.7 KB`) |
| `darkhttpd-rust-parity` | `3.77 ms` | `188.9 µs` (`4,487`) | `207.0 µs` | `79.17 ms` (`1.84 MB`) | `100.00 ms` (`2,041.5`) | `389.7 KB` (`192.3 KB`) |
| `darkhttpd-rust-default` | `3.77 ms` | `191.5 µs` (`3,900`) | `196.6 µs` | `75.00 ms` (`1.83 MB`) | `100.00 ms` (`1,973.6`) | `387.2 KB` (`191.4 KB`) |
| `darkhttpd-c` (`gcc -O2`) | `3.72 ms` | `239.7 µs` (`3,796`) | `264.2 µs` | `87.50 ms` (`1.01 MB`) | `87.50 ms` (`1,978.8`) | `55.6 KB` (`23.0 KB`) |
| `darkhttpd_node.mjs` (Node v22) | `130.15 ms` | `709.0 µs` (`1,166`) | `838.9 µs` | `475.00 ms` (`61.79 MB`) | `520.83 ms` (`1,559.7`) | `5.8 KB` + Node |
| `darkhttpd_py.py` (Python 3.12) | `98.72 ms` | `44,008.1 µs` (`22.6`)\* | `746.1 µs` | `687.50 ms` (`17.23 MB`) | `953.12 ms` (`1,255.1`) | `4.8 KB` + Python |

\*Python `44 ms` is Nagle + delayed ACK (`BaseHTTPRequestHandler.disable_nagle_algorithm = False`). Both Blood and C use `TCP_NODELAY` and `sendfile()` (vs Rust's `read()`/`write()`); C runs single-threaded `poll()` with access-log formatting to `/dev/null`, while Blood skips logging and keeps a warm 32-worker `PoolTasks` pool. Python's loopback client caps near `2,750 req/s` (`16–22%` server CPU on C/Blood/Rust).

## Examples

| Example | Language | Target | Gate status | Tests |
| --- | --- | --- | --- | --- |
| [`examples/tile-budget/`](examples/tile-budget/) | C (explicit oracle contract) | Native C ABI, manual cut-over | `12/12` PASS; 100 fuzz iterations, zero divergences | `python3 examples/tile-budget/verify.py` |
| [`examples/py-json-normalizer/`](examples/py-json-normalizer/) | Python | Native C ABI (`cdylib` + `ctypes`) | `6/6` PASS | `pytest -q` |
| [`examples/ts-markdown-parser/`](examples/ts-markdown-parser/) | TypeScript | Micro-Wasm (`wasm32`, `277 KB` raw / `100 KB` gzip) | `4/4` PASS (`MemFs` + `Clock.Fixed`) | `node --experimental-strip-types --test parser.test.mjs` |
| [`examples/go-rate-limiter/`](examples/go-rate-limiter/) | Go | Native C ABI (`cgo` + `verify.spec`) | `3/3` PASS (`verify.spec: proved`) | `go test ./...` |
| [`examples/spotify-audio-rangeset/`](examples/spotify-audio-rangeset/) | Python (+ Rust `librespot` orig and TS) | Native C ABI (`cdylib` + `ctypes`) | `20/20` PASS (`0` fuzz div.) | `pytest -q` and `node --experimental-strip-types --test rangeset.test.mjs` |
| [`examples/powertoys-cmdpal-fuzzy/`](examples/powertoys-cmdpal-fuzzy/) | Python (+ C# PowerToys orig, Rust, TS) | Native C ABI (`cdylib` + `ctypes`) | `20/20` PASS (`0` fuzz div.) | `pytest -q`, `dotnet run --project csharp_orig -c Release -- --verify`, `node --experimental-strip-types --test fuzzy.test.mjs` |
| [`examples/spotify-cli-app/`](examples/spotify-cli-app/) | Full CLI: Rust `librespot` orig, Rust parity, Blood ELF, TS, Python | Standalone CLI + Native C ABI core | `11/11` PASS (`0` fuzz div.) | `pytest -q` (5-variant E2E) and `bench_full_system.py` |
| [`examples/powertoys-cmdpal-cli/`](examples/powertoys-cmdpal-cli/) | Full CLI: C# `.NET 10` (11 verbatim `Text/*.cs`), Rust, Rust parity, Blood ELF, TS, Python | Standalone CLI + Native C ABI core | `12/12` PASS (`0` fuzz div.) | `pytest -q` (6-binary E2E) and `bench_full_system.py` |
| [`examples/darkhttpd-blood/`](examples/darkhttpd-blood/) | HTTP/1.1 Server: C `darkhttpd`, Blood `0.0.28`, Rust, Rust parity, Node v22, Python 3.12 | Standalone TCP ELF + Native C ABI core | `12/12` PASS (`0` fuzz div., 5.50x) | `pytest -q` (6-server E2E) and `bench_full_system.py` |

## MCP 2.0 server

Run the stateless MCP `2026-07-28` server over stdio or HTTP:

```sh
# stdio transport
./target/release/blood-anything mcp --stdio

# HTTP transport (POST http://127.0.0.1:8787/mcp)
./target/release/blood-anything mcp --http 127.0.0.1:8787
```

**HTTP security:** use loopback or stdio for trusted local clients. Non-loopback
binding requires `BLOOD_ANYTHING_HTTP_TOKEN` (at least 32 non-whitespace ASCII
characters); clients must send `Authorization: Bearer <token>`. Use a trusted
TLS reverse proxy for remote deployments. Requests with browser Origin headers
or mismatched loopback Host headers are rejected. This service can execute
trusted project code and commands; authentication is not a sandbox.

It exposes `auto_port_project`, `auto_port_file`, `auto_port_recover`, `auto_port`, `doctor`, `analyze`, `plan`, `register`, `register_adapter`, `record`, `bridge`, `audit`, `gate`, `fuzz`, `bench`, `lift`, `rollback`, and `cockpit`, plus `io.modelcontextprotocol/tasks`, `ui://blood-anything/cockpit`, and `io.modelcontextprotocol/skills` with live `blood guide` cards and SHA-256 manifests. See [`docs/mcp-and-skills.md`](docs/mcp-and-skills.md).

## Documentation

- [Live site (`medlabib.github.io/bloodanything`)](https://medlabib.github.io/bloodanything/): landing page, FAQ, and docs index
- [`docs/darkhttpd.md`](https://medlabib.github.io/bloodanything/darkhttpd.html): porting `emikulic/darkhttpd` to Blood `v0.0.28` with loopback TCP benchmarks
- [`docs/article.md`](https://medlabib.github.io/bloodanything/article.html): full write-up on porting `librespot` and PowerToys to Blood `v0.0.26`
- [`docs/benchmarks.html`](https://medlabib.github.io/bloodanything/benchmarks.html): interactive Blood-themed D1-D5 benchmark graph dashboard
- [Release and onboarding guide](docs/releasing.md): package verification, release automation, and agent setup
- [Native adapter contracts](docs/native-adapters.md): pure functions and JSONL oracles
- [Changelog](CHANGELOG.md): P1–P8 and compatibility notes
- [`docs/architecture.md`](docs/architecture.md): crate layout, 5-stage gate, anti-cheat rules, ABI, and effect replay
- [`docs/cli-reference.md`](docs/cli-reference.md): all CLI subcommands and flags
- [`docs/mcp-and-skills.md`](docs/mcp-and-skills.md): MCP `2026-07-28` tools, tasks, Cockpit UI, and dynamic skills
- [`blood-resource.json`](blood-resource.json): HOL `blood-resource-v1.1.0` manifest for Blood catalogs
- [`llms.txt`](llms.txt): structured index for AI coding agents and LLM search
- [`CITATION.cff`](CITATION.cff): citation metadata
- [`SECURITY.md`](SECURITY.md): vulnerability reporting and pre-alpha scope notes
- [`CONTRIBUTING.md`](CONTRIBUTING.md): setup and verification checklist

## License

MIT License. See [LICENSE](LICENSE).
