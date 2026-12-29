# Upstream Attribution

- **Project**: `microsoft/PowerToys` — Command Palette (`Microsoft.CmdPal.Common.Text`)
- **Repository**: https://github.com/microsoft/PowerToys
- **Commit SHA**: `2497df127931d6b9a668f0107304669b0e257580`
- **License**: MIT License (`Copyright (c) Microsoft Corporation. All rights reserved.`) — verbatim copy in [`LICENSE.PowerToys`](LICENSE.PowerToys)

## Verbatim Unmodified Upstream Files (Zero Shims, Zero Edits)

Copied directly from `src/modules/cmdpal/Microsoft.CmdPal.Common/Text/` into [`csharp_orig/Text/`](csharp_orig/Text/):

1. `BloomFilter.cs`
2. `IBloomFilter.cs`
3. `SymbolKind.cs`
4. `SymbolClassifier.cs`
5. `IStringFolder.cs`
6. `StringFolder.cs`
7. `FuzzyQuery.cs`
8. `FuzzyTarget.cs`
9. `IPrecomputedFuzzyMatcher.cs`
10. `PrecomputedFuzzyMatcherOptions.cs`
11. `PrecomputedFuzzyMatcher.cs`

## Full CLI Implementations

All 5 runnable `cmdpal` CLIs share identical flags, config/index/history persistence, 64-bit Bloom pre-filtering, `SchemaId`, DP scoring, MRU ranking, stdout JSON, `index_hash` / `result_hash` / `state_hash`, and exit `0`/`2` error handling:
- **Original C#**: `csharp_orig/` (`.NET 10.0 Release`, compiling all 11 verbatim Microsoft files)
- **Rust**: `rust_cli/` (standalone zero-dep Cargo crate; both default `--release` and `x86-64-v3` + `overflow-checks=yes` parity builds)
- **Blood**: `blood_cli/` (`cmdpal-blood` standalone ELF built with `blood build --release --opt=3 --lto=thin`) + `blood/cmdpal_core_py_score_cmdpal_batch/port.blood` verified via `blood-anything`
- **TypeScript**: `cmdpal.ts` (Node.js v22 `--experimental-strip-types`, exact `Math.imul` 32-bit lo/hi Bloom filter)
- **Python**: `cmdpal.py` + `cmdpal_core.py` (Python 3.12)
