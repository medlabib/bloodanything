use anyhow::{Context, Result};
use blood_anything_analyzer::{analyze_project, register_unit};
use blood_anything_bridge::{refresh_port_tests, scaffold_bridge};
use blood_anything_core::{
    BridgeTarget, DOCTOR_FILE, SourceLang, state_dir, write_atomic,
};
use blood_anything_fuzzer::{run_bench, run_fuzz, run_lift, run_rollback};
use blood_anything_gate::{audit_unit, run_gate};
use blood_anything_mcp::{McpServerState, autoport_command, plan_project, run_http, run_stdio};
use blood_anything_recorder::{RecordOptions, record_unit};
use blood_anything_toolchain::{BloodToolchain, missing_toolchain_matrix};
use clap::{Parser, Subcommand, ValueEnum};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(
    name = "blood-anything",
    version,
    about = "Deterministic migration harness for incrementally porting codebases to Blood"
)]
struct Cli {
    #[command(subcommand)]
    cmd: Commands,
}

#[derive(Clone, Copy, ValueEnum)]
enum LangArg {
    Python,
    Typescript,
    Javascript,
    Go,
    Rust,
    C,
    Cpp,
    Csharp,
}

impl From<LangArg> for SourceLang {
    fn from(v: LangArg) -> Self {
        match v {
            LangArg::Python => SourceLang::Python,
            LangArg::Typescript => SourceLang::TypeScript,
            LangArg::Javascript => SourceLang::JavaScript,
            LangArg::Go => SourceLang::Go,
            LangArg::Rust => SourceLang::Rust,
            LangArg::C => SourceLang::C,
            LangArg::Cpp => SourceLang::Cpp,
            LangArg::Csharp => SourceLang::Csharp,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum TargetArg {
    Native,
    Wasm,
}

impl From<TargetArg> for BridgeTarget {
    fn from(v: TargetArg) -> Self {
        match v {
            TargetArg::Native => BridgeTarget::Native,
            TargetArg::Wasm => BridgeTarget::Wasm,
        }
    }
}

#[derive(Subcommand)]
enum Commands {
    /// Scan Python, typed TypeScript and ESM JavaScript functions and optionally stage a bounded batch of verified ports
    AutoPortProject {
        project_root: PathBuf,
        #[arg(long, conflicts_with="apply")]
        verify: bool,
        #[arg(long, conflicts_with="verify")]
        apply: bool,
        #[arg(long, default_value_t=10)]
        limit: usize,
        #[arg(long, default_value_t=100)]
        iterations: usize,
        #[arg(long, default_value_t=300)]
        timeout: u64,
        #[arg(last=true)]
        verify_cmd: Vec<String>,
    },
    /// Discover and restore unchanged automatic-port source files; preview by default
    AutoPortRecover {
        project_root: PathBuf,
        #[arg(long)]
        apply: bool,
        #[arg(long, default_value_t=100)]
        limit: usize,
        #[arg(long, default_value_t=300)]
        timeout: u64,
    },
    /// Preview or transactionally apply all eligible functions in one source file
    AutoPortFile {
        project_root: PathBuf,
        source_file: String,
        #[arg(long)]
        apply: bool,
        #[arg(long, default_value_t=10)]
        limit: usize,
        #[arg(long, default_value_t=100)]
        iterations: usize,
        #[arg(long, default_value_t=300)]
        timeout: u64,
        #[arg(last=true)]
        verify_cmd: Vec<String>,
    },
    /// Deterministically port a supported Python, TypeScript or JavaScript integer function; defaults to read-only preview
    AutoPort {
        project_root: PathBuf,
        source_file: String,
        symbol: String,
        #[arg(long, conflicts_with="apply")]
        verify: bool,
        #[arg(long, conflicts_with="verify")]
        apply: bool,
        #[arg(long)]
        resume: bool,
        #[arg(long, default_value_t=100)]
        iterations: usize,
        #[arg(long, default_value_t=300)]
        timeout: u64,
        #[arg(last=true)]
        verify_cmd: Vec<String>,
    },
    /// Checks installed `blood` version & probes supported alpha features
    Doctor {
        #[arg(long)]
        json: bool,
        #[arg(long)]
        skip_probes: bool,
        #[arg(long)]
        save: Option<PathBuf>,
    },
    /// Zero-LLM static + profiler hot-path & dependency ranker
    Analyze {
        #[arg(default_value = ".")]
        project_root: PathBuf,
        #[arg(long)]
        lang: Option<LangArg>,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        profile: bool,
        #[arg(last = true)]
        cmd: Vec<String>,
    },
    /// Read migration status and recommended next actions without changing the project
    Plan { #[arg(default_value=".")] project_root: PathBuf, #[arg(long,default_value_t=50)] limit: usize },
    /// Register an explicit native JSONL oracle contract (Rust, C, C++, C#, Go)
    RegisterAdapter { project_root: PathBuf, contract: PathBuf },
    /// Register an unambiguous analyzed unit for recording
    Register { project_root: PathBuf, unit: String },
    /// Captures I/O, errors, & effect traces into lockfile-pinned fixtures
    Record {
        project_root: PathBuf,
        unit: String,
        #[arg(long)]
        from_tests: bool,
        #[arg(long)]
        inputs: Option<PathBuf>,
        #[arg(long, default_value_t = 1000)]
        max_cases: usize,
        #[arg(long)]
        float_tolerance: Option<f64>,
        #[arg(long)]
        json: bool,
        #[arg(last = true)]
        cmd: Vec<String>,
    },
    /// Scaffolds Blood crate + @export C ABI or Micro-Wasm glue + provide {} tests
    Bridge {
        project_root: PathBuf,
        unit: String,
        #[arg(long)]
        target: Option<TargetArg>,
        #[arg(long)]
        verify: bool,
        #[arg(long)]
        refresh_tests: bool,
        #[arg(long)]
        json: bool,
    },
    /// Read-only evidence and GateReceipt freshness check (no Blood compiler needed)
    Audit {
        project_root: PathBuf,
        unit: String,
        #[arg(long)]
        json: bool,
    },
    /// 5-stage verification gate: lockfile + check/test + anti-cheat + 100% diff + verify.spec
    Gate {
        project_root: PathBuf,
        unit: String,
        #[arg(long)]
        verify: bool,
        #[arg(long)]
        release: bool,
        #[arg(long)]
        json: bool,
    },
    /// Differential fuzzing with minimal shrunk counterexamples
    Fuzz {
        project_root: PathBuf,
        unit: String,
        #[arg(long, default_value_t = 100)]
        iterations: usize,
        #[arg(long)]
        shrink: bool,
        #[arg(long)]
        keep: bool,
        #[arg(long, default_value_t = 0)]
        seed: u64,
        #[arg(long)]
        json: bool,
    },
    /// ABBA interleaved end-to-end latency & Wasm size benchmark
    Bench {
        project_root: PathBuf,
        unit: String,
        #[arg(long, default_value_t = 50)]
        iters: u64,
        #[arg(long, default_value_t = 12)]
        samples: usize,
        #[arg(long)]
        json: bool,
    },
    /// Removes legacy path once GateReceipt passes & fallback traffic == 0%
    Lift {
        project_root: PathBuf,
        unit: String,
        #[arg(long)]
        dry_run: bool,
        #[arg(long)]
        json: bool,
        #[arg(last = true)]
        verify_cmd: Vec<String>,
    },
    /// Restore a lifted unit if its source has not changed since cut-over
    Rollback { project_root: PathBuf, unit: String, #[arg(long)] dry_run: bool },
    /// Stateless MCP 2.0 (2026-07-28) server (Tasks + Apps UI + Dynamic Skills)
    Mcp {
        #[arg(long)]
        stdio: bool,
        #[arg(long)]
        http: Option<SocketAddr>,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();

    match cli.cmd {
        Commands::AutoPortProject { project_root, verify, apply, limit, iterations, timeout, verify_cmd } => {
            let mut args = vec!["--project".into(), project_root.to_string_lossy().into_owned(),
                "--limit".into(), limit.to_string(), "--iterations".into(), iterations.to_string(),
                "--timeout".into(), timeout.to_string()];
            if verify { args.push("--verify".into()); }
            if apply { args.push("--apply".into()); }
            if !verify_cmd.is_empty() { args.push("--".into()); args.extend(verify_cmd); }
            let output = autoport_command(&args).map_err(anyhow::Error::msg)?;
            print!("{}", String::from_utf8_lossy(&output.stdout));
            eprint!("{}", String::from_utf8_lossy(&output.stderr));
            if !output.status.success() { std::process::exit(output.status.code().unwrap_or(1)); }
        }
        Commands::AutoPortRecover { project_root, apply, limit, timeout } => {
            let mut args = vec!["--recover-project".into(), project_root.to_string_lossy().into_owned(),
                "--limit".into(), limit.to_string(), "--timeout".into(), timeout.to_string()];
            if apply { args.push("--apply".into()); }
            let output = autoport_command(&args).map_err(anyhow::Error::msg)?;
            print!("{}", String::from_utf8_lossy(&output.stdout));
            eprint!("{}", String::from_utf8_lossy(&output.stderr));
            if !output.status.success() { std::process::exit(output.status.code().unwrap_or(1)); }
        }
        Commands::AutoPortFile { project_root, source_file, apply, limit, iterations, timeout, verify_cmd } => {
            let mut args = vec!["--file".into(), project_root.to_string_lossy().into_owned(), source_file,
                "--limit".into(), limit.to_string(), "--iterations".into(), iterations.to_string(),
                "--timeout".into(), timeout.to_string()];
            if apply { args.push("--apply".into()); }
            if !verify_cmd.is_empty() { args.push("--".into()); args.extend(verify_cmd); }
            let output = autoport_command(&args).map_err(anyhow::Error::msg)?;
            print!("{}", String::from_utf8_lossy(&output.stdout));
            eprint!("{}", String::from_utf8_lossy(&output.stderr));
            if !output.status.success() { std::process::exit(output.status.code().unwrap_or(1)); }
        }
        Commands::AutoPort { project_root, source_file, symbol, verify, apply, resume, iterations, timeout, verify_cmd } => {
            let mut args = vec![project_root.to_string_lossy().into_owned(), source_file, symbol,
                "--iterations".into(), iterations.to_string(), "--timeout".into(), timeout.to_string()];
            if verify { args.push("--verify".into()); }
            if apply { args.push("--apply".into()); }
            if resume { args.push("--resume".into()); }
            if !verify_cmd.is_empty() { args.push("--".into()); args.extend(verify_cmd); }
            let output = autoport_command(&args).map_err(anyhow::Error::msg)?;
            print!("{}", String::from_utf8_lossy(&output.stdout));
            eprint!("{}", String::from_utf8_lossy(&output.stderr));
            if !output.status.success() { std::process::exit(output.status.code().unwrap_or(1)); }
        }
        Commands::Doctor {
            json,
            skip_probes,
            save,
        } => {
            let matrix = match BloodToolchain::discover() {
                Ok(tc) => tc.doctor(!skip_probes),
                Err(_) => missing_toolchain_matrix(),
            };
            if let Some(root) = save {
                let p = state_dir(&root).join(DOCTOR_FILE);
                write_atomic(&p, serde_json::to_string_pretty(&matrix)?.as_bytes())?;
            }
            if json {
                println!("{}", serde_json::to_string_pretty(&matrix)?);
            } else {
                println!(
                    "blood:        {}",
                    matrix.blood_raw_version.as_deref().unwrap_or("NOT FOUND")
                );
                println!(
                    "clang:        {}",
                    matrix.clang_version.as_deref().unwrap_or("NOT FOUND")
                );
                println!(
                    "wasm-ld:      {}",
                    matrix.wasm_ld_version.as_deref().unwrap_or("NOT FOUND")
                );
                println!(
                    "capabilities: json_check={} guide={} native_cdylib={} trap_hook={} wasm_cdylib={} std_tape_vm={} verify_pkg={}",
                    matrix.json_check,
                    matrix.guide,
                    matrix.native_cdylib,
                    matrix.trap_code_hook,
                    matrix.wasm_cdylib,
                    matrix.std_tape_vm,
                    matrix.verify_pkg
                );
                for w in &matrix.warnings {
                    println!("warning: {w}");
                }
            }
        }
        Commands::Analyze {
            project_root,
            lang,
            json,
            profile,
            cmd,
        } => {
            let root = project_root.canonicalize().unwrap_or(project_root);
            let prof_cmd = if profile && !cmd.is_empty() {
                Some(cmd.as_slice())
            } else {
                None
            };
            let report = analyze_project(&root, lang.map(Into::into), prof_cmd)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "Analyzed {} units in {} (profiled={})",
                    report.units.len(),
                    root.display(),
                    report.profiled
                );
                for u in &report.units {
                    let batch = if u.batch_recommended { " [BATCH_RECOMMENDED]" } else { "" };
                    println!(
                        "  {:6.2}  {:<28} {:?} -> {:?}{batch}",
                        u.score, u.slug, u.suitability, u.recommended_target
                    );
                }
            }
        }
        Commands::Plan {project_root,limit} => { println!("{}", serde_json::to_string_pretty(&plan_project(&project_root,limit).map_err(anyhow::Error::msg)?)?); }
        Commands::RegisterAdapter {project_root,contract} => {
            let cfg: blood_anything_core::UnitConfig=serde_json::from_slice(&std::fs::read(contract)?)?;
            blood_anything_core::register_external(&project_root,&cfg)?;
            println!("{}",serde_json::to_string_pretty(&cfg)?);
        }
        Commands::Register {project_root,unit} => { println!("{}", serde_json::to_string_pretty(&register_unit(&project_root,&unit)?)?); }
        Commands::Record {
            project_root,
            unit,
            from_tests,
            inputs,
            max_cases,
            float_tolerance,
            json,
            cmd,
        } => {
            let root = project_root.canonicalize().unwrap_or(project_root);
            let slug = ensure_unit_registered(&root, &unit)?;
            let blood_ver = BloodToolchain::discover()
                .map(|t| t.version)
                .unwrap_or_default();
            let res = record_unit(RecordOptions {
                project_root: &root,
                unit_slug: &slug,
                from_tests_cmd: if from_tests && !cmd.is_empty() {
                    Some(cmd.as_slice())
                } else {
                    None
                },
                inputs_jsonl: inputs.as_deref(),
                max_cases,
                float_tolerance,
                blood_version: &blood_ver,
            })?;
            if json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else {
                println!(
                    "Recorded {} cases and {} effects for `{}` (sha256: {}..)",
                    res.cases_recorded,
                    res.effects_recorded,
                    res.unit_slug,
                    &res.cases_sha256[..12.min(res.cases_sha256.len())]
                );
                for w in &res.secret_warnings {
                    println!("WARNING: {w}");
                }
            }
        }
        Commands::Bridge {
            project_root,
            unit,
            target,
            verify,
            refresh_tests,
            json,
        } => {
            let root = project_root.canonicalize().unwrap_or(project_root);
            let slug = ensure_unit_registered(&root, &unit)?;
            let tc = BloodToolchain::discover().ok();
            if refresh_tests {
                refresh_port_tests(
                    &root,
                    &slug,
                    tc.as_ref().map(|t| t.version.as_str()).unwrap_or("0.0.26"),
                )?;
            }
            let res = scaffold_bridge(&root, &slug, target.map(Into::into), verify, tc.as_ref())?;
            if json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else {
                println!(
                    "Bridged `{}` (target={}) -> {}\n  edit ONLY: {}\n  wrapper:   {}",
                    res.unit_slug,
                    res.target.as_str(),
                    res.pkg_dir,
                    res.port_file,
                    res.wrapper_file
                );
            }
        }
        Commands::Audit { project_root, unit, json } => {
            let report = audit_unit(&project_root, &unit)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("Audit `{}`: evidence={}, receipt={}", report.unit_slug,
                    if report.integrity_ok { "intact" } else { "invalid" },
                    report.receipt_status);
                for failure in &report.failures {
                    println!("  [{}] {}", failure.code, failure.message);
                }
            }
            if !report.integrity_ok {
                std::process::exit(1);
            }
        }
        Commands::Gate {
            project_root,
            unit,
            verify,
            release,
            json,
        } => {
            let root = project_root.canonicalize().unwrap_or(project_root);
            let tc = BloodToolchain::discover().context("blood compiler not found")?;
            let report = run_gate(&root, &unit, &tc, verify, release)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!(
                    "Gate `{}`: {}",
                    report.unit_slug,
                    if report.passed { "PASS" } else { "FAIL" }
                );
                for line in &report.say {
                    println!("  {line}");
                }
                for f in &report.failures {
                    println!("  [{}] ({}) {}", f.code, f.stage, f.message);
                }
            }
            if !report.passed {
                std::process::exit(1);
            }
        }
        Commands::Fuzz {
            project_root,
            unit,
            iterations,
            shrink,
            keep,
            seed,
            json,
        } => {
            let root = project_root.canonicalize().unwrap_or(project_root);
            let tc = BloodToolchain::discover().ok();
            let rep = run_fuzz(&root, &unit, iterations, shrink, keep, seed, tc.as_ref())?;
            if json {
                println!("{}", serde_json::to_string_pretty(&rep)?);
            } else {
                println!(
                    "Fuzz `{}`: {} iterations, {} divergences (blood_shrink_used={})",
                    rep.unit_slug, rep.iterations, rep.divergences_found, rep.blood_shrink_used
                );
                if let Some(ce) = &rep.shrunk_counterexample {
                    println!(
                        "  shrunk {} B -> {} B: {:?}",
                        ce.original_size, ce.shrunk_size, ce.shrunk_args
                    );
                }
            }
        }
        Commands::Bench {
            project_root,
            unit,
            iters,
            samples,
            json,
        } => {
            let root = project_root.canonicalize().unwrap_or(project_root);
            let rep = run_bench(&root, &unit, iters, samples)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&rep)?);
            } else {
                println!(
                    "Bench `{}` ({}): legacy p50={:.1}us | blood p50={:.1}us | linearity_ok={} | {}",
                    rep.unit_slug,
                    rep.target.as_str(),
                    rep.legacy_p50_us,
                    rep.blood_p50_us,
                    rep.linearity_ok,
                    rep.verdict
                );
            }
        }
        Commands::Lift {
            project_root,
            unit,
            dry_run,
            json,
            verify_cmd,
        } => {
            let root = project_root.canonicalize().unwrap_or(project_root);
            let vc = if verify_cmd.is_empty() {
                None
            } else {
                Some(verify_cmd.as_slice())
            };
            let res = run_lift(&root, &unit, vc, dry_run)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else {
                let dry = res.get("dry_run").and_then(|v| v.as_bool()).unwrap_or(false);
                let src = res.get("source_file").and_then(|v| v.as_str()).unwrap_or("");
                if dry {
                    println!("Lift `{unit}` (dry-run): ready to lift `{src}`.");
                } else {
                    let cases = res.get("cases_verified").and_then(|v| v.as_u64()).unwrap_or(0);
                    println!("Lifted `{unit}`: replaced `{src}` ({cases} verified cases).");
                }
            }
        }
        Commands::Rollback { project_root, unit, dry_run } => {
            println!("{}", serde_json::to_string_pretty(&run_rollback(&project_root, &unit, dry_run)?)?);
        }
        Commands::Mcp { stdio, http } => {
            let tc = BloodToolchain::discover().ok();
            let state = McpServerState::new(tc);
            if let Some(addr) = http {
                eprintln!("blood-anything MCP 2.0 (2026-07-28) listening on http://{addr}/mcp");
                run_http(state, addr).await?;
            } else {
                let _ = stdio;
                run_stdio(state).await?;
            }
        }
    }

    Ok(())
}

fn ensure_unit_registered(project_root: &Path, unit_ref: &str) -> Result<String> {
    Ok(register_unit(project_root, unit_ref)?.slug)
}
