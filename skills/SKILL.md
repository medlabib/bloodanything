---
name: blood-anything
description: Incrementally migrate existing codebases to Blood with source analysis and explicit native oracle contracts with deterministic parity gating, provide {} effect harnesses, anti-cheat verification, and Micro-Wasm or native C ABI bridges.
---
# `blood-anything` Core Migration Loop

Always follow this strict loop — never skip a gate:

1. `blood-anything doctor --json` — probe the installed Blood alpha toolchain before writing any Blood code.
2. Read the live `blood guide` cards (`overview`, `language`, `ownership`, `effects`, `ffi`, `testing`, `traps`) — never rely on memorized syntax.
3. `blood-anything analyze <repo> [--profile -- <cmd>]` — rank pure/capturable hot paths and flag `BATCH_RECOMMENDED`, `keep`, and `blocked`.
4. Run `blood-anything plan <repo>` and `blood-anything register <repo> <unit>` if not already registered. For a pure native adapter, use `register-adapter` with a trusted oracle contract and record using `--inputs <jsonl>`; see docs/native-adapters.md. Otherwise, `blood-anything record <repo> <unit> --from-tests -- <cmd>` — record ground-truth inputs, outputs, errors, and effect traces locked by `.blood-anything/manifest.lock`.
5. `blood-anything bridge <repo> <unit> [--target native|wasm] [--verify]` — scaffold `blood/<slug>/` (`package.blood`, `port.blood`, hash-locked `ffi_shim.blood` and `port_tests.blood`).
6. Edit **ONLY** `blood/<slug>/port.blood`.
7. Run `blood-anything audit <repo> <unit> --json` to inspect locked evidence; intact integrity alone is not a passing gate. Then `blood-anything gate <repo> <unit> [--verify]` — must pass all 5 stages (lockfile integrity, `blood check` + `blood test`, AST anti-cheat, 100% replay equivalence, optional `verify.spec`).
8. `blood-anything fuzz <repo> <unit> --shrink` — hunt edge-case divergences with minimal shrunk counterexamples.
9. `blood-anything bench <repo> <unit>` — verify ABBA latency and `10x` linearity before cut-over.
10. For an eligible Python/TypeScript/JavaScript source edit, first use `lift --dry-run`, then run lift with the explicit verification command documented by CLI help. For other languages, integrate manually and run full application parity tests. Use `rollback` if needed; never force over intervening edits.

## Hard Rules

- Never edit `.blood-anything/units/*/cases.jsonl`, `effects.jsonl`, or `manifest.lock`.
- Never edit hash-locked `package.blood`, `ffi_shim.blood`, or `port_tests.blood`.
- Never add `std.Unsafe`, `std.os.Libc`, `.Process`, or `.Net` to bypass porting.
- Never hardcode fixture inputs/outputs in `match` tables.

- Treat unknown measurements as unknown. Do not present IPC or replay timings as intrinsic language speedup.
- Use read-only `plan`/`audit` to inspect current evidence; a stale receipt, fuzz divergence, or unsupported cut-over is a stop condition.

## Deterministic autoport

Start with `auto-port-project <repo>` (MCP `auto_port_project`) to discover eligible candidates; explicitly verify a bounded batch if desired. For a pure annotated Python integer function, first try `auto-port <repo> <source.py> <symbol>` (MCP `auto_port`, preview mode). If supported, explicitly verify, then apply with a trusted verification command. Refusals require manual migration; never broaden the input domain, suppress a gate or overwrite a handwritten port. See docs/automatic-porting.md.
