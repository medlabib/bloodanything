---
name: port-python-to-blood
description: Language guide for porting Python functions and modules to Blood via Native C ABI cdylib and ctypes.
---
# Porting Python to Blood (`--target native`)

- **Bridge:** Emits `libba_<slug>.so` (`.dylib`/`.dll`) + `ba_<slug>.h` + Python `ctypes` wrapper calling `blood_thread_enter()` and checking `blood_last_trap_code()` immediately after every call.
- **Errors:** Map Python exceptions (`ValueError`, `KeyError`, `TypeError`) to `fail PortError { error_type: "ValueError", message: "..." }` with the exact original message text.
- **Types:** Use `i64`/`u64` carefully (Blood traps on `integer_overflow`; use `@overflow(wrap)` only when wrapping semantics are desired). Dynamic dicts/lists decode cleanly via `std.json.Cursor` or `std.json.decode<T>`.
- **Effects:** `time.time`/`time_ns` -> `std.sys.Clock`, `open`/`Path.read_text` -> `std.sys.Fs` tested via `provide { std.sys.MemFs }`, `os.getenv` -> `std.sys.Env`.
