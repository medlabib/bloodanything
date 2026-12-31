# Changelog

## 0.2.0 — migration integrity and agent workflow

- P1: Evidence audits and current, evidence-bound gate receipts; failed verification cannot leave an old passing receipt active.
- P2: Syntax-aware Python and TypeScript/JavaScript lifts with preflight refusal for unsupported cases, mandatory post-edit verification, and conflict-aware rollback.
- P3: Shared CLI/MCP migration ledger, explicit registration, candidate dependencies and next-step guidance.
- P4: Explicit pure native adapter contracts for C, C++, Rust, C# and Go, including recorded oracle inputs, native headers, fuzzing and measured benchmarking.
- P5: Real warmed ABBA measurements, explicitly scoped reports, gate-bound fuzz evidence and cross-platform host/compiler compatibility CI.
- P6: Read-only migration cockpit with project status, unit search, evidence inspection and next actions.
- P7: Reproducible original C tile-budget CLI with a manually linked Blood replacement, a real release gate and end-to-end differential parity.
- P8: Versioned host CLI archives, SHA-256 checksums, extraction smoke tests, draft release automation, updated contributor/agent onboarding, and explicit evidence sources for MCP drift recovery.

### Compatibility

Regenerate gate receipts before trusting old migrations. Automatic lift is
limited to supported Python and TypeScript/JavaScript functions; native
adapter integration is manual. Blood remains pre-alpha, and packaged host
binaries do not include the Blood compiler. The release workflow builds host
archives, not cross-platform guarantees for every compiler bridge or example.

Historical benchmark tables remain historical measurements; see the individual
example methodology. New reports accurately identify IPC and replay boundaries.
