//! Scaffolds the Blood package (`package.blood`, `port.blood`, hash-locked `ffi_shim.blood`
//! and `port_tests.blood`), updates `blood/workspace.blood`, builds Native C ABI (`cdylib`)
//! or Micro-Wasm (`wasm32-unknown-unknown --emit cdylib`), and emits host-language wrappers
//! with `BLOOD_ANYTHING_MODE` (`legacy | shadow | blood`), thread registration, and trap checks.

use blood_anything_codegen::{adapter_for_version, blood_pkg_name, export_prefix};
use blood_anything_core::{
    BLOOD_WORKSPACE_DIR, BridgeTarget, LockedUnit, ManifestLock, SourceLang, UnitConfig,
    blood_pkg_dir, guard_project_path, load_cases, load_effects, load_unit_config, save_unit_config, sha256_file,
    write_atomic,
};
use blood_anything_toolchain::{BloodToolchain, native_cdylib_filename};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

#[derive(Debug, thiserror::Error)]
pub enum BridgeError {
    #[error("core error: {0}")]
    Core(#[from] blood_anything_core::CoreError),
    #[error("toolchain error: {0}")]
    Toolchain(#[from] blood_anything_toolchain::ToolchainError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("target unsupported: {0}")]
    UnsupportedTarget(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BridgeResult {
    pub unit_slug: String,
    pub target: BridgeTarget,
    pub pkg_dir: String,
    pub port_file: String,
    pub shim_file: String,
    pub tests_file: String,
    pub wrapper_file: String,
    pub workspace_file: String,
}

pub fn scaffold_bridge(
    project_root: &Path,
    unit_slug: &str,
    target_override: Option<BridgeTarget>,
    with_verify_spec: bool,
    toolchain: Option<&BloodToolchain>,
) -> Result<BridgeResult, BridgeError> {
    let mut unit = load_unit_config(project_root, unit_slug)?;
    let target = target_override.unwrap_or_else(|| unit.lang.default_bridge_target());
    if target != unit.lang.default_bridge_target() {
        return Err(BridgeError::UnsupportedTarget(format!("{} to {}",unit.lang.as_str(),target.as_str())));
    }
    unit.target = target;

    let blood_version = toolchain
        .map(|t| t.version.clone())
        .unwrap_or_else(|| "0.0.26".to_string());
    let adapter = adapter_for_version(&blood_version);

    let ws_dir = project_root.join(BLOOD_WORKSPACE_DIR);
    let pkg_dir = blood_pkg_dir(project_root, unit_slug);
    guard_project_path(project_root,&pkg_dir)?;
    guard_project_path(project_root,&ws_dir.join("workspace.blood"))?;
    fs::create_dir_all(&pkg_dir)?;

    let pkg_file = pkg_dir.join("package.blood");
    let port_file = pkg_dir.join("port.blood");
    let shim_file = pkg_dir.join("ffi_shim.blood");
    let tests_file = pkg_dir.join("port_tests.blood");
    let spec_file = pkg_dir.join("port_spec_tests.blood");
    for path in [&pkg_file,&port_file,&shim_file,&tests_file,&spec_file] {
        guard_project_path(project_root,path)?;
    }

    let cases = load_cases(project_root, unit_slug)?;
    let effects = load_effects(project_root, unit_slug)?;

    // Never clobber an existing agent-edited `port.blood`.
    if !port_file.exists() {
        write_atomic(&port_file, adapter.gen_port_skeleton(&unit).as_bytes())?;
    }

    let pkg_src = adapter.gen_package_blood(&unit, with_verify_spec);
    let shim_src = adapter.gen_ffi_shim(&unit);
    let tests_src = adapter.gen_port_tests(&unit, &cases, &effects);
    write_atomic(&pkg_file, pkg_src.as_bytes())?;
    write_atomic(&shim_file, shim_src.as_bytes())?;
    write_atomic(&tests_file, tests_src.as_bytes())?;

    let spec_hash = if with_verify_spec {
        if !spec_file.exists() {
            write_atomic(&spec_file, adapter.gen_verify_spec_template(&unit).as_bytes())?;
        }
        Some(sha256_file(&spec_file)?)
    } else {
        None
    };

    // Update `blood/workspace.blood` to include every subdirectory containing `package.blood`.
    let mut members = Vec::new();
    for entry in fs::read_dir(&ws_dir)?.flatten() {
        let p = entry.path();
        if p.is_dir() && p.join("package.blood").exists() {
            let name=entry.file_name().to_string_lossy().to_string();
            blood_anything_core::validate_unit_slug(&name)?;
            guard_project_path(project_root,&p.join("package.blood"))?;
            members.push(name);
        }
    }
    members.sort();
    let workspace_file = ws_dir.join("workspace.blood");
    write_atomic(
        &workspace_file,
        adapter.gen_workspace_blood(&members).as_bytes(),
    )?;

    // Emit host-language wrapper glue (`ctypes`, TS/ESM Wasm loader, or Go `cgo`).
    let wrapper_path = match (unit.lang, target) {
        (SourceLang::Python, BridgeTarget::Native) => {
            let p = pkg_dir.join(format!("ba_{}_wrapper.py", unit.slug));
            write_atomic(&p, generate_python_ctypes_wrapper(&unit).as_bytes())?;
            p
        }
        (SourceLang::TypeScript | SourceLang::JavaScript, BridgeTarget::Wasm) => {
            let p = pkg_dir.join(format!("ba_{}_wasm.mjs", unit.slug));
            let dts = pkg_dir.join(format!("ba_{}_wasm.d.ts", unit.slug));
            write_atomic(&p, generate_ts_wasm_wrapper(&unit).as_bytes())?;
            let declarations = generate_ts_wasm_dts(&unit);
            write_atomic(&dts, declarations.as_bytes())?;
            // NodeNext resolves .mjs imports to .d.mts rather than .d.ts.
            write_atomic(&pkg_dir.join(format!("ba_{}_wasm.d.mts", unit.slug)), declarations.as_bytes())?;
            p
        }
        (SourceLang::Go, BridgeTarget::Native) => {
            let p = pkg_dir.join(format!("ba_{}_cgo.go", unit.slug));
            write_atomic(&p, generate_go_cgo_wrapper(&unit).as_bytes())?;
            p
        }
        (_, BridgeTarget::Native) => {
            // A portable C ABI contract is consumable by C/C++, Rust FFI and C# P/Invoke.
            // The host application owns allocation, thread hygiene and integration.
            let p = pkg_dir.join(format!("ba_{}_host.h", unit.slug));
            let prefix=export_prefix(&unit.slug);
            let header=format!(r#"/* Generated native adapter contract. Pass UTF-8 function name and JSON argument array.
 * Check blood_last_trap_code immediately after each call; rc=2 requests a larger buffer.
 * rc=0 returns a JSON value; rc=1 returns a JSON error. Register each host thread first.
 */
#pragma once
#include <stdint.h>
#include <stddef.h>
#ifdef __cplusplus
extern "C" {{
#endif
int32_t blood_thread_enter(void);
void blood_thread_leave(void);
int32_t blood_last_trap_code(void);
const char *blood_last_trap_msg(void);
int32_t {prefix}_call(const uint8_t *, size_t, const uint8_t *, size_t,
    uint8_t *, size_t, uint32_t *);
#ifdef __cplusplus
}}
#endif
"#);
            write_atomic(&p,header.as_bytes())?;
            p
        }
        _ => return Err(BridgeError::UnsupportedTarget(target.as_str().into())),

    };

    unit.wrapper_file = Some(
        wrapper_path
            .strip_prefix(project_root)
            .unwrap_or(&wrapper_path)
            .to_string_lossy()
            .replace('\\', "/"),
    );
    let artifact_name = match target {
        BridgeTarget::Native => native_cdylib_filename(&blood_pkg_name(&unit.slug)),
        BridgeTarget::Wasm => format!("{}.wasm", blood_pkg_name(&unit.slug)),
    };
    unit.bridge_artifact = Some(
        pkg_dir
            .join(&artifact_name)
            .strip_prefix(project_root)
            .unwrap_or(&pkg_dir.join(&artifact_name))
            .to_string_lossy()
            .replace('\\', "/"),
    );
    save_unit_config(project_root, &unit)?;

    // Record tamper-evident SHA-256 digests of generated harness files in `manifest.lock`.
    let mut lock = ManifestLock::load(project_root)?;
    lock.blood_version = blood_version;
    let source_sha = sha256_file(&project_root.join(&unit.source_file)).unwrap_or_default();
    let pkg_hash = sha256_file(&pkg_file)?;
    let shim_hash = sha256_file(&shim_file)?;
    let tests_hash = sha256_file(&tests_file)?;

    let entry = lock.units.entry(unit_slug.to_string()).or_insert_with(|| LockedUnit {
        source_sha256: source_sha,
        cases_sha256: String::new(),
        case_count: cases.len(),
        effects_sha256: String::new(),
        package_blood_sha256: None,
        ffi_shim_sha256: None,
        port_tests_sha256: None,
        port_spec_tests_sha256: None,
        float_tolerance: None,
        min_test_count: 0,
        gate_receipt: None,
    });
    entry.gate_receipt = None;
    entry.package_blood_sha256 = Some(pkg_hash);
    entry.ffi_shim_sha256 = Some(shim_hash);
    entry.port_tests_sha256 = Some(tests_hash);
    if spec_hash.is_some() {
        entry.port_spec_tests_sha256 = spec_hash;
    }
    lock.save(project_root)?;

    Ok(BridgeResult {
        unit_slug: unit.slug,
        target,
        pkg_dir: pkg_dir.display().to_string(),
        port_file: port_file.display().to_string(),
        shim_file: shim_file.display().to_string(),
        tests_file: tests_file.display().to_string(),
        wrapper_file: wrapper_path.display().to_string(),
        workspace_file: workspace_file.display().to_string(),
    })
}

/// Regenerates the hash-locked `port_tests.blood` after new cases/effects are recorded.
pub fn refresh_port_tests(
    project_root: &Path,
    unit_slug: &str,
    blood_version: &str,
) -> Result<(), BridgeError> {
    let unit = load_unit_config(project_root, unit_slug)?;
    let cases = load_cases(project_root, unit_slug)?;
    let effects = load_effects(project_root, unit_slug)?;
    let adapter = adapter_for_version(blood_version);
    let pkg_dir = blood_pkg_dir(project_root, unit_slug);
    let tests_file = pkg_dir.join("port_tests.blood");
    write_atomic(
        &tests_file,
        adapter.gen_port_tests(&unit, &cases, &effects).as_bytes(),
    )?;
    let tests_hash = sha256_file(&tests_file)?;
    let mut lock = ManifestLock::load(project_root)?;
    if let Some(entry) = lock.units.get_mut(unit_slug) {
        entry.gate_receipt = None;
        entry.port_tests_sha256 = Some(tests_hash);
    }
    lock.save(project_root)?;
    Ok(())
}

/// Compile the bridged Blood package into either a native `cdylib` + C header or `.wasm`.
pub fn compile_bridge(
    project_root: &Path,
    unit_slug: &str,
    toolchain: &BloodToolchain,
    release: bool,
) -> Result<std::path::PathBuf, BridgeError> {
    let unit = load_unit_config(project_root, unit_slug)?;
    let pkg_dir = blood_pkg_dir(project_root, unit_slug);
    let pkg_name = blood_pkg_name(&unit.slug);

    match unit.target {
        BridgeTarget::Native => {
            let out_lib = pkg_dir.join(native_cdylib_filename(&pkg_name));
            let out_hdr = pkg_dir.join(format!("{pkg_name}.h"));
            toolchain.build_cdylib(&pkg_dir, &pkg_name, &out_lib, Some(&out_hdr), release)?;
            Ok(out_lib)
        }
        BridgeTarget::Wasm => {
            let out_wasm = pkg_dir.join(format!("{pkg_name}.wasm"));
            toolchain.build_wasm_cdylib(&pkg_dir, &pkg_name, &out_wasm, release)?;
            Ok(out_wasm)
        }
    }
}

fn generate_python_ctypes_wrapper(unit: &UnitConfig) -> String {
    let prefix = export_prefix(&unit.slug);
    let lib_name = native_cdylib_filename(&blood_pkg_name(&unit.slug));
    format!(
        r##""""Generated by blood-anything — Python ctypes bridge for `{unit_id}`.

Enforces:
- Lazy foreign thread registration (`blood_thread_enter` / `blood_thread_leave`)
- Immediate `blood_last_trap_code()` check after every FFI call
- Two-Pass Scratch Buffer ABI (auto-resizes on return code `2`)
- Runtime switch via `BLOOD_ANYTHING_MODE` (`legacy` | `shadow` | `blood`)
"""
from __future__ import annotations

import atexit
import ctypes
import json
import os
import threading
from pathlib import Path
from typing import Any, Callable

_LIB_PATH = Path(__file__).resolve().parent / "{lib_name}"
_LIB = ctypes.CDLL(str(_LIB_PATH))

_LIB.{prefix}_call.argtypes = [
    ctypes.POINTER(ctypes.c_uint8),
    ctypes.c_size_t,
    ctypes.POINTER(ctypes.c_uint8),
    ctypes.c_size_t,
    ctypes.POINTER(ctypes.c_uint8),
    ctypes.c_size_t,
    ctypes.POINTER(ctypes.c_uint32),
]
_LIB.{prefix}_call.restype = ctypes.c_int32

_LIB.blood_thread_enter.argtypes = []
_LIB.blood_thread_enter.restype = ctypes.c_int32
_LIB.blood_thread_leave.argtypes = []
_LIB.blood_thread_leave.restype = None
_LIB.blood_last_trap_code.argtypes = []
_LIB.blood_last_trap_code.restype = ctypes.c_int32
_LIB.blood_last_trap_msg.argtypes = []
_LIB.blood_last_trap_msg.restype = ctypes.c_char_p

_TLS = threading.local()
_FN_CACHE: dict[str, tuple[Any, int]] = {{}}


class BloodRuntimeTrapError(RuntimeError):
    """Raised when the Blood cdylib encounters a runtime trap (overflow, bounds, UTF-8)."""


class BloodPortedError(Exception):
    """Raised when the ported Blood function signals `fails {{ PortError }}`."""
    def __init__(self, error_type: str, message: str):
        super().__init__(message)
        self.error_type = error_type
        self.message = message


def _ensure_thread_entered() -> None:
    if not getattr(_TLS, "blood_entered", False):
        rc = _LIB.blood_thread_enter()
        if rc != 0:
            raise BloodRuntimeTrapError(f"blood thread registration failed rc={{rc}}")
        _TLS.blood_entered = True
        _TLS.out_cap = 4096
        _TLS.out_arr = (ctypes.c_uint8 * 4096)()
        _TLS.actual = ctypes.c_uint32(0)
        atexit.register(_safe_leave)


def _safe_leave() -> None:
    if getattr(_TLS, "blood_entered", False):
        _TLS.blood_entered = False
        _LIB.blood_thread_leave()


def _as_u8_buf(data: bytes):
    n = len(data)
    if n == 0:
        return (ctypes.POINTER(ctypes.c_uint8)(), 0)
    arr = (ctypes.c_uint8 * n).from_buffer_copy(data)
    return (arr, n)


def call_blood(fn_name: str, *args: Any) -> Any:
    """Invoke the compiled Blood port over the C ABI with TLS buffer reuse and trap verification."""
    _ensure_thread_entered()
    fn_entry = _FN_CACHE.get(fn_name)
    if fn_entry is None:
        name = fn_name.encode("utf-8")
        if len(name) > 1024 * 1024:
            raise BloodRuntimeTrapError("Blood function name exceeds size budget")
        fn_entry = _as_u8_buf(name)
        if len(_FN_CACHE) < 1024:
            _FN_CACHE[fn_name] = fn_entry
    fn_buf, fn_len = fn_entry
    args_bytes = json.dumps(list(args), ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    if len(args_bytes) > 64 * 1024 * 1024:
        raise BloodRuntimeTrapError("Blood input exceeds size budget")
    args_buf, args_len = _as_u8_buf(args_bytes)

    actual = _TLS.actual
    for _ in range(4):
        out_arr = _TLS.out_arr
        cap = _TLS.out_cap
        actual.value = 0
        rc = _LIB.{prefix}_call(
            fn_buf, fn_len,
            args_buf, args_len,
            out_arr, cap,
            ctypes.byref(actual),
        )
        trap = _LIB.blood_last_trap_code()
        if trap != 0:
            msg_ptr = _LIB.blood_last_trap_msg()
            msg = msg_ptr.decode("utf-8", "replace") if msg_ptr else f"trap code {{trap}}"
            raise BloodRuntimeTrapError(f"Blood trap {{trap}}: {{msg}}")
        if rc == 2:
            new_cap = min(64 * 1024 * 1024, max(cap * 2, actual.value + 64))
            if actual.value > 64 * 1024 * 1024 or new_cap <= cap:
                raise BloodRuntimeTrapError("Blood output exceeds size budget")
            _TLS.out_cap = new_cap
            _TLS.out_arr = (ctypes.c_uint8 * new_cap)()
            continue
        if actual.value > cap:
            raise BloodRuntimeTrapError("Blood output exceeds buffer")
        payload = ctypes.string_at(out_arr, actual.value).decode("utf-8")
        if rc == 0:
            return json.loads(payload)
        if rc == 1:
            err = json.loads(payload)
            raise BloodPortedError(err.get("error_type", "PortError"), err.get("message", ""))
        raise BloodRuntimeTrapError(f"Blood ABI error rc={{rc}}")
    raise BloodRuntimeTrapError("Blood output buffer resize loop exhausted")


def dispatch_with_mode(fn_name: str, legacy_fn: Callable[..., Any], *args: Any) -> Any:
    mode = os.environ.get("BLOOD_ANYTHING_MODE", "blood").lower()
    if mode == "legacy":
        return legacy_fn(*args)
    if mode == "shadow":
        expected = legacy_fn(*args)
        try:
            got = call_blood(fn_name, *args)
            if got != expected:
                _log_shadow_diff(fn_name, args, expected, got)
        except BaseException as exc:
            _log_shadow_diff(fn_name, args, expected, f"EXCEPTION: {{type(exc).__name__}}: {{exc}}")
        return expected
    return call_blood(fn_name, *args)


def _log_shadow_diff(fn_name: str, args: Any, expected: Any, actual: Any) -> None:
    log_path = os.environ.get("BLOOD_ANYTHING_SHADOW_LOG")
    if not log_path:
        return
    with open(log_path, "a", encoding="utf-8") as f:
        f.write(json.dumps({{"fn": fn_name, "expected": expected, "actual": actual}}) + "\n")
"##,
        unit_id = unit.unit_id,
        prefix = prefix,
        lib_name = lib_name,
    )
}

fn generate_ts_wasm_wrapper(unit: &UnitConfig) -> String {
    let prefix = export_prefix(&unit.slug);
    let wasm_name = format!("{}.wasm", blood_pkg_name(&unit.slug));
    format!(
        r#"// Generated by blood-anything — Zero-dependency Micro-Wasm loader for `{unit_id}`.
// Supports both synchronous `callBloodSync` (preserves sync TS exports on `lift`) and async `callBlood`.
// Uses a pre-allocated reusable scratch arena to avoid per-call alloc/free crossings.
import {{ readFileSync }} from "node:fs";
import {{ readFile }} from "node:fs/promises";
import {{ fileURLToPath }} from "node:url";
import path from "node:path";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const WASM_PATH = path.join(__dirname, "{wasm_name}");
const enc = new TextEncoder();
const dec = new TextDecoder("utf-8", {{ fatal: true }});

const SCRATCH_IN_CAP = 16384;
const SCRATCH_OUT_CAP = 65536;

let _state = null;
let _instancePromise = null;

function allocChecked(ex, size, align) {{
  const ptr = ex.blood_alloc(size, align) >>> 0;
  if (!ptr || ptr + size > ex.memory.buffer.byteLength) throw new Error("Wasm allocation failed");
  return ptr;
}}

function initState(exports) {{
  if (typeof exports.__wasm_call_ctors === "function") {{
    exports.__wasm_call_ctors();
  }}
  const inPtr = allocChecked(exports, SCRATCH_IN_CAP, 16);
  const outPtr = allocChecked(exports, SCRATCH_OUT_CAP, 16);
  const lenPtr = allocChecked(exports, 4, 4);
  _state = {{ ex: exports, inPtr, outPtr, lenPtr, inCap: SCRATCH_IN_CAP, outCap: SCRATCH_OUT_CAP }};
  return _state;
}}

export function loadBloodModuleSync(wasmBytes) {{
  if (_state) return _state.ex;
  const bytes = wasmBytes ?? readFileSync(WASM_PATH);
  const mod = new WebAssembly.Module(bytes);
  const instance = new WebAssembly.Instance(mod, {{}});
  return initState(instance.exports).ex;
}}

export async function loadBloodModule(wasmBytes) {{
  if (_state) return _state.ex;
  if (!_instancePromise) {{
    _instancePromise = (async () => {{
      const bytes = wasmBytes ?? (await readFile(WASM_PATH));
      const {{ instance }} = await WebAssembly.instantiate(bytes, {{}});
      return initState(instance.exports).ex;
    }})().catch(err => {{ _instancePromise = null; throw err; }});
  }}
  return _instancePromise;
}}

function invokeWithState(st, fnName, args) {{
  const {{ ex, lenPtr }} = st;
  const fnBytes = enc.encode(fnName);
  const argsBytes = enc.encode(JSON.stringify(args));
  const neededIn = fnBytes.length + argsBytes.length;
  if (neededIn > 64 * 1024 * 1024) throw new Error("Wasm input exceeds size budget");

  let fnPtr = st.inPtr;
  let argsPtr = st.inPtr + fnBytes.length;
  let tempIn = false;
  if (neededIn > st.inCap) {{
    fnPtr = allocChecked(ex, Math.max(1, neededIn), 16);
    argsPtr = fnPtr + fnBytes.length;
    tempIn = true;
  }}

  let outPtr = st.outPtr;
  let outCap = st.outCap;
  let tempOut = false;

  try {{
    const u8 = new Uint8Array(ex.memory.buffer);
    u8.set(fnBytes, fnPtr);
    u8.set(argsBytes, argsPtr);

    for (let attempt = 0; attempt < 4; attempt++) {{
      new DataView(ex.memory.buffer).setUint32(lenPtr, 0, true);
      const rc = ex.{prefix}_call(fnPtr, fnBytes.length, argsPtr, argsBytes.length, outPtr, outCap, lenPtr);
      const dv = new DataView(ex.memory.buffer);
      const actualLen = dv.getUint32(lenPtr, true);
      if (rc === 2) {{
        const cap = Math.min(64 * 1024 * 1024, Math.max(outCap * 2, actualLen + 64));
        if (actualLen > 64 * 1024 * 1024 || cap <= outCap) throw new Error("Wasm output exceeds size budget");
        const ptr = allocChecked(ex, cap, 16);
        if (tempOut) ex.blood_free(outPtr, outCap);
        outCap = cap;
        outPtr = ptr;
        tempOut = true;
        continue;
      }}
      if (actualLen > outCap || outPtr + actualLen > ex.memory.buffer.byteLength) throw new Error("Wasm output exceeds buffer");
      const slice = new Uint8Array(ex.memory.buffer).subarray(outPtr, outPtr + actualLen);
      const text = dec.decode(slice);
      if (rc === 0) return JSON.parse(text);
      if (rc === 1) {{
        const e = JSON.parse(text);
        const err = new Error(e.message || "Blood port error");
        err.name = e.error_type || "PortError";
        throw err;
      }}
      throw new Error(`Blood Wasm ABI error rc=${{rc}}`);
    }}
    throw new Error("Blood Wasm output buffer resize loop exhausted");
  }} finally {{
    if (tempIn) ex.blood_free(fnPtr, Math.max(1, neededIn));
    if (tempOut) ex.blood_free(outPtr, outCap);
  }}
}}

export function callBloodSync(fnName, ...args) {{
  if (!_state) loadBloodModuleSync();
  return invokeWithState(_state, fnName, args);
}}

export async function callBlood(fnName, ...args) {{
  if (!_state) await loadBloodModule();
  return invokeWithState(_state, fnName, args);
}}

export function dispatchWithModeSync(fnName, legacyFn, ...args) {{
  const mode = (globalThis.process?.env?.BLOOD_ANYTHING_MODE || "blood").toLowerCase();
  if (mode === "legacy") return legacyFn(...args);
  if (mode === "shadow") {{
    const expected = legacyFn(...args);
    const got = callBloodSync(fnName, ...args);
    if (JSON.stringify(got) !== JSON.stringify(expected)) {{
      console.error(`[blood-anything shadow mismatch] ${{fnName}}`, {{ expected, got }});
    }}
    return expected;
  }}
  return callBloodSync(fnName, ...args);
}}

export async function dispatchWithMode(fnName, legacyFn, ...args) {{
  const mode = (globalThis.process?.env?.BLOOD_ANYTHING_MODE || "blood").toLowerCase();
  if (mode === "legacy") return legacyFn(...args);
  if (mode === "shadow") {{
    const expected = legacyFn(...args);
    const got = await callBlood(fnName, ...args);
    if (JSON.stringify(got) !== JSON.stringify(expected)) {{
      console.error(`[blood-anything shadow mismatch] ${{fnName}}`, {{ expected, got }});
    }}
    return expected;
  }}
  return callBlood(fnName, ...args);
}}
"#,
        unit_id = unit.unit_id,
        prefix = prefix,
        wasm_name = wasm_name,
    )
}

fn generate_ts_wasm_dts(unit: &UnitConfig) -> String {
    format!(
        "// Type definitions generated by blood-anything for `{}`\n\
export function loadBloodModuleSync(wasmBytes?: Uint8Array): WebAssembly.Exports;\n\
export function loadBloodModule(wasmBytes?: Uint8Array): Promise<WebAssembly.Exports>;\n\
export function callBloodSync<T = unknown>(fnName: string, ...args: unknown[]): T;\n\
export function callBlood<T = unknown>(fnName: string, ...args: unknown[]): Promise<T>;\n\
export function dispatchWithModeSync<T = unknown>(fnName: string, legacyFn: (...args: any[]) => T, ...args: unknown[]): T;\n\
export function dispatchWithMode<T = unknown>(fnName: string, legacyFn: (...args: any[]) => T, ...args: unknown[]): Promise<T>;\n",
        unit.unit_id
    )
}

fn generate_go_cgo_wrapper(unit: &UnitConfig) -> String {
    let prefix = export_prefix(&unit.slug);
    let pkg = blood_pkg_name(&unit.slug);
    format!(
        r#"// Code generated by blood-anything — cgo bridge for `{unit_id}`.
// Thread hygiene: registers OS thread via `blood_thread_enter()` and checks `blood_last_trap_code()`.
package {pkg}

/*
#cgo LDFLAGS: -L${{SRCDIR}} -l{pkg} -Wl,-rpath,${{SRCDIR}}
#include "{pkg}.h"
#include <stdlib.h>
*/
import "C"
import (
	"encoding/json"
	"errors"
	"fmt"
	"runtime"
	"unsafe"
)

func CallBlood(fnName string, args ...any) (json.RawMessage, error) {{
	runtime.LockOSThread()
	defer runtime.UnlockOSThread()
	if rc := C.blood_thread_enter(); rc != 0 {{
		return nil, fmt.Errorf("blood thread registration failed rc=%d", int(rc))
	}}
	defer C.blood_thread_leave()

	fnBytes := []byte(fnName)
	argsBytes, err := json.Marshal(args)
	if err != nil {{
		return nil, err
	}}
	var fnPtr, argsPtr *C.uint8_t
	if len(fnBytes) > 0 {{
		fnPtr = (*C.uint8_t)(unsafe.Pointer(&fnBytes[0]))
	}}
	if len(argsBytes) > 0 {{
		argsPtr = (*C.uint8_t)(unsafe.Pointer(&argsBytes[0]))
	}}

	if len(argsBytes) > (64 * 1024 * 1024 - 256)/2 {{
		return nil, errors.New("blood input exceeds size budget")
	}}
	capSize := len(argsBytes)*2 + 256
	for attempt := 0; attempt < 4; attempt++ {{
		outBuf := make([]byte, capSize)
		var outLen C.uint32_t
		rc := C.{prefix}_call(
			fnPtr, C.size_t(len(fnBytes)),
			argsPtr, C.size_t(len(argsBytes)),
			(*C.uint8_t)(unsafe.Pointer(&outBuf[0])), C.size_t(capSize),
			&outLen,
		)
		if trap := C.blood_last_trap_code(); trap != 0 {{
			msg := C.GoString(C.blood_last_trap_msg())
			return nil, fmt.Errorf("blood runtime trap %d: %s", int(trap), msg)
		}}
		if rc == 2 {{
			if uint64(outLen) > 64 * 1024 * 1024 {{
				return nil, errors.New("blood output exceeds size budget")
			}}
			next := int(outLen) + 64
			if next < capSize * 2 {{ next = capSize * 2 }}
			if next > 64 * 1024 * 1024 {{ next = 64 * 1024 * 1024 }}
			if next <= capSize {{ return nil, errors.New("blood output resize budget exhausted") }}
			capSize = next
			continue
		}}
		if uint64(outLen) > uint64(len(outBuf)) {{
			return nil, errors.New("blood output length exceeds buffer")
		}}
		payload := outBuf[:int(outLen)]
		if rc == 0 {{
			return json.RawMessage(payload), nil
		}}
		if rc == 1 {{
			return nil, errors.New(string(payload))
		}}
		return nil, fmt.Errorf("blood ABI error rc=%d", int(rc))
	}}
	return nil, errors.New("blood output buffer resize loop exhausted")
}}
"#,
        unit_id = unit.unit_id,
        pkg = pkg,
        prefix = prefix,
    )
}
