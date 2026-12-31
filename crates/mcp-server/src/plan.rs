//! Read-only migration planning. Never execute a legacy project or its compiler here.
use blood_anything_core::{AnalysisReport, ManifestLock, SourceLang, Suitability, UnitConfig, ANALYSIS_FILE,
    blood_pkg_dir, load_unit_config, sha256_file, state_dir, unit_dir, units_dir};
use blood_anything_gate::audit_unit;
use serde_json::{Value,json};
use std::{collections::{BTreeMap,BTreeSet}, fs, path::Path};

pub fn plan_project(root: &Path, limit: usize) -> Result<Value,String> {
    if !root.is_dir() { return Err("project root must be an existing directory".into()); }
    let analysis_path=state_dir(root).join(ANALYSIS_FILE);
    let analysis: Option<AnalysisReport> = if analysis_path.exists() {
        Some(serde_json::from_slice(&fs::read(analysis_path).map_err(|e|e.to_string())?).map_err(|e|e.to_string())?)
    } else {None};
    let lock=ManifestLock::load(root).map_err(|e|e.to_string())?;
    let mut ordered=Vec::new();
    let mut seen=BTreeSet::new();
    if let Some(ref a)=analysis { for u in &a.units { if seen.insert(u.slug.clone()) {ordered.push(u.slug.clone());} } }
    for slug in lock.units.keys() { if seen.insert(slug.clone()) {ordered.push(slug.clone());} }
    if let Ok(entries)=fs::read_dir(units_dir(root)) {
        let mut names:Vec<_>=entries.flatten().filter(|e|e.file_type().is_ok_and(|t|t.is_dir()))
            .filter_map(|e|e.file_name().into_string().ok()).collect();
        names.sort();
        for slug in names {if seen.insert(slug.clone()) {ordered.push(slug);}}
    }
    // A grouped autoport stores one exact-file rollback backup at its anchor.
    let mut rollback_anchors = BTreeMap::new();
    for anchor in &ordered {
        let path = unit_dir(root,anchor).join("lift-backup.json");
        if !path.is_file() { continue; }
        rollback_anchors.insert(anchor.clone(),anchor.clone());
        if let Ok(bytes) = fs::read(path) {
            if let Ok(backup) = serde_json::from_slice::<Value>(&bytes) {
                if let Some(members) = backup["unit_slugs"].as_array() {
                    for slug in members.iter().filter_map(Value::as_str) {
                        if seen.contains(slug) { rollback_anchors.insert(slug.to_owned(),anchor.clone()); }
                    }
                }
            }
        }
    }
    let mut counts:BTreeMap<String,usize>=BTreeMap::new();
    let mut rows=Vec::new();
    for slug in ordered {
        let candidate=analysis.as_ref().and_then(|a|a.units.iter().find(|u|u.slug==slug));
        let cfg=load_unit_config(root,&slug).ok();
        let entry=lock.units.get(&slug);
        let audit=cfg.as_ref().and_then(|_|audit_unit(root,&slug).ok());
        let receipt_current=audit.as_ref().is_some_and(|a|a.receipt_current);
        let cases=entry.map_or(0,|l|l.case_count);
        let source_current=cfg.as_ref().zip(entry).is_some_and(|(u,l)|sha256_file(&root.join(&u.source_file)).is_ok_and(|h|h==l.source_sha256));
        let bridged=cfg.as_ref().is_some_and(|u|u.wrapper_file.as_ref().is_some_and(|p|root.join(p).is_file()))
            && blood_pkg_dir(root,&slug).join("port.blood").is_file();
        let evidence=entry.and_then(|e|e.gate_receipt.as_ref()).and_then(|r|r.evidence_sha256.as_deref());
        let read_report=|name:&str| fs::read(unit_dir(root,&slug).join(name)).ok().and_then(|b|serde_json::from_slice::<Value>(&b).ok());
        let fuzz=read_report("fuzz.json");
        let bench=read_report("bench.json");
        let autoport_marker=unit_dir(root,&slug).join("autoport.json");
        let autoport=autoport_marker.exists() || fs::read_to_string(blood_pkg_dir(root,&slug).join("port.blood"))
            .is_ok_and(|s|s.starts_with("// Deterministically lowered from Python source;") || s.starts_with("// Deterministically lowered from TypeScript source;") || s.starts_with("// Deterministically lowered from JavaScript source;") || ["Go","C","C++","Rust","C#"].iter().any(|label|s.starts_with(&format!("// Deterministically lowered from {label} source;"))));
        let auto_preview_candidate=candidate.is_some_and(|u|matches!(u.lang, SourceLang::Python | SourceLang::TypeScript | SourceLang::JavaScript)
            && u.detected_effects.is_empty() && u.functions.len()==1
            && u.functions.iter().all(|f| !f.is_async && !f.is_method && !f.can_throw
                && (1..=6).contains(&f.params.len())
                && f.params.iter().all(|p|p.blood_type == match u.lang { SourceLang::Python => "i64", SourceLang::TypeScript => "f64", _ => "std.json.Value" })
                && (f.return_blood_type == "bool" || f.return_blood_type == match u.lang { SourceLang::Python => "i64", SourceLang::TypeScript => "f64", _ => "std.json.Value" })));
        let current_report=|r:&Value| receipt_current && evidence.is_some() && r["receipt_evidence_sha256"].as_str()==evidence;
        let fuzz_current=fuzz.as_ref().is_some_and(|r|current_report(r) && r["divergences_found"].as_u64()==Some(0) && r["iterations"].as_u64().is_some_and(|n|n>0));
        let bench_current=bench.as_ref().is_some_and(|r|current_report(r));
        let (status,next,reason)=if rollback_anchors.contains_key(&slug) {
            ("lifted_or_recovery","rollback","review backup and source; for a file transaction roll back the reported anchor")
        } else if cfg.is_none() {
            if candidate.is_some_and(|u|matches!(u.suitability,Suitability::Blocked|Suitability::Keep)) {
                ("review","manual_review","candidate is blocked or recommended to stay legacy")
            } else if auto_preview_candidate {("candidate","auto_port","signature-shaped candidate; preview the deterministic frontend to confirm supported syntax and range proof")}
            else if candidate.is_some() {("candidate","register","register an analyzed unit")}
            else {("invalid","manual_review","unit config is missing or invalid")}
        } else if cases==0 || !source_current {
            ("needs_record","record","record non-empty legacy behavior against current source")
        } else if !bridged || entry.is_some_and(|l|l.ffi_shim_sha256.is_none() || l.port_tests_sha256.is_none()) {
            ("recorded","bridge","generate locked harness and implement the port")
        } else if !audit.as_ref().is_some_and(|a|a.integrity_ok) {
            ("invalid_evidence","audit","review exact integrity failures; repair deliberately")
        } else if !receipt_current {
            ("needs_gate","gate","verify the current port and compiled artifact")
        } else if !fuzz_current {
            ("verified","fuzz","current receipt; collect differential fuzz evidence")
        } else if autoport && cfg.as_ref().is_some_and(|u|u.oracle_cmd.is_some()) {
            ("autoport_verified_native","auto_port","compiled oracle evidence is current; preview native integration requirements and use guarded apply with a link-aware verification command")
        } else if autoport {
            ("autoport_ready","auto_port","current gate and fuzz; use guarded apply with resume and an explicit verification command, never generic lift")
        } else if !bench_current {
            ("fuzzed","bench","fuzz evidence current; measure the migration before cut-over review")
        } else {
            ("review_cutover","lift","evidence current; review benchmark scope, verify command and dry-run before applying")
        };
        *counts.entry(status.to_string()).or_default()+=1;
        let config:Option<&UnitConfig>=cfg.as_ref();
        let artifact_bytes=config.and_then(|u|u.bridge_artifact.as_ref()).and_then(|p|fs::metadata(root.join(p)).ok()).map(|m|m.len());
        let dependencies:Vec<_>=candidate.map(|u|u.internal_callees.iter().filter_map(|name|
            analysis.as_ref()?.units.iter().find(|other|other.symbol==*name && other.slug!=slug).map(|o|o.slug.clone())
        ).collect()).unwrap_or_default();
        rows.push(json!({
            "slug":slug,"symbol":config.map(|u|u.symbol.as_str()).or_else(||candidate.map(|u|u.symbol.as_str())),
            "source_file":config.map(|u|u.source_file.as_str()).or_else(||candidate.map(|u|u.file.as_str())),
            "lang":config.map(|u|u.lang).or_else(||candidate.map(|u|u.lang)),
            "automatic_porting":{"managed":autoport,"preview_candidate":auto_preview_candidate,
                "marker_present":autoport_marker.exists(),"unguarded_lift_allowed":!autoport},
            "target":config.map(|u|u.target).or_else(||candidate.map(|u|u.recommended_target)),
            "suitability":candidate.map(|u|u.suitability),"score":candidate.map(|u|u.score),
            "dependency_candidates":dependencies,"batch_recommended":candidate.is_some_and(|u|u.batch_recommended),
            "status":status,"next_tool":next,"reason":reason,"rollback_anchor":rollback_anchors.get(&slug),
            "constraints":{"recorded_cases":cases,"required_test_count":entry.map_or(0,|l|l.min_test_count),
                "artifact_bytes":artifact_bytes,"source_current":source_current,"receipt_current":receipt_current,
                "integrity_ok":audit.as_ref().map(|a|a.integrity_ok),"fuzz_current":fuzz_current,"bench_current":bench_current},
            "audit_failures":audit.map(|a|a.failures).unwrap_or_default(),
        }));
    }
    let total=rows.len();
    rows.truncate(limit.clamp(1,500));
    Ok(json!({"project_root":root.display().to_string(),"analysis_available":analysis.is_some(),"unit_count":total,
        "status_counts":counts,"units":rows,"next_tool":if total==0 {"analyze"} else {"inspect_units"},
        "automatic_porting":{"project_preview_tool":"auto_port_project","single_unit_tool":"auto_port",
            "profile":"python-int32-v1","profiles":["python-int32-v1","typescript-int32-v1","javascript-int32-v1","go-int32-v1","c-int32-v1","cpp-int32-v1","rust-int32-v1","csharp-int32-v1"],
            "file_transaction_tool":"auto_port_file","project_recovery_tool":"auto_port_recover",
            "default_mode":"preview","automatic_apply_requires_verify_cmd":true,"atomicity":"per_file",
            "capabilities_available_from":"auto_port_project"},
        "notes":["Dependency matches are advisory, not a proven call graph.","A current gate receipt is not a field-traffic measurement."]}))
}

#[cfg(test)] mod tests {
    use super::*;
    #[test] fn checked_in_example_is_not_reported_as_current() {
        let root=Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/py-json-normalizer");
        let p=plan_project(&root,20).unwrap();
        let rows=p["units"].as_array().unwrap();
        let unit=rows.iter().find(|u|u["slug"]=="normalizer_py_normalize_record").unwrap();
        assert_eq!(unit["status"],"needs_gate");
        assert_eq!(unit["constraints"]["recorded_cases"],6);
        assert_eq!(unit["constraints"]["receipt_current"],false);
    }
}
