//! Shared schemas, canonical value encoding, tamper-evident lockfile, and path helpers
//! for the `blood-anything` migration harness.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub const STATE_DIR: &str = ".blood-anything";
pub const MANIFEST_LOCK_FILE: &str = "manifest.lock";
pub const DOCTOR_FILE: &str = "doctor.json";
pub const ANALYSIS_FILE: &str = "analysis.json";
pub const BLOOD_WORKSPACE_DIR: &str = "blood";
pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("I/O error at {path}: {source}")]
    Io { path: String, source: io::Error },
    #[error("JSON error at {context}: {source}")]
    Json {
        context: String,
        source: serde_json::Error,
    },
    #[error("unit not found: {0}")]
    UnitNotFound(String),
    #[error("invalid path: {0}")]
    InvalidPath(String),
}

pub fn read_to_string(path: &Path) -> Result<String, CoreError> {
    fs::read_to_string(path).map_err(|source| CoreError::Io {
        path: path.display().to_string(),
        source,
    })
}

/// Check a project-owned path before touching migration state. Reject symlinks
/// below the requested root, including dangling links; the root itself may
/// explicitly be a symlink (e.g. system temporary directories on macOS).
pub fn guard_project_path(root: &Path, path: &Path) -> Result<(), CoreError> {
    let relative = path.strip_prefix(root).map_err(|_| CoreError::InvalidPath(path.display().to_string()))?;
    let mut current = root.to_path_buf();
    for component in relative.components() {
        let std::path::Component::Normal(name) = component else {
            return Err(CoreError::InvalidPath(path.display().to_string()));
        };
        current.push(name);
        match fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => return Err(CoreError::InvalidPath(format!("symlinked project path: {}", current.display()))),
            Ok(_) => {},
            Err(e) if e.kind() == io::ErrorKind::NotFound => {},
            Err(source) => return Err(CoreError::Io {path:current.display().to_string(),source}),
        }
    }
    Ok(())
}

pub fn write_atomic(path: &Path, content: &[u8]) -> Result<(), CoreError> {
    use std::io::Write;
    let err = |source| CoreError::Io {path:path.display().to_string(),source};
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(||Path::new("."));
    fs::create_dir_all(parent).map_err(err)?;
    let permissions = match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && !meta.file_type().is_symlink() => Some(meta.permissions()),
        Ok(_) => return Err(CoreError::InvalidPath(format!("destination must be a regular file: {}", path.display()))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(err(e)),
    };
    // A randomly named, exclusively created sibling avoids attacker-provided
    // .tmp.<pid> links and concurrent writers sharing one temporary file.
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(err)?;
    temp.write_all(content).map_err(err)?;
    if let Some(mode) = permissions {
        temp.as_file().set_permissions(mode).map_err(err)?;
    }
    temp.as_file().sync_all().map_err(err)?;
    temp.persist(path).map_err(|e|err(e.error))?;
    Ok(())
}

pub fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

pub fn sha256_file(path: &Path) -> Result<String, CoreError> {
    use std::io::Read;
    let err=|source|CoreError::Io{path:path.display().to_string(),source};
    let mut file=fs::File::open(path).map_err(err)?;
    let mut hash=Sha256::new();
    let mut buffer=[0u8;64*1024];
    loop {
        let n=file.read(&mut buffer).map_err(err)?;
        if n==0 {break;}
        hash.update(&buffer[..n]);
    }
    Ok(hex::encode(hash.finalize()))
}

pub fn blake3_hex(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

pub fn slugify_unit_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_underscore = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_underscore = false;
        } else if !prev_underscore && !out.is_empty() {
            out.push('_');
            prev_underscore = true;
        }
    }
    let trimmed = out.trim_end_matches('_');
    if trimmed.is_empty() {
        "unit".to_string()
    } else if trimmed.starts_with(|c: char| c.is_ascii_digit()) {
        format!("u_{trimmed}")
    } else {
        trimmed.to_string()
    }
}

pub fn state_dir(project_root: &Path) -> PathBuf {
    project_root.join(STATE_DIR)
}

pub fn manifest_lock_path(project_root: &Path) -> PathBuf {
    state_dir(project_root).join(MANIFEST_LOCK_FILE)
}

