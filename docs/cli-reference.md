# CLI reference

Every subcommand runs through `blood-anything` (`./target/release/blood-anything`). Add `--json` for machine-readable output.

## `auto-port-project`

Read-only discovery of automatically eligible Python functions, or bounded
sequential stage-and-verify without modifying legacy callers.

```sh
blood-anything auto-port-project <PROJECT_ROOT> [--verify] [--limit 10] [--iterations 100] [--timeout 300]
```

## `auto-port`

Conservative deterministic automatic migration for typed, pure Python integer
functions. The default is a read-only preview. Explicit verify runs the existing
evidence pipeline; apply additionally requires a trusted verification command
and retains out-of-domain legacy behavior.

```sh
blood-anything auto-port <PROJECT_ROOT> <SOURCE_FILE> <SYMBOL> [--verify | --apply] [--resume] [--iterations 100] [--timeout 300] [-- <VERIFY_CMD...>]
```

See [automatic porting](automatic-porting.md) for all eight bounded profiles, supported syntax, native link/load and Go module requirements, and limitations.

## `doctor`

Checks installed `blood`, `clang`, `wasm-ld`, `python3`, `node`, and `go` binaries and runs compile/test probes. Probe results are cached under `~/.cache/blood-anything/probes/<version>/doctor.json`, keyed by toolchain versions.

```sh
blood-anything doctor [--json] [--skip-probes] [--save <PROJECT_ROOT>]
```

- `--skip-probes`: skip compile, link, and test smoke probes.
- `--save <PROJECT_ROOT>`: write the capability matrix to `<PROJECT_ROOT>/.blood-anything/doctor.json`.

## `analyze`

Ranks candidate functions statically with tree-sitter (Python, TypeScript/JavaScript, Go). With `--profile`, runs a thread-local PEP 669 exclusive-time profiler for Python or `--cpu-prof` for Node.

```sh
blood-anything analyze [PROJECT_ROOT] [--lang python|typescript|javascript|go] [--profile -- <CMD...>] [--json]
```

- `PROJECT_ROOT` defaults to `.`.

## `plan` and `register`

```sh
blood-anything plan <PROJECT_ROOT> [--limit 50]
blood-anything register <PROJECT_ROOT> <UNIT_SLUG_OR_ID>
```

Plan returns a read-only JSON migration ledger, current evidence constraints, advisory dependency candidates, and the recommended next tool. Register persists a selected candidate; ambiguous symbols are rejected. Neither executes legacy code.

## `record`

Captures inputs, return values, thrown errors, and effect traces (`Fs`, `Clock`, `Random`, `Env`) into JSONL fixtures pinned in `manifest.lock`.

```sh
blood-anything record <PROJECT_ROOT> <UNIT> [--from-tests -- <CMD...>] [--inputs <FILE.jsonl>] [--max-cases <N>] [--float-tolerance <F>] [--json]
```

- `--max-cases` defaults to `1000`.
- `--float-tolerance`: allows bounded floating-point tolerance instead of exact IEEE-754 bit equality.

## `bridge`

Scaffolds `blood/<slug>/` (`package.blood`, `port.blood`, locked `ffi_shim.blood`, `port_tests.blood`, and optional `port_spec_tests.blood`), updates `blood/workspace.blood`, and writes the host wrapper. Never overwrites an existing `port.blood`.

```sh
blood-anything bridge <PROJECT_ROOT> <UNIT> [--target native|wasm] [--verify] [--refresh-tests] [--json]
```

- `--verify`: include the `verify.spec` dependency and template.
- `--refresh-tests`: regenerate `port_tests.blood` after recording new cases or effects.

## `audit`

Read-only inspection of a registered unit's required lock entries, SHA-256 digests, fixture counts, effect spans, and receipt freshness. No compiler or artifact execution is needed.

```sh
blood-anything audit <PROJECT_ROOT> <UNIT> [--json]
```

The JSON report includes `integrity_ok`, `receipt_current`, `receipt_status` and structured failures. Exit status is 1 for invalid locked evidence, 0 for intact evidence even when a receipt is missing or stale. An intact audit is not a passing gate; inspect `receipt_current` before planning a lift.

## `gate`

Runs the 5-stage Blood verification gate and saves a `GateReceipt` in `.blood-anything/manifest.lock`. Exits non-zero if any stage fails. The previous receipt is revoked when verification starts; missing or incomplete lock evidence stops verification before compiler execution.

```sh
blood-anything gate <PROJECT_ROOT> <UNIT> [--verify] [--release] [--json]
```

- `--verify`: run `port_spec_tests.blood` model checking.
- `--release`: build the native `cdylib` or Wasm artifact with `--release` (cached by `.ba_build_cache.sha256`).

## `fuzz`

Runs differential fuzzing between the legacy implementation and the compiled Blood artifact using persistent JSONL oracle daemons and a reused `NativeBridge` (or Wasm daemon).

```sh
blood-anything fuzz <PROJECT_ROOT> <UNIT> [--iterations <N>] [--shrink] [--keep] [--seed <U64>] [--json]
```

- `--iterations` defaults to `100`.
- `--shrink`: shrink the first divergence with ShortLex reduction and try generating a `std.Tape` `bt1_` replay token.
- A divergence revokes a passing receipt even when not retained. `fuzz.json` records actual executed iterations and the verified evidence fingerprint when available.
- `--keep`: append shrunk counterexamples to `cases.jsonl` as regression witnesses.
- `--seed` defaults to `0`.

## `bench`

Requires a current passing gate. Runs warmed timing batches in ABBA order, checks pure sample outcomes before timing, and measures 10x scaling. The report includes its measurement boundaries and receipt fingerprint: legacy JSONL IPC vs local FFI or live effects vs replay is not an intrinsic language speedup. Unsupported legacy benchmarks return an error rather than synthetic timings.

```sh
blood-anything bench <PROJECT_ROOT> <UNIT> [--iters <N>] [--samples <N>] [--json]
```

- `--iters` defaults to `50` (minimum `10`).
- `--samples` defaults to `12` (minimum `5`).

## `lift`

Previews or replaces the bodies of verified top-level Python/native and TypeScript/JavaScript ESM/Wasm functions while retaining surrounding code, declarations, and default arguments. Unsupported shapes (including stateful methods, generators, and native generic lift) require reviewed manual integration or the separate guarded automatic-port workflow. Real cut-over requires a verification command and stores a local recovery backup. Its failure restores the original source.

```sh
blood-anything lift <PROJECT_ROOT> <UNIT> --dry-run
blood-anything lift <PROJECT_ROOT> <UNIT> -- <VERIFY_CMD...>
blood-anything rollback <PROJECT_ROOT> <UNIT> [--dry-run]
```

Rollback refuses to overwrite a source file edited since lift. Only the target source file is restored; a verification command must not mutate unrelated project files. Backup files are ignored by git.

## `mcp`

Starts the stateless MCP 2.0 (`2026-07-28`) server.

```sh
blood-anything mcp [--stdio | --http <ADDR:PORT>]
```
