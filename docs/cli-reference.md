# CLI Reference

All commands are invoked through the `blood-anything` binary (`./target/release/blood-anything`). Pass `--json` to any subcommand for machine-readable JSON output.

## `doctor`

Checks installed `blood`, `clang`, `wasm-ld`, `python3`, `node`, and `go` toolchains and runs live compile/test probes (cached under `~/.cache/blood-anything/probes/<version>/doctor.json` keyed by toolchain versions).

```sh
blood-anything doctor [--json] [--skip-probes] [--save <PROJECT_ROOT>]
```

- `--skip-probes` — skip compile/link/test smoke probes.
- `--save <PROJECT_ROOT>` — write the capability matrix to `<PROJECT_ROOT>/.blood-anything/doctor.json`.

## `analyze`

Zero-LLM static ranking (tree-sitter for Python, TypeScript/JavaScript, and Go) with optional profiling (thread-local PEP 669 exclusive-time profiler for Python, `--cpu-prof` for Node).

```sh
blood-anything analyze [PROJECT_ROOT] [--lang python|typescript|javascript|go] [--profile -- <CMD...>] [--json]
```

- `PROJECT_ROOT` defaults to `.`.

## `record`

Captures inputs, return values, thrown errors, and effect traces (`Fs`, `Clock`, `Random`, `Env`) into lockfile-pinned JSONL fixtures.

```sh
blood-anything record <PROJECT_ROOT> <UNIT> [--from-tests -- <CMD...>] [--inputs <FILE.jsonl>] [--max-cases <N>] [--float-tolerance <F>] [--json]
```

- `--max-cases` defaults to `1000`.
- `--float-tolerance` optionally permits bounded floating-point tolerance (default is exact IEEE-754 bit equality).

## `bridge`

Scaffolds `blood/<slug>/` (`package.blood`, `port.blood`, hash-locked `ffi_shim.blood`, `port_tests.blood`, and optional `port_spec_tests.blood`), updates `blood/workspace.blood`, and generates host wrapper glue. Never overwrites an existing agent-edited `port.blood`.

```sh
blood-anything bridge <PROJECT_ROOT> <UNIT> [--target native|wasm] [--verify] [--refresh-tests] [--json]
```

- `--verify` — include `verify.spec` dependency and template.
- `--refresh-tests` — regenerate `port_tests.blood` after recording new cases/effects.

## `gate`

Runs the 5-stage deterministic verification gate and records a `GateReceipt` in `.blood-anything/manifest.lock`. Exits non-zero if any stage fails.

```sh
blood-anything gate <PROJECT_ROOT> <UNIT> [--verify] [--release] [--json]
```

- `--verify` — execute `port_spec_tests.blood` model checking.
- `--release` — compile native `cdylib` or Wasm artifact with `--release` (cached via `.ba_build_cache.sha256`).

## `fuzz`

Runs differential fuzzing comparing the legacy implementation against the compiled Blood artifact using persistent JSONL oracle daemons and a persistent `NativeBridge` (or Wasm daemon).

```sh
blood-anything fuzz <PROJECT_ROOT> <UNIT> [--iterations <N>] [--shrink] [--keep] [--seed <U64>] [--json]
```

- `--iterations` defaults to `100`.
- `--shrink` — minimize the first divergence with ShortLex reduction and attempt `std.Tape` `bt1_` replay token generation.
- `--keep` — append shrunk counterexamples to `cases.jsonl` as regression witnesses.
- `--seed` defaults to `0`.

## `bench`

Runs warmup, ABBA interleaved sampling, and a `10x` linearity check inside one process per runtime, plus raw/gzip-9 Wasm size reporting.

```sh
blood-anything bench <PROJECT_ROOT> <UNIT> [--iters <N>] [--samples <N>] [--json]
```

- `--iters` defaults to `50` (minimum effective `10`).
- `--samples` defaults to `12` (minimum effective `5`).

## `lift`

Replaces legacy function bodies once a passing `GateReceipt` exists with `fallback_rate == 0` and `shadow_mismatches == 0`. For TypeScript/JavaScript, emits synchronous `export function` wrappers using `callBloodSync` when `!func.is_async` and splices target line ranges to keep sibling code intact. Atomically rolls back if the verification command fails.

```sh
blood-anything lift <PROJECT_ROOT> <UNIT> [--dry-run] [--json] [-- <VERIFY_CMD...>]
```

## `mcp`

Starts the stateless MCP 2.0 (`2026-07-28`) server.

```sh
blood-anything mcp [--stdio | --http <ADDR:PORT>]
```
