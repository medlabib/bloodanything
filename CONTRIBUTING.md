# Contributing to `blood-anything`

## Setup

Put these tools on `PATH`:

- Rust (Edition 2024)
- Blood compiler (`v0.0.26` tested; `~/.blood/bin/blood` or `BLOOD_BIN`)
- Clang 16+ for native `cdylib` builds
- LLD / `wasm-ld` for `wasm32-unknown-unknown` builds
- Python 3.12+ with `pytest`
- Node.js 22+ (with `--experimental-strip-types`)
- Go 1.22+ for `examples/go-rate-limiter` and `cgo` bridges
- `.NET 10` SDK for `examples/powertoys-cmdpal-fuzzy` and `examples/powertoys-cmdpal-cli`

## Checks before opening a PR

Host CI runs the locked Rust workspace tests and an offline CLI/MCP audit test without requiring Blood. Full behavioral verification still needs the supported Blood compiler and language runtimes. The integration tests resolve the repository relative to their own location; set `BLOOD_ANYTHING_BIN` to test a different executable.

```sh
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release --bin blood-anything
cargo build --bin blood-anything
pytest -q tests/test_mcp_v2.py
```

If you edit codegen, bridge templates, gate checks, or fuzzer runners, re-run the gates on the examples too:

```sh
BIN=./target/release/blood-anything
$BIN gate examples/py-json-normalizer normalizer_py_normalize_record --release
$BIN gate examples/ts-markdown-parser parser_ts_rendermarkdown --release
$BIN gate examples/go-rate-limiter limiter_go_simulatebucket --verify --release
$BIN gate examples/spotify-audio-rangeset rangeset_py_simulate_audio_stream --release
$BIN gate examples/powertoys-cmdpal-fuzzy fuzzy_py_rank_commands --release
$BIN gate examples/spotify-cli-app spot_core_py_run_spot_core --release
$BIN gate examples/powertoys-cmdpal-cli cmdpal_core_py_score_cmdpal_batch --release
```

And check the legacy test suites:

```sh
(cd examples/py-json-normalizer && pytest -q)
(cd examples/ts-markdown-parser && node --experimental-strip-types --test parser.test.mjs)
(cd examples/go-rate-limiter && go test ./...)
```

## Rules

- Keep Blood compiler version specifics inside `crates/blood-syntax` and `crates/blood-codegen`.
- Do not weaken lockfile SHA-256 verification or AST anti-cheat rules in `crates/gate`.
- Do not commit compiled binaries (`.so`, `.dylib`, `.dll`, `.wasm`, `spotctl-blood`, `cmdpal-blood`), `target/`, `bin/`, `obj/`, `workloads/`, `.ba_build_cache.sha256`, or `.blood-anything/tasks/`.
- Update the matching file in `docs/` when you change CLI flags, MCP tool schemas, or gate stages.
