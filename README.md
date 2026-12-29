<p align="center">
  <img src="assets/logo.png" alt="blood-anything logo" width="160" />
</p>

<h1 align="center">blood-anything</h1>

<p align="center">
  <strong>Deterministic incremental codebase migration harness for porting Python, TypeScript/JavaScript, and Go to the <a href="https://github.com/anomalyco/blood">Blood</a> programming language.</strong>
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-dc2626.svg" alt="License: MIT" /></a>
  <img src="https://img.shields.io/badge/rust-edition%202024-b7410e.svg" alt="Rust Edition 2024" />
  <img src="https://img.shields.io/badge/blood-v0.0.26-991b1b.svg" alt="Blood v0.0.26" />
  <img src="https://img.shields.io/badge/targets-native%20cdylib%20%7C%20wasm32-1f6feb.svg" alt="Targets: native cdylib | wasm32" />
  <img src="https://img.shields.io/badge/MCP-2026--07--28-238636.svg" alt="MCP 2026-07-28" />
</p>

<p align="center">
  <a href="#quickstart">Quickstart</a> ·
  <a href="#architecture">Architecture</a> ·
  <a href="#verified-benchmarks">Benchmarks</a> ·
  <a href="#examples">Examples</a> ·
  <a href="docs/cli-reference.md">CLI Reference</a> ·
  <a href="docs/mcp-and-skills.md">MCP 2.0 &amp; Skills</a> ·
  <a href="docs/architecture.md">Deep Dive</a>
</p>

---

**`blood-anything`** (inspired by `erkamyaman/rust-anything`) lets you port real-world repositories one function or module at a time without breaking legacy callers. It records exact inputs, outputs, errors, and effect traces, synthesizes Blood packages with hash-locked FFI shims and `provide {}` effect harnesses, gates every port through a 5-stage deterministic verifier, fuzzes with shrunk counterexamples, benchmarks apples-to-apples, and atomically lifts the legacy path once proven equivalent.

## Highlights

- **Version-isolated Blood harness in Rust (`11` workspace crates)** — host tooling stays stable across pre-alpha Blood compiler updates (`crates/blood-syntax`, `crates/blood-codegen`).
- **Dual-target bridges**:
  - **Native C ABI (`cdylib`)** for Python (`ctypes` with thread-local buffer reuse & `_FN_CACHE`) and Go (`cgo`), complete with `blood_thread_enter()` and `blood_last_trap_code()` checks.
  - **Freestanding Micro-Wasm (`wasm32-unknown-unknown --emit cdylib`)** for TypeScript/JavaScript with zero imports, a pre-allocated reusable scratch arena, and both synchronous (`callBloodSync`) and async (`callBlood`) exports.
