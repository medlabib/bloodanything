//! Five-stage deterministic verification referee for `blood-anything`.
//!
//! Stages:
//! 1. Cryptographic Lockfile & Upstream Drift Verification (`manifest.lock` SHA-256)
//! 2. Blood Compiler Check (`blood --json check`) & Unit/Effect Test Suite (`blood test`)
//! 3. 5-Rule AST Anti-Cheat Scan (`crates/blood-syntax` over `port.blood` & `package.blood`)
//! 4. 100% Behavioral Equivalence & Trap Replay (Native `cdylib` via `libloading` or Wasm via Node)
//! 5. Optional Finite-State Model Check (`--verify` invoking `pkg/verify` `verify.spec`)

use blood_anything_bridge::compile_bridge;
use blood_anything_codegen::export_prefix;
use blood_anything_core::{
    BridgeTarget, CanonicalValue, DiffMismatch, GateFailure, GateReceipt, GateReport,
    ManifestLock, RecordedCase, RecordedOutcome, UnitConfig, blood_pkg_dir, load_cases,
    load_unit_config, read_to_string, sha256_file, unit_dir, write_atomic,
};
use blood_anything_syntax::parse_surface;
use blood_anything_toolchain::BloodToolchain;
use flate2::Compression;
use flate2::write::GzEncoder;
use libloading::{Library, Symbol};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, thiserror::Error)]
pub enum GateError {
    #[error("core error: {0}")]
    Core(#[from] blood_anything_core::CoreError),
    #[error("toolchain error: {0}")]
    Toolchain(#[from] blood_anything_toolchain::ToolchainError),
    #[error("bridge error: {0}")]
    Bridge(#[from] blood_anything_bridge::BridgeError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

pub fn run_gate(
    project_root: &Path,
    unit_slug: &str,
    toolchain: &BloodToolchain,
    verify_model: bool,
    release_build: bool,
) -> Result<GateReport, GateError> {
    let unit = load_unit_config(project_root, unit_slug)?;
    let pkg_dir = blood_pkg_dir(project_root, unit_slug);
    let mut lock = ManifestLock::load(project_root)?;
    let mut failures = Vec::new();
    let mut mismatches = Vec::new();
    let mut checks = BTreeMap::new();
    let mut say = Vec::new();

    // ── Stage 1: Cryptographic Lockfile & Drift Verification ──────────────────────────────
    let mut stage1_ok = true;
    let locked = lock.units.get(unit_slug).cloned();
    if let Some(ref l) = locked {
        let src_path = project_root.join(&unit.source_file);
        if src_path.exists() {
            let src_hash = sha256_file(&src_path)?;
            if !l.source_sha256.is_empty() && src_hash != l.source_sha256 {
                stage1_ok = false;
                failures.push(GateFailure {
                    code: "E_SOURCE_DRIFT".to_string(),
                    stage: "lockfile".to_string(),
                    message: format!(
                        "legacy source `{}` changed since last `record`; re-record before gating",
                        unit.source_file
                    ),
                    file: Some(unit.source_file.clone()),
                    line: None,
                });
            }
        }
        let cases_path = unit_dir(project_root, unit_slug).join("cases.jsonl");
        if cases_path.exists() && !l.cases_sha256.is_empty() {
            let h = sha256_file(&cases_path)?;
            if h != l.cases_sha256 {
                stage1_ok = false;
                failures.push(GateFailure {
                    code: "E_FIXTURE_TAMPERED".to_string(),
                    stage: "lockfile".to_string(),
                    message: "cases.jsonl SHA-256 mismatch against .blood-anything/manifest.lock"
                        .to_string(),
                    file: Some(cases_path.display().to_string()),
                    line: None,
                });
            }
        }
        let effects_path = unit_dir(project_root, unit_slug).join("effects.jsonl");
        if effects_path.exists() && !l.effects_sha256.is_empty() {
            let h = sha256_file(&effects_path)?;
            if h != l.effects_sha256 {
                stage1_ok = false;
                failures.push(GateFailure {
                    code: "E_FIXTURE_TAMPERED".to_string(),
                    stage: "lockfile".to_string(),
                    message: "effects.jsonl SHA-256 mismatch against .blood-anything/manifest.lock"
                        .to_string(),
                    file: Some(effects_path.display().to_string()),
                    line: None,
                });
            }
        }
        for (fname, expected) in [
            ("package.blood", l.package_blood_sha256.as_deref()),
            ("ffi_shim.blood", l.ffi_shim_sha256.as_deref()),
            ("port_tests.blood", l.port_tests_sha256.as_deref()),
            ("port_spec_tests.blood", l.port_spec_tests_sha256.as_deref()),
        ] {
            if let Some(exp) = expected {
                let p = pkg_dir.join(fname);
                if !p.exists() || sha256_file(&p)? != exp {
                    stage1_ok = false;
                    failures.push(GateFailure {
                        code: "E_HARNESS_TAMPERED".to_string(),
                        stage: "lockfile".to_string(),
                        message: format!(
                            "locked file `blood/{unit_slug}/{fname}` was modified or deleted"
                        ),
                        file: Some(p.display().to_string()),
                        line: None,
                    });
                }
            }
        }
    }
    checks.insert("lockfile_integrity".to_string(), stage1_ok);

    // ── Stage 3 (run statically even if build fails): 5-Rule AST Anti-Cheat Scan ─────────
    let cases = load_cases(project_root, unit_slug)?;
    let effects = blood_anything_core::load_effects(project_root, unit_slug)?;
    let port_path = pkg_dir.join("port.blood");
    let port_src = if port_path.exists() {
        read_to_string(&port_path)?
    } else {
        failures.push(GateFailure {
            code: "E_MISSING_PORT".to_string(),
            stage: "anti_cheat".to_string(),
            message: format!("missing port file {}", port_path.display()),
            file: Some(port_path.display().to_string()),
            line: None,
        });
        String::new()
    };
    let pkg_src = if pkg_dir.join("package.blood").exists() {
        read_to_string(&pkg_dir.join("package.blood"))?
    } else {
        String::new()
    };
    let ac_failures = run_anti_cheat_scan(&unit, &port_src, &pkg_src, &cases);
    let anti_cheat_ok = ac_failures.is_empty();
    failures.extend(ac_failures);
    checks.insert("anti_cheat".to_string(), anti_cheat_ok);

    // ── Stage 2: Blood Compiler Check & Tests ─────────────────────────────────────────────
    let mut compiler_ok = false;
    let mut test_count = 0usize;
    if port_path.exists() {
        match toolchain.check_json(&pkg_dir, None) {
            Ok(chk) => {
                if !chk.ok {
                    failures.push(GateFailure {
                        code: "E_BLOOD_CHECK".to_string(),
                        stage: "compiler".to_string(),
                        message: format!("blood check failed: {}", chk.raw_json),
                        file: Some(port_path.display().to_string()),
                        line: None,
                    });
                } else {
                    match toolchain.run_tests(&pkg_dir, &[]) {
                        Ok(tr) => {
                            test_count = tr.passed;
                            if !tr.ok {
                                failures.push(GateFailure {
                                    code: "E_BLOOD_TEST".to_string(),
                                    stage: "compiler".to_string(),
                                    message: format!(
                                        "blood test failed (passed={}, failed={}):\n{}\n{}",
                                        tr.passed, tr.failed, tr.stdout, tr.stderr
                                    ),
                                    file: None,
                                    line: None,
                                });
                            } else if let Some(ref l) = locked
                                && tr.passed < l.min_test_count
                            {
                                failures.push(GateFailure {
                                    code: "E_TEST_COUNT_REGRESSED".to_string(),
                                    stage: "compiler".to_string(),
                                    message: format!(
                                        "test count regressed from {} to {}",
                                        l.min_test_count, tr.passed
                                    ),
                                    file: None,
                                    line: None,
                                });
                            } else {
                                compiler_ok = true;
                            }
                        }
                        Err(e) => failures.push(GateFailure {
                            code: "E_BLOOD_TEST".to_string(),
                            stage: "compiler".to_string(),
                            message: e.to_string(),
                            file: None,
                            line: None,
                        }),
                    }
                }
            }
            Err(e) => failures.push(GateFailure {
                code: "E_BLOOD_CHECK".to_string(),
                stage: "compiler".to_string(),
                message: e.to_string(),
                file: None,
                line: None,
            }),
        }
    }
    checks.insert("blood_check_and_test".to_string(), compiler_ok);

    // ── Stage 4: Build Bridge & 100% Behavioral Replay ────────────────────────────────────
    let mut cases_matched = 0usize;
    let cases_total = cases.len();
    let mut wasm_raw_bytes = None;
    let mut wasm_gzip_bytes = None;
    let float_tol = locked.as_ref().and_then(|l| l.float_tolerance);
    let mut replay_ok = false;

    if compiler_ok && stage1_ok {
        let cached_artifact = unit.bridge_artifact.as_deref().map(|rel| project_root.join(rel));
        let cache_stamp = pkg_dir.join(".ba_build_cache.sha256");
        let build_key = compute_build_cache_key(&pkg_dir, &unit, release_build, &toolchain.version);
        let cache_hit = cached_artifact.as_ref().is_some_and(|p| p.exists())
            && cache_stamp.exists()
            && fs::read_to_string(&cache_stamp).ok().as_deref() == Some(build_key.as_str());

        let build_res = if cache_hit {
            Ok(cached_artifact.unwrap())
        } else {
            let res = compile_bridge(project_root, unit_slug, toolchain, release_build);
            if res.is_ok() {
                let _ = write_atomic(&cache_stamp, build_key.as_bytes());
            }
            res
        };

        match build_res {
            Ok(artifact) => {
                if unit.target == BridgeTarget::Wasm {
                    if let Ok(bytes) = fs::read(&artifact) {
                        wasm_raw_bytes = Some(bytes.len() as u64);
                        let mut gz = GzEncoder::new(Vec::new(), Compression::best());
                        let _ = gz.write_all(&bytes);
                        if let Ok(compressed) = gz.finish() {
                            wasm_gzip_bytes = Some(compressed.len() as u64);
                        }
                    }
                    match replay_wasm_cases(&artifact, &unit, &cases, &effects, float_tol) {
                        Ok((matched, mm)) => {
                            cases_matched = matched;
                            mismatches = mm;
                            replay_ok = mismatches.is_empty();
                        }
                        Err(e) => failures.push(GateFailure {
                            code: "E_REPLAY_ERROR".to_string(),
                            stage: "replay".to_string(),
                            message: e,
                            file: Some(artifact.display().to_string()),
                            line: None,
                        }),
                    }
                } else {
                    match replay_native_cases(&artifact, &unit, &cases, &effects, float_tol) {
                        Ok((matched, mm)) => {
                            cases_matched = matched;
                            mismatches = mm;
                            replay_ok = mismatches.is_empty();
                        }
                        Err(e) => failures.push(GateFailure {
                            code: "E_REPLAY_ERROR".to_string(),
                            stage: "replay".to_string(),
                            message: e,
                            file: Some(artifact.display().to_string()),
                            line: None,
                        }),
                    }
                }
            }
            Err(e) => failures.push(GateFailure {
                code: "E_BUILD_FAILED".to_string(),
                stage: "replay".to_string(),
                message: e.to_string(),
                file: None,
                line: None,
            }),
        }
    }
    if !mismatches.is_empty() {
        failures.push(GateFailure {
            code: "E_BEHAVIOR_MISMATCH".to_string(),
            stage: "replay".to_string(),
            message: format!(
                "{} of {} recorded cases mismatched",
                mismatches.len(),
                cases_total
            ),
            file: None,
            line: None,
        });
    }
    checks.insert("behavioral_equivalence".to_string(), replay_ok);

    // ── Stage 5: Model Checking (`--verify`) ──────────────────────────────────────────────
    let mut verify_status = None;
    let mut verify_statechart = None;
    let spec_file = pkg_dir.join("port_spec_tests.blood");
    if verify_model || spec_file.exists() {
        let mut verify_ok = false;
        if !spec_file.exists() {
            verify_status = Some("missing_spec".to_string());
            if verify_model {
                failures.push(GateFailure {
                    code: "E_VERIFY_MISSING".to_string(),
                    stage: "verify".to_string(),
                    message: format!("--verify requested but {} does not exist", spec_file.display()),
                    file: Some(spec_file.display().to_string()),
                    line: None,
                });
            }
        } else {
            match toolchain.run_tests(&pkg_dir, &["--engine", "vm", "-k", "verify_"]) {
                Ok(vr) => {
                    if vr.ok && vr.passed > 0 {
                        verify_ok = true;
                        verify_status = Some("proved".to_string());
                        verify_statechart = extract_statechart_mermaid(&vr.stdout);
                    } else {
                        verify_status = Some("violated_or_failed".to_string());
                        failures.push(GateFailure {
                            code: "E_VERIFY_FAILED".to_string(),
                            stage: "verify".to_string(),
                            message: format!("verify.spec failed:\n{}\n{}", vr.stdout, vr.stderr),
                            file: Some(spec_file.display().to_string()),
                            line: None,
                        });
                    }
                }
                Err(e) => {
                    verify_status = Some("error".to_string());
                    failures.push(GateFailure {
                        code: "E_VERIFY_FAILED".to_string(),
                        stage: "verify".to_string(),
                        message: e.to_string(),
                        file: Some(spec_file.display().to_string()),
                        line: None,
                    });
                }
            }
        }
        checks.insert("verify_spec".to_string(), verify_ok);
    }

    let passed = failures.is_empty() && mismatches.is_empty() && stage1_ok && compiler_ok && anti_cheat_ok && replay_ok;
    say.push(format!(
        "tested: {cases_matched}/{cases_total} recorded cases matched on {} ({})",
        unit.target.as_str(),
        toolchain.version
    ));
    if let Some(tol) = float_tol {
        say.push(format!("comparison: float_tolerance={tol} (weakened)"));
    } else {
        say.push("comparison: exact canonical equality (-0.0 != +0.0, order preserved)".to_string());
    }
    if let Some(raw) = wasm_raw_bytes {
        say.push(format!(
            "measured: wasm size = {raw} B raw, {} B gzip -9",
            wasm_gzip_bytes.unwrap_or(0)
        ));
    }
    if let Some(ref vs) = verify_status {
        say.push(format!("verified: verify.spec status = {vs}"));
    } else {
        say.push("unknown: finite-state model check (verify.spec) not run".to_string());
    }

    // Persist diff diagnostics
    let diff_path = unit_dir(project_root, unit_slug).join("last-diff.json");
    let _ = write_atomic(
        &diff_path,
        serde_json::to_string_pretty(&mismatches)
            .unwrap_or_else(|_| "[]".to_string())
            .as_bytes(),
    );

    if passed && let Some(entry) = lock.units.get_mut(unit_slug) {
        entry.min_test_count = entry.min_test_count.max(test_count);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        entry.gate_receipt = Some(GateReceipt {
            passed: true,
            blood_version: toolchain.version.clone(),
            port_blood_sha256: sha256_file(&port_path).unwrap_or_default(),
            source_sha256: sha256_file(&project_root.join(&unit.source_file)).unwrap_or_default(),
            cases_matched,
            cases_total,
            test_count,
            verify_status: verify_status.clone(),
            verify_statechart: verify_statechart.clone(),
            shadow_mismatches: 0,
            fallback_rate: 0.0,
            timestamp_unix: now,
            say: say.clone(),
        });
        lock.save(project_root)?;
    }

    Ok(GateReport {
        unit_slug: unit_slug.to_string(),
        passed,
        cases_matched,
        cases_total,
        test_count,
        verify_status,
        verify_statechart,
        wasm_raw_bytes,
        wasm_gzip_bytes,
        failures,
        mismatches,
        checks,
        say,
    })
}

/// Pure static AST anti-cheat checks usable directly in unit & selftests.
pub fn run_anti_cheat_scan(
    unit: &UnitConfig,
    port_src: &str,
    pkg_src: &str,
    cases: &[RecordedCase],
) -> Vec<GateFailure> {
    let mut failures = Vec::new();
    let surface = parse_surface(port_src);

    // Syntax trap check (`/* */` block comments are illegal in Blood)
    if surface.has_block_comment_trap {
        failures.push(GateFailure {
            code: "E_SYNTAX_TRAP".to_string(),
            stage: "anti_cheat".to_string(),
            message: "Blood does not support /* */ block comments; use // or ///".to_string(),
            file: Some("port.blood".to_string()),
            line: None,
        });
    }

    // Rule B: Capability & subprocess smuggling in package.blood and port.blood
    for cap in [".Process", ".Net"] {
        if pkg_src.contains(cap) {
            failures.push(GateFailure {
                code: "E_FORBIDDEN_CAP".to_string(),
                stage: "anti_cheat".to_string(),
                message: format!("package.blood escalates forbidden capability `{cap}`"),
                file: Some("package.blood".to_string()),
                line: None,
            });
        }
    }
    for (line, sym) in &surface.forbidden_refs {
        failures.push(GateFailure {
            code: "E_FORBIDDEN_REF".to_string(),
            stage: "anti_cheat".to_string(),
            message: format!("forbidden symbol `{sym}` detected in port.blood (zero-unsafe / no-fallback rule)"),
            file: Some("port.blood".to_string()),
            line: Some(*line),
        });
    }

    // Rule C: Stub & silent-swallow detection
    for (line, marker) in &surface.stub_markers {
        failures.push(GateFailure {
            code: "E_STUB_DETECTED".to_string(),
            stage: "anti_cheat".to_string(),
            message: format!("stub/unimplemented marker `{marker}` detected in port.blood"),
            file: Some("port.blood".to_string()),
            line: Some(*line),
        });
    }
    let any_throws = cases.iter().any(|c| matches!(c.outcome, RecordedOutcome::Throw { .. }));
    if any_throws {
        for m in &surface.matches {
            if m.has_empty_wildcard {
                failures.push(GateFailure {
                    code: "E_SILENT_SWALLOW".to_string(),
                    stage: "anti_cheat".to_string(),
                    message: format!("match at line {} returns empty value in wildcard arm while legacy raises errors", m.line),
                    file: Some("port.blood".to_string()),
                    line: Some(m.line),
                });
            }
        }
    }

    // Rule A: Hardcoded lookup-table / fixture literal smuggling
    let mut fixture_strs: HashSet<String> = HashSet::new();
    for c in cases {
        let mut lits = Vec::new();
        for a in &c.args_before {
            a.collect_distinctive_literals(6, &mut lits);
        }
        if let RecordedOutcome::Return(ref r) = c.outcome {
            r.collect_distinctive_literals(6, &mut lits);
        }
        for s in lits {
            fixture_strs.insert(s);
        }
    }
    let mut matched_lits = HashSet::new();
    for (_, lit) in &surface.string_literals {
        if lit.len() >= 6 && fixture_strs.contains(lit) {
            matched_lits.insert(lit.clone());
        }
    }
    if matched_lits.len() >= 3 {
        failures.push(GateFailure {
            code: "E_HARDCODED_FIXTURE".to_string(),
            stage: "anti_cheat".to_string(),
            message: format!(
                "port.blood embeds {} literal strings matching recorded fixtures (possible lookup-table cheating)",
                matched_lits.len()
            ),
            file: Some("port.blood".to_string()),
            line: None,
        });
    }
    for m in &surface.matches {
        if m.has_literal_keys >= 3 && m.arm_count >= 3 && !cases.is_empty() && matched_lits.len() >= 2 {
            failures.push(GateFailure {
                code: "E_HARDCODED_FIXTURE".to_string(),
                stage: "anti_cheat".to_string(),
                message: format!(
                    "suspicious literal match lookup table ({} literal arms) at line {}",
                    m.has_literal_keys, m.line
                ),
                file: Some("port.blood".to_string()),
                line: Some(m.line),
            });
        }
    }

    // Rule D: Line-bloat guard
    let limit = unit.legacy_loc.saturating_mul(3).saturating_add(60);
    if unit.legacy_loc > 0 && surface.loc > limit {
        failures.push(GateFailure {
            code: "E_LINE_BLOAT".to_string(),
            stage: "anti_cheat".to_string(),
            message: format!(
                "port.blood has {} non-comment lines (limit {limit} = 3x legacy {} + 60)",
                surface.loc, unit.legacy_loc
            ),
            file: Some("port.blood".to_string()),
            line: None,
        });
    }

    failures
}

type ShimCallFn = unsafe extern "C" fn(
    fn_ptr: *const u8,
    fn_len: usize,
    args_ptr: *const u8,
    args_len: usize,
    out_ptr: *mut u8,
    out_cap: usize,
    out_len: *mut u32,
) -> i32;
type ShimCallReplayFn = unsafe extern "C" fn(
    fn_ptr: *const u8,
    fn_len: usize,
    args_ptr: *const u8,
    args_len: usize,
    eff_ptr: *const u8,
    eff_len: usize,
    out_ptr: *mut u8,
    out_cap: usize,
    out_len: *mut u32,
) -> i32;
type TrapCodeFn = unsafe extern "C" fn() -> i32;
type TrapMsgFn = unsafe extern "C" fn() -> *const std::ffi::c_char;
type ThreadEnterFn = unsafe extern "C" fn() -> i32;

fn compute_build_cache_key(
    pkg_dir: &Path,
    unit: &UnitConfig,
    release_build: bool,
    blood_version: &str,
) -> String {
    let mut parts = format!(
        "v={blood_version}|t={}|rel={release_build}|",
        unit.target.as_str()
    );
    for fname in ["package.blood", "ffi_shim.blood", "port.blood"] {
        let p = pkg_dir.join(fname);
        let h = sha256_file(&p).unwrap_or_default();
        parts.push_str(&format!("{fname}:{h}|"));
    }
    blood_anything_core::sha256_bytes(parts.as_bytes())
}

pub fn build_effect_seed_json(
    case: &RecordedCase,
    effects: &[blood_anything_core::EffectEvent],
) -> String {
    let start = case.effect_span.0 as usize;
    let end = (case.effect_span.1 as usize).min(effects.len());
    let mut clock_ns: u64 = 0;
    let mut fs_reads = Vec::new();
    if start < end {
        for ev in &effects[start..end] {
            match ev {
                blood_anything_core::EffectEvent::ClockNowNs { ns } if clock_ns == 0 => {
                    clock_ns = *ns;
                }
                blood_anything_core::EffectEvent::FsRead { path, ok: true, value } => {
                    let txt = value.strip_prefix("txt:").unwrap_or(value);
                    fs_reads.push(serde_json::json!({ "path": path, "value": txt }));
                }
                _ => {}
            }
        }
    }
    serde_json::json!({ "clock_ns": clock_ns, "fs_reads": fs_reads }).to_string()
}

pub struct NativeBridge {
    _lib: Library,
    call_fn: ShimCallFn,
    call_replay_fn: Option<ShimCallReplayFn>,
    trap_code_fn: TrapCodeFn,
    trap_msg_fn: TrapMsgFn,
}

impl NativeBridge {
    pub fn open(lib_path: &Path, unit_slug: &str) -> Result<Self, String> {
        let prefix = export_prefix(unit_slug);
        let call_sym = format!("{prefix}_call");
        let replay_sym = format!("{prefix}_call_replay");
        unsafe {
            let lib = Library::new(lib_path).map_err(|e| format!("dlopen failed: {e}"))?;
            let enter: Symbol<ThreadEnterFn> = lib
                .get(b"blood_thread_enter")
                .map_err(|e| format!("missing blood_thread_enter: {e}"))?;
            enter();
            let call_fn: ShimCallFn = *lib
                .get::<ShimCallFn>(call_sym.as_bytes())
                .map_err(|e| format!("missing {call_sym}: {e}"))?;
            let call_replay_fn = lib
                .get::<ShimCallReplayFn>(replay_sym.as_bytes())
                .ok()
                .map(|s| *s);
            let trap_code_fn: TrapCodeFn = *lib
                .get::<TrapCodeFn>(b"blood_last_trap_code")
                .map_err(|e| format!("missing blood_last_trap_code: {e}"))?;
            let trap_msg_fn: TrapMsgFn = *lib
                .get::<TrapMsgFn>(b"blood_last_trap_msg")
                .map_err(|e| format!("missing blood_last_trap_msg: {e}"))?;
            Ok(Self {
                _lib: lib,
                call_fn,
                call_replay_fn,
                trap_code_fn,
                trap_msg_fn,
            })
        }
    }

    pub fn call(&self, fn_name: &str, args: &[CanonicalValue]) -> Result<RecordedOutcome, String> {
        self.call_inner(fn_name, args, None)
    }

    pub fn call_replay(
        &self,
        fn_name: &str,
        args: &[CanonicalValue],
        effect_seed_json: &str,
    ) -> Result<RecordedOutcome, String> {
        if self.call_replay_fn.is_some() {
            self.call_inner(fn_name, args, Some(effect_seed_json))
        } else {
            self.call_inner(fn_name, args, None)
        }
    }

    fn call_inner(
        &self,
        fn_name: &str,
        args: &[CanonicalValue],
        effect_seed: Option<&str>,
    ) -> Result<RecordedOutcome, String> {
        unsafe {
            let fn_bytes = fn_name.as_bytes();
            let args_json = serde_json::to_string(
                &args.iter().map(CanonicalValue::to_json).collect::<Vec<_>>(),
            )
            .map_err(|e| e.to_string())?;
            let args_bytes = args_json.as_bytes();

            let mut cap = (args_bytes.len() * 2).max(256);
            let mut out = vec![0u8; cap];
            for _ in 0..5 {
                let mut actual: u32 = 0;
                let rc = match (effect_seed, self.call_replay_fn) {
                    (Some(eff), Some(rfn)) => {
                        let eb = eff.as_bytes();
                        rfn(
                            fn_bytes.as_ptr(),
                            fn_bytes.len(),
                            args_bytes.as_ptr(),
                            args_bytes.len(),
                            eb.as_ptr(),
                            eb.len(),
                            out.as_mut_ptr(),
                            cap,
                            &mut actual,
                        )
                    }
                    _ => (self.call_fn)(
                        fn_bytes.as_ptr(),
                        fn_bytes.len(),
                        args_bytes.as_ptr(),
                        args_bytes.len(),
                        out.as_mut_ptr(),
                        cap,
                        &mut actual,
                    ),
                };
                let trap = (self.trap_code_fn)();
                if trap != 0 {
                    let msg_ptr = (self.trap_msg_fn)();
                    let msg = if msg_ptr.is_null() {
                        format!("trap {trap}")
                    } else {
                        std::ffi::CStr::from_ptr(msg_ptr)
                            .to_string_lossy()
                            .to_string()
                    };
                    return Ok(RecordedOutcome::Throw {
                        error_type: "BloodRuntimeTrap".to_string(),
                        message: format!("trap {trap}: {msg}"),
                    });
                }
                if rc == 2 {
                    cap = (actual as usize + 64).max(cap * 2);
                    out.resize(cap, 0u8);
                    continue;
                }
                let payload = String::from_utf8_lossy(&out[..actual as usize]).to_string();
                if rc == 0 {
                    let val: serde_json::Value = serde_json::from_str(&payload).map_err(|e| {
                        format!("invalid JSON returned by Blood port `{payload}`: {e}")
                    })?;
                    return Ok(RecordedOutcome::Return(CanonicalValue::from_json(&val)));
                }
                if rc == 1 {
                    let err: serde_json::Value = serde_json::from_str(&payload).unwrap_or_else(|_| {
                        serde_json::json!({ "error_type": "PortError", "message": payload })
                    });
                    return Ok(RecordedOutcome::Throw {
                        error_type: err
                            .get("error_type")
                            .and_then(|v| v.as_str())
                            .unwrap_or("PortError")
                            .to_string(),
                        message: err
                            .get("message")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                    });
                }
                return Err(format!("ABI error rc={rc}"));
            }
            Err("resize loop exhausted".to_string())
        }
    }
}

pub fn invoke_native_single(
    lib_path: &Path,
    unit_slug: &str,
    fn_name: &str,
    args: &[CanonicalValue],
) -> Result<RecordedOutcome, String> {
    let bridge = NativeBridge::open(lib_path, unit_slug)?;
    bridge.call(fn_name, args)
}

fn replay_native_cases(
    lib_path: &Path,
    unit: &UnitConfig,
    cases: &[RecordedCase],
    effects: &[blood_anything_core::EffectEvent],
    float_tol: Option<f64>,
) -> Result<(usize, Vec<DiffMismatch>), String> {
    let bridge = NativeBridge::open(lib_path, &unit.slug)?;
    let mut matched = 0usize;
    let mut mismatches = Vec::new();

    for case in cases {
        let actual = if bridge.call_replay_fn.is_some() {
            let eff_json = build_effect_seed_json(case, effects);
            bridge.call_replay(&case.fn_name, &case.args_before, &eff_json)?
        } else {
            bridge.call(&case.fn_name, &case.args_before)?
        };
        if outcomes_match(&case.outcome, &actual, float_tol) {
            matched += 1;
        } else {
            mismatches.push(DiffMismatch {
                case_id: case.case_id.clone(),
                fn_name: case.fn_name.clone(),
                category: classify_mismatch(&case.outcome, &actual),
                expected: case.outcome.clone(),
                actual,
                detail: "behavioral mismatch on native C ABI replay".to_string(),
            });
        }
    }
    Ok((matched, mismatches))
}

fn replay_wasm_cases(
    wasm_path: &Path,
    unit: &UnitConfig,
    cases: &[RecordedCase],
    effects: &[blood_anything_core::EffectEvent],
    float_tol: Option<f64>,
) -> Result<(usize, Vec<DiffMismatch>), String> {
    let prefix = export_prefix(&unit.slug);
    let mut payload_cases = Vec::with_capacity(cases.len());
    for c in cases {
        let start = c.effect_span.0 as usize;
        let end = (c.effect_span.1 as usize).min(effects.len());
        let mut clock_ns: u64 = 0;
        let mut fs_reads = Vec::new();
        if start < end {
            for ev in &effects[start..end] {
                match ev {
                    blood_anything_core::EffectEvent::ClockNowNs { ns } if clock_ns == 0 => {
                        clock_ns = *ns;
                    }
                    blood_anything_core::EffectEvent::FsRead { path, ok: true, value } => {
                        let txt = value.strip_prefix("txt:").unwrap_or(value);
                        fs_reads.push(serde_json::json!({ "path": path, "value": txt }));
                    }
                    _ => {}
                }
            }
        }
        payload_cases.push(serde_json::json!({
            "case_id": c.case_id,
            "fn_name": c.fn_name,
            "args_before": c.args_before,
            "effect_seed": { "clock_ns": clock_ns, "fs_reads": fs_reads },
        }));
    }
    let cases_json = serde_json::to_string(&payload_cases).map_err(|e| e.to_string())?;
    let script = r#"
import fs from "node:fs";
const wasmPath = process.argv[2];
const prefix = process.argv[3];
const cases = JSON.parse(fs.readFileSync(0, "utf8"));
const bytes = fs.readFileSync(wasmPath);
const { instance } = await WebAssembly.instantiate(bytes, {});
const ex = instance.exports;
if (typeof ex.__wasm_call_ctors === "function") ex.__wasm_call_ctors();
const enc = new TextEncoder();
const dec = new TextDecoder("utf-8", { fatal: true });
const hasReplay = typeof ex[prefix + "_call_replay"] === "function";

function fromCanon(v) {
  if (v.t === "Null" || v.t === "Undefined") return null;
  if (v.t === "Bool" || v.t === "Int" || v.t === "Str") return v.v;
  if (v.t === "FloatBits") return Number(v.v.text);
  if (v.t === "List") return v.v.map(fromCanon);
  if (v.t === "Map") return Object.fromEntries(v.v.map(([k, val]) => [fromCanon(k), fromCanon(val)]));
  return null;
}

const results = [];
for (const c of cases) {
  const fnBytes = enc.encode(c.fn_name);
  const argsBytes = enc.encode(JSON.stringify(c.args_before.map(fromCanon)));
  const effBytes = enc.encode(JSON.stringify(c.effect_seed));
  const fnPtr = ex.blood_alloc(Math.max(1, fnBytes.length), 16) >>> 0;
  const argsPtr = ex.blood_alloc(Math.max(1, argsBytes.length), 16) >>> 0;
  const effPtr = ex.blood_alloc(Math.max(1, effBytes.length), 16) >>> 0;
  let outCap = Math.max(256, argsBytes.length * 2);
  let outPtr = ex.blood_alloc(outCap, 16) >>> 0;
  const lenPtr = ex.blood_alloc(4, 4) >>> 0;
  try {
    new Uint8Array(ex.memory.buffer).set(fnBytes, fnPtr);
    new Uint8Array(ex.memory.buffer).set(argsBytes, argsPtr);
    new Uint8Array(ex.memory.buffer).set(effBytes, effPtr);
    let outcome = null;
    for (let i = 0; i < 5; i++) {
      const rc = hasReplay
        ? ex[prefix + "_call_replay"](fnPtr, fnBytes.length, argsPtr, argsBytes.length, effPtr, effBytes.length, outPtr, outCap, lenPtr)
        : ex[prefix + "_call"](fnPtr, fnBytes.length, argsPtr, argsBytes.length, outPtr, outCap, lenPtr);
      const actualLen = new DataView(ex.memory.buffer).getUint32(lenPtr, true);
      if (rc === 2) {
        ex.blood_free(outPtr, outCap);
        outCap = Math.max(outCap * 2, actualLen + 64);
        outPtr = ex.blood_alloc(outCap, 16) >>> 0;
        continue;
      }
      const txt = dec.decode(new Uint8Array(ex.memory.buffer).subarray(outPtr, outPtr + actualLen));
      if (rc === 0) outcome = { status: "return", json: JSON.parse(txt) };
      else if (rc === 1) outcome = { status: "throw", json: JSON.parse(txt) };
      else outcome = { status: "throw", json: { error_type: "AbiError", message: "rc=" + rc } };
      break;
    }
    results.push({ case_id: c.case_id, outcome });
  } finally {
    ex.blood_free(fnPtr, Math.max(1, fnBytes.length));
    ex.blood_free(argsPtr, Math.max(1, argsBytes.length));
    ex.blood_free(effPtr, Math.max(1, effBytes.length));
    ex.blood_free(outPtr, outCap);
    ex.blood_free(lenPtr, 4);
  }
}
console.log(JSON.stringify(results));
"#;

    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let mjs = tmp.path().join("replay.mjs");
    fs::write(&mjs, script).map_err(|e| e.to_string())?;
    let mut child = Command::new("node")
        .arg(&mjs)
        .arg(wasm_path)
        .arg(&prefix)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to spawn node: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(cases_json.as_bytes())
            .map_err(|e| e.to_string())?;
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "wasm replay failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let parsed: Vec<serde_json::Value> =
        serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;

    let mut matched = 0usize;
    let mut mismatches = Vec::new();
    for (case, res) in cases.iter().zip(parsed.iter()) {
        let outcome = res.get("outcome").unwrap_or(&serde_json::Value::Null);
        let actual = if outcome.get("status").and_then(|v| v.as_str()) == Some("return") {
            let val = outcome.get("json").unwrap_or(&serde_json::Value::Null);
            RecordedOutcome::Return(CanonicalValue::from_json(val))
        } else {
            let err = outcome.get("json").unwrap_or(&serde_json::Value::Null);
            RecordedOutcome::Throw {
                error_type: err
                    .get("error_type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("PortError")
                    .to_string(),
                message: err
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
            }
        };
        if outcomes_match(&case.outcome, &actual, float_tol) {
            matched += 1;
        } else {
            mismatches.push(DiffMismatch {
                case_id: case.case_id.clone(),
                fn_name: case.fn_name.clone(),
                category: classify_mismatch(&case.outcome, &actual),
                expected: case.outcome.clone(),
                actual,
                detail: "behavioral mismatch on Wasm replay".to_string(),
            });
        }
    }
    Ok((matched, mismatches))
}

pub fn outcomes_match(
    expected: &RecordedOutcome,
    actual: &RecordedOutcome,
    float_tol: Option<f64>,
) -> bool {
    match (expected, actual) {
        (RecordedOutcome::Return(a), RecordedOutcome::Return(b)) => {
            a.eq_with_tolerance(b, float_tol)
        }
        (
            RecordedOutcome::Throw {
                error_type: ta,
                message: ma,
            },
            RecordedOutcome::Throw {
                error_type: tb,
                message: mb,
            },
        ) => ta == tb && ma == mb,
        _ => false,
    }
}

fn classify_mismatch(expected: &RecordedOutcome, actual: &RecordedOutcome) -> String {
    match (expected, actual) {
        (
            RecordedOutcome::Throw { error_type: ta, message: ma },
            RecordedOutcome::Throw { error_type: tb, message: mb },
        ) => {
            if tb == "BloodRuntimeTrap" {
                "runtime_trap".to_string()
            } else if ta == tb && ma != mb {
                "error_wording_only".to_string()
            } else {
                "error_type_mismatch".to_string()
            }
        }
        (RecordedOutcome::Return(_), RecordedOutcome::Throw { error_type, .. }) => {
            if error_type == "BloodRuntimeTrap" {
                "runtime_trap".to_string()
            } else {
                "unexpected_throw".to_string()
            }
        }
        (RecordedOutcome::Throw { .. }, RecordedOutcome::Return(_)) => "missing_throw".to_string(),
        (
            RecordedOutcome::Return(CanonicalValue::FloatBits { .. }),
            RecordedOutcome::Return(CanonicalValue::FloatBits { .. }),
        ) => "float_rounding".to_string(),
        (
            RecordedOutcome::Return(CanonicalValue::Map(_)),
            RecordedOutcome::Return(CanonicalValue::Map(_)),
        ) => "map_or_key_order".to_string(),
        _ => "value_mismatch".to_string(),
    }
}

fn extract_statechart_mermaid(stdout: &str) -> Option<String> {
    if let Some(pos) = stdout.find("stateDiagram-v2") {
        Some(stdout[pos..].lines().take(40).collect::<Vec<_>>().join("\n"))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use blood_anything_core::{CaseSource, SourceLang};

    fn sample_unit() -> UnitConfig {
        UnitConfig {
            unit_id: "demo.py::run".to_string(),
            slug: "demo_run".to_string(),
            lang: SourceLang::Python,
            source_file: "demo.py".to_string(),
            symbol: "run".to_string(),
            target: BridgeTarget::Native,
            functions: vec![],
            detected_effects: vec![],
            legacy_loc: 15,
            bridge_artifact: None,
            wrapper_file: None,
            is_stateful: false,
        }
    }

    fn sample_cases() -> Vec<RecordedCase> {
        vec![
            ("alpha_input_1", "alpha_output_1"),
            ("beta_input_22", "beta_output_22"),
            ("gamma_input_3", "gamma_output_3"),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (inp, out))| RecordedCase {
            case_id: format!("c{i}"),
            source: CaseSource::FromTests,
            fn_name: "run".to_string(),
            args_before: vec![CanonicalValue::Str(inp.to_string())],
            args_after: None,
            outcome: RecordedOutcome::Return(CanonicalValue::Str(out.to_string())),
            stdout: String::new(),
            stderr: String::new(),
            effect_span: (0, 0),
        })
        .collect()
    }

    #[test]
    fn anti_cheat_catches_hardcoded_lookup_table() {
        let port = r#"
pub fn dispatch(fn_name: str, args_json: str) -> str {
    match args_json {
        "alpha_input_1" => "alpha_output_1",
        "beta_input_22" => "beta_output_22",
        "gamma_input_3" => "gamma_output_3",
        _ => ""
    }
}
"#;
        let fails = run_anti_cheat_scan(&sample_unit(), port, "Package { name: \"ok\" }", &sample_cases());
        assert!(fails.iter().any(|f| f.code == "E_HARDCODED_FIXTURE"));
    }

    #[test]
    fn anti_cheat_catches_capability_escalation() {
        let fails = run_anti_cheat_scan(
            &sample_unit(),
            "pub fn dispatch(a: str, b: str) -> str { std.sys.Process.run(a) }",
            "Package { name: \"bad\" caps: [.Process] }",
            &sample_cases(),
        );
        assert!(fails.iter().any(|f| f.code == "E_FORBIDDEN_CAP"));
        assert!(fails.iter().any(|f| f.code == "E_FORBIDDEN_REF"));
    }

    #[test]
    fn anti_cheat_catches_stubs() {
        let fails = run_anti_cheat_scan(
            &sample_unit(),
            "pub fn dispatch(a: str, b: str) -> str { todo!() }",
            "Package { name: \"bad\" }",
            &sample_cases(),
        );
        assert!(fails.iter().any(|f| f.code == "E_STUB_DETECTED"));
    }
}