pub fn units_dir(project_root: &Path) -> PathBuf {
    state_dir(project_root).join("units")
}

pub fn unit_dir(project_root: &Path, unit_slug: &str) -> PathBuf {
    units_dir(project_root).join(unit_slug)
}

pub fn tasks_dir(project_root: &Path) -> PathBuf {
    state_dir(project_root).join("tasks")
}

pub fn blood_pkg_dir(project_root: &Path, unit_slug: &str) -> PathBuf {
    project_root.join(BLOOD_WORKSPACE_DIR).join(unit_slug)
}

/// Supported source languages for incremental migration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceLang {
    Python,
    TypeScript,
    JavaScript,
    Go,
    Rust,
    C,
    Cpp,
    Csharp,
}

impl SourceLang {
    pub fn as_str(&self) -> &'static str {
        match self {
            SourceLang::Python => "python",
            SourceLang::TypeScript => "typescript",
            SourceLang::JavaScript => "javascript",
            SourceLang::Go => "go",
            SourceLang::Rust => "rust",
            SourceLang::C => "c",
            SourceLang::Cpp => "cpp",
            SourceLang::Csharp => "csharp",
        }
    }

    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_ascii_lowercase().as_str() {
            "py" => Some(SourceLang::Python),
            "ts" | "tsx" | "mts" | "cts" => Some(SourceLang::TypeScript),
            "js" | "jsx" | "mjs" | "cjs" => Some(SourceLang::JavaScript),
            "go" => Some(SourceLang::Go),
            "rs" => Some(SourceLang::Rust),
            "c" => Some(SourceLang::C),
            "cc" | "cpp" | "cxx" => Some(SourceLang::Cpp),
            "cs" => Some(SourceLang::Csharp),
            _ => None,
        }
    }

    pub fn requires_external_oracle(&self) -> bool { matches!(self, SourceLang::Rust | SourceLang::C | SourceLang::Cpp | SourceLang::Csharp) }

    pub fn default_bridge_target(&self) -> BridgeTarget {
        match self {
            SourceLang::TypeScript | SourceLang::JavaScript => BridgeTarget::Wasm,
            _ => BridgeTarget::Native,
        }
    }
}

/// Target ABI emitted by `blood-anything bridge`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BridgeTarget {
    Native,
    Wasm,
}

impl BridgeTarget {
    pub fn as_str(&self) -> &'static str {
        match self {
            BridgeTarget::Native => "native",
            BridgeTarget::Wasm => "wasm",
        }
    }
}

/// Blood compiler capability matrix probed by `blood-anything doctor`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CapabilityMatrix {
    pub blood_bin: Option<String>,
    pub blood_version: Option<String>,
    pub blood_raw_version: Option<String>,
    pub clang_bin: Option<String>,
    pub clang_version: Option<String>,
    pub wasm_ld_bin: Option<String>,
    pub wasm_ld_version: Option<String>,
    pub python_bin: Option<String>,
    pub node_bin: Option<String>,
    pub go_bin: Option<String>,
    pub json_check: bool,
    pub guide: bool,
    pub guide_topics: Vec<String>,
    pub native_cdylib: bool,
    pub native_header: bool,
    pub trap_code_hook: bool,
    pub wasm_cdylib: bool,
    pub std_tape_vm: bool,
    pub verify_pkg: bool,
    pub all_probes_passed: bool,
    pub warnings: Vec<String>,
    pub probe_details: BTreeMap<String, String>,
}

fn deserialize_u64_lossless<'de, D>(deserializer: D) -> Result<u64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct U64Visitor;
    impl<'de> serde::de::Visitor<'de> for U64Visitor {
        type Value = u64;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a u64 integer or decimal/hex string")
        }
        fn visit_u64<E>(self, v: u64) -> Result<u64, E> {
            Ok(v)
        }
        fn visit_i64<E>(self, v: i64) -> Result<u64, E>
        where
            E: serde::de::Error,
        {
            u64::try_from(v).map_err(|_| E::custom(format!("negative u64: {v}")))
        }
        fn visit_str<E>(self, s: &str) -> Result<u64, E>
        where
            E: serde::de::Error,
        {
            if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
                u64::from_str_radix(hex, 16).map_err(E::custom)
            } else {
                s.parse::<u64>().map_err(E::custom)
            }
        }
    }
    deserializer.deserialize_any(U64Visitor)
}

