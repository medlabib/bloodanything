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
    LockedUnit, ManifestLock, RecordedCase, RecordedOutcome, UnitConfig, blood_pkg_dir, load_cases,
    load_unit_config, read_to_string, sha256_file, unit_dir, write_atomic,
};
use blood_anything_syntax::parse_surface;
use blood_anything_toolchain::BloodToolchain;
use flate2::Compression;
use flate2::write::GzEncoder;
use libloading::Library;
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
    #[error("gate evidence error: {0}")]
    Evidence(String),
}

pub fn run_gate(
    project_root: &Path,
    unit_slug: &str,
    toolchain: &BloodToolchain,
    verify_model: bool,
    release_build: bool,
) -> Result<GateReport, GateError> {
    let mut lock = ManifestLock::load(project_root)?;
    // Revoke the previous receipt before checking anything. A failed or interrupted
    // verification must never leave an older approval available for lift.
    if let Some(entry) = lock.units.get_mut(unit_slug)
        && entry.gate_receipt.take().is_some()
    {
        lock.save(project_root)?;
    }
    let unit = load_unit_config(project_root, unit_slug)?;
    let pkg_dir = blood_pkg_dir(project_root, unit_slug);
    let mut failures = validate_locked_inputs(project_root, unit_slug, &unit, &lock);
    let mut mismatches = Vec::new();
    let mut checks = BTreeMap::new();
    let mut say = Vec::new();
    let locked = lock.units.get(unit_slug).cloned();
    let stage1_ok = failures.is_empty();
    checks.insert("lockfile_integrity".to_string(), stage1_ok);
    if !stage1_ok {
        return Ok(GateReport {
            unit_slug: unit_slug.to_string(),
            passed: false,
            cases_matched: 0,
            cases_total: locked.as_ref().map_or(0, |l| l.case_count),
            test_count: 0,
            verify_status: None,
            verify_statechart: None,
            wasm_raw_bytes: None,
            wasm_gzip_bytes: None,
            failures,
            mismatches,
            checks,
            say: vec!["Lockfile integrity failed; compiler and replay were not run.".to_string()],
        });
    }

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
        let cache_hit = cached_artifact.as_ref().is_some_and(|p| {
            let stamp = cache_artifact_stamp(&build_key, p);
            stamp.is_some() && fs::read_to_string(&cache_stamp).ok() == stamp
        });

        let build_res = if cache_hit {
            Ok(cached_artifact.unwrap())
        } else {
            let res = compile_bridge(project_root, unit_slug, toolchain, release_build);
            if let Ok(ref artifact) = res
                && let Some(stamp) = cache_artifact_stamp(&build_key, artifact)
            {
                let _ = write_atomic(&cache_stamp, stamp.as_bytes());
            }
            res
        };

        match build_res {
            Ok(artifact) => {
                if cached_artifact_path_differs(project_root, &unit, &artifact) {
                    failures.push(lock_failure("E_ARTIFACT_PATH", &artifact,
                        "built artifact does not match unit.json; re-run bridge for this platform"));
                }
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
        let evidence_sha256 = receipt_fingerprint(project_root, unit_slug, &unit, entry)
            .map_err(GateError::Evidence)?;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        entry.gate_receipt = Some(GateReceipt {
            passed: true,
            evidence_sha256: Some(evidence_sha256),
            blood_version: toolchain.version.clone(),
            port_blood_sha256: sha256_file(&port_path)?,
            source_sha256: sha256_file(&project_root.join(&unit.source_file))?,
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

/// Read-only evidence check: no Blood compiler, subprocess or source modification.
#[derive(Debug, serde::Serialize)]
pub struct AuditReport {
    pub unit_slug: String,
    pub integrity_ok: bool,
    pub receipt_current: bool,
    pub receipt_status: String,
    pub failures: Vec<GateFailure>,
}

pub fn audit_unit(project_root: &Path, unit_slug: &str) -> Result<AuditReport, GateError> {
    let unit = load_unit_config(project_root, unit_slug)?;
    let lock = ManifestLock::load(project_root)?;
    let failures = validate_locked_inputs(project_root, unit_slug, &unit, &lock);
    let integrity_ok = failures.is_empty();
    let receipt = if integrity_ok {
        check_receipt(project_root, unit_slug, &unit, &lock)
    } else {
        Err("locked evidence is incomplete or changed".to_string())
    };
    Ok(AuditReport {
        unit_slug: unit_slug.to_string(),
        integrity_ok,
        receipt_current: receipt.is_ok(),
        receipt_status: receipt.err().unwrap_or_else(|| "current".to_string()),
        failures,
    })
}

fn lock_failure(code: &str, path: &Path, message: &str) -> GateFailure {
    GateFailure {
        code: code.to_string(),
        stage: "lockfile".to_string(),
        message: format!("{}: {message}", path.display()),
        file: Some(path.display().to_string()),
        line: None,
    }
}

fn check_locked_file(
    failures: &mut Vec<GateFailure>, path: &Path, expected: Option<&str>, code: &str,
) {
    match expected.filter(|s| !s.is_empty()) {
        None => failures.push(lock_failure(code, path, "missing SHA-256 lock; record and bridge again")),
        Some(expected) => match sha256_file(path) {
            Ok(actual) if actual == expected => {}
            Ok(_) => failures.push(lock_failure(code, path, "SHA-256 mismatch against manifest.lock")),
            Err(_) => failures.push(lock_failure(code, path, "locked file is missing or unreadable")),
        },
    }
}

/// Fail closed if any mandatory lock or its file is missing, even for empty effect traces.
/// Automatic compiled oracles are part of the evidence, not an unbound
/// executable that can be swapped after the differential replay.
fn native_oracle_fingerprint(root:&Path,unit:&UnitConfig,entry:&LockedUnit)->Result<Option<String>,String> {
    let state=unit_dir(root,&unit.slug);
    let marker=state.join("autoport.json");
    let manifest=state.join("autoport-oracle.json");
    let guarded=|p:&Path|blood_anything_core::guard_project_path(root,p).map_err(|e|e.to_string());
    guarded(&marker)?;
    guarded(&manifest)?;
    let native_marker=if marker.is_file() {
        if fs::metadata(&marker).map_err(|e|e.to_string())?.len()>16_384 {return Err("automatic marker exceeds size budget".into());}
        let v:serde_json::Value=serde_json::from_slice(&fs::read(&marker).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;
        matches!(v["profile"].as_str(),Some("go-int32-v1"|"c-int32-v1"|"cpp-int32-v1"|"rust-int32-v1"|"csharp-int32-v1"))
    } else {false};
    let port=blood_pkg_dir(root,&unit.slug).join("port.blood");
    guarded(&port)?;
    let native_header={
        use std::io::Read;
        let mut header=[0u8;128];
        fs::File::open(&port).and_then(|mut f|f.read(&mut header)).is_ok_and(|n| {
            ["Go","C","C++","Rust","C#"].iter().any(|label|
                header[..n].starts_with(format!("// Deterministically lowered from {label} source;").as_bytes()))
        })
    };
    if !native_marker && !native_header && !manifest.exists() {return Ok(None);}
    if !native_marker || !manifest.is_file() {return Err("missing automatic native oracle marker or manifest".into());}
    if fs::metadata(&manifest).map_err(|e|e.to_string())?.len()>1_048_576 {return Err("oracle manifest exceeds size budget".into());}
    let v:serde_json::Value=serde_json::from_slice(&fs::read(&manifest).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?;
    if v["schema_version"].as_u64()!=Some(1) || v["unit_id"].as_str()!=Some(unit.unit_id.as_str())
        || v["source_sha256"].as_str()!=Some(entry.source_sha256.as_str())
        || Some(v["oracle_cmd"].clone())!=unit.oracle_cmd.as_ref().map(|cmd|serde_json::json!(cmd)) {
        return Err("automatic native oracle identity mismatch".into());
    }
    let files=v["files"].as_object().ok_or("missing native oracle file inventory")?;
    let bound_driver=unit.oracle_cmd.as_ref().is_some_and(|cmd|cmd.iter().any(|arg|
        arg.strip_prefix("./").is_some_and(|name|files.contains_key(name))));
    if !bound_driver {return Err("native oracle command is not bound to an artifact".into());}
    if files.is_empty() || files.len()>200 {return Err("invalid native oracle file inventory size".into());}
    let base=state.join("oracle");
    let mut source_present=false;
    let mut actual_files=0usize;
    let mut entry_count=0usize;
    let mut total_bytes=0u64;
    let mut directories=vec![base.clone()];
    while let Some(dir)=directories.pop() {
        guarded(&dir)?;
        for item in fs::read_dir(&dir).map_err(|e|e.to_string())? {
            let item=item.map_err(|e|e.to_string())?;
            entry_count+=1;
            if entry_count>500 {return Err("native oracle inventory exceeds entry budget".into());}
            let path=item.path();
            let meta=fs::symlink_metadata(&path).map_err(|e|e.to_string())?;
            if meta.file_type().is_symlink() {return Err("unexpected native oracle symlink".into());}
            if meta.is_dir() {directories.push(path);continue;}
            actual_files+=1;
            total_bytes=total_bytes.saturating_add(meta.len());
            if !meta.is_file() || meta.len()>134_217_728 || total_bytes>536_870_912 {
                return Err("native oracle artifact exceeds size budget".into());
            }
            let relative=path.strip_prefix(root).map_err(|e|e.to_string())?.to_string_lossy().replace('\\',"/");
            let digest=files.get(&relative).and_then(|v|v.as_str()).ok_or("undeclared native oracle artifact")?;
            if sha256_file(&path).map_err(|e|e.to_string())?!=digest {return Err(format!("native oracle artifact changed: {relative}"));}
            source_present|=digest==entry.source_sha256;
        }
    }
    if actual_files!=files.len() {return Err("native oracle inventory does not match disk".into());}
    if !source_present {return Err("native oracle source snapshot missing".into());}
    Ok(Some(sha256_file(&manifest).map_err(|e|e.to_string())?))
}

pub fn validate_locked_inputs(
    project_root: &Path, unit_slug: &str, unit: &UnitConfig, lock: &ManifestLock,
) -> Vec<GateFailure> {
    let mut failures = Vec::new();
    let manifest = blood_anything_core::manifest_lock_path(project_root);
    if lock.schema_version != blood_anything_core::SCHEMA_VERSION {
        failures.push(lock_failure("E_LOCK_SCHEMA", &manifest, "unsupported manifest schema"));
    }
    let Some(entry) = lock.units.get(unit_slug) else {
        failures.push(lock_failure("E_LOCK_MISSING", &manifest, "unit has no locked evidence; run record and bridge"));
        return failures;
    };
    let state = unit_dir(project_root, unit_slug);
    let pkg = blood_pkg_dir(project_root, unit_slug);
    for path in [
        state.join("unit.json"), state.join("cases.jsonl"), state.join("effects.jsonl"),
        pkg.join("package.blood"), pkg.join("ffi_shim.blood"), pkg.join("port_tests.blood"),
        pkg.join("port_spec_tests.blood"), pkg.join("port.blood"), project_root.join("blood/workspace.blood"),
        project_root.join(&unit.source_file),
    ] {
        if let Err(e)=blood_anything_core::guard_project_path(project_root,&path) {
            failures.push(lock_failure("E_LINKED_PATH",&path,&e.to_string()));
        }
    }
    if !failures.is_empty() {return failures;}
    if let Err(e)=native_oracle_fingerprint(project_root,unit,entry) {
        failures.push(lock_failure("E_ORACLE_TAMPERED",&state.join("autoport-oracle.json"),&e));
    }
    if unit.slug != unit_slug {
        failures.push(lock_failure("E_UNIT_MISMATCH", &state.join("unit.json"), "unit slug does not match requested unit"));
    }
    check_locked_file(&mut failures, &project_root.join(&unit.source_file),
        Some(&entry.source_sha256), "E_SOURCE_DRIFT");
    for (name, digest) in [("cases.jsonl", &entry.cases_sha256), ("effects.jsonl", &entry.effects_sha256)] {
        check_locked_file(&mut failures, &state.join(name), Some(digest), "E_FIXTURE_TAMPERED");
    }
    for (name, digest) in [
        ("package.blood", entry.package_blood_sha256.as_deref()),
        ("ffi_shim.blood", entry.ffi_shim_sha256.as_deref()),
        ("port_tests.blood", entry.port_tests_sha256.as_deref()),
    ] {
        check_locked_file(&mut failures, &pkg.join(name), digest, "E_HARNESS_TAMPERED");
    }
    let spec = pkg.join("port_spec_tests.blood");
    if spec.exists() || entry.port_spec_tests_sha256.is_some() {
        check_locked_file(&mut failures, &spec, entry.port_spec_tests_sha256.as_deref(), "E_HARNESS_TAMPERED");
    }
    match load_cases(project_root, unit_slug) {
        Ok(cases) if !cases.is_empty() && cases.len() == entry.case_count => {
            match blood_anything_core::load_effects(project_root, unit_slug) {
                Ok(effects) if cases.iter().all(|c| c.effect_span.0 <= c.effect_span.1
                    && c.effect_span.1 <= effects.len() as u64) => {}
                _ => failures.push(lock_failure("E_FIXTURE_INVALID", &state.join("effects.jsonl"), "invalid effect trace or case effect span")),
            }
        }
        _ => failures.push(lock_failure("E_CASE_COUNT", &state.join("cases.jsonl"), "expected a non-empty set matching the locked case count")),
    }
    failures
}

fn cached_artifact_path_differs(root: &Path, unit: &UnitConfig, actual: &Path) -> bool {
    unit.bridge_artifact.as_ref().is_none_or(|rel| root.join(rel) != actual)
}

fn cache_artifact_stamp(build_key: &str, artifact: &Path) -> Option<String> {
    Some(format!("{build_key}:{}", sha256_file(artifact).ok()?))
}

fn receipt_fingerprint(
    root: &Path, slug: &str, unit: &UnitConfig, entry: &LockedUnit,
) -> Result<String, String> {
    let mut evidence = entry.clone();
    evidence.gate_receipt = None;
    let mut hashes = [
        unit_dir(root, slug).join("unit.json"),
        blood_pkg_dir(root, slug).join("port.blood"),
        root.join(unit.wrapper_file.as_ref().ok_or("missing wrapper; run bridge")?),
        root.join(unit.bridge_artifact.as_ref().ok_or("missing artifact; run bridge")?),
    ].iter().map(|p| sha256_file(p).map_err(|e| e.to_string()))
        .collect::<Result<Vec<_>, _>>()?;
    if let Some(hash)=native_oracle_fingerprint(root,unit,entry)? {hashes.push(hash);}
    let bytes = serde_json::to_vec(&(evidence, hashes)).map_err(|e| e.to_string())?;
    Ok(blood_anything_core::sha256_bytes(&bytes))
}

/// Shared by read-only audit and lift; a legacy receipt is not sufficient.
pub fn check_receipt(
    root: &Path, slug: &str, unit: &UnitConfig, lock: &ManifestLock,
) -> Result<(), String> {
    let failures = validate_locked_inputs(root, slug, unit, lock);
    if let Some(f) = failures.first() {
        return Err(f.message.clone());
    }
    let entry = lock.units.get(slug).ok_or("missing lock entry")?;
    let receipt = entry.gate_receipt.as_ref().ok_or("no passing receipt; run gate")?;
    if !receipt.passed || receipt.cases_total != entry.case_count
        || receipt.cases_matched != entry.case_count || receipt.test_count < entry.min_test_count
        || receipt.fallback_rate != 0.0 || receipt.shadow_mismatches != 0
    {
        return Err("receipt does not establish complete passing replay; run gate".to_string());
    }
    let expected = receipt.evidence_sha256.as_deref().ok_or("legacy receipt; run gate to bind current evidence")?;
    if receipt_fingerprint(root, slug, unit, entry)? != expected {
        return Err("gate evidence changed; re-run gate before lift".to_string());
    }
    Ok(())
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
type ThreadLeaveFn = unsafe extern "C" fn();
const MAX_ABI_BYTES:usize=64*1024*1024;

fn next_abi_capacity(cap:usize,actual:usize)->Result<usize,String> {
    let next=actual.saturating_add(64).max(cap.saturating_mul(2)).min(MAX_ABI_BYTES);
    if actual>MAX_ABI_BYTES || next<=cap {return Err("Blood ABI output exceeds size budget".into());}
    Ok(next)
}
fn checked_abi_payload(out:&[u8],actual:usize)->Result<&str,String> {
    let bytes=out.get(..actual).ok_or("Blood ABI reported output beyond buffer")?;
    std::str::from_utf8(bytes).map_err(|_|"Blood ABI returned invalid UTF-8".into())
}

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
    leave_fn: ThreadLeaveFn,
    // Registration is OS-thread-local: do not move a live bridge between threads.
    _thread_bound: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl NativeBridge {
    pub fn open(lib_path: &Path, unit_slug: &str) -> Result<Self, String> {
        let prefix = export_prefix(unit_slug);
        let call_sym = format!("{prefix}_call");
        let replay_sym = format!("{prefix}_call_replay");
        unsafe {
            let lib = Library::new(lib_path).map_err(|e| format!("dlopen failed: {e}"))?;
            let enter: ThreadEnterFn = *lib.get::<ThreadEnterFn>(b"blood_thread_enter")
                .map_err(|e| format!("missing blood_thread_enter: {e}"))?;
            let leave_fn: ThreadLeaveFn = *lib.get::<ThreadLeaveFn>(b"blood_thread_leave")
                .map_err(|e| format!("missing blood_thread_leave: {e}"))?;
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
            let rc=enter();
            if rc!=0 {return Err(format!("blood thread registration failed: {rc}"));}
            Ok(Self {
                _lib: lib,
                call_fn,
                call_replay_fn,
                trap_code_fn,
                trap_msg_fn,
                leave_fn,
                _thread_bound:std::marker::PhantomData,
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

            if args_bytes.len()>MAX_ABI_BYTES/2 || fn_bytes.len()>MAX_ABI_BYTES
                || effect_seed.is_some_and(|s|s.len()>MAX_ABI_BYTES) {
                return Err("Blood ABI input exceeds size budget".into());
            }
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
                    cap=next_abi_capacity(cap,actual as usize)?;
                    out.resize(cap, 0u8);
                    continue;
                }
                let payload=checked_abi_payload(&out,actual as usize)?.to_string();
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

impl Drop for NativeBridge {
    fn drop(&mut self) { unsafe { (self.leave_fn)(); } }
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
function allocChecked(size, align) {
  if (size > 64 * 1024 * 1024) throw new Error("Wasm allocation exceeds size budget");
  const ptr = ex.blood_alloc(size, align) >>> 0;
  if (!ptr || ptr + size > ex.memory.buffer.byteLength) throw new Error("Wasm allocation failed");
  return ptr;
}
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
  if (argsBytes.length > 32 * 1024 * 1024 || fnBytes.length > 64 * 1024 * 1024 || effBytes.length > 64 * 1024 * 1024)
    throw new Error("Wasm input exceeds size budget");
  const fnPtr = allocChecked(Math.max(1, fnBytes.length), 16);
  const argsPtr = allocChecked(Math.max(1, argsBytes.length), 16);
  const effPtr = allocChecked(Math.max(1, effBytes.length), 16);
  let outCap = Math.max(256, argsBytes.length * 2);
  let outPtr = allocChecked(outCap, 16);
  const lenPtr = allocChecked(4, 4);
  try {
    new Uint8Array(ex.memory.buffer).set(fnBytes, fnPtr);
    new Uint8Array(ex.memory.buffer).set(argsBytes, argsPtr);
    new Uint8Array(ex.memory.buffer).set(effBytes, effPtr);
    let outcome = null;
    for (let i = 0; i < 5; i++) {
      new DataView(ex.memory.buffer).setUint32(lenPtr, 0, true);
      const rc = hasReplay
        ? ex[prefix + "_call_replay"](fnPtr, fnBytes.length, argsPtr, argsBytes.length, effPtr, effBytes.length, outPtr, outCap, lenPtr)
        : ex[prefix + "_call"](fnPtr, fnBytes.length, argsPtr, argsBytes.length, outPtr, outCap, lenPtr);
      const actualLen = new DataView(ex.memory.buffer).getUint32(lenPtr, true);
      if (rc === 2) {
        const cap = Math.min(64 * 1024 * 1024, Math.max(outCap * 2, actualLen + 64));
        if (actualLen > 64 * 1024 * 1024 || cap <= outCap) throw new Error("Wasm output exceeds size budget");
        const ptr = allocChecked(cap, 16);
        if (!ptr || ptr + cap > ex.memory.buffer.byteLength) throw new Error("Wasm output allocation failed");
        ex.blood_free(outPtr, outCap);
        outCap = cap;
        outPtr = ptr;
        continue;
      }
      if (actualLen > outCap || outPtr + actualLen > ex.memory.buffer.byteLength) throw new Error("Wasm output exceeds buffer");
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
            oracle_cmd: None,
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

    fn locked_fixture() -> (tempfile::TempDir, UnitConfig, ManifestLock) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut unit = sample_unit();
        unit.wrapper_file = Some("blood/demo_run/wrapper.py".into());
        unit.bridge_artifact = Some("blood/demo_run/example.so".into());
        let pkg = blood_pkg_dir(root, &unit.slug);
        for path in [
            root.join(&unit.source_file),
            pkg.join("package.blood"),
            pkg.join("ffi_shim.blood"),
            pkg.join("port_tests.blood"),
            pkg.join("port.blood"),
            root.join(unit.wrapper_file.as_ref().unwrap()),
            root.join(unit.bridge_artifact.as_ref().unwrap()),
        ] {
            write_atomic(&path, b"test fixture").unwrap();
        }
        blood_anything_core::save_unit_config(root, &unit).unwrap();
        let cases = sample_cases();
        let cases_sha256 = blood_anything_core::save_cases(root, &unit.slug, &cases).unwrap();
        let effects_sha256 = blood_anything_core::save_effects(root, &unit.slug, &[]).unwrap();
        let mut entry = LockedUnit {
            source_sha256: sha256_file(&root.join(&unit.source_file)).unwrap(),
            cases_sha256,
            case_count: cases.len(),
            effects_sha256,
            package_blood_sha256: Some(sha256_file(&pkg.join("package.blood")).unwrap()),
            ffi_shim_sha256: Some(sha256_file(&pkg.join("ffi_shim.blood")).unwrap()),
            port_tests_sha256: Some(sha256_file(&pkg.join("port_tests.blood")).unwrap()),
            port_spec_tests_sha256: None,
            float_tolerance: None,
            min_test_count: cases.len(),
            gate_receipt: None,
        };
        entry.gate_receipt = Some(GateReceipt {
            passed: true,
            evidence_sha256: Some(receipt_fingerprint(root, &unit.slug, &unit, &entry).unwrap()),
            blood_version: "0.0.26".into(),
            port_blood_sha256: sha256_file(&pkg.join("port.blood")).unwrap(),
            source_sha256: entry.source_sha256.clone(),
            cases_matched: cases.len(),
            cases_total: cases.len(),
            test_count: cases.len(),
            verify_status: None,
            verify_statechart: None,
            shadow_mismatches: 0,
            fallback_rate: 0.0,
            timestamp_unix: 0,
            say: vec![],
        });
        let mut lock = ManifestLock::default();
        lock.units.insert(unit.slug.clone(), entry);
        lock.save(root).unwrap();
        (temp, unit, lock)
    }

    #[test]
    fn audit_accepts_intact_evidence_but_rejects_old_or_changed_receipt() {
        let (temp, unit, mut lock) = locked_fixture();
        let root = temp.path();
        let report = audit_unit(root, &unit.slug).unwrap();
        assert!(report.integrity_ok && report.receipt_current);
        let wrapper = root.join(unit.wrapper_file.as_ref().unwrap());
        write_atomic(&wrapper, b"modified wrapper").unwrap();
        let report = audit_unit(root, &unit.slug).unwrap();
        assert!(report.integrity_ok && !report.receipt_current);
        write_atomic(&wrapper, b"test fixture").unwrap();
        let artifact = root.join(unit.bridge_artifact.as_ref().unwrap());
        write_atomic(&artifact, b"changed artifact").unwrap();
        assert!(!audit_unit(root, &unit.slug).unwrap().receipt_current);
        write_atomic(&artifact, b"test fixture").unwrap();
        lock.units.get_mut(&unit.slug).unwrap().gate_receipt.as_mut().unwrap().evidence_sha256 = None;
        lock.save(root).unwrap();
        assert!(!audit_unit(root, &unit.slug).unwrap().receipt_current);
    }

    #[test]
    fn missing_locked_files_and_unrecorded_units_fail_closed() {
        for path in ["demo.py", ".blood-anything/units/demo_run/cases.jsonl",
            ".blood-anything/units/demo_run/effects.jsonl", "blood/demo_run/ffi_shim.blood"] {
            let (temp, unit, _) = locked_fixture();
            fs::remove_file(temp.path().join(path)).unwrap();
            let report = audit_unit(temp.path(), &unit.slug).unwrap();
            assert!(!report.integrity_ok && !report.receipt_current, "{path}");
        }
        let (temp, unit, _) = locked_fixture();
        ManifestLock::default().save(temp.path()).unwrap();
        let report = audit_unit(temp.path(), &unit.slug).unwrap();
        assert!(report.failures.iter().any(|f| f.code == "E_LOCK_MISSING"));
    }

    #[test]
    fn empty_or_miscounted_fixtures_cannot_pass_integrity() {
        let (temp, unit, mut lock) = locked_fixture();
        let entry = lock.units.get_mut(&unit.slug).unwrap();
        entry.cases_sha256 = blood_anything_core::save_cases(temp.path(), &unit.slug, &[]).unwrap();
        entry.case_count = 0;
        lock.save(temp.path()).unwrap();
        let report = audit_unit(temp.path(), &unit.slug).unwrap();
        assert!(report.failures.iter().any(|f| f.code == "E_CASE_COUNT"));
    }

    #[test]
    fn failed_gate_revokes_receipt_before_compiler_runs() {
        let (temp, unit, _) = locked_fixture();
        let root = temp.path();
        fs::remove_file(root.join(&unit.source_file)).unwrap();
        let toolchain = BloodToolchain {
            blood_bin: root.join("nonexistent"),
            version: "0.0.26".into(),
            raw_version: "0.0.26".into(),
        };
        let report = run_gate(root, &unit.slug, &toolchain, false, false).unwrap();
        assert!(!report.passed);
        assert!(report.failures.iter().any(|f| f.code == "E_SOURCE_DRIFT"));
        assert!(ManifestLock::load(root).unwrap().units[&unit.slug].gate_receipt.is_none());
    }

    #[test]
    fn cache_stamp_changes_when_binary_changes() {
        let (temp, unit, _) = locked_fixture();
        let artifact = temp.path().join(unit.bridge_artifact.unwrap());
        let initial = cache_artifact_stamp("key", &artifact).unwrap();
        write_atomic(&artifact, b"changed artifact").unwrap();
        assert_ne!(cache_artifact_stamp("key", &artifact).unwrap(), initial);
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


#[cfg(test)]
mod abi_safety_tests {
    use super::*;
    #[test]
    fn native_output_bounds_are_fail_closed() {
        assert_eq!(checked_abi_payload(b"123",3).unwrap(),"123");
        assert!(checked_abi_payload(b"123",4).is_err());
        assert!(checked_abi_payload(&[0xff],1).is_err());
        assert_eq!(next_abi_capacity(256,512).unwrap(),576);
        assert_eq!(next_abi_capacity(MAX_ABI_BYTES/2,MAX_ABI_BYTES).unwrap(),MAX_ABI_BYTES);
        assert!(next_abi_capacity(MAX_ABI_BYTES,MAX_ABI_BYTES).is_err());
        assert!(next_abi_capacity(256,usize::MAX).is_err());
    }
}
