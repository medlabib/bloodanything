//! Differential fuzzer with minimal counterexample shrinking (structural + `std.Tape` `bt1_`),
//! ABBA interleaved benchmark harness with 10x linearity check, and guarded `lift` cut-over.

use blood_anything_core::{
    BenchReport, BridgeTarget, CanonicalValue, FuzzReport, ManifestLock, RecordedOutcome,
    ShrunkCounterexample, SourceLang, UnitConfig, load_cases, load_effects,
    load_unit_config, unit_dir, write_atomic,
};
use blood_anything_gate::{NativeBridge, build_effect_seed_json, check_receipt, outcomes_match};
use blood_anything_recorder::append_shrunk_case;
use blood_anything_toolchain::BloodToolchain;
use flate2::Compression;
use flate2::write::GzEncoder;
use hdrhistogram::Histogram;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::time::Instant;

#[derive(Debug, thiserror::Error)]
pub enum FuzzerError {
    #[error("core error: {0}")]
    Core(#[from] blood_anything_core::CoreError),
    #[error("recorder error: {0}")]
    Recorder(#[from] blood_anything_recorder::RecorderError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("fuzz/bench/lift failed: {0}")]
    Failed(String),
}

/// Differential fuzzing + shrinking of failing counterexamples.
pub fn run_fuzz(
    project_root: &Path,
    unit_slug: &str,
    iterations: usize,
    shrink: bool,
    keep_witness: bool,
    seed: u64,
    toolchain: Option<&BloodToolchain>,
) -> Result<FuzzReport, FuzzerError> {
    let unit = load_unit_config(project_root, unit_slug)?;
    if iterations == 0 { return Err(FuzzerError::Failed("fuzz iterations must be positive".into())); }
    let evidence = current_evidence(project_root, unit_slug, &unit)?;
    let cases = load_cases(project_root, unit_slug)?;
    let Some(artifact_rel) = unit.bridge_artifact.as_deref() else {
        return Err(FuzzerError::Failed(
            "unit has not been built; run `blood-anything gate` first".to_string(),
        ));
    };
    let artifact = project_root.join(artifact_rel);
    if !artifact.exists() {
        return Err(FuzzerError::Failed(format!(
            "missing compiled artifact: {}",
            artifact.display()
        )));
    }

    let fn_name = unit
        .functions
        .first()
        .map(|f| f.name.clone())
        .or_else(|| cases.first().map(|c| c.fn_name.clone()))
        .ok_or_else(|| FuzzerError::Failed("no target function found".to_string()))?;

    let mut rng = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let seed_args: Vec<Vec<CanonicalValue>> = cases
        .iter()
        .filter(|c| c.fn_name == fn_name)
        .map(|c| c.args_before.clone())
        .collect();

    let mut divergences = 0usize;
    let mut shrunk_ce: Option<ShrunkCounterexample> = None;
    let mut blood_shrink_used = false;
    let mut bt1_token = None;

    let mut legacy_daemon = OracleDaemon::spawn_legacy(project_root, &unit, &fn_name)?;
    let mut port_invoker = PortInvoker::open(project_root, &artifact, &unit, &fn_name)?;

    let mut executed=0;
    for i in 0..iterations {
        executed+=1;
        let candidate = if !seed_args.is_empty() && i % 2 == 0 {
            mutate_args(&seed_args[i % seed_args.len()], &mut rng, i)
        } else if let Some(first) = seed_args.first() {
            mutate_args(first, &mut rng, i)
        } else {
            vec![CanonicalValue::Str(format!("fuzz_probe_{i}"))]
        };

        let legacy_out = legacy_daemon.call(&candidate)?;
        let blood_out = port_invoker.call(&candidate)?;

        if !outcomes_match(&legacy_out, &blood_out, None) {
            divergences += 1;
            // A discovered mismatch is evidence against the current port, even without --keep.
            let mut lock=ManifestLock::load(project_root)?;
            if let Some(entry)=lock.units.get_mut(unit_slug) {entry.gate_receipt=None;lock.save(project_root)?;}
            if shrunk_ce.is_none() {
                let orig_size = estimate_size(&candidate);
                let mut final_args = candidate.clone();
                let mut final_legacy = legacy_out.clone();
                let mut final_blood = blood_out.clone();

                if shrink {
                    // Structural ShortLex shrinking reusing the same daemons/bridges.
                    let (min_args, min_leg, min_bl) =
                        shrink_with_invokers(&mut legacy_daemon, &mut port_invoker, &candidate)?;
                    final_args = min_args;
                    final_legacy = min_leg;
                    final_blood = min_bl;

                    // Check if Blood's `std.Tape` shrinker is available for token generation.
                    if let Some(tc) = toolchain
                        && let Some(tok) = run_blood_tape_token(tc, &final_args)
                    {
                        bt1_token = Some(tok);
                        blood_shrink_used = true;
                    }
                }
                let shrunk_size = estimate_size(&final_args);
                if keep_witness {
                    let _ = append_shrunk_case(
                        project_root,
                        unit_slug,
                        &fn_name,
                        final_args.clone(),
                        final_legacy.clone(),
                        bt1_token.clone(),
                    )?;
                }
                shrunk_ce = Some(ShrunkCounterexample {
                    fn_name: fn_name.clone(),
                    original_args: candidate,
                    shrunk_args: final_args,
                    original_size: orig_size,
                    shrunk_size,
                    legacy_outcome: final_legacy,
                    blood_outcome: final_blood,
                    bt1_token: bt1_token.clone(),
                });
                break;
            }
        }
    }

    let report=FuzzReport {
        unit_slug: unit_slug.to_string(),
        iterations:executed,
        requested_iterations:iterations,
        receipt_evidence_sha256:evidence,
        divergences_found: divergences,
        shrunk_counterexample: shrunk_ce,
        bt1_token,
        blood_shrink_used,
    };
    write_atomic(&unit_dir(project_root,unit_slug).join("fuzz.json"),&serde_json::to_vec_pretty(&report)?)?;
    Ok(report)
}

fn current_evidence(root:&Path,slug:&str,unit:&UnitConfig)->Result<Option<String>,FuzzerError> {
    let lock=ManifestLock::load(root)?;
    if check_receipt(root,slug,unit,&lock).is_err() {return Ok(None);}
    Ok(lock.units.get(slug).and_then(|u|u.gate_receipt.as_ref()).and_then(|r|r.evidence_sha256.clone()))
}

/// Public helper to shrink a specific known failing input (also used by E2E tests).
pub fn shrink_counterexample(
    project_root: &Path,
    artifact: &Path,
    unit: &UnitConfig,
    fn_name: &str,
    initial: &[CanonicalValue],
) -> Result<(Vec<CanonicalValue>, RecordedOutcome, RecordedOutcome), FuzzerError> {
    let mut legacy_daemon = OracleDaemon::spawn_legacy(project_root, unit, fn_name)?;
    let mut port_invoker = PortInvoker::open(project_root, artifact, unit, fn_name)?;
    shrink_with_invokers(&mut legacy_daemon, &mut port_invoker, initial)
}

fn shrink_with_invokers(
    legacy_daemon: &mut OracleDaemon,
    port_invoker: &mut PortInvoker,
    initial: &[CanonicalValue],
) -> Result<(Vec<CanonicalValue>, RecordedOutcome, RecordedOutcome), FuzzerError> {
    let mut best = initial.to_vec();
    let mut best_leg = legacy_daemon.call(&best)?;
    let mut best_bl = port_invoker.call(&best)?;

    // Up to 80 ShortLex delta-reduction passes
    for _ in 0..80 {
        let mut improved = false;
        for arg_idx in 0..best.len() {
            let candidates = shrink_candidates(&best[arg_idx]);
            for cand_val in candidates {
                let mut trial = best.clone();
                trial[arg_idx] = cand_val;
                if let (Ok(leg), Ok(bl)) = (legacy_daemon.call(&trial), port_invoker.call(&trial))
                    && !outcomes_match(&leg, &bl, None)
                {
                    best = trial;
                    best_leg = leg;
                    best_bl = bl;
                    improved = true;
                    break;
                }
            }
            if improved {
                break;
            }
        }
        if !improved {
            break;
        }
    }

    Ok((best, best_leg, best_bl))
}

fn shrink_candidates(v: &CanonicalValue) -> Vec<CanonicalValue> {
    let mut out = Vec::new();
    match v {
        CanonicalValue::List(items) if !items.is_empty() => {
            if items.len() > 1 {
                let mid = items.len() / 2;
                out.push(CanonicalValue::List(items[..mid].to_vec()));
                out.push(CanonicalValue::List(items[mid..].to_vec()));
                out.push(CanonicalValue::List(vec![items[0].clone()]));
                out.push(CanonicalValue::List(vec![items[items.len() - 1].clone()]));
                // Remove one element from head/tail
                out.push(CanonicalValue::List(items[1..].to_vec()));
                out.push(CanonicalValue::List(items[..items.len() - 1].to_vec()));
            }
            out.push(CanonicalValue::List(Vec::new()));
            for (idx, item) in items.iter().enumerate().take(4) {
                for sc in shrink_candidates(item) {
                    let mut copy = items.clone();
                    copy[idx] = sc;
                    out.push(CanonicalValue::List(copy));
                }
            }
        }
        CanonicalValue::Str(s) if !s.is_empty() => {
            if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(s)
                && let Some(obj) = parsed.as_object()
            {
                // Drop one key at a time
                if obj.len() > 1 {
                    for k in obj.keys() {
                        let mut smaller = obj.clone();
                        smaller.remove(k);
                        if let Ok(js) = serde_json::to_string(&smaller) {
                            out.push(CanonicalValue::Str(js));
                        }
                    }
                }
                // Shrink string values inside JSON object
                for (k, v) in obj {
                    if let Some(sv) = v.as_str() {
                        let chars: Vec<char> = sv.chars().collect();
                        if chars.len() > 1 {
                            for slice in [
                                chars[..chars.len() / 2].iter().collect::<String>(),
                                chars[chars.len() / 2..].iter().collect::<String>(),
                                chars[1..].iter().collect::<String>(),
                                chars[..chars.len() - 1].iter().collect::<String>(),
                            ] {
                                let mut smaller = obj.clone();
                                smaller.insert(k.clone(), serde_json::Value::String(slice));
                                if let Ok(js) = serde_json::to_string(&smaller) {
                                    out.push(CanonicalValue::Str(js));
                                }
                            }
                        }
                    }
                }
            }
            let chars: Vec<char> = s.chars().collect();
            if chars.len() > 1 {
                let mid = chars.len() / 2;
                out.push(CanonicalValue::Str(chars[..mid].iter().collect()));
                out.push(CanonicalValue::Str(chars[mid..].iter().collect()));
            }
            out.push(CanonicalValue::Str(String::new()));
        }
        CanonicalValue::Int(n) if *n != 0 => {
            out.push(CanonicalValue::Int(0));
            out.push(CanonicalValue::Int(*n / 2));
            if *n > 0 {
                out.push(CanonicalValue::Int(*n - 1));
            } else {
                out.push(CanonicalValue::Int(*n + 1));
            }
        }
        CanonicalValue::Map(entries) if entries.len() > 1 => {
            let mid = entries.len() / 2;
            out.push(CanonicalValue::Map(entries[..mid].to_vec()));
            out.push(CanonicalValue::Map(entries[mid..].to_vec()));
            out.push(CanonicalValue::Map(entries[..1].to_vec()));
        }
        _ => {}
    }
    out
}

fn estimate_size(args: &[CanonicalValue]) -> usize {
    serde_json::to_string(args).map(|s| s.len()).unwrap_or(0)
}

fn next_u64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn mutate_args(base: &[CanonicalValue], rng: &mut u64, step: usize) -> Vec<CanonicalValue> {
    let mut out = base.to_vec();
    if out.is_empty() {
        return out;
    }
    let idx = (next_u64(rng) as usize) % out.len();
    out[idx] = mutate_value(&out[idx], rng, step);
    out
}

fn mutate_value(v: &CanonicalValue, rng: &mut u64, step: usize) -> CanonicalValue {
    let choice = next_u64(rng) % 6;
    match v {
        CanonicalValue::Str(s) => {
            if let Ok(mut parsed) = serde_json::from_str::<serde_json::Value>(s)
                && let Some(obj) = parsed.as_object_mut()
                && !obj.is_empty()
            {
                let keys: Vec<String> = obj.keys().cloned().collect();
                let k = &keys[(next_u64(rng) as usize) % keys.len()];
                if let Some(val) = obj.get_mut(k) {
                    if let Some(sv) = val.as_str() {
                        *val = match choice {
                            0 => serde_json::Value::String(format!("{sv}İ")),
                            1 => serde_json::Value::String(format!("  {sv}  ")),
                            2 => serde_json::Value::String(sv.to_uppercase()),
                            3 => serde_json::Value::String(format!("{sv}_{step}")),
                            _ => serde_json::Value::String(sv.chars().take(sv.len().saturating_sub(1)).collect()),
                        };
                    } else if choice == 0 {
                        *val = serde_json::Value::String("00099".to_string());
                    }
                }
                if let Ok(new_json) = serde_json::to_string(&parsed) {
                    return CanonicalValue::Str(new_json);
                }
            }
            match choice {
                0 => CanonicalValue::Str(format!("{s} ")),
                1 => CanonicalValue::Str(s.to_uppercase()),
                2 => CanonicalValue::Str(format!("{s}İ")), // Turkish dotted I trap
                3 => CanonicalValue::Str(String::new()),
                4 => CanonicalValue::Str(format!("{s}_{step}")),
                _ => CanonicalValue::Str(s.chars().rev().collect()),
            }
        }
        CanonicalValue::Int(n) => match choice {
            0 => CanonicalValue::Int(0),
            1 => CanonicalValue::Int(n.saturating_add(1)),
            2 => CanonicalValue::Int(n.saturating_sub(1)),
            3 => CanonicalValue::Int(i128::from(i32::MAX)),
            4 => CanonicalValue::Int(-1),
            _ => CanonicalValue::Int((next_u64(rng) % 10_000) as i128),
        },
        CanonicalValue::List(items) => {
            let mut copy = items.clone();
            if choice == 0 && !copy.is_empty() {
                copy.pop();
            } else if choice == 1 {
                copy.push(CanonicalValue::Int((next_u64(rng) % 100) as i128));
            } else if choice == 2 && !copy.is_empty() {
                let i = (next_u64(rng) as usize) % copy.len();
                copy[i] = mutate_value(&copy[i], rng, step);
            } else {
                copy.push(CanonicalValue::Str(format!("item_{step}")));
            }
            CanonicalValue::List(copy)
        }
        other => other.clone(),
    }
}

fn run_blood_tape_token(tc: &BloodToolchain, shrunk_args: &[CanonicalValue]) -> Option<String> {
    let tmp = tempfile::tempdir().ok()?;
    let pkg = tmp.path().join("ba_shrink");
    fs::create_dir_all(&pkg).ok()?;
    let size = estimate_size(shrunk_args).max(1) as u64;
    fs::write(
        pkg.join("package.blood"),
        "Package {\n    name: \"ba_shrink\"\n    src: \".\"\n    caps: []\n    test_caps: []\n}\n",
    )
    .ok()?;
    fs::write(
        pkg.join("shrink.blood"),
        format!(
            "namespace ba.shrink;\n\
test \"shrunk_witness\" (seed: u64, mut t: std.Tape) {{\n\
    let n = t.pick({}u64)\n\
    assert n < 0u64\n\
}}\n",
            size + 10
        ),
    )
    .ok()?;
    let rep = tc.run_tests(&pkg, &["--engine", "vm", "--seed", "0"]).ok()?;
    rep.replay_tokens.into_iter().next()
}

/// ABBA interleaved benchmark harness with 10x linearity verification.
pub fn run_bench(
    project_root: &Path,
    unit_slug: &str,
    iters: u64,
    samples: usize,
) -> Result<BenchReport, FuzzerError> {
    let unit = load_unit_config(project_root, unit_slug)?;
    let evidence=current_evidence(project_root,unit_slug,&unit)?.ok_or_else(||FuzzerError::Failed("benchmark needs current passing gate; re-run gate first".into()))?;
    let cases = load_cases(project_root, unit_slug)?;
    let effects = load_effects(project_root, unit_slug).unwrap_or_default();
    let artifact_rel = unit
        .bridge_artifact
        .as_deref()
        .ok_or_else(|| FuzzerError::Failed("missing bridge artifact; run gate first".to_string()))?;
    let artifact = project_root.join(artifact_rel);
    let sample_case = cases
        .iter()
        .find(|c| matches!(c.outcome, RecordedOutcome::Return(_)))
        .ok_or_else(|| FuzzerError::Failed("no returning recorded case to benchmark".to_string()))?;
    let effect_seed = if sample_case.effect_span.0 < sample_case.effect_span.1 {
        Some(build_effect_seed_json(sample_case, &effects))
    } else {
        None
    };

    let mut wasm_raw_bytes = None;
    let mut wasm_gzip_bytes = None;
    if unit.target == BridgeTarget::Wasm
        && let Ok(bytes) = fs::read(&artifact)
    {
        wasm_raw_bytes = Some(bytes.len() as u64);
        let mut gz = GzEncoder::new(Vec::new(), Compression::best());
        let _ = gz.write_all(&bytes);
        if let Ok(c) = gz.finish() {
            wasm_gzip_bytes = Some(c.len() as u64);
        }
    }

    let eff_iters = iters.clamp(10,1_000_000);
    let eff_samples = samples.clamp(5,200);
    // Pure samples must agree before timing; an error or differing value is not a speed result.
    if effect_seed.is_none() && unit.detected_effects.is_empty() {
        let mut legacy=OracleDaemon::spawn_legacy(project_root,&unit,&sample_case.fn_name)?;
        let mut port=PortInvoker::open(project_root,&artifact,&unit,&sample_case.fn_name)?;
        let legacy_result=legacy.call(&sample_case.args_before)?;
        let port_result=port.call(&sample_case.args_before)?;
        if !outcomes_match(&legacy_result,&sample_case.outcome,None) || !outcomes_match(&port_result,&sample_case.outcome,None) {
            return Err(FuzzerError::Failed("benchmark preflight outcome mismatch; no timing report produced".into()));
        }
    }

    // Warmup + ABBA interleaved sampling + 10x linearity check in a single process per runtime.
    let mut leg_hist = Histogram::<u64>::new(3).map_err(|e| FuzzerError::Failed(e.to_string()))?;
    let mut bl_hist = Histogram::<u64>::new(3).map_err(|e| FuzzerError::Failed(e.to_string()))?;

    // ABBA order across two warmed batches per runtime. Startup is excluded from each batch's samples.
    let first = eff_samples / 2;
    let second = eff_samples - first;
    let mut leg_samples=Vec::new(); let mut bl_samples=Vec::new();
    let (mut base_l,mut ten_l,mut base_b,mut ten_b)=(0.0,0.0,0.0,0.0);
    for (legacy,count) in [(true,first),(false,first),(false,second),(true,second)] {
        let (measured,base,ten)=if legacy {
            bench_all_legacy(project_root,&unit,&sample_case.fn_name,&sample_case.args_before,eff_iters,count)?
        } else {
            bench_all_blood(project_root,&artifact,&unit,&sample_case.fn_name,&sample_case.args_before,effect_seed.as_deref(),eff_iters,count)?
        };
        if legacy {leg_samples.extend(measured);base_l+=base;ten_l+=ten;}
        else {bl_samples.extend(measured);base_b+=base;ten_b+=ten;}
    }

    for l_us in leg_samples {
        let _ = leg_hist.record((l_us / eff_iters as f64).max(1.0) as u64);
    }
    for b_us in bl_samples {
        let _ = bl_hist.record((b_us / eff_iters as f64).max(1.0) as u64);
    }

    let legacy_ratio_10x = ten_l / base_l.max(1.0);
    let blood_ratio_10x = ten_b / base_b.max(1.0);
    let linearity_ok = (6.0..=15.0).contains(&legacy_ratio_10x) && (6.0..=15.0).contains(&blood_ratio_10x);

    let leg_p50 = leg_hist.value_at_quantile(0.50) as f64;
    let bl_p50 = bl_hist.value_at_quantile(0.50) as f64;
    let speedup = leg_p50 / bl_p50.max(0.01);
    let measurement_scope=if unit.oracle_cmd.is_some() {"legacy JSONL IPC round-trip vs Blood local native call"}
        else if effect_seed.is_some() {"legacy live execution vs Blood effect-seeded replay"}
        else {"legacy in-runtime call vs Blood local bridge call"};
    let verdict = if unit.oracle_cmd.is_some() || effect_seed.is_some() { format!("measured latency ratio {speedup:.2}x; differing measurement boundaries, not intrinsic language speedup") } else if speedup >= 1.05 {
        format!("ship ({speedup:.2}x faster)")
    } else if speedup >= 0.90 {
        format!("parity ({speedup:.2}x; consider batching for larger win)")
    } else {
        format!("slower ({speedup:.2}x; batch loop or port caller together)")
    };

    let report = BenchReport {
        unit_slug: unit_slug.to_string(),
        target: unit.target,
        samples: eff_samples,
        iters: eff_iters,
        legacy_p50_us: leg_p50,
        legacy_p95_us: leg_hist.value_at_quantile(0.95) as f64,
        legacy_p99_us: leg_hist.value_at_quantile(0.99) as f64,
        blood_p50_us: bl_p50,
        blood_p95_us: bl_hist.value_at_quantile(0.95) as f64,
        blood_p99_us: bl_hist.value_at_quantile(0.99) as f64,
        speedup_p50: speedup,
        legacy_ratio_10x,
        blood_ratio_10x,
        linearity_ok,
        peak_rss_kb_legacy: None,
        peak_rss_kb_blood: None,
        wasm_raw_bytes,
        wasm_gzip_bytes,
        verdict,
        measurement_scope:measurement_scope.into(),
        receipt_evidence_sha256:Some(evidence),
    };

    let out = unit_dir(project_root, unit_slug).join("bench.json");
    write_atomic(&out, serde_json::to_string_pretty(&report)?.as_bytes())?;
    Ok(report)
}

mod lift;
pub use lift::{run_lift, run_rollback};

struct OracleDaemon {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

impl OracleDaemon {
    fn spawn_legacy(
        project_root: &Path,
        unit: &UnitConfig,
        fn_name: &str,
    ) -> Result<Self, FuzzerError> {
        if let Some(cmd)=unit.oracle_cmd.as_ref().filter(|c|!c.is_empty()) {
            let mut command=Command::new(&cmd[0]);
            command.args(&cmd[1..]).current_dir(project_root).env("BA_FUNCTION",fn_name);
            return Self::spawn_cmd(command);
        }
        let cmd = match unit.lang {
            SourceLang::Python => {
                let code = r#"
import importlib.util, json, sys
root, file_path, fn_name = sys.argv[1], sys.argv[2], sys.argv[3]
sys.path.insert(0, root)
spec = importlib.util.spec_from_file_location("ba_oracle", file_path)
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)
fn = getattr(mod, fn_name)
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    args = json.loads(line)
    try:
        res = fn(*args)
        sys.stdout.write(json.dumps({"status": "return", "v": res}) + "\n")
    except BaseException as e:
        sys.stdout.write(json.dumps({"status": "throw", "t": type(e).__name__, "m": str(e)}) + "\n")
    sys.stdout.flush()
"#;
                let mut c = Command::new("python3");
                c.args([
                    "-u",
                    "-c",
                    code,
                    &project_root.display().to_string(),
                    &project_root.join(&unit.source_file).display().to_string(),
                    fn_name,
                ]);
                c
            }
            SourceLang::TypeScript | SourceLang::JavaScript => {
                let code = r#"
import readline from "node:readline";
import { pathToFileURL } from "node:url";
const [file, fnName] = process.argv.slice(1);
const mod = await import(pathToFileURL(file).href);
const fn = mod[fnName];
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
for await (const line of rl) {
  const trimmed = line.trim();
  if (!trimmed) continue;
  const args = JSON.parse(trimmed);
  try {
    const res = await fn(...args);
    process.stdout.write(JSON.stringify({ status: "return", v: res === undefined ? { $undefined: true } : res }) + "\n");
  } catch (e) {
    process.stdout.write(JSON.stringify({ status: "throw", t: e?.name || "Error", m: e?.message || String(e) }) + "\n");
  }
}
"#;
                let mut c = Command::new("node");
                c.args([
                    "--experimental-strip-types",
                    "-e",
                    code,
                    &project_root.join(&unit.source_file).display().to_string(),
                    fn_name,
                ]);
                c
            }
            _ => { return Err(FuzzerError::Failed("dynamic fuzz requires an explicit compiled JSONL oracle".into())); }
        };
        let mut cmd = cmd;
        cmd.current_dir(project_root);
        Self::spawn_cmd(cmd)
    }

    fn spawn_wasm_port(wrapper_path: &Path, fn_name: &str) -> Result<Self, FuzzerError> {
        let code = r#"
import readline from "node:readline";
import { pathToFileURL } from "node:url";
const [wrapper, fnName] = process.argv.slice(1);
const mod = await import(pathToFileURL(wrapper).href);
if (mod.loadBloodModule) await mod.loadBloodModule();
const callFn = mod.callBloodSync ?? mod.callBlood;
const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
for await (const line of rl) {
  const trimmed = line.trim();
  if (!trimmed) continue;
  const args = JSON.parse(trimmed);
  try {
    const res = await callFn(fnName, ...args);
    process.stdout.write(JSON.stringify({ status: "return", v: res === undefined ? { $undefined: true } : res }) + "\n");
  } catch (e) {
    process.stdout.write(JSON.stringify({ status: "throw", t: e?.name || "PortError", m: e?.message || String(e) }) + "\n");
  }
}
"#;
        let mut cmd = Command::new("node");
        cmd.args(["-e", code, &wrapper_path.display().to_string(), fn_name]);
        Self::spawn_cmd(cmd)
    }

    fn spawn_cmd(mut cmd: Command) -> Result<Self, FuzzerError> {
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| FuzzerError::Failed("failed to open oracle stdin".to_string()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| FuzzerError::Failed("failed to open oracle stdout".to_string()))?;
        Ok(Self {
            child,
            stdin,
            stdout: BufReader::new(stdout),
        })
    }

    fn call(&mut self, args: &[CanonicalValue]) -> Result<RecordedOutcome, FuzzerError> {
        let args_json =
            serde_json::to_string(&args.iter().map(CanonicalValue::to_json).collect::<Vec<_>>())?;
        self.stdin.write_all(args_json.as_bytes())?;
        self.stdin.write_all(b"\n")?;
        self.stdin.flush()?;
        const MAX_REPLY:usize=8*1024*1024;
        let mut line=Vec::new();
        let n=(&mut self.stdout).take((MAX_REPLY+1) as u64).read_until(b'\n',&mut line)?;
        if n==0 { return Err(FuzzerError::Failed("oracle daemon exited unexpectedly".into())); }
        if n>MAX_REPLY || line.last()!=Some(&b'\n') {
            return Err(FuzzerError::Failed("oracle daemon response exceeded size budget or lacked newline".into()));
        }
        parse_bridge_outcome(&line)
    }
}

impl Drop for OracleDaemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

enum PortInvoker {
    Native {
        bridge: NativeBridge,
        fn_name: String,
    },
    Wasm(OracleDaemon),
}

impl PortInvoker {
    fn open(
        project_root: &Path,
        artifact: &Path,
        unit: &UnitConfig,
        fn_name: &str,
    ) -> Result<Self, FuzzerError> {
        match unit.target {
            BridgeTarget::Native => {
                let bridge =
                    NativeBridge::open(artifact, &unit.slug).map_err(FuzzerError::Failed)?;
                Ok(Self::Native {
                    bridge,
                    fn_name: fn_name.to_string(),
                })
            }
            BridgeTarget::Wasm => {
                let wrapper = unit
                    .wrapper_file
                    .as_deref()
                    .ok_or_else(|| FuzzerError::Failed("missing Wasm wrapper file".to_string()))?;
                let daemon = OracleDaemon::spawn_wasm_port(&project_root.join(wrapper), fn_name)?;
                Ok(Self::Wasm(daemon))
            }
        }
    }

    fn call(&mut self, args: &[CanonicalValue]) -> Result<RecordedOutcome, FuzzerError> {
        match self {
            Self::Native { bridge, fn_name } => {
                bridge.call(fn_name, args).map_err(FuzzerError::Failed)
            }
            Self::Wasm(daemon) => daemon.call(args),
        }
    }
}

fn parse_bridge_outcome(stdout: &[u8]) -> Result<RecordedOutcome, FuzzerError> {
    let v:serde_json::Value=serde_json::from_slice(stdout)
        .map_err(|e|FuzzerError::Failed(format!("invalid oracle outcome JSON: {e}")))?;
    Ok(blood_anything_recorder::external::parse_outcome(&v)?)
}

fn bench_all_legacy(
    project_root: &Path,
    unit: &UnitConfig,
    fn_name: &str,
    args: &[CanonicalValue],
    iters: u64,
    samples: usize,
) -> Result<(Vec<f64>, f64, f64), FuzzerError> {
    if unit.oracle_cmd.is_some() {
        let mut daemon=OracleDaemon::spawn_legacy(project_root,unit,fn_name)?;
        let mut measure=|n:u64| -> Result<f64,FuzzerError> {
            let start=Instant::now();
            for _ in 0..n {daemon.call(args)?;}
            Ok(start.elapsed().as_secs_f64()*1_000_000.0)
        };
        measure(5)?;
        let times=(0..samples).map(|_|measure(iters)).collect::<Result<Vec<_>,_>>()?;
        let base=measure(iters)?;
        let ten=measure(iters.saturating_mul(10))?;
        return Ok((times,base,ten));
    }
    let args_json =
        serde_json::to_string(&args.iter().map(CanonicalValue::to_json).collect::<Vec<_>>())?;
    match unit.lang {
        SourceLang::Python => {
            let code = r#"
import importlib.util, json, sys, time
root, file_path, fn_name, args_json, iters_s, samples_s = sys.argv[1:7]
sys.path.insert(0, root)
spec = importlib.util.spec_from_file_location("ba_bench", file_path)
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)
fn = getattr(mod, fn_name)
args = json.loads(args_json)
n = int(iters_s)
s = int(samples_s)
for _ in range(5):
    fn(*args)
out = []
for _ in range(s):
    t0 = time.perf_counter_ns()
    for _ in range(n):
        fn(*args)
    out.append((time.perf_counter_ns() - t0) / 1000.0)
t0 = time.perf_counter_ns()
for _ in range(n):
    fn(*args)
base_us = (time.perf_counter_ns() - t0) / 1000.0
t0 = time.perf_counter_ns()
for _ in range(n * 10):
    fn(*args)
ten_us = (time.perf_counter_ns() - t0) / 1000.0
print(json.dumps({"samples": out, "base": base_us, "ten": ten_us}))
"#;
            let out = Command::new("python3")
                .current_dir(project_root)
                .args([
                    "-c",
                    code,
                    &project_root.display().to_string(),
                    &project_root.join(&unit.source_file).display().to_string(),
                    fn_name,
                    &args_json,
                    &iters.to_string(),
                    &samples.to_string(),
                ])
                .output()?;
            if !out.status.success() {
                return Err(FuzzerError::Failed(format!(
                    "python bench failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                )));
            }
            parse_bench_json(&out.stdout, samples)
        }
        SourceLang::TypeScript | SourceLang::JavaScript => {
            let code = r#"
import { pathToFileURL } from "node:url";
const [file, fnName, argsJson, nStr, sStr] = process.argv.slice(1);
const mod = await import(pathToFileURL(file).href);
const fn = mod[fnName];
const args = JSON.parse(argsJson);
const n = Number(nStr);
const s = Number(sStr);
for (let i = 0; i < 5; i++) fn(...args);
const out = [];
for (let k = 0; k < s; k++) {
  const t0 = performance.now();
  for (let i = 0; i < n; i++) fn(...args);
  out.push((performance.now() - t0) * 1000);
}
const tb = performance.now();
for (let i = 0; i < n; i++) fn(...args);
const base = (performance.now() - tb) * 1000;
const tt = performance.now();
for (let i = 0; i < n * 10; i++) fn(...args);
const ten = (performance.now() - tt) * 1000;
console.log(JSON.stringify({ samples: out, base, ten }));
"#;
            let out = Command::new("node")
                .current_dir(project_root)
                .args([
                    "--experimental-strip-types",
                    "-e",
                    code,
                    &project_root.join(&unit.source_file).display().to_string(),
                    fn_name,
                    &args_json,
                    &iters.to_string(),
                    &samples.to_string(),
                ])
                .output()?;
            if !out.status.success() {
                return Err(FuzzerError::Failed(format!(
                    "node bench failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                )));
            }
            parse_bench_json(&out.stdout, samples)
        }
        _ => Err(FuzzerError::Failed("legacy benchmark requires an explicit compiled JSONL oracle; no synthetic measurements".into())),
    }
}

#[allow(clippy::too_many_arguments)]
fn bench_all_blood(
    project_root: &Path,
    artifact: &Path,
    unit: &UnitConfig,
    fn_name: &str,
    args: &[CanonicalValue],
    effect_seed: Option<&str>,
    iters: u64,
    samples: usize,
) -> Result<(Vec<f64>, f64, f64), FuzzerError> {
    match unit.target {
        BridgeTarget::Native => {
            let bridge = NativeBridge::open(artifact, &unit.slug).map_err(FuzzerError::Failed)?;
            let call_once = |b: &NativeBridge| -> Result<(),FuzzerError> {
                let outcome=if let Some(eff)=effect_seed {b.call_replay(fn_name,args,eff)} else {b.call(fn_name,args)}
                    .map_err(FuzzerError::Failed)?;
                if !matches!(outcome,RecordedOutcome::Return(_)) {return Err(FuzzerError::Failed("Blood benchmark returned an error outcome".into()));}
                Ok(())
            };
            for _ in 0..5 {call_once(&bridge)?;}
            let mut out = Vec::with_capacity(samples);
            for _ in 0..samples {
                let t0 = Instant::now();
                for _ in 0..iters {
                    call_once(&bridge)?;
                }
                out.push(t0.elapsed().as_secs_f64() * 1_000_000.0);
            }
            let tb = Instant::now();
            for _ in 0..iters {
                call_once(&bridge)?;
            }
            let base = tb.elapsed().as_secs_f64() * 1_000_000.0;
            let tt = Instant::now();
            for _ in 0..(iters * 10) {
                call_once(&bridge)?;
            }
            let ten = tt.elapsed().as_secs_f64() * 1_000_000.0;
            Ok((out, base, ten))
        }
        BridgeTarget::Wasm => {
            let wrapper_rel = unit
                .wrapper_file
                .as_deref()
                .ok_or_else(|| FuzzerError::Failed("missing Wasm wrapper file".to_string()))?;
            let wrapper_abs = project_root.join(wrapper_rel);
            let args_json = serde_json::to_string(
                &args.iter().map(CanonicalValue::to_json).collect::<Vec<_>>(),
            )?;
            let out = if let Some(eff_json) = effect_seed {
                let code = r#"
import fs from "node:fs";
const [wasmPath, fnName, argsJson, effJson, nStr, sStr] = process.argv.slice(1);
const bytes = fs.readFileSync(wasmPath);
const { instance } = await WebAssembly.instantiate(bytes, {});
const ex = instance.exports;
if (typeof ex.__wasm_call_ctors === "function") ex.__wasm_call_ctors();
const replayKey = Object.keys(ex).find((k) => k.endsWith("_call_replay"));
if (!replayKey) throw new Error("Wasm module lacks *_call_replay export");
const replayFn = ex[replayKey];
const enc = new TextEncoder();
const dec = new TextDecoder("utf-8", { fatal: true });
function allocChecked(size, align) {
  if (size > 64 * 1024 * 1024) throw new Error("Wasm allocation exceeds size budget");
  const ptr = ex.blood_alloc(size, align) >>> 0;
  if (!ptr || ptr + size > ex.memory.buffer.byteLength) throw new Error("Wasm allocation failed");
  return ptr;
}
const fnBytes = enc.encode(fnName);
const argsBytes = enc.encode(argsJson);
const effBytes = enc.encode(effJson);
const fnPtr = allocChecked(Math.max(1, fnBytes.length), 16);
const argsPtr = allocChecked(Math.max(1, argsBytes.length), 16);
const effPtr = allocChecked(Math.max(1, effBytes.length), 16);
let outCap = 65536;
let outPtr = allocChecked(outCap, 16);
const lenPtr = allocChecked(4, 4);
new Uint8Array(ex.memory.buffer).set(fnBytes, fnPtr);
new Uint8Array(ex.memory.buffer).set(argsBytes, argsPtr);
new Uint8Array(ex.memory.buffer).set(effBytes, effPtr);
const callOnce = (attempt=0) => {
  if (attempt >= 5) throw new Error("Wasm replay resize budget exhausted");
  new DataView(ex.memory.buffer).setUint32(lenPtr, 0, true);
  const rc = replayFn(fnPtr, fnBytes.length, argsPtr, argsBytes.length, effPtr, effBytes.length, outPtr, outCap, lenPtr);
  const actualLen = new DataView(ex.memory.buffer).getUint32(lenPtr, true);
  if (rc === 2) {
    const cap = Math.min(64 * 1024 * 1024, Math.max(outCap * 2, actualLen + 64));
    if (actualLen > 64 * 1024 * 1024 || cap <= outCap) throw new Error("Wasm output exceeds size budget");
    const ptr = allocChecked(cap, 16);
    if (!ptr || ptr + cap > ex.memory.buffer.byteLength) throw new Error("Wasm output allocation failed");
    ex.blood_free(outPtr, outCap);
    outCap = cap;
    outPtr = ptr;
    return callOnce(attempt+1);
  }
  if (actualLen > outCap || outPtr + actualLen > ex.memory.buffer.byteLength) throw new Error("Wasm output exceeds buffer");
  const txt = dec.decode(new Uint8Array(ex.memory.buffer).subarray(outPtr, outPtr + actualLen));
  if (rc !== 0) throw new Error(`replay rc=${rc}: ${txt}`);
  return JSON.parse(txt);
};
const n = Number(nStr);
const s = Number(sStr);
for (let i = 0; i < 5; i++) callOnce();
const out = [];
for (let k = 0; k < s; k++) {
  const t0 = performance.now();
  for (let i = 0; i < n; i++) callOnce();
  out.push((performance.now() - t0) * 1000);
}
const tb = performance.now();
for (let i = 0; i < n; i++) callOnce();
const base = (performance.now() - tb) * 1000;
const tt = performance.now();
for (let i = 0; i < n * 10; i++) callOnce();
const ten = (performance.now() - tt) * 1000;
console.log(JSON.stringify({ samples: out, base, ten }));
"#;
                Command::new("node")
                    .current_dir(project_root)
                    .args([
                        "-e",
                        code,
                        &artifact.display().to_string(),
                        fn_name,
                        &args_json,
                        eff_json,
                        &iters.to_string(),
                        &samples.to_string(),
                    ])
                    .output()?
            } else {
                let code = r#"
import { pathToFileURL } from "node:url";
const [wrapper, fnName, argsJson, nStr, sStr] = process.argv.slice(1);
const mod = await import(pathToFileURL(wrapper).href);
if (mod.loadBloodModule) await mod.loadBloodModule();
const args = JSON.parse(argsJson);
const n = Number(nStr);
const s = Number(sStr);
const isSync = typeof mod.callBloodSync === "function";
const callFn = isSync ? mod.callBloodSync : mod.callBlood;
if (isSync) {
  for (let i = 0; i < 5; i++) callFn(fnName, ...args);
} else {
  for (let i = 0; i < 5; i++) await callFn(fnName, ...args);
}
const out = [];
for (let k = 0; k < s; k++) {
  const t0 = performance.now();
  if (isSync) {
    for (let i = 0; i < n; i++) callFn(fnName, ...args);
  } else {
    for (let i = 0; i < n; i++) await callFn(fnName, ...args);
  }
  out.push((performance.now() - t0) * 1000);
}
const tb = performance.now();
if (isSync) {
  for (let i = 0; i < n; i++) callFn(fnName, ...args);
} else {
  for (let i = 0; i < n; i++) await callFn(fnName, ...args);
}
const base = (performance.now() - tb) * 1000;
const tt = performance.now();
if (isSync) {
  for (let i = 0; i < n * 10; i++) callFn(fnName, ...args);
} else {
  for (let i = 0; i < n * 10; i++) await callFn(fnName, ...args);
}
const ten = (performance.now() - tt) * 1000;
console.log(JSON.stringify({ samples: out, base, ten }));
"#;
                Command::new("node")
                    .current_dir(project_root)
                    .args([
                        "-e",
                        code,
                        &wrapper_abs.display().to_string(),
                        fn_name,
                        &args_json,
                        &iters.to_string(),
                        &samples.to_string(),
                    ])
                    .output()?
            };
            if !out.status.success() {
                return Err(FuzzerError::Failed(format!(
                    "wasm bench failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                )));
            }
            parse_bench_json(&out.stdout, samples)
        }
    }
}

fn parse_bench_json(stdout: &[u8], samples: usize) -> Result<(Vec<f64>, f64, f64), FuzzerError> {
    let txt = String::from_utf8_lossy(stdout).trim().to_string();
    let v: serde_json::Value = serde_json::from_str(&txt)
        .map_err(|e| FuzzerError::Failed(format!("invalid bench JSON `{txt}`: {e}")))?;
    let number = |x:&serde_json::Value| x.as_f64().filter(|n|n.is_finite() && *n>0.0);
    let arr = v.get("samples").and_then(|s|s.as_array())
        .filter(|a|a.len()==samples).and_then(|a|a.iter().map(number).collect::<Option<Vec<_>>>())
        .ok_or_else(||FuzzerError::Failed("benchmark output has missing or invalid samples".into()))?;
    let base = v.get("base").and_then(number).ok_or_else(||FuzzerError::Failed("benchmark base timing missing or invalid".into()))?;
    let ten = v.get("ten").and_then(number).ok_or_else(||FuzzerError::Failed("benchmark 10x timing missing or invalid".into()))?;
    Ok((arr, base, ten))
}

#[cfg(test)] mod timing_tests {
    use super::*;
    #[test] fn missing_or_fake_benchmark_samples_rejected() {
        assert!(parse_bench_json(br#"{"base":1,"ten":10}"#,2).is_err());
        assert!(parse_bench_json(br#"{"samples":[1,0],"base":1,"ten":10}"#,2).is_err());
        assert!(parse_bench_json(br#"{"samples":[1,2],"base":1,"ten":10}"#,2).is_ok());
    }
}