/// Lossless canonical value representation used across recorders, diff engines, and wire envelopes.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", content = "v")]
pub enum CanonicalValue {
    Null,
    Undefined,
    Bool(bool),
    Int(i128),
    FloatBits {
        #[serde(deserialize_with = "deserialize_u64_lossless")]
        bits: u64,
        text: String,
    },
    Str(String),
    Bytes(String),
    List(Vec<CanonicalValue>),
    Map(Vec<(CanonicalValue, CanonicalValue)>),
    Handle { class: String, state_id: u64 },
}

impl PartialEq for CanonicalValue {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (CanonicalValue::Null, CanonicalValue::Null) => true,
            (CanonicalValue::Undefined, CanonicalValue::Undefined) => true,
            (CanonicalValue::Bool(a), CanonicalValue::Bool(b)) => a == b,
            (CanonicalValue::Int(a), CanonicalValue::Int(b)) => a == b,
            (
                CanonicalValue::FloatBits { bits: a, .. },
                CanonicalValue::FloatBits { bits: b, .. },
            ) => {
                // Distinguish -0.0 from +0.0 via bit equality; canonicalize quiet NaNs.
                let fa = f64::from_bits(*a);
                let fb = f64::from_bits(*b);
                if fa.is_nan() && fb.is_nan() {
                    true
                } else {
                    a == b
                }
            }
            (CanonicalValue::Str(a), CanonicalValue::Str(b)) => a == b,
            (CanonicalValue::Bytes(a), CanonicalValue::Bytes(b)) => a == b,
            (CanonicalValue::List(a), CanonicalValue::List(b)) => a == b,
            (CanonicalValue::Map(a), CanonicalValue::Map(b)) => a == b,
            (
                CanonicalValue::Handle {
                    class: ca,
                    state_id: sa,
                },
                CanonicalValue::Handle {
                    class: cb,
                    state_id: sb,
                },
            ) => ca == cb && sa == sb,
            _ => false,
        }
    }
}

impl CanonicalValue {
    pub fn float(f: f64) -> Self {
        let bits = if f.is_nan() {
            f64::NAN.to_bits()
        } else {
            f.to_bits()
        };
        let text = if f == 0.0 && f.is_sign_negative() {
            "-0.0".to_string()
        } else {
            format!("{f}")
        };
        CanonicalValue::FloatBits { bits, text }
    }

    /// Compare two canonical values with an optional relative float tolerance.
    /// `-0.0` vs `+0.0` still mismatch unless `allow_signed_zero` is false (always exact here).
    pub fn eq_with_tolerance(&self, other: &Self, float_tolerance: Option<f64>) -> bool {
        match (self, other) {
            (
                CanonicalValue::FloatBits { bits: a, .. },
                CanonicalValue::FloatBits { bits: b, .. },
            ) => {
                let fa = f64::from_bits(*a);
                let fb = f64::from_bits(*b);
                if fa.is_nan() && fb.is_nan() {
                    return true;
                }
                if a == b {
                    return true;
                }
                if let Some(tol) = float_tolerance
                    && fa.is_finite()
                    && fb.is_finite()
                    && !(fa == 0.0 && fb == 0.0)
                {
                    let denom = fa.abs().max(fb.abs()).max(1.0);
                    return (fa - fb).abs() <= tol * denom;
                }
                false
            }
            (CanonicalValue::List(a), CanonicalValue::List(b)) => {
                a.len() == b.len()
                    && a.iter()
                        .zip(b.iter())
                        .all(|(x, y)| x.eq_with_tolerance(y, float_tolerance))
            }
            (CanonicalValue::Map(a), CanonicalValue::Map(b)) => {
                a.len() == b.len()
                    && a.iter().zip(b.iter()).all(|((ka, va), (kb, vb))| {
                        ka.eq_with_tolerance(kb, float_tolerance)
                            && va.eq_with_tolerance(vb, float_tolerance)
                    })
            }
            _ => self == other,
        }
    }