- **Auto-synthesized `provide {}` effect harnesses** — recorded Fs, Clock, Random, and Env traces replay deterministically via `MemFs` / `Clock.Fixed` while native production calls bind live `std.sys.SystemFs`, `Clock.Live`, `Random.Live`, and `SystemEnv`.
- **5-stage tamper-evident `gate`**: lockfile SHA-256 verification (including `port_spec_tests.blood`), `blood --json check` + `blood test`, token-based AST anti-cheat scanning, 100% behavioral/trap replay, and optional `verify.spec` finite-state model checking.
- **Stateless MCP 2.0 (`2026-07-28`) server** — `server/discover`, durable `io.modelcontextprotocol/tasks`, interactive `ui://blood-anything/cockpit` app UI, and dynamic `io.modelcontextprotocol/skills` with live `blood guide` injection and SHA-256 manifests.
- **Lossless canonical serialization** — preserves exact IEEE-754 float bits (`-0.0 != +0.0`), `$bigint`, `$bytes`, `$float`, and `$undefined` round-trips across Python, Node, Rust, and Blood.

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
| `blood-anything-syntax` | `crates/blood-syntax` | Token-based Blood surface parser, capability & stub anti-cheat analysis |
| `blood-anything-codegen` | `crates/blood-codegen` | Version-isolated Blood package, `ffi_shim.blood`, `port_tests.blood`, & `verify.spec` codegen |
| `blood-anything-analyzer` | `crates/analyzer` | Tree-sitter static ranker (Python/TS/Go) + thread-local PEP 669 exclusive-time profiler |
| `blood-anything-recorder` | `crates/recorder` | Captures inputs, return/throw outcomes, and Fs/Clock/Random/Env effect traces |
| `blood-anything-bridge` | `crates/bridge` | Scaffolds Blood workspace, compiles `cdylib`/Wasm, emits Python/TS/Go wrappers |
| `blood-anything-gate` | `crates/gate` | 5-stage deterministic verifier with content-addressed `.ba_build_cache.sha256` |
| `blood-anything-fuzzer` | `crates/fuzzer` | Persistent-daemon differential fuzzing, shrinking (`bt1_`), ABBA bench, & guarded `lift` |
| `blood-anything-mcp` | `crates/mcp-server` | Stateless MCP 2.0 (`2026-07-28`) server over stdio and HTTP with task index & Cockpit UI |
| `blood-anything-cli` | `crates/cli` | `blood-anything` CLI entrypoint (`doctor` → `lift`, `mcp`) |

See [`docs/architecture.md`](docs/architecture.md) for full details.

## Prerequisites

- **Rust** (Edition 2024)
- **Blood** compiler (`v0.0.26` tested; on `PATH`, `~/.blood/bin/blood`, or via `BLOOD_BIN`)
- **Clang** 16+ (native `cdylib` builds)
- **LLD / `wasm-ld`** (`sudo apt-get install -y lld` for `--target wasm`)
- **Python 3.12+**, **Node.js 22+**, and/or **Go 1.22+** depending on the target repository

## Build

```sh
git clone https://github.com/medlabib/bloodanything.git
cd bloodanything
cargo build --release --bin blood-anything
```

Binary output: `./target/release/blood-anything`.

## Quickstart

```sh
BIN=./target/release/blood-anything

# 1. Verify toolchain capabilities (cached after first probe)
$BIN doctor

# 2. Rank candidate functions (optionally profile a real command)
$BIN analyze examples/py-json-normalizer

# 3. Record deterministic cases + effect traces and pin manifest.lock
$BIN record examples/py-json-normalizer normalizer_py_normalize_record --from-tests -- pytest -q

# 4. Scaffold Blood package, hash-locked ABI shim, and host wrapper
$BIN bridge examples/py-json-normalizer normalizer_py_normalize_record

# 5. Implement port.blood, then run the 5-stage verification gate
$BIN gate examples/py-json-normalizer normalizer_py_normalize_record --release

# 6. Differentially fuzz (with ShortLex shrinking & std.Tape bt1_ tokens)
$BIN fuzz examples/py-json-normalizer normalizer_py_normalize_record --iterations 100 --shrink

# 7. Run ABBA interleaved benchmark with 10x linearity verification
$BIN bench examples/py-json-normalizer normalizer_py_normalize_record --iters 100 --samples 10

# 8. Dry-run or atomically lift legacy callers (auto-rolls back on test failure)
$BIN lift examples/py-json-normalizer normalizer_py_normalize_record --dry-run
```

Full flag documentation is in [`docs/cli-reference.md`](docs/cli-reference.md).

## Verified Benchmarks

Measured on the release binary against the included examples:

