# Automatic ESM JavaScript → Blood / Wasm

An original pair of numeric budget functions. The static frontend infers a
single integer or boolean result kind without executing JavaScript and proves
JavaScript safe-integer representability over the signed-i32 guarded input
profile. The original source handles all other inputs and legacy mode.

From a disposable copy with Node 22+, Blood and BloodAnything installed:

```sh
blood-anything auto-port-project .
blood-anything auto-port-project . --verify --limit 2
blood-anything auto-port . energy.mjs energyBudget --apply --resume -- node check.mjs
blood-anything rollback . energy_mjs_energybudget
```

The pinned compiler workflow performs real record, build, gate, fuzz, audit,
guarded application and rollback for both exports. This is not a general
JavaScript compiler; unsupported effects, coercion inside the integer profile,
mixed result kinds and unproven arithmetic are refused.
