# Automatic TypeScript → Blood / Wasm

An original, small numeric core showing deterministic translation of typed
exported functions to Blood. The Node 22+ ESM caller keeps the original function
body for inputs outside the signed 32-bit integer profile, including negative
zero, fractional numbers, larger integers, non-number values and legacy mode.

From a disposable copy of this directory, with the Blood compiler and
BloodAnything CLI installed:

```sh
blood-anything auto-port-project .
blood-anything auto-port-project . --verify --limit 3
blood-anything auto-port . score.ts weightedScore --apply --resume -- node --experimental-strip-types check.mjs
blood-anything rollback . score_ts_weightedscore
```

The other two exports, `isValid` and `absoluteCount`, can be independently
applied and rolled back. The checked-in test compares original and migrated
outputs using `Object.is`, which distinguishes negative zero and NaN.
The compatibility workflow runs actual record/build/gate/fuzz/audit, guarded
application checks, and exact-byte rollback for all three exports. This is a
bounded integer profile, not a general TypeScript compiler.
