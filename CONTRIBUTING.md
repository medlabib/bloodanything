# Contributing to `blood-anything`

Thank you for your interest in contributing to `blood-anything`.

## Development Setup

Ensure the following tools are available on `PATH`:

- **Rust** (Edition 2024 toolchain)
- **Blood** compiler (`v0.0.26` tested; `/home/<user>/.blood/bin/blood` or `BLOOD_BIN`)
- **Clang** 16+ (for native `cdylib` builds)
- **LLD / `wasm-ld`** (for `wasm32-unknown-unknown` builds)
- **Python 3.12+** with `pytest`
- **Node.js 22+** (with `--experimental-strip-types`)
- **Go 1.22+** (for `examples/go-rate-limiter` and `cgo` bridges)

## Verification Checklist

Run these checks before opening a pull request:

```sh
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release --bin blood-anything
cargo build --bin blood-anything
pytest -q tests/test_mcp_v2.py
```

When modifying codegen, bridge templates, gate logic, or fuzzer runners, also re-verify the examples:

```sh
BIN=./target/release/blood-anything
$BIN gate examples/py-json-normalizer normalizer_py_normalize_record --release
$BIN gate examples/ts-markdown-parser parser_ts_rendermarkdown --release
$BIN gate examples/go-rate-limiter limiter_go_simulatebucket --verify --release
```

And confirm legacy test suites remain green:

```sh
(cd examples/py-json-normalizer && pytest -q)
(cd examples/ts-markdown-parser && node --experimental-strip-types --test parser.test.mjs)
(cd examples/go-rate-limiter && go test ./...)
```

## Guidelines

- Keep Blood compiler version assumptions isolated inside `crates/blood-syntax` and `crates/blood-codegen`.
- Never bypass or weaken lockfile SHA-256 verification or AST anti-cheat rules in `crates/gate`.
- Avoid committing compiled binaries (`.so`, `.dylib`, `.dll`, `.wasm`), `.ba_build_cache.sha256`, or `.blood-anything/tasks/`.
- Update the matching doc in `docs/` when changing CLI flags, MCP tool schemas, or gate stages.
