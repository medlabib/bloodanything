# Five native-language automatic ports

The original, dependency-free scalar examples cover Go, C, C++, Rust and C#,
each with an arithmetic function and Boolean predicate, including typed locals, safe integer division and straight-line rebinding. They are meant as
small, reproducible oracles for the restricted integer profiles, not as
benchmarks or full-language translation examples.

From a disposable copy, with BloodAnything, Blood, Go, GCC/G++, rustc and the
.NET 8 SDK installed:

```sh
blood-anything auto-port-project .
blood-anything auto-port-project . --verify --limit 10
```

Verification builds each original source snapshot and its JSONL oracle and
runs real legacy recording, the Blood release gate, differential fuzzing and
an evidence audit. Verification never edits source.

The explicit grouped apply workflow adds guarded native dispatch to both
functions in each file, builds the host against its generated libraries, and
exercises Blood mode, legacy mode, and out-of-domain fallback:

```sh
blood-anything auto-port-file . c/score.c --apply -- python3 tests/check.py c
blood-anything auto-port-file . cpp/score.cpp --apply -- python3 tests/check.py cpp
blood-anything auto-port-file . rust/score.rs --apply -- python3 tests/check.py rust
blood-anything auto-port-file . csharp/Score.cs --apply -- python3 tests/check.py csharp
blood-anything auto-port-file . go/score.go --apply -- python3 tests/check.py go
blood-anything auto-port-recover . --apply
```

The checks use a Linux host and explicit link/load paths. For other projects,
adapt your own verification command to the reported integration requirements.
Generic lift remains intentionally blocked for bounded automatic ports.
