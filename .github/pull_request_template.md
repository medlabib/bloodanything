## Summary

<!-- Describe what changed and why. -->

## Verification

- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo test --workspace`
- [ ] `cargo build --release --bin blood-anything && pytest -q tests/test_mcp_v2.py`
- [ ] Updated matching docs in `docs/` (if CLI flags, MCP schemas, or gate stages changed)
- [ ] Re-ran example gates if codegen, bridge templates, gate checks, or fuzzer runners changed (see [CONTRIBUTING.md](../CONTRIBUTING.md))
- [ ] No compiled binaries (`.so`, `.dylib`, `.dll`, `.wasm`), `target/`, `workloads/`, or `.ba_build_cache.sha256` committed
