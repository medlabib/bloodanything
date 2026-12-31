---
name: blood-anything
description: Incrementally migrate Python, TypeScript/JavaScript, and Go codebases to Blood with deterministic parity gating, provide {} effect harnesses, anti-cheat verification, and Micro-Wasm or native C ABI bridges.
---
# `blood-anything` Core Migration Loop

Always follow this strict loop — never skip a gate:

1. `blood-anything doctor --json` — probe the installed Blood alpha toolchain before writing any Blood code.
2. Read the live `blood guide` cards (`overview`, `language`, `ownership`, `effects`, `ffi`, `testing`, `traps`) — never rely on memorized syntax.
3. `blood-anything analyze <repo> [--profile -- <cmd>]` — rank pure/capturable hot paths and flag `BATCH_RECOMMENDED`, `keep`, and `blocked`.
4. `blood-anything record <repo> <unit> --from-tests -- <cmd>` — record ground-truth inputs, outputs, errors, and effect traces locked by `.blood-anything/manifest.lock`.
5. `blood-anything bridge <repo> <unit> [--target native|wasm] [--verify]` — scaffold `blood/<slug>/` (`package.blood`, `port.blood`, hash-locked `ffi_shim.blood` and `port_tests.blood`).
6. Edit **ONLY** `blood/<slug>/port.blood`.
7. Run `blood-anything audit <repo> <unit> --json` to inspect locked evidence; intact integrity alone is not a passing gate. Then `blood-anything gate <repo> <unit> [--verify]` — must pass all 5 stages (lockfile integrity, `blood check` + `blood test`, AST anti-cheat, 100% replay equivalence, optional `verify.spec`).
8. `blood-anything fuzz <repo> <unit> --shrink` — hunt edge-case divergences with minimal shrunk counterexamples.
9. `blood-anything bench <repo> <unit>` — verify ABBA latency and `10x` linearity before cut-over.
10. `blood-anything lift <repo> <unit>` — remove legacy path only with a current, passing evidence-bound `GateReceipt` and `0%` fallback rate.

## Hard Rules

- Never edit `.blood-anything/units/*/cases.jsonl`, `effects.jsonl`, or `manifest.lock`.
- Never edit hash-locked `package.blood`, `ffi_shim.blood`, or `port_tests.blood`.
- Never add `std.Unsafe`, `std.os.Libc`, `.Process`, or `.Net` to bypass porting.
- Never hardcode fixture inputs/outputs in `match` tables.