| Stage / Benchmark | Result |
| --- | --- |
| `doctor` (full probes, cached) | `125.3 ms` (**6.82×** faster than uncached `854.3 ms`) |
| `gate` (TS Wasm, release cached) | `1618.4 ms` (**2.91×** faster than `4703.6 ms`) |
| `fuzz` 20 iters (Python native) | `74.7 ms` (**15.5×** faster than `1160.1 ms`) |
| `bench` 100×10 (TS Wasm) | `435.4 ms` (**5.86×** faster than `2550.6 ms`) |
| `py-json-normalizer` microbench (native) | legacy p50 `11.0µs` vs Blood p50 `2.0µs` — **5.50× faster** (`linearity_ok=true`) |
| `ts-markdown-parser` microbench (Wasm, effect-seeded) | legacy p50 `20.0µs` vs Blood p50 `21.0µs` — **0.95× parity** (`linearity_ok=true`) |
| `spotify-audio-rangeset` (96-event session, native) | FFI: Python `878.0µs` vs Blood `90.0µs` (**9.76× faster**, `linearity_ok=true`); in-proc: Rust `12.43µs` vs Blood `12.85µs` vs TS `63.21µs` vs Python `641.40µs` |
| `powertoys-cmdpal-fuzzy` (64-item palette, native) | FFI: Python `968.0µs` vs Blood `81.0µs` (**11.95× faster**, `linearity_ok=true`); in-proc: Blood `36.14µs` vs C# `.NET 10` `40.11µs` vs Rust `41.22µs` vs TS `315.29µs` vs Python `1134.34µs` |

### Full-Application End-to-End Benchmarks (`spotctl` & `cmdpal`, D1–D5)

Complete standalone runnable CLI applications (file/`stdin`/`stdout` I/O, config parsing, disk state/index persistence, interactive `serve` daemon, exit `0`/`2` errors, `100%` hash parity across every implementation, measured via `os.wait4` `rusage`, `/proc/<pid>` sampling, `strip`/`gzip -9`, and `blood-anything gate/fuzz/bench`):

| Full CLI App | Cold Startup (`--version`) | Large End-to-End CPU / Wall | Warm `serve` p50 (Steady RSS) | Standalone ELF (Stripped / `gzip -9`) | Core Unit (`blood-anything`) |
| --- | ---: | ---: | ---: | ---: | --- |
| [`spotctl`](examples/spotify-cli-app/) (`librespot`, 20k tracks / 40k events) | Blood **`2.15 ms`** vs Rust `2.37 ms`, Python `71.5 ms`, Node `187.2 ms` | Blood **`129.3 ms` CPU** (`169.8 ms` wall\*) vs Rust `150.9 ms` (`159.9 ms`), Node `1.50 s`, Python `2.80 s` | Blood **`3.13 ms`** (`41.7 MB`) vs Rust `3.23 ms` (`48.7 MB`), Node `226.1 ms`, Python `540.7 ms` | Blood **`376 KB`** (`191 KB` gz) vs Rust `449 KB` (`250 KB` gz) | `11/11` PASS, `0` fuzz div., **32.70×** (`20µs` vs `654µs`) |
| [`cmdpal`](examples/powertoys-cmdpal-cli/) (PowerToys `Text/`, 25k cmds / 500 ops) | Blood **`1.97 ms`** vs Rust `2.47 ms`, Python `63.0 ms`, `.NET 10` `81.8 ms`, Node `210.1 ms` | Blood **`3.83 s` CPU** (`3.92 s` wall) vs Rust `4.30 s` (`4.33 s`), `.NET 10` `5.93 s`, Node `14.69 s`, Python `169.45 s` | Blood **`9.36 ms`** (`61.1 MB`) vs Rust `10.77 ms` (`81.8 MB`), `.NET 10` `11.59 ms` (`111.9 MB`), Node `30.25 ms`, Python `360.85 ms` | Blood **`372 KB`** (`188 KB` gz) vs Rust `463 KB` (`257 KB` gz) | `12/12` PASS, `0` fuzz div., **25.02×** (`60µs` vs `1501µs`) |

\*Blood `v0.0.26`'s `std.sys.write_text` performs durable atomic writes (`fsync` + `renameat` + `fsync`), verified via `strace`, whereas Rust/`.NET`/Node/Python use non-durable buffered writes (see per-example READMEs for full `small`/`medium`/`large` tables, `large_ops` disk-flush variance, `x86-64-v3`/overflow-check notes, and `.NET 10` `72.1 MB` / Node `119.1 MB` shared runtime sizes).