    /// Convert a plain `serde_json::Value` into a `CanonicalValue`.
    pub fn from_json(v: &serde_json::Value) -> Self {
        match v {
            serde_json::Value::Null => CanonicalValue::Null,
            serde_json::Value::Bool(b) => CanonicalValue::Bool(*b),
            serde_json::Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    CanonicalValue::Int(i128::from(i))
                } else if let Some(u) = n.as_u64() {
                    CanonicalValue::Int(i128::from(u))
                } else {
                    CanonicalValue::float(n.as_f64().unwrap_or(0.0))
                }
            }
            serde_json::Value::String(s) => CanonicalValue::Str(s.clone()),
            serde_json::Value::Array(arr) => {
                CanonicalValue::List(arr.iter().map(Self::from_json).collect())
            }
            serde_json::Value::Object(obj) => {
                if obj.len() == 1 {
                    if let Some(serde_json::Value::String(bi)) = obj.get("$bigint")
                        && let Ok(parsed) = bi.parse::<i128>()
                    {
                        return CanonicalValue::Int(parsed);
                    }
                    if let Some(serde_json::Value::String(b64)) = obj.get("$bytes") {
                        return CanonicalValue::Bytes(b64.clone());
                    }
                    if let Some(serde_json::Value::String(ft)) = obj.get("$float") {
                        let f = match ft.as_str() {
                            "NaN" | "nan" => f64::NAN,
                            "inf" | "Infinity" => f64::INFINITY,
                            "-inf" | "-Infinity" => f64::NEG_INFINITY,
                            other => other.parse::<f64>().unwrap_or(f64::NAN),
                        };
                        return CanonicalValue::float(f);
                    }
                    if matches!(obj.get("$undefined"), Some(serde_json::Value::Bool(true))) {
                        return CanonicalValue::Undefined;
                    }
                }
                CanonicalValue::Map(
                    obj.iter()
                        .map(|(k, val)| (CanonicalValue::Str(k.clone()), Self::from_json(val)))
                        .collect(),
                )
            }
        }
    }

    /// Convert back to `serde_json::Value` preserving map insertion order (`preserve_order`).
    pub fn to_json(&self) -> serde_json::Value {
        match self {
            CanonicalValue::Null => serde_json::Value::Null,
            CanonicalValue::Undefined => serde_json::json!({ "$undefined": true }),
            CanonicalValue::Bool(b) => serde_json::Value::Bool(*b),
            CanonicalValue::Int(i) => {
                if let Ok(v) = i64::try_from(*i) {
                    serde_json::Value::Number(v.into())
                } else if let Ok(v) = u64::try_from(*i) {
                    serde_json::Value::Number(v.into())
                } else {
                    serde_json::json!({ "$bigint": i.to_string() })
                }
            }
            CanonicalValue::FloatBits { bits, .. } => {
                let f = f64::from_bits(*bits);
                if let Some(n) = serde_json::Number::from_f64(f) {
                    serde_json::Value::Number(n)
                } else {
                    serde_json::json!({ "$float": f.to_string() })
                }
            }
            CanonicalValue::Str(s) => serde_json::Value::String(s.clone()),
            CanonicalValue::Bytes(b64) => serde_json::json!({ "$bytes": b64 }),
            CanonicalValue::List(items) => {
                serde_json::Value::Array(items.iter().map(Self::to_json).collect())
            }
            CanonicalValue::Map(entries) => {
                let mut map = serde_json::Map::new();
                for (k, v) in entries {
                    let key = match k {
                        CanonicalValue::Str(s) => s.clone(),
                        CanonicalValue::Int(i) => i.to_string(),
                        other => serde_json::to_string(&other.to_json()).unwrap_or_default(),
                    };
                    map.insert(key, v.to_json());
                }
                serde_json::Value::Object(map)
            }
            CanonicalValue::Handle { class, state_id } => {
                serde_json::json!({ "$handle": class, "state_id": state_id })
            }
        }
    }

    /// Recursively collect all string literals of length >= min_len and numeric values.
    pub fn collect_distinctive_literals(&self, min_str_len: usize, out_strs: &mut Vec<String>) {
        match self {
            CanonicalValue::Str(s) if s.len() >= min_str_len => out_strs.push(s.clone()),
            CanonicalValue::List(items) => {
                for item in items {
                    item.collect_distinctive_literals(min_str_len, out_strs);
                }
            }
            CanonicalValue::Map(entries) => {
                for (k, v) in entries {
                    k.collect_distinctive_literals(min_str_len, out_strs);
                    v.collect_distinctive_literals(min_str_len, out_strs);
                }
            }
            _ => {}
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CaseSource {
    FromTests,
    UserInputs,
    FuzzShrunk { bt1_token: Option<String> },
    Synthetic,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", content = "value", rename_all = "snake_case")]
pub enum RecordedOutcome {
    Return(CanonicalValue),
    Throw { error_type: String, message: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecordedCase {
    pub case_id: String,
    pub source: CaseSource,
    pub fn_name: String,
    pub args_before: Vec<CanonicalValue>,
    pub args_after: Option<Vec<CanonicalValue>>,
    pub outcome: RecordedOutcome,
    pub stdout: String,
    pub stderr: String,
    pub effect_span: (u64, u64),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "effect", rename_all = "snake_case")]
pub enum EffectEvent {
    ClockNowNs {
        ns: u64,
    },
    RandomBytes {
        hex: String,
    },
    EnvGet {
        key: String,
        val: Option<String>,
    },
    FsRead {
        path: String,
        ok: bool,
        value: String,
    },
    FsWrite {
        path: String,
        bytes_b64: String,
        atomic: bool,
        ok: bool,
        error: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Suitability {
    Pure,
    CapturableEffects,
    Keep,
    Blocked,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ParamSignature {
    pub name: String,
    pub source_type: String,
    pub blood_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FunctionSignature {
    pub name: String,
    pub start_line: usize,
    pub end_line: usize,
    pub params: Vec<ParamSignature>,
    pub return_source_type: String,
    pub return_blood_type: String,
    pub is_async: bool,
    pub is_method: bool,
    pub class_name: Option<String>,
    pub detected_effects: Vec<String>,
    pub can_throw: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalyzedUnit {
    pub unit_id: String,
    pub slug: String,
    pub lang: SourceLang,
    pub file: String,
    pub symbol: String,
    pub start_line: usize,
    pub end_line: usize,
    pub loc: usize,
    pub suitability: Suitability,
    pub reasons: Vec<String>,
    pub detected_effects: Vec<String>,
    pub internal_callees: Vec<String>,
    pub external_imports: Vec<String>,
    pub loop_depth: usize,
    pub excl_ns: u64,
    pub call_count: u64,
    pub batch_recommended: bool,
    pub score: f64,
    pub recommended_target: BridgeTarget,
    pub functions: Vec<FunctionSignature>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalysisReport {
    pub schema_version: u32,
    pub project_root: String,
    pub lang: Option<SourceLang>,
    pub profiled: bool,
    pub profile_command: Option<String>,
    pub units: Vec<AnalyzedUnit>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnitConfig {
    pub unit_id: String,
    pub slug: String,
    pub lang: SourceLang,
    pub source_file: String,
    pub symbol: String,
    pub target: BridgeTarget,
    pub functions: Vec<FunctionSignature>,
    pub detected_effects: Vec<String>,
    pub legacy_loc: usize,
    pub bridge_artifact: Option<String>,
    pub wrapper_file: Option<String>,
    pub is_stateful: bool,
    /// Explicit JSONL subprocess adapter for pure legacy functions (no implicit code execution).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oracle_cmd: Option<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestLock {
    pub schema_version: u32,
    pub blood_version: String,
    pub units: BTreeMap<String, LockedUnit>,
}

impl Default for ManifestLock {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            blood_version: String::new(),
            units: BTreeMap::new(),
        }
    }
}

impl ManifestLock {
    pub fn load(project_root: &Path) -> Result<Self, CoreError> {
        let p = manifest_lock_path(project_root);
        guard_project_path(project_root, &p)?;
        if !p.exists() {
            return Ok(Self::default());
        }
        let s = read_to_string(&p)?;
        serde_json::from_str(&s).map_err(|source| CoreError::Json {
            context: p.display().to_string(),
            source,
        })
    }

    pub fn save(&self, project_root: &Path) -> Result<(), CoreError> {
        let p = manifest_lock_path(project_root);
        guard_project_path(project_root, &p)?;
        let s = serde_json::to_string_pretty(self).map_err(|source| CoreError::Json {
            context: p.display().to_string(),
            source,
        })?;
        write_atomic(&p, s.as_bytes())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LockedUnit {
    pub source_sha256: String,
    pub cases_sha256: String,
    pub case_count: usize,
    pub effects_sha256: String,
    pub package_blood_sha256: Option<String>,
    pub ffi_shim_sha256: Option<String>,
    pub port_tests_sha256: Option<String>,
    pub port_spec_tests_sha256: Option<String>,
    pub float_tolerance: Option<f64>,
    pub min_test_count: usize,
    pub gate_receipt: Option<GateReceipt>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GateReceipt {
    pub passed: bool,
    /// Binds the passing receipt to its recorded evidence, wrapper and artifact.
    #[serde(default)]
    pub evidence_sha256: Option<String>,
    pub blood_version: String,
    pub port_blood_sha256: String,
    pub source_sha256: String,
    pub cases_matched: usize,
    pub cases_total: usize,
    pub test_count: usize,
    pub verify_status: Option<String>,
    pub verify_statechart: Option<String>,
    pub shadow_mismatches: usize,
    pub fallback_rate: f64,
    pub timestamp_unix: u64,
    pub say: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffMismatch {
    pub case_id: String,
    pub fn_name: String,
    pub category: String,
    pub expected: RecordedOutcome,
    pub actual: RecordedOutcome,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GateFailure {
    pub code: String,
    pub stage: String,
    pub message: String,
    pub file: Option<String>,
    pub line: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GateReport {
    pub unit_slug: String,
    pub passed: bool,
    pub cases_matched: usize,
    pub cases_total: usize,
    pub test_count: usize,
    pub verify_status: Option<String>,
    pub verify_statechart: Option<String>,
    pub wasm_raw_bytes: Option<u64>,
    pub wasm_gzip_bytes: Option<u64>,
    pub failures: Vec<GateFailure>,
    pub mismatches: Vec<DiffMismatch>,
    pub checks: BTreeMap<String, bool>,
    pub say: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BenchReport {
    pub unit_slug: String,
    pub target: BridgeTarget,
    pub samples: usize,
    pub iters: u64,
    pub legacy_p50_us: f64,
    pub legacy_p95_us: f64,
    pub legacy_p99_us: f64,
    pub blood_p50_us: f64,
    pub blood_p95_us: f64,
    pub blood_p99_us: f64,
    pub speedup_p50: f64,
    pub legacy_ratio_10x: f64,
    pub blood_ratio_10x: f64,
    pub linearity_ok: bool,
    pub peak_rss_kb_legacy: Option<u64>,
    pub peak_rss_kb_blood: Option<u64>,
    pub wasm_raw_bytes: Option<u64>,
    pub wasm_gzip_bytes: Option<u64>,
    pub verdict: String,
    /// Measurement boundaries; historical reports may not contain this field.
    #[serde(default)]
    pub measurement_scope: String,
    #[serde(default)]
    pub receipt_evidence_sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FuzzReport {
    pub unit_slug: String,
    pub iterations: usize,
    pub divergences_found: usize,
    pub shrunk_counterexample: Option<ShrunkCounterexample>,
    pub bt1_token: Option<String>,
    pub blood_shrink_used: bool,
    #[serde(default)]
    pub requested_iterations: usize,
    #[serde(default)]
    pub receipt_evidence_sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShrunkCounterexample {
    pub fn_name: String,
    pub original_args: Vec<CanonicalValue>,
    pub shrunk_args: Vec<CanonicalValue>,
    pub original_size: usize,
    pub shrunk_size: usize,
    pub legacy_outcome: RecordedOutcome,
    pub blood_outcome: RecordedOutcome,
    pub bt1_token: Option<String>,
}

pub fn validate_unit_slug(slug: &str) -> Result<(), CoreError> {
    if !slug.is_empty() && slug.len() <= 240 && slug.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_') {
        Ok(())
    } else { Err(CoreError::InvalidPath(format!("invalid unit slug: {slug}"))) }
}

/// Register an explicitly supplied native adapter contract. Never execute it here.
pub fn register_external(root: &Path, cfg: &UnitConfig) -> Result<(), CoreError> {
    validate_unit_slug(&cfg.slug)?;
    if !(cfg.lang.requires_external_oracle() || cfg.lang==SourceLang::Go)
        || cfg.target!=BridgeTarget::Native || cfg.is_stateful || !cfg.detected_effects.is_empty()
        || cfg.functions.len()!=1 || cfg.functions[0].is_method || cfg.functions[0].is_async
        || cfg.functions[0].name != cfg.symbol
        || cfg.functions[0].params.iter().any(|p|p.name.is_empty())
        || cfg.oracle_cmd.as_ref().is_none_or(|cmd|cmd.is_empty() || cmd[0].trim().is_empty())
        || cfg.bridge_artifact.is_some() || cfg.wrapper_file.is_some() {
        return Err(CoreError::InvalidPath("adapter requires one pure native function, explicit oracle_cmd, and no preassigned artifact/wrapper".into()));
    }
    let path=Path::new(&cfg.source_file);
    if path.is_absolute() || path.components().any(|c| !matches!(c,std::path::Component::Normal(_))) {
        return Err(CoreError::InvalidPath(cfg.source_file.clone()));
    }
    let resolved=root.join(path).canonicalize().map_err(|source|CoreError::Io{path:cfg.source_file.clone(),source})?;
    let canonical_root=root.canonicalize().map_err(|source|CoreError::Io{path:root.display().to_string(),source})?;
    if !resolved.is_file() || !resolved.starts_with(canonical_root) || unit_dir(root,&cfg.slug).join("unit.json").exists() {
        return Err(CoreError::InvalidPath("source must be inside project and unit slug unused".into()));
    }
    save_unit_config(root,cfg)
}

fn validate_config_paths(root:&Path,cfg:&UnitConfig)->Result<(),CoreError> {
    for name in std::iter::once(cfg.source_file.as_str()).chain(cfg.wrapper_file.as_deref()).chain(cfg.bridge_artifact.as_deref()) {
        let path=Path::new(name);
        if name.is_empty() || path.is_absolute() || path.components().any(|c|!matches!(c,std::path::Component::Normal(_))) {
            return Err(CoreError::InvalidPath(name.into()));
        }
        guard_project_path(root,&root.join(path))?;
    }
    Ok(())
}

pub fn load_unit_config(project_root: &Path, unit_slug: &str) -> Result<UnitConfig, CoreError> {
    validate_unit_slug(unit_slug)?;
    let p = unit_dir(project_root, unit_slug).join("unit.json");
    guard_project_path(project_root, &p)?;
    if !p.exists() {
        return Err(CoreError::UnitNotFound(unit_slug.to_string()));
    }
    let s = read_to_string(&p)?;
    let cfg: UnitConfig = serde_json::from_str(&s).map_err(|source| CoreError::Json {
        context: p.display().to_string(),
        source,
    })?;
    if cfg.slug != unit_slug {
        return Err(CoreError::InvalidPath("stored unit slug does not match requested slug".into()));
    }
    validate_config_paths(project_root,&cfg)?;
    Ok(cfg)
}

pub fn save_unit_config(project_root: &Path, cfg: &UnitConfig) -> Result<(), CoreError> {
    validate_unit_slug(&cfg.slug)?;
    validate_config_paths(project_root,cfg)?;
    let p = unit_dir(project_root, &cfg.slug).join("unit.json");
    guard_project_path(project_root, &p)?;
    let s = serde_json::to_string_pretty(cfg).map_err(|source| CoreError::Json {
        context: p.display().to_string(),
        source,
    })?;
    write_atomic(&p, s.as_bytes())
}

pub fn load_cases(project_root: &Path, unit_slug: &str) -> Result<Vec<RecordedCase>, CoreError> {
    validate_unit_slug(unit_slug)?;
    let p = unit_dir(project_root, unit_slug).join("cases.jsonl");
    guard_project_path(project_root, &p)?;
    if !p.exists() {
        return Ok(Vec::new());
    }
    let content = read_to_string(&p)?;
    let mut out = Vec::new();
    for (idx, line) in content.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let case = serde_json::from_str(trimmed).map_err(|source| CoreError::Json {
            context: format!("{}:{}", p.display(), idx + 1),
            source,
        })?;
        out.push(case);
    }
    Ok(out)
}

pub fn save_cases(
    project_root: &Path,
    unit_slug: &str,
    cases: &[RecordedCase],
) -> Result<String, CoreError> {
    validate_unit_slug(unit_slug)?;
    let p = unit_dir(project_root, unit_slug).join("cases.jsonl");
    guard_project_path(project_root, &p)?;
    let mut buf = String::new();
    for c in cases {
        let line = serde_json::to_string(c).map_err(|source| CoreError::Json {
            context: p.display().to_string(),
            source,
        })?;
        buf.push_str(&line);
        buf.push('\n');
    }
    write_atomic(&p, buf.as_bytes())?;
    Ok(sha256_bytes(buf.as_bytes()))
}

pub fn load_effects(project_root: &Path, unit_slug: &str) -> Result<Vec<EffectEvent>, CoreError> {
    validate_unit_slug(unit_slug)?;
    let p = unit_dir(project_root, unit_slug).join("effects.jsonl");
    guard_project_path(project_root, &p)?;
    if !p.exists() {
        return Ok(Vec::new());
    }
    let content = read_to_string(&p)?;
    let mut out = Vec::new();
    for (idx, line) in content.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let ev = serde_json::from_str(trimmed).map_err(|source| CoreError::Json {
            context: format!("{}:{}", p.display(), idx + 1),
            source,
        })?;
        out.push(ev);
    }
    Ok(out)
}

pub fn save_effects(
    project_root: &Path,
    unit_slug: &str,
    effects: &[EffectEvent],
) -> Result<String, CoreError> {
    validate_unit_slug(unit_slug)?;
    let p = unit_dir(project_root, unit_slug).join("effects.jsonl");
    guard_project_path(project_root, &p)?;
    let mut buf = String::new();
    for ev in effects {
        let line = serde_json::to_string(ev).map_err(|source| CoreError::Json {
            context: p.display().to_string(),
            source,
        })?;
        buf.push_str(&line);
        buf.push('\n');
    }
    write_atomic(&p, buf.as_bytes())?;
    Ok(sha256_bytes(buf.as_bytes()))
}


#[cfg(test)]
mod path_security_tests {
    use super::*;
    #[test]
    fn rejects_traversal_in_case_and_effect_helpers() {
        let root = tempfile::tempdir().unwrap();
        assert!(load_cases(root.path(), "../other").is_err());
        assert!(save_cases(root.path(), "../other", &[]).is_err());
        assert!(load_effects(root.path(), "../other").is_err());
        assert!(save_effects(root.path(), "../other", &[]).is_err());
    }
    #[test]
    fn atomic_replace_preserves_contents_and_ignores_predictable_temp_name() {
        let root = tempfile::tempdir().unwrap();
        let p = root.path().join("state.json");
        let decoy = p.with_extension(format!("json.tmp.{}",std::process::id()));
        fs::write(&decoy,b"untouched").unwrap();
        write_atomic(&p,b"first").unwrap();
        write_atomic(&p,b"second").unwrap();
        assert_eq!(fs::read(&p).unwrap(),b"second");
        assert_eq!(fs::read(&decoy).unwrap(),b"untouched");
    }
    #[cfg(unix)]
    #[test]
    fn rejects_linked_migration_state_and_destination() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().join("target");
        fs::write(&target,b"keep").unwrap();
        symlink(&target,root.path().join("dest")).unwrap();
        assert!(write_atomic(&root.path().join("dest"), b"bad").is_err());
        symlink(outside.path(),root.path().join(STATE_DIR)).unwrap();
        assert!(ManifestLock::load(root.path()).is_err());
        assert!(ManifestLock::default().save(root.path()).is_err());
        assert!(save_cases(root.path(),"unit",&[]).is_err());
        assert_eq!(fs::read(target).unwrap(),b"keep");
    }
}
