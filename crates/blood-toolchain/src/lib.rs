//! Discovery, live capability probing, guide extraction, and subprocess runners
//! for the locally installed `blood` compiler toolchain.

use blood_anything_core::CapabilityMatrix;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, thiserror::Error)]
pub enum ToolchainError {
    #[error("blood binary not found (checked BLOOD_BIN, ~/.blood/bin/blood, PATH)")]
    BloodNotFound,
    #[error("command failed ({cmd}): {stderr}")]
    CommandFailed { cmd: String, stderr: String },
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("JSON parse error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BloodCheckReport {
    pub ok: bool,
    pub raw_json: serde_json::Value,
    pub diagnostics: Vec<serde_json::Value>,
    pub exit_code: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BloodTestReport {
    pub ok: bool,
    pub passed: usize,
    pub failed: usize,
    pub skipped: usize,
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
    pub replay_tokens: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct BloodToolchain {
    pub blood_bin: PathBuf,
    pub version: String,
    pub raw_version: String,
}

impl BloodToolchain {
    pub fn discover() -> Result<Self, ToolchainError> {
        let bin = find_blood_bin().ok_or(ToolchainError::BloodNotFound)?;
        let out = Command::new(&bin).arg("--version").output()?;
        let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !out.status.success() || raw.is_empty() {
            let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
            return Err(ToolchainError::CommandFailed {
                cmd: format!("{} --version", bin.display()),
                stderr: err,
            });
        }
        let version = parse_blood_semver(&raw).unwrap_or_else(|| raw.clone());
        Ok(Self {
            blood_bin: bin,
            version,
            raw_version: raw,
        })
    }

    pub fn from_path(blood_bin: PathBuf) -> Result<Self, ToolchainError> {
        let out = Command::new(&blood_bin).arg("--version").output()?;
        let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let version = parse_blood_semver(&raw).unwrap_or_else(|| raw.clone());
        Ok(Self {
            blood_bin,
            version,
            raw_version: raw,
        })
    }

    pub fn guide(&self, topic: Option<&str>) -> Result<String, ToolchainError> {
        let mut cmd = Command::new(&self.blood_bin);
        cmd.arg("guide");
        if let Some(t) = topic {
            cmd.arg(t);
        }
        let out = cmd.output()?;
        if !out.status.success() {
            return Err(ToolchainError::CommandFailed {
                cmd: format!("blood guide {}", topic.unwrap_or("")),
                stderr: String::from_utf8_lossy(&out.stderr).to_string(),
            });
        }
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    }

    pub fn guide_topics(&self) -> Vec<String> {
        match self.guide(Some("list")) {
            Ok(text) => parse_guide_topics(&text),
            Err(_) => Vec::new(),
        }
    }

    /// Runs `blood --json check .` inside `pkg_dir`.
    pub fn check_json(&self, pkg_dir: &Path, target: Option<&str>) -> Result<BloodCheckReport, ToolchainError> {
        let mut cmd = Command::new(&self.blood_bin);
        cmd.current_dir(pkg_dir).args(["--json", "check"]);
        if let Some(t) = target {
            cmd.arg(t);
        } else {
            cmd.arg(".");
        }
        let out = cmd.output()?;
        let exit_code = out.status.code().unwrap_or(-1);
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let raw_json: serde_json::Value = if stdout.is_empty() {
            serde_json::json!({
                "ok": out.status.success(),
                "stderr": String::from_utf8_lossy(&out.stderr).to_string(),
            })
        } else {
            serde_json::from_str(&stdout).unwrap_or_else(|_| {
                serde_json::json!({
                    "ok": out.status.success(),
                    "stdout": stdout,
                    "stderr": String::from_utf8_lossy(&out.stderr).to_string(),
                })
            })
        };
        let ok = raw_json
            .get("ok")
            .and_then(|v| v.as_bool())
            .unwrap_or(out.status.success());
        let diagnostics = raw_json
            .get("diagnostics")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        Ok(BloodCheckReport {
            ok,
            raw_json,
            diagnostics,
            exit_code,
        })
    }

    /// Runs `blood test` inside `pkg_dir`.
    pub fn run_tests(
        &self,
        pkg_dir: &Path,
        extra_args: &[&str],
    ) -> Result<BloodTestReport, ToolchainError> {
        let mut cmd = Command::new(&self.blood_bin);
        cmd.current_dir(pkg_dir).arg("test").args(extra_args);
        let out = cmd.output()?;
        let exit_code = out.status.code().unwrap_or(-1);
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).to_string();
        let combined = format!("{stdout}\n{stderr}");
        let (passed, failed, skipped) = parse_test_counts(&combined);
        let replay_tokens = extract_bt1_tokens(&combined);
        Ok(BloodTestReport {
            ok: out.status.success(),
            passed,
            failed,
            skipped,
            stdout,
            stderr,
            exit_code,
            replay_tokens,
        })
    }

    /// Builds a native shared library (`cdylib`) and optional C header.
    pub fn build_cdylib(
        &self,
        pkg_dir: &Path,
        pkg_name: &str,
        out_lib: &Path,
        out_header: Option<&Path>,
        release: bool,
    ) -> Result<String, ToolchainError> {
        let mut cmd = Command::new(&self.blood_bin);
        cmd.current_dir(pkg_dir).arg("build").arg(pkg_name);
        if release {
            cmd.arg("--release");
        } else {
            cmd.arg("--dev");
        }
        cmd.args(["--emit", "cdylib"]);
        if let Some(h) = out_header {
            cmd.arg("--emit-header").arg(h);
        }
        cmd.arg("-o").arg(out_lib);
        let out = cmd.output()?;
        if !out.status.success() {
            return Err(ToolchainError::CommandFailed {
                cmd: format!("blood build {pkg_name} --emit cdylib"),
                stderr: format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                ),
            });
        }
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    }

    /// Builds a freestanding WebAssembly module (`wasm32-unknown-unknown --emit cdylib`).
    pub fn build_wasm_cdylib(
        &self,
        pkg_dir: &Path,
        pkg_name: &str,
        out_wasm: &Path,
        release: bool,
    ) -> Result<String, ToolchainError> {
        let mut cmd = Command::new(&self.blood_bin);
        cmd.current_dir(pkg_dir).arg("build").arg(pkg_name);
        if release {
            cmd.arg("--release");
        } else {
            cmd.arg("--dev");
        }
        cmd.args(["--target", "wasm32-unknown-unknown", "--emit", "cdylib"]);
        cmd.arg("-o").arg(out_wasm);
        let out = cmd.output()?;
        if !out.status.success() {
            return Err(ToolchainError::CommandFailed {
                cmd: format!("blood build {pkg_name} --target wasm32-unknown-unknown --emit cdylib"),
                stderr: format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&out.stdout),
                    String::from_utf8_lossy(&out.stderr)
                ),
            });
        }
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    }

    /// Probes `blood`, `clang`, `wasm-ld`, `python3`, `node`, `go`, and executes live smoke probes.
    pub fn doctor(&self, run_compile_probes: bool) -> CapabilityMatrix {
        let (clang_bin, clang_version) = probe_tool(&["clang"], "--version");
        let wasm_ld_env = env::var("BLOOD_WASM_LD").ok();
        let (wasm_ld_bin, wasm_ld_version) = if let Some(p) = wasm_ld_env.as_deref() {
            probe_tool(&[p], "--version")
        } else {
            probe_tool(&["wasm-ld", "wasm-ld-18", "wasm-ld-19"], "--version")
        };
        let (python_bin, _) = probe_tool(&["python3", "python"], "--version");
        let (node_bin, _) = probe_tool(&["node"], "--version");
        let (go_bin, _) = probe_tool(&["go"], "version");

        let cache_key = format!(
            "{}|{}|{}",
            self.raw_version,
            clang_version.as_deref().unwrap_or(""),
            wasm_ld_version.as_deref().unwrap_or("")
        );
        if run_compile_probes {
            let cache_file = probe_cache_dir(&self.version).join("doctor.json");
            if let Ok(cached_txt) = fs::read_to_string(&cache_file)
                && let Ok(cached_val) = serde_json::from_str::<serde_json::Value>(&cached_txt)
                && cached_val.get("key").and_then(|v| v.as_str()) == Some(cache_key.as_str())
                && let Some(mat_val) = cached_val.get("matrix")
                && let Ok(mat) = serde_json::from_value::<CapabilityMatrix>(mat_val.clone())
            {
                return mat;
            }
        }

        let guide_topics = self.guide_topics();
        let guide_ok = !guide_topics.is_empty();

        let mut warnings = Vec::new();
        let mut probe_details = BTreeMap::new();

        if clang_bin.is_none() {
            warnings.push("clang not found; native cdylib builds require Clang 16+".to_string());
        }
        if wasm_ld_bin.is_none() {
            warnings.push(
                "wasm-ld not found; install `lld` (e.g. `sudo apt-get install -y lld`) to enable --target wasm"
                    .to_string(),
            );
        }

        let mut json_check = false;
        let mut native_cdylib = false;
        let mut native_header = false;
        let mut trap_code_hook = false;
        let mut wasm_cdylib = false;
        let mut std_tape_vm = false;
        let mut verify_pkg = false;

        if run_compile_probes {
            let probe_root = probe_cache_dir(&self.version);
            if fs::create_dir_all(&probe_root).is_ok() {
                let pkg_dir = probe_root.join("doctor_pkg");
                let _ = fs::create_dir_all(&pkg_dir);
                let manifest = r#"Package {
    name: "ba_doctor"
    src: "."
    caps: []
    test_caps: []
    ffi: Ffi { symbols: ["ba_doctor_*"] }
}
"#;
                let source = r#"namespace ba.doctor;

@export("ba_doctor_add")
pub fn add(a: i64, b: i64) -> i64 {
    a + b
}

test "doctor add" {
    assert add(2i64, 3i64) == 5i64
}

test "doctor tape" (seed: u64, mut t: std.Tape) {
    let x = t.pick(100u64)
    assert x < 100u64
}
"#;
                let _ = fs::write(pkg_dir.join("package.blood"), manifest);
                let _ = fs::write(pkg_dir.join("doctor.blood"), source);

                match self.check_json(&pkg_dir, None) {
                    Ok(rep) => {
                        json_check = rep.ok && rep.raw_json.get("ok").is_some();
                        probe_details.insert(
                            "json_check".to_string(),
                            if json_check {
                                "ok".to_string()
                            } else {
                                format!("failed: {}", rep.raw_json)
                            },
                        );
                    }
                    Err(e) => {
                        probe_details.insert("json_check".to_string(), e.to_string());
                    }
                }

                match self.run_tests(&pkg_dir, &["--engine", "vm", "--seed", "0"]) {
                    Ok(rep) => {
                        std_tape_vm = rep.ok;
                        probe_details.insert(
                            "std_tape_vm".to_string(),
                            if std_tape_vm {
                                format!("ok ({} passed)", rep.passed)
                            } else {
                                format!("failed: {}", rep.stderr.trim())
                            },
                        );
                    }
                    Err(e) => {
                        probe_details.insert("std_tape_vm".to_string(), e.to_string());
                    }
                }

                if clang_bin.is_some() {
                    let lib_path = pkg_dir.join(native_cdylib_filename("ba_doctor"));
                    let hdr_path = pkg_dir.join("ba_doctor.h");
                    match self.build_cdylib(&pkg_dir, "ba_doctor", &lib_path, Some(&hdr_path), false)
                    {
                        Ok(_) => {
                            native_cdylib = lib_path.exists();
                            if hdr_path.exists() {
                                native_header = true;
                                if let Ok(hdr) = fs::read_to_string(&hdr_path) {
                                    trap_code_hook = hdr.contains("blood_last_trap_code");
                                }
                            }
                            probe_details.insert(
                                "native_cdylib".to_string(),
                                format!(
                                    "ok (header={native_header}, trap_hook={trap_code_hook})"
                                ),
                            );
                        }
                        Err(e) => {
                            warnings.push(format!("native cdylib probe failed: {e}"));
                            probe_details.insert("native_cdylib".to_string(), e.to_string());
                        }
                    }
                }

                if wasm_ld_bin.is_some() {
                    let wasm_path = pkg_dir.join("ba_doctor.wasm");
                    match self.build_wasm_cdylib(&pkg_dir, "ba_doctor", &wasm_path, false) {
                        Ok(_) => {
                            wasm_cdylib = wasm_path.exists();
                            let bytes = fs::metadata(&wasm_path).map(|m| m.len()).unwrap_or(0);
                            probe_details
                                .insert("wasm_cdylib".to_string(), format!("ok ({bytes} bytes)"));
                        }
                        Err(e) => {
                            warnings.push(format!("wasm32 probe failed: {e}"));
                            probe_details.insert("wasm_cdylib".to_string(), e.to_string());
                        }
                    }
                }

                // Check verify package availability via `blood pkg search verify`
                if let Ok(out) = Command::new(&self.blood_bin)
                    .current_dir(&pkg_dir)
                    .args(["pkg", "search", "verify"])
                    .output()
                {
                    let txt = String::from_utf8_lossy(&out.stdout);
                    verify_pkg = out.status.success() && txt.contains("verify");
                    probe_details.insert(
                        "verify_pkg".to_string(),
                        if verify_pkg {
                            "available in blood pkg catalog".to_string()
                        } else {
                            "not found in catalog".to_string()
                        },
                    );
                }
            }
        }

        let all_probes_passed = if run_compile_probes {
            json_check && guide_ok && native_cdylib && native_header && trap_code_hook && std_tape_vm && (wasm_ld_bin.is_none() || wasm_cdylib)
        } else {
            guide_ok
        };

        let matrix = CapabilityMatrix {
            blood_bin: Some(self.blood_bin.display().to_string()),
            blood_version: Some(self.version.clone()),
            blood_raw_version: Some(self.raw_version.clone()),
            clang_bin,
            clang_version: clang_version.clone(),
            wasm_ld_bin,
            wasm_ld_version: wasm_ld_version.clone(),
            python_bin,
            node_bin,
            go_bin,
            json_check,
            guide: guide_ok,
            guide_topics,
            native_cdylib,
            native_header,
            trap_code_hook,
            wasm_cdylib,
            std_tape_vm,
            verify_pkg,
            all_probes_passed,
            warnings,
            probe_details,
        };

        if run_compile_probes {
            let probe_root = probe_cache_dir(&self.version);
            let _ = fs::create_dir_all(&probe_root);
            let cache_key = format!(
                "{}|{}|{}",
                self.raw_version,
                clang_version.as_deref().unwrap_or(""),
                wasm_ld_version.as_deref().unwrap_or("")
            );
            let payload = serde_json::json!({
                "key": cache_key,
                "matrix": &matrix,
            });
            if let Ok(txt) = serde_json::to_string_pretty(&payload) {
                let _ = fs::write(probe_root.join("doctor.json"), txt);
            }
        }

        matrix
    }
}

