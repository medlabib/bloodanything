# `blood-anything`

An incremental codebase migration harness (inspired by `erkamyaman/rust-anything`) for safely porting Python, TypeScript/JavaScript, and Go codebases into the **Blood** programming language (`anomalyco/blood`).

## Architecture

- **Host harness in Rust** (`11` workspace crates) — immune to Blood pre-alpha compiler churn.
- **Version-isolated Blood syntax & codegen** (`crates/blood-syntax`, `crates/blood-codegen`).
- **Dual-target bridges**: Native C ABI (`cdylib` + `ctypes` / `cgo` with `blood_thread_enter()` and `blood_last_trap_code()`) and freestanding Micro-Wasm (`wasm32-unknown-unknown --emit cdylib`).
- **Auto-synthesized `provide {}` effect harnesses** from recorded Fs/Clock/Random/Env traces.
- **5-stage `gate`**: lockfile SHA-256 verification, `blood --json check` + `blood test`, AST anti-cheat scan, 100% replay equivalence, and optional `verify.spec` finite-state model checking.
- **Stateless MCP 2.0 (`2026-07-28`) server**: `server/discover`, `io.modelcontextprotocol/tasks`, `io.modelcontextprotocol/ui` (`ui://blood-anything/cockpit`), and dynamic `io.modelcontextprotocol/skills` with live `blood guide` injection and SHA-256 manifests.

## CLI

```sh
blood-anything doctor [--json]
blood-anything analyze <repo> [--profile -- <cmd>]
blood-anything record <repo> <unit> [--from-tests -- <cmd>] [--inputs file.jsonl]
blood-anything bridge <repo> <unit> [--target native|wasm] [--verify]
blood-anything gate <repo> <unit> [--verify] [--release]
blood-anything fuzz <repo> <unit> [--shrink] [--keep]
blood-anything bench <repo> <unit>
blood-anything lift <repo> <unit> [--dry-run] [-- <test-cmd>]
blood-anything mcp [--stdio | --http 127.0.0.1:8787]
```

## Examples

- `examples/py-json-normalizer/` — Python → Blood Native C ABI (`cdylib` + `ctypes`)
- `examples/ts-markdown-parser/` — TypeScript → Blood Micro-Wasm (`wasm32-unknown-unknown` + `provide { std.sys.MemFs, std.sys.Clock.Fixed }`)
- `examples/go-rate-limiter/` — Go → Blood (`cgo` + `verify.spec` model check)
