---
name: port-go-to-blood
description: Language guide for porting Go packages and concurrent state machines to Blood via cgo and verify.spec.
---
# Porting Go to Blood (`--target native` + `verify.spec`)

- **Bridge:** Uses `cgo` with `runtime.LockOSThread()`, `C.blood_thread_enter()`, and immediate `C.blood_last_trap_code()` verification.
- **Stateful objects:** No mutable globals exist in Blood. Store `std.Storable` / `std.Portable` state in `std.hot` (`try_box_new_shared` -> opaque `u64` handle, `try_with_box_mut`, `try_box_drop`) with zero `std.Unsafe`.
- **Concurrency & proofs:** Translate goroutines/mutex invariants to Blood `scope`/`race`/`Mutex<T>` and model state transitions in `verify.Model<S, A>` checked with `blood-anything gate --verify`.