pub fn missing_toolchain_matrix() -> CapabilityMatrix {
    let (clang_bin, clang_version) = probe_tool(&["clang"], "--version");
    let (wasm_ld_bin, wasm_ld_version) = probe_tool(&["wasm-ld", "wasm-ld-18"], "--version");
    let (python_bin, _) = probe_tool(&["python3", "python"], "--version");
    let (node_bin, _) = probe_tool(&["node"], "--version");
    let (go_bin, _) = probe_tool(&["go"], "version");
    CapabilityMatrix {
        blood_bin: None,
        blood_version: None,
        blood_raw_version: None,
        clang_bin,
        clang_version,
        wasm_ld_bin,
        wasm_ld_version,
        python_bin,
        node_bin,
        go_bin,
        json_check: false,
        guide: false,
        guide_topics: Vec::new(),
        native_cdylib: false,
        native_header: false,
        trap_code_hook: false,
        wasm_cdylib: false,
        std_tape_vm: false,
        verify_pkg: false,
        all_probes_passed: false,
        warnings: vec![
            "blood compiler not found; install from https://blood-lang.org/install.sh".to_string(),
        ],
        probe_details: BTreeMap::new(),
    }
}

pub fn native_cdylib_filename(name: &str) -> String {
    if cfg!(target_os = "macos") {
        format!("lib{name}.dylib")
    } else if cfg!(target_os = "windows") {
        format!("{name}.dll")
    } else {
        format!("lib{name}.so")
    }
}

