# Upstream Attribution

- **Project**: `microsoft/PowerToys` — Command Palette (`cmdpal`) Extension SDK
- **Repository**: https://github.com/microsoft/PowerToys
- **Commit SHA**: `2497df127931d6b9a668f0107304669b0e257580`
- **License**: MIT License (`Copyright (c) Microsoft Corporation. All rights reserved.`) — verbatim copy in [`LICENSE.PowerToys`](LICENSE.PowerToys)

## Extracted / Isolated Files

1. [`csharp_orig/FuzzyStringMatcher.cs`](csharp_orig/FuzzyStringMatcher.cs)
   - Verbatim copy of `src/modules/cmdpal/extensionsdk/Microsoft.CommandPalette.Extensions.Toolkit/FuzzyStringMatcher.cs` (lines 1–1095) from `microsoft/PowerToys` @ `2497df127931d6b9a668f0107304669b0e257580`.
   - Zero modifications to the upstream file.
2. [`csharp_orig/WordsHelperShim.cs`](csharp_orig/WordsHelperShim.cs)
   - Minimal 10-line internal shim providing `ToolGood.Words.Pinyin.WordsHelper` stubs so the original C# file compiles cleanly offline on Linux `.NET 10.0` without the Windows/NuGet `ToolGood.Words.Pinyin` package.
   - `Program.cs` explicitly sets `FuzzyStringMatcher.ChinesePinYinSupport = false` and calls `FuzzyStringMatcher.ScoreFuzzyWithPositions(query, item, allowNonContiguousMatches: !contiguous, removeDiacritics: false)`.
3. Independently ported implementations for Python (`fuzzy.py`), TypeScript (`fuzzy.ts`), Rust (`rust_port/src/lib.rs`), and Blood (`blood/fuzzy_py_rank_commands/port.blood`) following PowerToys' exact DP scoring, bitset backtracking, contiguous scan, folding (`\`→`/`, uppercase), and rightmost tie-break rules.
