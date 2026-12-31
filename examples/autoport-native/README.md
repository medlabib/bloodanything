# Five native-language automatic ports

The original, dependency-free scalar examples cover Go, C, C++, Rust and C#,
each with an arithmetic function and Boolean predicate. They are meant as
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
an evidence audit. No source cut-over is performed. Inspect the generated
native wrapper and oracle manifest before integrating a Blood function into
your application's own build.