pub fn find_blood_bin() -> Option<PathBuf> {
    if let Ok(explicit) = env::var("BLOOD_BIN")
        && !explicit.is_empty()
    {
        let p = PathBuf::from(explicit);
        if p.exists() {
            return Some(p);
        }
    }
    if let Ok(home) = env::var("HOME") {
        let candidate = PathBuf::from(home).join(".blood/bin/blood");
        if candidate.exists() {
            return Some(candidate);
        }
    }
    which("blood")
}

fn which(name: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn probe_tool(names: &[&str], version_flag: &str) -> (Option<String>, Option<String>) {
    for name in names {
        let path = if Path::new(name).is_absolute() {
            let p = PathBuf::from(name);
            if p.exists() { Some(p) } else { None }
        } else {
            which(name)
        };
        if let Some(p) = path {
            let ver = Command::new(&p)
                .arg(version_flag)
                .output()
                .ok()
                .and_then(|o| {
                    let s = String::from_utf8_lossy(&o.stdout);
                    let first = s.lines().next().unwrap_or("").trim().to_string();
                    if first.is_empty() {
                        let se = String::from_utf8_lossy(&o.stderr);
                        let efirst = se.lines().next().unwrap_or("").trim().to_string();
                        if efirst.is_empty() { None } else { Some(efirst) }
                    } else {
                        Some(first)
                    }
                });
            return (Some(p.display().to_string()), ver);
        }
    }
    (None, None)
}

fn probe_cache_dir(version: &str) -> PathBuf {
    if let Ok(xdg) = env::var("XDG_CACHE_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg)
            .join("blood-anything")
            .join("probes")
            .join(version);
    }
    if let Ok(home) = env::var("HOME") {
        return PathBuf::from(home)
            .join(".cache")
            .join("blood-anything")
            .join("probes")
            .join(version);
    }
    env::temp_dir().join("blood-anything-probes").join(version)
}

pub fn parse_blood_semver(raw: &str) -> Option<String> {
    for token in raw.split_whitespace() {
        let clean = token.trim_start_matches('v');
        let parts: Vec<&str> = clean.split('.').collect();
        if parts.len() == 3 && parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())) {
            return Some(clean.to_string());
        }
    }
    None
}

