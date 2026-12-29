---
name: port-ts-to-blood
description: Language guide for porting TypeScript and JavaScript modules to Blood Micro-Wasm.
---
# Porting TypeScript/JS to Blood (`--target wasm`)

- **Bridge:** Prioritizes `--target wasm` (`wasm32-unknown-unknown --emit cdylib`), generating a tiny freestanding `.wasm` module and zero-dependency ESM wrapper (`ba_<slug>_wasm.mjs` + `.d.ts`).
- **Memory views:** Always refresh `Uint8Array(ex.memory.buffer)` after `blood_alloc` calls because `memory.grow` detaches old views.
- **Effects:** Capture `Date.now`, `Math.random`, and `fs.readFileSync` into deterministic `provide { std.sys.MemFs, std.sys.Clock.Fixed }` tests.
- **Parity traps:** Distinguish `null` vs `undefined`, preserve `-0.0` vs `+0.0`, and remember JS strings use UTF-16 while Blood `str` is UTF-8.
