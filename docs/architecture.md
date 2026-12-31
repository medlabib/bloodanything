# Architecture

`blood-anything` puts host migration orchestration in Rust and isolates Blood compiler syntax and codegen inside `crates/blood-syntax` and `crates/blood-codegen`.

## Workspace layout

```text
blood-anything/
├── assets/
│   ├── logo.png              # 512x512 Blood emblem
│   └── social-preview.png    # 1280x640 GitHub social preview banner
├── crates/
│   ├── core-types/           # Shared types, CanonicalValue, ManifestLock, atomic I/O
│   ├── blood-toolchain/      # Blood binary discovery, cached doctor probes, build/test runners
│   ├── blood-syntax/         # Token-based Blood parser and anti-cheat analyzer
│   ├── blood-codegen/        # Versioned package, ffi_shim, port_tests, and verify.spec generator
│   ├── analyzer/             # Tree-sitter static ranker and thread-local PEP 669 profiler
│   ├── recorder/             # Captures legacy I/O, exceptions, and Fs/Clock/Random/Env effects
│   ├── bridge/               # Scaffolds workspace and emits ctypes / Wasm ESM / cgo wrappers
│   ├── gate/                 # 5-stage verifier and build cache
│   ├── fuzzer/               # Persistent-daemon fuzzing, shrinking, bench, and lift
│   ├── mcp-server/           # Stateless MCP 2.0 (2026-07-28) stdio/HTTP server
│   └── cli/                  # blood-anything CLI binary
├── docs/                     # Architecture, CLI reference, MCP docs, interactive benchmarks.html
├── examples/                 # Verified Python, TypeScript, Go, librespot, and PowerToys ports
├── skills/                   # Bundled agent migration skills (core plus py/ts/go guides)
├── tests/                    # End-to-end MCP 2.0 integration tests
└── ui/cockpit.html           # Interactive MCP App UI (ui://blood-anything/cockpit)
```

## Five-stage gate (`crates/gate`)

Each `blood-anything gate` run executes five checks before writing a passing `GateReceipt` into `.blood-anything/manifest.lock`:

1. Lockfile and drift check. Verifies SHA-256 digests for the legacy source file, `cases.jsonl`, `effects.jsonl`, `package.blood`, `ffi_shim.blood`, `port_tests.blood`, and `port_spec_tests.blood` when present. Missing lock entries, hashes or files fail closed, as do empty or miscounted fixtures and invalid effect spans. Mismatches fail with `E_SOURCE_DRIFT`, `E_FIXTURE_TAMPERED`, or `E_HARNESS_TAMPERED`; no compiler is run on a failed integrity check. The same read-only check is exposed as `audit`.
2. Compiler and tests. Runs `blood --json check .` and `blood test` inside the unit's Blood package directory.
3. Token-based anti-cheat scan (`crates/blood-syntax`). Reads tokenized code (skipping comments so docs do not trigger false hits) and rejects forbidden capabilities (`E_FORBIDDEN_CAP`), stub markers (`todo`, `unimplemented`, `fixme_stub`, `panic_stub`, `blood_stub`, `"NotImplemented"` -> `E_STUB_DETECTED`), and hardcoded lookup tables.
4. Behavioral and trap replay. Builds the native `cdylib` or `wasm32-unknown-unknown` module (reusing `.ba_build_cache.sha256` when `package.blood`, `ffi_shim.blood`, `port.blood`, target, release flag, Blood version, and compiled artifact digest match), replays every recorded case, and requires exact canonical equality (including `-0.0 != +0.0` float bits and error type/message matching).
5. Optional model check (`--verify`). Runs `verify.spec` finite-state exploration from `port_spec_tests.blood` and saves `verify_status` (for example `proved`) on the `GateReceipt`.

## Gate receipt lifecycle

A gate attempt revokes its previous receipt before checking evidence. Recording, regenerating the bridge or tests, and retaining a new fuzz witness also revoke it. A new passing receipt binds the lock metadata, unit configuration, port, generated wrapper and compiled artifact with SHA-256. Both audit and lift recheck the locked files and receipt fingerprint; old receipts without this fingerprint require another gate. This detects local evidence drift, not malicious rewriting of the entire manifest or production traffic behavior. Do not treat it as a cryptographic signature or proof of runtime safety.

## Dual-target ABI and effect layers

| Target | Build output | Production layers | Replay layers | Host wrapper |
| --- | --- | --- | --- | --- |
| `native` | `libba_<slug>.so` (`.dylib`/`.dll`) and C header | `std.sys.SystemFs`, `Clock.Live`, `Random.Live`, `SystemEnv` | Recorded replay layers (`MemFs`, `BaReplayClock`, and others) | Python `ctypes` (`_FN_CACHE`, thread-local buffer) or Go `cgo` |
| `wasm` | `ba_<slug>.wasm` (`0` imports) | Sandboxed (`MemFs`, `Clock.Fixed`, and others) | Recorded replay layers via `*_call_replay` | Zero-dep ESM (reused scratch arena, `callBloodSync` and `callBlood`) |

`write_bytes` copies `payload.byte(i)` straight into `out_buf[i]` to skip intermediate `std.bytes.of_str` heap allocations.

## Canonical values and lossless serde

`CanonicalValue` (`crates/core-types`) keeps values exact across JSON process boundaries:

- `FloatBits`: serialized with raw IEEE-754 `u64` bits and deserialized losslessly from either an integer or a decimal/hex string (handles Node `BigInt` strings).
- Tagged JSON markers revived in `CanonicalValue::from_json`: `{"$bigint": ...}`, `{"$bytes": ...}`, `{"$float": ...}`, and `{"$undefined": true}`.

## Performance notes

- Cached `doctor` probes live in `doctor.json`, keyed by `(blood_raw_version, clang_version, wasm_ld_version)`.
- `.ba_build_cache.sha256` skips redundant `blood build` calls inside `gate`.
- Fuzzing and shrinking reuse one `NativeBridge` and one JSONL stdin/stdout Python or Node `OracleDaemon`.
- `bench` runs warmup, ABBA sampling, and the `10x` linearity check inside one process per runtime. On Wasm it seeds recorded effects via `*_call_replay`, or calls `callBloodSync` without `await` for pure units.
- MCP startup loads `blood guide` topics in parallel via `std::thread::scope`, and synchronous tool calls run on `tokio::task::spawn_blocking`.

## Planning, cut-over and experimental adapters

The shared CLI and MCP plan is read-only: it displays registered and candidate
units, dependency hints and evidence-bound next actions. Registration is
explicit. The cockpit uses that projection rather than inferring success from
historical counters.

Python/native and TypeScript/JavaScript Wasm source lift is syntax-aware and
limited to suitable top-level functions. Real lift requires a verification
command, stores a recovery backup, and restores the prior source on failure.
Rollback refuses to overwrite intervening edits. Native oracle integration for
C, C++, Rust, C# and Go is manual; the adapter is not a general transpiler.

A fuzz divergence revokes the current receipt even if no witness is retained.
Benchmark reports carry their evidence fingerprint and measurement scope;
the external oracle's JSONL IPC and the Blood bridge are different boundaries.
Unmeasured resource metrics are not estimated.