fn parse_guide_topics(text: &str) -> Vec<String> {
    let mut topics = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("Usage") || trimmed.starts_with("usage") {
            continue;
        }
        if let Some(first) = trimmed.split_whitespace().next()
            && first.chars().all(|c| c.is_ascii_lowercase() || c == '_' || c == '-')
            && first.len() >= 2
            && !topics.contains(&first.to_string())
        {
            topics.push(first.to_string());
        }
    }
    topics
}

fn parse_test_counts(output: &str) -> (usize, usize, usize) {
    let mut passed = 0usize;
    let mut failed = 0usize;
    let mut skipped = 0usize;
    for line in output.lines() {
        let lower = line.to_ascii_lowercase();
        let tokens: Vec<&str> = lower.split_whitespace().collect();
        for tok in &tokens {
            if let Some((k, v)) = tok.split_once('=')
                && let Ok(n) = v.trim_matches(|c: char| !c.is_ascii_digit()).parse::<usize>()
            {
                match k {
                    "passed" => passed = passed.max(n),
                    "failed" => failed = failed.max(n),
                    "skipped" => skipped = skipped.max(n),
                    _ => {}
                }
            }
        }
        for i in 1..tokens.len() {
            let word = tokens[i].trim_matches(|c: char| !c.is_ascii_alphabetic());
            if let Ok(n) = tokens[i - 1]
                .trim_matches(|c: char| !c.is_ascii_digit())
                .parse::<usize>()
            {
                match word {
                    "passed" => passed = passed.max(n),
                    "failed" => failed = failed.max(n),
                    "skipped" => skipped = skipped.max(n),
                    _ => {}
                }
            }
        }
    }
    (passed, failed, skipped)
}

fn extract_bt1_tokens(output: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for word in output.split(|c: char| c.is_whitespace() || c == '\'' || c == '"' || c == ',' || c == ')') {
        if word.starts_with("bt1_") && word.len() > 8 && !tokens.contains(&word.to_string()) {
            tokens.push(word.to_string());
        }
    }
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_blood_semver() {
        assert_eq!(
            parse_blood_semver("blood 0.0.26 (#9278c48e, store vintage #33f2e756)"),
            Some("0.0.26".to_string())
        );
    }

    #[test]
    fn extracts_bt1_replay_tokens() {
        let sample = "failed: assertion_failed\nreplay: blood test --replay bt1_abc123def456";
        assert_eq!(extract_bt1_tokens(sample), vec!["bt1_abc123def456"]);
    }

    #[test]
    fn parses_test_summary_counts() {
        let (p, f, s) = parse_test_counts("result: 12 passed, 1 failed, 2 skipped");
        assert_eq!((p, f, s), (12, 1, 2));
    }
}
