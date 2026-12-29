# Architecture

`blood-anything` separates **host migration orchestration** (written in Rust for stability) from **Blood compiler specifics** (isolated inside `crates/blood-syntax` and `crates/blood-codegen`).

## Workspace Layout

```text
blood-anything/
├── assets/
│   ├── logo.png              # 512x512 project emblem
│   └── social-preview.png    # 1280x640 GitHub social preview banner
├── crates/
│   ├── core-types/           # Shared types, CanonicalValue, ManifestLock, atomic I/O
│   ├── blood-toolchain/      # Blood binary discovery, cached doctor probes, build/test runners
│   ├── blood-syntax/         # Token-based Blood parser & anti-cheat analyzer
│   ├── blood-codegen/        # Versioned package, ffi_shim, port_tests, & verify.spec generator
│   ├── analyzer/             # Tree-sitter static ranker + thread-local PEP 669 profiler
│   ├── recorder/             # Captures legacy I/O, exceptions, & Fs/Clock/Random/Env effects
│   ├── bridge/               # Scaffolds workspace & emits ctypes / Wasm ESM / cgo wrappers
│   ├── gate/                 # 5-stage deterministic verifier & build cache
│   ├── fuzzer/               # Persistent-daemon differential fuzzing, shrinking, bench, & lift
│   ├── mcp-server/           # Stateless MCP 2.0 (2026-07-28) stdio/HTTP server
│   └── cli/                  # `blood-anything` CLI binary
├── docs/                     # Architecture, CLI reference, MCP & skills docs
├── examples/                 # Verified Python, TypeScript, and Go end-to-end migrations
├── skills/                   # Bundled agent migration skills (core + py/ts/go guides)
├── tests/                    # End-to-end MCP 2.0 integration tests
└── ui/cockpit.html           # Interactive MCP App UI (`ui://blood-anything/cockpit`)
```

## Five-Stage Verification Gate (`crates/gate`)

Every `blood-anything gate` invocation enforces five sequential checks before issuing a passing `GateReceipt` in `.blood-anything/manifest.lock`:

1. **Cryptographic Lockfile & Drift Verification**
   Checks SHA-256 digests of the legacy source file, `cases.jsonl`, `effects.jsonl`, `package.blood`, `ffi_shim.blood`, `port_tests.blood`, and (when present) `port_spec_tests.blood`. Any unauthorized edit flags `E_SOURCE_DRIFT`, `E_FIXTURE_TAMPERED`, or `E_HARNESS_TAMPERED`.
2. **Compiler & Test Suite**
   Runs `blood --json check .` and `blood test` inside the unit's Blood package directory.
3. **Token-Based AST Anti-Cheat Scan (`crates/blood-syntax`)**
   Scans tokenized code (ignoring comments so documentation never causes false positives) to reject forbidden capabilities (`E_FORBIDDEN_CAP`), stub markers (`todo`, `unimplemented`, `fixme_stub`, `panic_stub`, `blood_stub`, `"NotImplemented"` → `E_STUB_DETECTED`), and hardcoded lookup tables.
4. **100% Behavioral & Trap Replay**
   Builds the native `cdylib` or `wasm32-unknown-unknown` module (reusing `.ba_build_cache.sha256` when `package.blood`, `ffi_shim.blood`, `port.blood`, target, release mode, and Blood version are unchanged), then replays every recorded case and verifies exact canonical equality (including `-0.0 != +0.0` float bits and error type/message matching).
5. **Optional Model Check (`--verify`)**
   Runs `verify.spec` finite-state exploration via `port_spec_tests.blood` and records `verify_status` (e.g., `proved`) on the `GateReceipt`.

## Dual-Target ABI & Effect Layers

| Target | Build Output | Production Layers | Replay Layers | Host Wrapper |
| --- | --- | --- | --- | --- |
| `native` | `libba_<slug>.so` (`.dylib`/`.dll`) + C header | `std.sys.SystemFs`, `Clock.Live`, `Random.Live`, `SystemEnv` | Recorded replay layers (`MemFs`, `BaReplayClock`, etc.) | Python `ctypes` (`_FN_CACHE`, thread-local buffer) / Go `cgo` |
| `wasm` | `ba_<slug>.wasm` (`0` imports) | Sandboxed (`MemFs`, `Clock.Fixed`, etc.) | Recorded replay layers via `*_call_replay` | Zero-dep ESM (reusable scratch arena, `callBloodSync` + `callBlood`) |

`write_bytes` copies `payload.byte(i)` directly into `out_buf[i]` to avoid intermediate `std.bytes.of_str` heap allocations.

## Canonical Values & Lossless Serde

`CanonicalValue` (`crates/core-types`) preserves exact semantics across JSON-based process boundaries:

- `FloatBits`: serialized with raw IEEE-754 `u64` bits (and deserialized losslessly from either integer or decimal/hex string, handling Node `BigInt` output).
- Special tagged markers revived in `CanonicalValue::from_json`: `{"$bigint": ...}`, `{"$bytes": ...}`, `{"$float": ...}`, and `{"$undefined": true}`.

## Performance Design

- **Cached `doctor` probes**: keyed by `(blood_raw_version, clang_version, wasm_ld_version)` in `doctor.json`.
- **Content-addressed build cache**: `.ba_build_cache.sha256` skips redundant `blood build` invocations in `gate`.
- **Persistent fuzzer/shrinker daemons**: reuses a single `NativeBridge` and JSONL stdin/stdout Python/Node `OracleDaemon` across iterations and ShortLex shrinking.
- **Single-process benchmarking**: warmup, ABBA sampling, and `10x` linearity verification execute inside one runtime process per side, seeding recorded effects on Wasm via `*_call_replay` or calling `callBloodSync` without `await` for pure units.
- **Parallel MCP guide loading & `spawn_blocking`**: startup fetches `blood guide` topics in parallel via `std::thread::scope`; blocking tool runs are offloaded from Tokio workers.
