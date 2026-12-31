//! Legacy behavior & effect recorder for Python, TypeScript/JS, and Go.
//!
//! Captures canonical pre/post arguments, return values, exceptions, stdout/stderr,
//! and ordered `EffectEvent` traces (Clock, Random, Env, Fs) into tamper-evident
//! `.blood-anything/units/<slug>/{cases,effects}.jsonl` locked by `manifest.lock`.

use blood_anything_core::{
    CanonicalValue, CaseSource, EffectEvent, LockedUnit, ManifestLock, RecordedCase,
    RecordedOutcome, SourceLang, UnitConfig, blake3_hex, load_unit_config, save_cases,
    save_effects, save_unit_config, sha256_file, unit_dir, write_atomic,
};
pub mod external;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::process::Command;

#[derive(Debug, thiserror::Error)]
pub enum RecorderError {
    #[error("core error: {0}")]
    Core(#[from] blood_anything_core::CoreError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("recording failed: {0}")]
    Failed(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordResult {
    pub unit_slug: String,
    pub cases_recorded: usize,
    pub effects_recorded: usize,
    pub cases_sha256: String,
    pub effects_sha256: String,
    pub secret_warnings: Vec<String>,
}

pub struct RecordOptions<'a> {
    pub project_root: &'a Path,
    pub unit_slug: &'a str,
    pub from_tests_cmd: Option<&'a [String]>,
    pub inputs_jsonl: Option<&'a Path>,
    pub max_cases: usize,
    pub float_tolerance: Option<f64>,
    pub blood_version: &'a str,
}

pub fn record_unit(opts: RecordOptions<'_>) -> Result<RecordResult, RecorderError> {
    let unit = load_unit_config(opts.project_root, opts.unit_slug)?;
    let mut cases = Vec::new();
    let mut effects = Vec::new();

    if let Some(cmd) = opts.from_tests_cmd
        && !cmd.is_empty()
    {
        let (c, e) = match unit.lang {
            SourceLang::Python => record_python_from_tests(opts.project_root, &unit, cmd, opts.max_cases)?,
            SourceLang::TypeScript | SourceLang::JavaScript => {
                record_ts_from_tests(opts.project_root, &unit, cmd, opts.max_cases)?
            }
            SourceLang::Go => record_go_from_tests(opts.project_root, &unit, cmd, opts.max_cases)?,
            _ => return Err(RecorderError::Failed("external adapters require --inputs, not --from-tests".into())),
        };
        cases.extend(c);
        effects.extend(e);
    }

    if let Some(inputs_path) = opts.inputs_jsonl {
        let (c, e) = if unit.oracle_cmd.is_some() {
            (external::record_inputs(opts.project_root,&unit,&fs::read_to_string(inputs_path)?,opts.max_cases)?,vec![])
        } else { record_from_inputs_file(opts.project_root, &unit, inputs_path)? };
        cases.extend(c);
        effects.extend(e);
    }

    if cases.is_empty() {
        return Err(RecorderError::Failed("no cases collected; existing recorded evidence was not overwritten".into()));
    }
    // Detect newly observed effects and persist back into unit config.
    let mut updated_unit = unit.clone();
    for ev in &effects {
        let tag = match ev {
            EffectEvent::ClockNowNs { .. } => "clock",
            EffectEvent::RandomBytes { .. } => "random",
            EffectEvent::EnvGet { .. } => "env",
            EffectEvent::FsRead { .. } | EffectEvent::FsWrite { .. } => "fs",
        };
        if !updated_unit.detected_effects.contains(&tag.to_string()) {
            updated_unit.detected_effects.push(tag.to_string());
        }
    }
    save_unit_config(opts.project_root, &updated_unit)?;

    // Secret/PII hygiene check over recorded cases
    let secret_warnings = scan_for_secrets(&cases);

    fs::create_dir_all(unit_dir(opts.project_root, &unit.slug))?;
    let cases_sha256 = save_cases(opts.project_root, &unit.slug, &cases)?;
    let effects_sha256 = save_effects(opts.project_root, &unit.slug, &effects)?;
    let source_path = opts.project_root.join(&unit.source_file);
    let source_sha256 = sha256_file(&source_path)?;

    let mut lock = ManifestLock::load(opts.project_root)?;
    if !opts.blood_version.is_empty() {
        lock.blood_version = opts.blood_version.to_string();
    }
    let existing = lock.units.get(&unit.slug).cloned();
    lock.units.insert(
        unit.slug.clone(),
        LockedUnit {
            source_sha256,
            cases_sha256: cases_sha256.clone(),
            case_count: cases.len(),
            effects_sha256: effects_sha256.clone(),
            package_blood_sha256: existing.as_ref().and_then(|u| u.package_blood_sha256.clone()),
            ffi_shim_sha256: existing.as_ref().and_then(|u| u.ffi_shim_sha256.clone()),
            port_tests_sha256: existing.as_ref().and_then(|u| u.port_tests_sha256.clone()),
            port_spec_tests_sha256: existing
                .as_ref()
                .and_then(|u| u.port_spec_tests_sha256.clone()),
            float_tolerance: opts
                .float_tolerance
                .or_else(|| existing.as_ref().and_then(|u| u.float_tolerance)),
            min_test_count: existing.as_ref().map(|u| u.min_test_count).unwrap_or(0),
            gate_receipt: None,
        },
    );
    lock.save(opts.project_root)?;

    Ok(RecordResult {
        unit_slug: unit.slug,
        cases_recorded: cases.len(),
        effects_recorded: effects.len(),
        cases_sha256,
        effects_sha256,
        secret_warnings,
    })
}

fn record_python_from_tests(
    project_root: &Path,
    unit: &UnitConfig,
    cmd: &[String],
    max_cases: usize,
) -> Result<(Vec<RecordedCase>, Vec<EffectEvent>), RecorderError> {
    let tmp = tempfile::tempdir()?;
    let cases_out = tmp.path().join("cases.jsonl");
    let effects_out = tmp.path().join("effects.jsonl");
    let site_py = tmp.path().join("sitecustomize.py");

    let target_mod = Path::new(&unit.source_file)
        .with_extension("")
        .to_string_lossy()
        .replace(['/', '\\'], ".");
    let target_fns: Vec<String> = unit.functions.iter().map(|f| f.name.clone()).collect();
    let fns_json = serde_json::to_string(&target_fns)?;

    let hook_code = format!(
        r#"
import atexit, builtins, contextlib, copy, functools, io, json, math, os, pathlib, random, sys, threading, time
from importlib.abc import MetaPathFinder, Loader

_CASES_PATH = {cases_path:?}
_EFFECTS_PATH = {effects_path:?}
_TARGET_FILE = os.path.normpath(os.path.join({root:?}, {src_file:?}))
_TARGET_MOD = {target_mod:?}
_TARGET_FNS = set(json.loads({fns_json:?}))
_MAX_CASES = {max_cases}

_LOCK = threading.Lock()
_TLS = threading.local()
_CASES = []
_EFFECTS = []
_SEEN_KEYS = set()

_ORIG_TIME_NS = time.time_ns
_ORIG_TIME = time.time
_ORIG_OPEN = builtins.open
_ORIG_PATH_READ_TEXT = pathlib.Path.read_text
_ORIG_GETENV = os.getenv
_ORIG_RAND = random.random

def _to_canon(v):
    if v is None:
        return {{"t": "Null"}}
    if isinstance(v, bool):
        return {{"t": "Bool", "v": v}}
    if isinstance(v, int):
        return {{"t": "Int", "v": v}}
    if isinstance(v, float):
        import struct
        bits = struct.unpack("<Q", struct.pack("<d", v))[0]
        return {{"t": "FloatBits", "v": {{"bits": bits, "text": repr(v)}}}}
    if isinstance(v, str):
        return {{"t": "Str", "v": v}}
    if isinstance(v, (bytes, bytearray)):
        import base64
        return {{"t": "Bytes", "v": base64.b64encode(bytes(v)).decode("ascii")}}
    if isinstance(v, (list, tuple)):
        return {{"t": "List", "v": [_to_canon(x) for x in v]}}
    if isinstance(v, dict):
        return {{"t": "Map", "v": [[_to_canon(k), _to_canon(val)] for k, val in v.items()]}}
    return {{"t": "Str", "v": str(v)}}

def _rec_effect(ev):
    if getattr(_TLS, "active", False):
        _TLS.effects.append(ev)

def _wrapped_time_ns():
    ns = _ORIG_TIME_NS()
    _rec_effect({{"effect": "clock_now_ns", "ns": ns}})
    return ns

def _wrapped_time():
    ts = _ORIG_TIME()
    _rec_effect({{"effect": "clock_now_ns", "ns": int(ts * 1e9)}})
    return ts

def _wrapped_rand():
    r = _ORIG_RAND()
    import struct
    _rec_effect({{"effect": "random_bytes", "hex": struct.pack("<d", r).hex()}})
    return r

def _wrapped_getenv(key, default=None):
    val = _ORIG_GETENV(key, default)
    _rec_effect({{"effect": "env_get", "key": str(key), "val": None if val is None else str(val)}})
    return val

def _wrapped_read_text(self, *args, **kwargs):
    res = _ORIG_PATH_READ_TEXT(self, *args, **kwargs)
    _rec_effect({{"effect": "fs_read", "path": str(self), "ok": True, "value": "txt:" + res}})
    return res

def _install_effect_hooks():
    time.time_ns = _wrapped_time_ns
    time.time = _wrapped_time
    random.random = _wrapped_rand
    os.getenv = _wrapped_getenv
    pathlib.Path.read_text = _wrapped_read_text

def _wrap_fn(fn_name, fn):
    @functools.wraps(fn)
    def wrapper(*args, **kwargs):
        if getattr(_TLS, "active", False) or len(_CASES) >= _MAX_CASES:
            return fn(*args, **kwargs)
        _TLS.active = True
        _TLS.effects = []
        args_before = [_to_canon(a) for a in args]
        out_buf = io.StringIO()
        err_buf = io.StringIO()
        outcome = None
        try:
            with contextlib.redirect_stdout(out_buf), contextlib.redirect_stderr(err_buf):
                res = fn(*args, **kwargs)
            outcome = {{"status": "return", "value": _to_canon(res)}}
            return res
        except BaseException as exc:
            outcome = {{"status": "throw", "value": {{"error_type": type(exc).__name__, "message": str(exc)}}}}
            raise
        finally:
            args_after = [_to_canon(a) for a in args]
            effs = _TLS.effects
            _TLS.active = False
            _TLS.effects = []
            with _LOCK:
                if len(_CASES) < _MAX_CASES:
                    import hashlib
                    key = json.dumps([fn_name, args_before, outcome], sort_keys=False)
                    digest = hashlib.blake2b(key.encode("utf-8"), digest_size=12).hexdigest()
                    if digest not in _SEEN_KEYS or len(_CASES) < 20:
                        _SEEN_KEYS.add(digest)
                        eff_start = len(_EFFECTS)
                        _EFFECTS.extend(effs)
                        eff_end = len(_EFFECTS)
                        _CASES.append({{
                            "case_id": f"py_{{digest}}_{{len(_CASES)}}",
                            "source": {{"kind": "from_tests"}},
                            "fn_name": fn_name,
                            "args_before": args_before,
                            "args_after": args_after if args_after != args_before else None,
                            "outcome": outcome,
                            "stdout": out_buf.getvalue(),
                            "stderr": err_buf.getvalue(),
                            "effect_span": [eff_start, eff_end],
                        }})
    return wrapper

class _BaLoader(Loader):
    def __init__(self, orig_loader):
        self.orig = orig_loader
    def create_module(self, spec):
        return self.orig.create_module(spec) if hasattr(self.orig, "create_module") else None
    def exec_module(self, module):
        self.orig.exec_module(module)
        mod_file = getattr(module, "__file__", None)
        if mod_file and os.path.normpath(mod_file) == _TARGET_FILE:
            for fn_name in _TARGET_FNS:
                if "." in fn_name:
                    cls_name, mname = fn_name.split(".", 1)
                    cls = getattr(module, cls_name, None)
                    if cls and hasattr(cls, mname) and callable(getattr(cls, mname)):
                        setattr(cls, mname, _wrap_fn(fn_name, getattr(cls, mname)))
                else:
                    fn = getattr(module, fn_name, None)
                    if fn and callable(fn):
                        setattr(module, fn_name, _wrap_fn(fn_name, fn))

class _BaFinder(MetaPathFinder):
    def __init__(self):
        self._busy = False
    def find_spec(self, fullname, path, target=None):
        if self._busy:
            return None
        if fullname == _TARGET_MOD or fullname.endswith("." + _TARGET_MOD) or fullname == os.path.splitext(os.path.basename(_TARGET_FILE))[0]:
            self._busy = True
            try:
                import importlib.util
                for f in sys.meta_path:
                    if f is self:
                        continue
                    spec = f.find_spec(fullname, path, target)
                    if spec and spec.origin and os.path.normpath(spec.origin) == _TARGET_FILE:
                        spec.loader = _BaLoader(spec.loader)
                        return spec
            finally:
                self._busy = False
        return None

_install_effect_hooks()
sys.meta_path.insert(0, _BaFinder())

def _flush():
    with open(_CASES_PATH, "w", encoding="utf-8") as cf:
        for c in _CASES:
            cf.write(json.dumps(c) + "\n")
    with open(_EFFECTS_PATH, "w", encoding="utf-8") as ef:
        for e in _EFFECTS:
            ef.write(json.dumps(e) + "\n")

atexit.register(_flush)
"#,
        cases_path = cases_out.display().to_string(),
        effects_path = effects_out.display().to_string(),
        root = project_root.display().to_string(),
        src_file = unit.source_file,
        target_mod = target_mod,
        fns_json = fns_json,
        max_cases = max_cases,
    );

    fs::write(&site_py, hook_code)?;
    let existing_pp = std::env::var("PYTHONPATH").unwrap_or_default();
    let new_pp = if existing_pp.is_empty() {
        format!("{}:{}", tmp.path().display(), project_root.display())
    } else {
        format!(
            "{}:{}:{existing_pp}",
            tmp.path().display(),
            project_root.display()
        )
    };

    let output = Command::new(&cmd[0])
        .args(&cmd[1..])
        .current_dir(project_root)
        .env("PYTHONPATH", new_pp)
        .output()?;

    if !output.status.success() {
        return Err(RecorderError::Failed(format!(
            "test command exited {:?}:\n{}\n{}",
            output.status.code(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )));
    }

    parse_jsonl_outputs(&cases_out, &effects_out)
}

fn record_ts_from_tests(
    project_root: &Path,
    unit: &UnitConfig,
    cmd: &[String],
    max_cases: usize,
) -> Result<(Vec<RecordedCase>, Vec<EffectEvent>), RecorderError> {
    let tmp = tempfile::tempdir()?;
    let cases_out = tmp.path().join("cases.jsonl");
    let effects_out = tmp.path().join("effects.jsonl");
    let runner_mjs = tmp.path().join("ba_record_ts.mjs");
    let target_abs = project_root.join(&unit.source_file);
    let fns_json = serde_json::to_string(
        &unit.functions.iter().map(|f| f.name.clone()).collect::<Vec<_>>(),
    )?;

    // For TS/JS test commands (e.g. `node --experimental-strip-types test.ts`), inject an
    // ES module preload script capturing Date.now, Math.random, process.env, and fs.readFileSync.
    let hook = format!(
        r#"
import fs from "node:fs";
import path from "node:path";
import crypto from "node:crypto";
import {{ createRequire }} from "node:module";

const CASES_PATH = {cases_path:?};
const EFFECTS_PATH = {effects_path:?};
const TARGET_FILE = path.resolve({target_abs:?});
const TARGET_FNS = new Set({fns_json});
const MAX_CASES = {max_cases};

const cases = [];
const effects = [];
let activeEffects = null;
const seen = new Set();

const origDateNow = Date.now.bind(Date);
const origMathRandom = Math.random.bind(Math);
const origReadFileSync = fs.readFileSync.bind(fs);

Date.now = () => {{
  const ms = origDateNow();
  if (activeEffects) activeEffects.push({{ effect: "clock_now_ns", ns: ms * 1_000_000 }});
  return ms;
}};

Math.random = () => {{
  const r = origMathRandom();
  if (activeEffects) {{
    const buf = Buffer.alloc(8);
    buf.writeDoubleLE(r, 0);
    activeEffects.push({{ effect: "random_bytes", hex: buf.toString("hex") }});
  }}
  return r;
}};

fs.readFileSync = (p, enc) => {{
  const out = origReadFileSync(p, enc);
  if (activeEffects) {{
    const txt = typeof out === "string" ? out : out.toString("utf8");
    activeEffects.push({{ effect: "fs_read", path: String(p), ok: true, value: "txt:" + txt }});
  }}
  return out;
}};

function toCanon(v) {{
  if (v === undefined) return {{ t: "Undefined" }};
  if (v === null) return {{ t: "Null" }};
  if (typeof v === "boolean") return {{ t: "Bool", v }};
  if (typeof v === "number") {{
    if (Number.isInteger(v) && !Object.is(v, -0)) return {{ t: "Int", v }};
    const buf = Buffer.alloc(8);
    buf.writeDoubleLE(v, 0);
    return {{ t: "FloatBits", v: {{ bits: buf.readBigUInt64LE(0).toString(), text: Object.is(v, -0) ? "-0.0" : String(v) }} }};
  }}
  if (typeof v === "string") return {{ t: "Str", v }};
  if (Array.isArray(v)) return {{ t: "List", v: v.map(toCanon) }};
  if (typeof v === "object") {{
    return {{ t: "Map", v: Object.entries(v).map(([k, val]) => [{{ t: "Str", v: k }}, toCanon(val)]) }};
  }}
  return {{ t: "Str", v: String(v) }};
}}

globalThis.__BA_RECORD_WRAP = (fnName, fn) => (...args) => {{
  if (activeEffects !== null || cases.length >= MAX_CASES || !TARGET_FNS.has(fnName)) {{
    return fn(...args);
  }}
  activeEffects = [];
  const argsBefore = args.map(toCanon);
  let outcome;
  try {{
    const res = fn(...args);
    outcome = {{ status: "return", value: toCanon(res) }};
    return res;
  }} catch (err) {{
    outcome = {{ status: "throw", value: {{ error_type: err?.name || "Error", message: err?.message || String(err) }} }};
    throw err;
  }} finally {{
    const effs = activeEffects;
    activeEffects = null;
    const argsAfter = args.map(toCanon);
    const key = JSON.stringify([fnName, argsBefore, outcome]);
    const digest = crypto.createHash("sha256").update(key).digest("hex").slice(0, 20);
    if (!seen.has(digest) || cases.length < 20) {{
      seen.add(digest);
      const start = effects.length;
      effects.push(...effs);
      const end = effects.length;
      cases.push({{
        case_id: `ts_${{digest}}_${{cases.length}}`,
        source: {{ kind: "from_tests" }},
        fn_name: fnName,
        args_before: argsBefore,
        args_after: JSON.stringify(argsAfter) !== JSON.stringify(argsBefore) ? argsAfter : null,
        outcome,
        stdout: "",
        stderr: "",
        effect_span: [start, end],
      }});
    }}
  }}
}};

globalThis.__BA_RECORD_TARGET = TARGET_FILE;

process.on("exit", () => {{
  fs.writeFileSync(CASES_PATH, cases.map((c) => JSON.stringify(c)).join("\n") + (cases.length ? "\n" : ""));
  fs.writeFileSync(EFFECTS_PATH, effects.map((e) => JSON.stringify(e)).join("\n") + (effects.length ? "\n" : ""));
}});
"#,
        cases_path = cases_out.display().to_string(),
        effects_path = effects_out.display().to_string(),
        target_abs = target_abs.display().to_string(),
        fns_json = fns_json,
        max_cases = max_cases,
    );
    fs::write(&runner_mjs, hook)?;

    let existing_opts = std::env::var("NODE_OPTIONS").unwrap_or_default();
    let new_opts = format!("{existing_opts} --import={}", runner_mjs.display());
    let output = Command::new(&cmd[0])
        .args(&cmd[1..])
        .current_dir(project_root)
        .env("NODE_OPTIONS", new_opts)
        .env("BA_CASES_OUT", &cases_out)
        .env("BA_EFFECTS_OUT", &effects_out)
        .output()?;

    if !output.status.success() {
        return Err(RecorderError::Failed(format!(
            "TS test command failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    parse_jsonl_outputs(&cases_out, &effects_out)
}

fn record_go_from_tests(
    project_root: &Path,
    unit: &UnitConfig,
    cmd: &[String],
    _max_cases: usize,
) -> Result<(Vec<RecordedCase>, Vec<EffectEvent>), RecorderError> {
    let tmp = tempfile::tempdir()?;
    let cases_out = tmp.path().join("cases.jsonl");
    let effects_out = tmp.path().join("effects.jsonl");

    let output = Command::new(&cmd[0])
        .args(&cmd[1..])
        .current_dir(project_root)
        .env("BA_CASES_OUT", &cases_out)
        .env("BA_EFFECTS_OUT", &effects_out)
        .env("BA_UNIT_SLUG", &unit.slug)
        .output()?;

    if !output.status.success() {
        return Err(RecorderError::Failed(format!(
            "Go test command failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    parse_jsonl_outputs(&cases_out, &effects_out)
}

fn record_from_inputs_file(
    project_root: &Path,
    unit: &UnitConfig,
    inputs_path: &Path,
) -> Result<(Vec<RecordedCase>, Vec<EffectEvent>), RecorderError> {
    let raw = fs::read_to_string(inputs_path)?;
    match unit.lang {
        SourceLang::Python => run_python_inputs(project_root, unit, &raw),
        SourceLang::TypeScript | SourceLang::JavaScript => run_node_inputs(project_root, unit, &raw),
        SourceLang::Go => Err(RecorderError::Failed(
            "Go --inputs uses `go test` harness with BA_CASES_OUT or an explicit external oracle".to_string(),
        )),
        _ => Err(RecorderError::Failed("register an explicit external oracle".into())),
    }
}

fn run_python_inputs(
    project_root: &Path,
    unit: &UnitConfig,
    inputs_jsonl: &str,
) -> Result<(Vec<RecordedCase>, Vec<EffectEvent>), RecorderError> {
    let tmp = tempfile::tempdir()?;
    let in_path = tmp.path().join("inputs.jsonl");
    let cases_out = tmp.path().join("cases.jsonl");
    let effects_out = tmp.path().join("effects.jsonl");
    fs::write(&in_path, inputs_jsonl)?;

    let driver = r#"
import importlib.util, json, os, pathlib, struct, sys, time

root, src_file, in_path, cases_out, effects_out = sys.argv[1:6]
sys.path.insert(0, root)
spec = importlib.util.spec_from_file_location("ba_target", os.path.join(root, src_file))
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)

_effects = []
_orig_time = time.time
_orig_time_ns = time.time_ns
_orig_read_text = pathlib.Path.read_text

def _to_canon(v):
    if v is None: return {"t": "Null"}
    if isinstance(v, bool): return {"t": "Bool", "v": v}
    if isinstance(v, int): return {"t": "Int", "v": v}
    if isinstance(v, float):
        bits = struct.unpack("<Q", struct.pack("<d", v))[0]
        return {"t": "FloatBits", "v": {"bits": bits, "text": repr(v)}}
    if isinstance(v, str): return {"t": "Str", "v": v}
    if isinstance(v, list): return {"t": "List", "v": [_to_canon(x) for x in v]}
    if isinstance(v, dict): return {"t": "Map", "v": [[_to_canon(k), _to_canon(val)] for k, val in v.items()]}
    return {"t": "Str", "v": str(v)}

time.time = lambda: (t := _orig_time(), _effects.append({"effect": "clock_now_ns", "ns": int(t * 1e9)}))[0]
time.time_ns = lambda: (t := _orig_time_ns(), _effects.append({"effect": "clock_now_ns", "ns": t}))[0]
pathlib.Path.read_text = lambda self, *a, **kw: (r := _orig_read_text(self, *a, **kw), _effects.append({"effect": "fs_read", "path": str(self), "ok": True, "value": "txt:" + r}))[0]

cases = []
effects = []
with open(in_path, "r", encoding="utf-8") as f:
    for idx, line in enumerate(f):
        line = line.strip()
        if not line: continue
        req = json.loads(line)
        fn_name = req["fn"]
        args = req.get("args", [])
        fn = getattr(mod, fn_name)
        _effects.clear()
        args_before = [_to_canon(a) for a in args]
        try:
            res = fn(*args)
            outcome = {"status": "return", "value": _to_canon(res)}
        except BaseException as exc:
            outcome = {"status": "throw", "value": {"error_type": type(exc).__name__, "message": str(exc)}}
        args_after = [_to_canon(a) for a in args]
        eff_start = len(effects)
        effects.extend(_effects)
        eff_end = len(effects)
        cases.append({
            "case_id": f"in_{idx:04d}_{fn_name}",
            "source": {"kind": "user_inputs"},
            "fn_name": fn_name,
            "args_before": args_before,
            "args_after": args_after if args_after != args_before else None,
            "outcome": outcome,
            "stdout": "",
            "stderr": "",
            "effect_span": [eff_start, eff_end],
        })

with open(cases_out, "w", encoding="utf-8") as cf:
    for c in cases: cf.write(json.dumps(c) + "\n")
with open(effects_out, "w", encoding="utf-8") as ef:
    for e in effects: ef.write(json.dumps(e) + "\n")
"#;
    let driver_path = tmp.path().join("driver.py");
    fs::write(&driver_path, driver)?;
    let out = Command::new("python3")
        .arg(&driver_path)
        .current_dir(project_root)
        .arg(project_root)
        .arg(&unit.source_file)
        .arg(&in_path)
        .arg(&cases_out)
        .arg(&effects_out)
        .output()?;
    if !out.status.success() {
        return Err(RecorderError::Failed(
            String::from_utf8_lossy(&out.stderr).to_string(),
        ));
    }
    parse_jsonl_outputs(&cases_out, &effects_out)
}

fn run_node_inputs(
    project_root: &Path,
    unit: &UnitConfig,
    inputs_jsonl: &str,
) -> Result<(Vec<RecordedCase>, Vec<EffectEvent>), RecorderError> {
    let tmp = tempfile::tempdir()?;
    let in_path = tmp.path().join("inputs.jsonl");
    let cases_out = tmp.path().join("cases.jsonl");
    let effects_out = tmp.path().join("effects.jsonl");
    fs::write(&in_path, inputs_jsonl)?;
    let driver_path = tmp.path().join("driver.mjs");
    let script = r#"
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

const [root, srcFile, inPath, casesOut, effectsOut] = process.argv.slice(2);
const origNow = Date.now.bind(Date);
const origRead = fs.readFileSync.bind(fs);
const curEffects = [];

Date.now = () => {
  const ms = origNow();
  curEffects.push({ effect: "clock_now_ns", ns: ms * 1_000_000 });
  return ms;
};
fs.readFileSync = (p, enc) => {
  const res = origRead(p, enc);
  const txt = typeof res === "string" ? res : res.toString("utf8");
  curEffects.push({ effect: "fs_read", path: String(p), ok: true, value: "txt:" + txt });
  return res;
};

const mod = await import(pathToFileURL(path.join(root, srcFile)).href);

function toCanon(v) {
  if (v === undefined) return { t: "Undefined" };
  if (v === null) return { t: "Null" };
  if (typeof v === "boolean") return { t: "Bool", v };
  if (typeof v === "number") {
    if (Number.isInteger(v) && !Object.is(v, -0)) return { t: "Int", v };
    const buf = Buffer.alloc(8);
    buf.writeDoubleLE(v, 0);
    return { t: "FloatBits", v: { bits: buf.readBigUInt64LE(0).toString(), text: Object.is(v, -0) ? "-0.0" : String(v) } };
  }
  if (typeof v === "string") return { t: "Str", v };
  if (Array.isArray(v)) return { t: "List", v: v.map(toCanon) };
  if (typeof v === "object") {
    return { t: "Map", v: Object.entries(v).map(([k, val]) => [{ t: "Str", v: k }, toCanon(val)]) };
  }
  return { t: "Str", v: String(v) };
}

const lines = fs.readFileSync(inPath, "utf8").split("\n").filter((l) => l.trim());
const cases = [];
const effects = [];
for (let i = 0; i < lines.length; i++) {
  const req = JSON.parse(lines[i]);
  const fn = mod[req.fn];
  const args = req.args || [];
  curEffects.length = 0;
  const argsBefore = args.map(toCanon);
  let outcome;
  try {
    const res = fn(...args);
    outcome = { status: "return", value: toCanon(res) };
  } catch (err) {
    outcome = { status: "throw", value: { error_type: err?.name || "Error", message: err?.message || String(err) } };
  }
  const effStart = effects.length;
  effects.push(...curEffects);
  const effEnd = effects.length;
  cases.push({
    case_id: `in_${String(i).padStart(4, "0")}_${req.fn}`,
    source: { kind: "user_inputs" },
    fn_name: req.fn,
    args_before: argsBefore,
    args_after: null,
    outcome,
    stdout: "",
    stderr: "",
    effect_span: [effStart, effEnd],
  });
}
fs.writeFileSync(casesOut, cases.map((c) => JSON.stringify(c)).join("\n") + (cases.length ? "\n" : ""));
fs.writeFileSync(effectsOut, effects.map((e) => JSON.stringify(e)).join("\n") + (effects.length ? "\n" : ""));
"#;
    fs::write(&driver_path, script)?;
    let out = Command::new("node")
        .arg("--experimental-strip-types")
        .arg(&driver_path)
        .current_dir(project_root)
        .arg(project_root)
        .arg(&unit.source_file)
        .arg(&in_path)
        .arg(&cases_out)
        .arg(&effects_out)
        .output()?;
    if !out.status.success() {
        return Err(RecorderError::Failed(
            String::from_utf8_lossy(&out.stderr).to_string(),
        ));
    }
    parse_jsonl_outputs(&cases_out, &effects_out)
}

fn parse_jsonl_outputs(
    cases_path: &Path,
    effects_path: &Path,
) -> Result<(Vec<RecordedCase>, Vec<EffectEvent>), RecorderError> {
    let mut cases = Vec::new();
    if cases_path.exists() {
        let text = fs::read_to_string(cases_path)?;
        for line in text.lines() {
            let t = line.trim();
            if t.is_empty() {
                continue;
            }
            cases.push(serde_json::from_str::<RecordedCase>(t)?);
        }
    }
    let mut effects = Vec::new();
    if effects_path.exists() {
        let text = fs::read_to_string(effects_path)?;
        for line in text.lines() {
            let t = line.trim();
            if t.is_empty() {
                continue;
            }
            effects.push(serde_json::from_str::<EffectEvent>(t)?);
        }
    }
    Ok((cases, effects))
}

/// Append a single shrunk counterexample case and update `manifest.lock`.
pub fn append_shrunk_case(
    project_root: &Path,
    unit_slug: &str,
    fn_name: &str,
    args: Vec<CanonicalValue>,
    outcome: RecordedOutcome,
    bt1_token: Option<String>,
) -> Result<RecordedCase, RecorderError> {
    let mut existing = blood_anything_core::load_cases(project_root, unit_slug)?;
    let hash = blake3_hex(serde_json::to_string(&(fn_name, &args))?.as_bytes());
    let case = RecordedCase {
        case_id: format!("fuzz_{}_{}", &hash[..12], existing.len()),
        source: CaseSource::FuzzShrunk { bt1_token },
        fn_name: fn_name.to_string(),
        args_before: args,
        args_after: None,
        outcome,
        stdout: String::new(),
        stderr: String::new(),
        effect_span: (0, 0),
    };
    existing.push(case.clone());
    let new_hash = save_cases(project_root, unit_slug, &existing)?;
    let mut lock = ManifestLock::load(project_root)?;
    if let Some(u) = lock.units.get_mut(unit_slug) {
        u.gate_receipt = None;
        u.cases_sha256 = new_hash;
        u.case_count = existing.len();
    }
    lock.save(project_root)?;
    Ok(case)
}

pub fn record_manual_cases(
    project_root: &Path,
    unit_slug: &str,
    cases: &[RecordedCase],
    effects: &[EffectEvent],
    blood_version: &str,
) -> Result<RecordResult, RecorderError> {
    let unit = load_unit_config(project_root, unit_slug)?;
    let secret_warnings = scan_for_secrets(cases);
    let cases_sha256 = save_cases(project_root, unit_slug, cases)?;
    let effects_sha256 = save_effects(project_root, unit_slug, effects)?;
    let source_sha256 = sha256_file(&project_root.join(&unit.source_file))?;

    let mut lock = ManifestLock::load(project_root)?;
    if !blood_version.is_empty() {
        lock.blood_version = blood_version.to_string();
    }
    let existing = lock.units.get(unit_slug).cloned();
    lock.units.insert(
        unit_slug.to_string(),
        LockedUnit {
            source_sha256,
            cases_sha256: cases_sha256.clone(),
            case_count: cases.len(),
            effects_sha256: effects_sha256.clone(),
            package_blood_sha256: existing.as_ref().and_then(|u| u.package_blood_sha256.clone()),
            ffi_shim_sha256: existing.as_ref().and_then(|u| u.ffi_shim_sha256.clone()),
            port_tests_sha256: existing.as_ref().and_then(|u| u.port_tests_sha256.clone()),
            port_spec_tests_sha256: existing
                .as_ref()
                .and_then(|u| u.port_spec_tests_sha256.clone()),
            float_tolerance: existing.as_ref().and_then(|u| u.float_tolerance),
            min_test_count: existing.as_ref().map(|u| u.min_test_count).unwrap_or(0),
            gate_receipt: None,
        },
    );
    lock.save(project_root)?;
    let _ = write_atomic(
        &unit_dir(project_root, unit_slug).join("recorded.ok"),
        b"ok",
    );
    Ok(RecordResult {
        unit_slug: unit_slug.to_string(),
        cases_recorded: cases.len(),
        effects_recorded: effects.len(),
        cases_sha256,
        effects_sha256,
        secret_warnings,
    })
}

fn scan_for_secrets(cases: &[RecordedCase]) -> Vec<String> {
    let patterns = [
        ("API key / token", r"(sk-[A-Za-z0-9]{20,}|AKIA[0-9A-Z]{16}|ghp_[A-Za-z0-9]{30,})"),
        ("private key", r"-----BEGIN [A-Z ]*PRIVATE KEY-----"),
    ];
    let mut warnings = Vec::new();
    for (label, pat) in patterns {
        let Ok(re) = Regex::new(pat) else { continue };
        for c in cases {
            let blob = serde_json::to_string(c).unwrap_or_default();
            if re.is_match(&blob) {
                warnings.push(format!("potential {label} detected in recorded case {}", c.case_id));
                break;
            }
        }
    }
    warnings
}