## Examples

| Example | Language | Target | Gate Verification | Legacy Test Suite |
| --- | --- | --- | --- | --- |
| [`examples/py-json-normalizer/`](examples/py-json-normalizer/) | Python | Native C ABI (`cdylib` + `ctypes`) | `6/6` PASS | `pytest -q` |
| [`examples/ts-markdown-parser/`](examples/ts-markdown-parser/) | TypeScript | Micro-Wasm (`wasm32`, `277 KB` raw / `100 KB` gzip) | `4/4` PASS (`MemFs` + `Clock.Fixed`) | `node --experimental-strip-types --test parser.test.mjs` |
| [`examples/go-rate-limiter/`](examples/go-rate-limiter/) | Go | Native C ABI (`cgo` + `verify.spec`) | `3/3` PASS (`verify.spec: proved`) | `go test ./...` |
| [`examples/spotify-audio-rangeset/`](examples/spotify-audio-rangeset/) | Python (+ Rust `librespot` orig & TS) | Native C ABI (`cdylib` + `ctypes`) | `20/20` PASS (`0` fuzz divergences) | `pytest -q` & `node --experimental-strip-types --test rangeset.test.mjs` |
| [`examples/powertoys-cmdpal-fuzzy/`](examples/powertoys-cmdpal-fuzzy/) | Python (+ C# PowerToys orig, Rust & TS) | Native C ABI (`cdylib` + `ctypes`) | `20/20` PASS (`0` fuzz divergences) | `pytest -q`, `dotnet run --project csharp_orig -c Release -- --verify` & `node --experimental-strip-types --test fuzzy.test.mjs` |
| [`examples/spotify-cli-app/`](examples/spotify-cli-app/) | Full CLI: Rust `librespot` orig, Rust parity, Blood ELF, TS & Python | Standalone CLI + Native C ABI core | `11/11` PASS (`0` fuzz divergences) | `pytest -q` (5-variant CLI E2E parity) & `bench_full_system.py` |
| [`examples/powertoys-cmdpal-cli/`](examples/powertoys-cmdpal-cli/) | Full CLI: C# `.NET 10` (11 verbatim `Text/*.cs`), Rust, Rust parity, Blood ELF, TS & Python | Standalone CLI + Native C ABI core | `12/12` PASS (`0` fuzz divergences) | `pytest -q` (6-binary CLI E2E parity) & `bench_full_system.py` |

## MCP 2.0 Server

Run the stateless MCP `2026-07-28` server over stdio or HTTP:

```sh
# stdio transport
./target/release/blood-anything mcp --stdio

# HTTP transport (POST http://127.0.0.1:8787/mcp)
./target/release/blood-anything mcp --http 127.0.0.1:8787
```

Exposes `doctor`, `analyze`, `record`, `bridge`, `gate`, `fuzz`, `bench`, `lift`, and `cockpit`, plus `io.modelcontextprotocol/tasks`, `ui://blood-anything/cockpit`, and `io.modelcontextprotocol/skills` with live `blood guide` cards and SHA-256 manifests. See [`docs/mcp-and-skills.md`](docs/mcp-and-skills.md).

## Documentation

- [`docs/architecture.md`](docs/architecture.md) — Crate layout, 5-stage gate, anti-cheat rules, ABI & effect replay design
- [`docs/cli-reference.md`](docs/cli-reference.md) — Complete CLI subcommands and flags
- [`docs/mcp-and-skills.md`](docs/mcp-and-skills.md) — MCP `2026-07-28` tools, tasks, Cockpit UI, and dynamic skills
- [`CONTRIBUTING.md`](CONTRIBUTING.md) — Development setup and verification checklist

## License

Licensed under the [MIT License](LICENSE).
