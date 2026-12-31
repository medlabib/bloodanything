//! Zero-LLM static (`tree-sitter`) + dynamic profiler (Python PEP 669 `sys.monitoring`,
//! Node V8 `.cpuprofile`, Go `go test -cpuprofile`) hot-path and dependency ranker.

use blood_anything_core::{
    ANALYSIS_FILE, AnalysisReport, AnalyzedUnit, BridgeTarget, FunctionSignature, ParamSignature,
    SCHEMA_VERSION, SourceLang, Suitability, UnitConfig, guard_project_path, load_unit_config, save_unit_config, slugify_unit_id, state_dir, write_atomic,
};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::Path;
use std::process::Command;
use tree_sitter::{Node, Parser};
use walkdir::WalkDir;

#[derive(Debug, thiserror::Error)]
pub enum AnalyzerError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("tree-sitter language error: {0}")]
    TreeSitter(String),
    #[error("core error: {0}")]
    Core(#[from] blood_anything_core::CoreError),
    #[error("unit registration: {0}")]
    Registration(String),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Default, Clone)]
pub struct ProfileEntry {
    pub excl_ns: u64,
    pub call_count: u64,
}

pub fn analyze_project(
    project_root: &Path,
    lang_override: Option<SourceLang>,
    profile_cmd: Option<&[String]>,
) -> Result<AnalysisReport, AnalyzerError> {
    let mut units = Vec::new();
    let mut lang_counts: BTreeMap<String, usize> = BTreeMap::new();

    for entry in WalkDir::new(project_root)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| !should_skip_dir(e.file_name().to_str().unwrap_or("")))
    {
        let entry = match entry {
            Ok(e) => e,
            Err(_) => continue,
        };
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if is_test_or_wrapper_file(file_name) {
            continue;
        }
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        let Some(lang) = SourceLang::from_extension(ext) else {
            continue;
        };
        if let Some(forced) = lang_override
            && forced != lang
        {
            continue;
        }
        let rel = path
            .strip_prefix(project_root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/");
        let src = match fs::read_to_string(path) {
            Ok(s) => s,
            Err(_) => continue,
        };
        *lang_counts.entry(lang.as_str().to_string()).or_default() += 1;

        let parsed_units = match lang {
            SourceLang::Python => analyze_python_file(&rel, &src)?,
            SourceLang::TypeScript | SourceLang::JavaScript => {
                analyze_ts_file(&rel, &src, lang)?
            }
            SourceLang::Go => analyze_go_file(&rel, &src)?,
            _ => Vec::new(), // Native adapters use explicit contracts; no inferred ABI.
        };
        units.extend(parsed_units);
    }

    let dominant_lang = lang_override.or_else(|| {
        lang_counts
            .into_iter()
            .max_by_key(|(_, c)| *c)
            .and_then(|(name, _)| match name.as_str() {
                "python" => Some(SourceLang::Python),
                "typescript" => Some(SourceLang::TypeScript),
                "javascript" => Some(SourceLang::JavaScript),
                "go" => Some(SourceLang::Go),
                _ => None,
            })
    });

    // Optional dynamic profiling pass
    let mut profiled = false;
    let mut prof_cmd_str = None;
    if let Some(cmd) = profile_cmd
        && !cmd.is_empty()
    {
        prof_cmd_str = Some(cmd.join(" "));
        let prof_data = match dominant_lang {
            Some(SourceLang::Python) => run_python_profiler(project_root, cmd),
            Some(SourceLang::TypeScript | SourceLang::JavaScript) => {
                run_node_profiler(project_root, cmd)
            }
            Some(SourceLang::Go) => run_go_profiler(project_root, cmd),
            _ => Ok(HashMap::new()),
        };
        if let Ok(stats) = prof_data {
            profiled = !stats.is_empty();
            for u in &mut units {
                if let Some(st) = stats
                    .get(&u.symbol)
                    .or_else(|| stats.get(&format!("{}:{}", u.file, u.symbol)))
                {
                    u.excl_ns = st.excl_ns;
                    u.call_count = st.call_count;
                }
            }
        }
    }

    // Score & rank units
    for u in &mut units {
        let base_work_us = if profiled && u.excl_ns > 0 {
            (u.excl_ns as f64) / 1000.0
        } else {
            // Static heuristic: LOC + loop nesting weight
            (u.loc as f64) * (1.0 + 0.5 * (u.loop_depth as f64))
        };
        let bridge_cost_us = match u.recommended_target {
            BridgeTarget::Wasm => 2.0,
            BridgeTarget::Native => {
                if u.lang == SourceLang::Go { 5.0 } else { 2.0 }
            }
        };
        if u.call_count > 100 {
            let per_call_us = (u.excl_ns as f64) / 1000.0 / (u.call_count as f64);
            if per_call_us < bridge_cost_us {
                u.batch_recommended = true;
            }
        }
        let purity_mult = match u.suitability {
            Suitability::Pure => 1.0,
            Suitability::CapturableEffects => 0.8,
            Suitability::Keep => 0.1,
            Suitability::Blocked => 0.0,
        };
        let dep_penalty = 1.0 + 0.25 * (u.external_imports.len() as f64);
        let chatter_penalty = if u.batch_recommended { 2.5 } else { 1.0 };
        u.score = (base_work_us * purity_mult) / (dep_penalty * chatter_penalty);
    }

    units.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.unit_id.cmp(&b.unit_id))
    });

    let report = AnalysisReport {
        schema_version: SCHEMA_VERSION,
        project_root: project_root.display().to_string(),
        lang: dominant_lang,
        profiled,
        profile_command: prof_cmd_str,
        units,
    };

    let out_path = state_dir(project_root).join(ANALYSIS_FILE);
    guard_project_path(project_root,&out_path)?;
    let json = serde_json::to_string_pretty(&report)?;
    write_atomic(&out_path, json.as_bytes())?;
    Ok(report)
}

/// Resolve a unique analyzed unit and persist its configuration. Shared by CLI and MCP.
pub fn register_unit(root: &Path, reference: &str) -> Result<UnitConfig, AnalyzerError> {
    let path = state_dir(root).join(ANALYSIS_FILE);
    guard_project_path(root,&path)?;
    let report = if path.exists() {
        serde_json::from_slice::<AnalysisReport>(&fs::read(path)?)?
    } else if let Ok(cfg) = load_unit_config(root, reference) {
        return Ok(cfg);
    } else {
        analyze_project(root, None, None)?
    };
    let exact: Vec<_> = report.units.iter().filter(|u|u.unit_id == reference).collect();
    let matches: Vec<_> = if !exact.is_empty() { exact } else {
        report.units.iter().filter(|u|u.slug==reference || u.symbol==reference).collect()
    };
    let found = match matches.as_slice() {
        [found] => *found,
        [] => return load_unit_config(root, reference).map_err(|_|AnalyzerError::Registration(format!("unit {reference} not found; run analyze"))),
        _ => return Err(AnalyzerError::Registration(format!("ambiguous unit {reference}; use the full unit_id"))),
    };
    if let Ok(cfg) = load_unit_config(root, &found.slug) {
        if cfg.unit_id != found.unit_id {
            return Err(AnalyzerError::Registration("unit slug collision; choose a unique identifier".into()));
        }
        return Ok(cfg);
    }
    let config = UnitConfig { unit_id:found.unit_id.clone(),slug:found.slug.clone(),lang:found.lang,source_file:found.file.clone(),
        symbol:found.symbol.clone(),target:found.recommended_target,functions:found.functions.clone(),detected_effects:found.detected_effects.clone(),
        legacy_loc:found.loc,bridge_artifact:None,wrapper_file:None,is_stateful:found.functions.iter().any(|f|f.is_method),oracle_cmd:None };
    save_unit_config(root,&config)?;
    Ok(config)
}

fn should_skip_dir(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | ".blood-anything"
            | "blood"
            | "node_modules"
            | "target"
            | "__pycache__"
            | ".venv"
            | "venv"
            | ".pytest_cache"
            | "dist"
            | "build"
    )
}

fn is_test_or_wrapper_file(name: &str) -> bool {
    name.starts_with("test_")
        || name.ends_with("_test.py")
        || name.ends_with("_test.go")
        || name.ends_with(".test.ts")
        || name.ends_with(".test.js")
        || name.ends_with(".spec.ts")
        || name.contains("_blood_anything")
        || name.starts_with("ba_")
        || name == "conftest.py"
        || name == "sitecustomize.py"
}

fn analyze_python_file(rel: &str, src: &str) -> Result<Vec<AnalyzedUnit>, AnalyzerError> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_python::LANGUAGE.into())
        .map_err(|e| AnalyzerError::TreeSitter(e.to_string()))?;
    let tree = parser
        .parse(src, None)
        .ok_or_else(|| AnalyzerError::TreeSitter("python parse failed".to_string()))?;
    let root = tree.root_node();
    let bytes = src.as_bytes();

    let mut imports = Vec::new();
    let mut units = Vec::new();

    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        match child.kind() {
            "import_statement" | "import_from_statement" => {
                let text = node_text(child, bytes).trim().to_string();
                imports.push(text);
            }
            "function_definition" | "decorated_definition" => {
                let fn_node = if child.kind() == "decorated_definition" {
                    match child.child_by_field_name("definition") {
                        Some(d) if d.kind() == "function_definition" => d,
                        Some(d) if d.kind() == "class_definition" => {
                            if let Some(u) = build_python_class_unit(rel, d, bytes, &imports) {
                                units.push(u);
                            }
                            continue;
                        }
                        _ => continue,
                    }
                } else {
                    child
                };
                if let Some(u) = build_python_fn_unit(rel, fn_node, bytes, &imports) {
                    units.push(u);
                }
            }
            "class_definition" => {
                if let Some(u) = build_python_class_unit(rel, child, bytes, &imports) {
                    units.push(u);
                }
            }
            _ => {}
        }
    }
    Ok(units)
}

fn build_python_fn_unit(
    rel: &str,
    node: Node,
    bytes: &[u8],
    imports: &[String],
) -> Option<AnalyzedUnit> {
    let name = node.child_by_field_name("name").map(|n| node_text(n, bytes))?;
    if name.starts_with('_') {
        return None;
    }
    let body_text = node_text(node, bytes);
    let start_line = node.start_position().row + 1;
    let end_line = node.end_position().row + 1;
    let loc = end_line.saturating_sub(start_line) + 1;
    let loop_depth = max_loop_depth(node);
    let (effects, suitability, reasons) = classify_python_effects(body_text, imports);

    let mut params = Vec::new();
    if let Some(pnode) = node.child_by_field_name("parameters") {
        let mut pc = pnode.walk();
        for ch in pnode.children(&mut pc) {
            if let Some(p) = parse_py_param(ch, bytes) {
                params.push(p);
            }
        }
    }
    let ret_type = node
        .child_by_field_name("return_type")
        .map(|n| node_text(n, bytes).trim().to_string())
        .unwrap_or_else(|| "Any".to_string());
    let can_throw = body_text.contains("raise ");
    let sig = FunctionSignature {
        name: name.to_string(),
        start_line,
        end_line,
        params,
        return_blood_type: map_type_to_blood(&ret_type),
        return_source_type: ret_type,
        is_async: body_text.trim_start().starts_with("async "),
        is_method: false,
        class_name: None,
        detected_effects: effects.clone(),
        can_throw,
    };

    let unit_id = format!("{rel}::{name}");
    Some(AnalyzedUnit {
        slug: slugify_unit_id(&unit_id),
        unit_id,
        lang: SourceLang::Python,
        file: rel.to_string(),
        symbol: name.to_string(),
        start_line,
        end_line,
        loc,
        suitability,
        reasons,
        detected_effects: effects,
        internal_callees: collect_callees(node, bytes),
        external_imports: imports.to_vec(),
        loop_depth,
        excl_ns: 0,
        call_count: 0,
        batch_recommended: false,
        score: 0.0,
        recommended_target: BridgeTarget::Native,
        functions: vec![sig],
    })
}

fn build_python_class_unit(
    rel: &str,
    node: Node,
    bytes: &[u8],
    imports: &[String],
) -> Option<AnalyzedUnit> {
    let name = node.child_by_field_name("name").map(|n| node_text(n, bytes))?;
    if name.starts_with('_') {
        return None;
    }
    let body_text = node_text(node, bytes);
    let start_line = node.start_position().row + 1;
    let end_line = node.end_position().row + 1;
    let loc = end_line.saturating_sub(start_line) + 1;
    let (effects, suitability, reasons) = classify_python_effects(body_text, imports);

    let mut functions = Vec::new();
    if let Some(body) = node.child_by_field_name("body") {
        let mut bc = body.walk();
        for ch in body.children(&mut bc) {
            if ch.kind() == "function_definition"
                && let Some(mname) = ch.child_by_field_name("name").map(|n| node_text(n, bytes))
            {
                let mut params = Vec::new();
                if let Some(pnode) = ch.child_by_field_name("parameters") {
                    let mut pc = pnode.walk();
                    for p in pnode.children(&mut pc) {
                        if let Some(pp) = parse_py_param(p, bytes)
                            && pp.name != "self"
                        {
                            params.push(pp);
                        }
                    }
                }
                let ret_type = ch
                    .child_by_field_name("return_type")
                    .map(|n| node_text(n, bytes).trim().to_string())
                    .unwrap_or_else(|| "Any".to_string());
                let mt = node_text(ch, bytes);
                functions.push(FunctionSignature {
                    name: format!("{name}.{mname}"),
                    start_line: ch.start_position().row + 1,
                    end_line: ch.end_position().row + 1,
                    params,
                    return_blood_type: map_type_to_blood(&ret_type),
                    return_source_type: ret_type,
                    is_async: mt.trim_start().starts_with("async "),
                    is_method: true,
                    class_name: Some(name.to_string()),
                    detected_effects: effects.clone(),
                    can_throw: mt.contains("raise "),
                });
            }
        }
    }
    if functions.is_empty() {
        return None;
    }
    let unit_id = format!("{rel}::{name}");
    Some(AnalyzedUnit {
        slug: slugify_unit_id(&unit_id),
        unit_id,
        lang: SourceLang::Python,
        file: rel.to_string(),
        symbol: name.to_string(),
        start_line,
        end_line,
        loc,
        suitability,
        reasons,
        detected_effects: effects,
        internal_callees: collect_callees(node, bytes),
        external_imports: imports.to_vec(),
        loop_depth: max_loop_depth(node),
        excl_ns: 0,
        call_count: 0,
        batch_recommended: false,
        score: 0.0,
        recommended_target: BridgeTarget::Native,
        functions,
    })
}

fn parse_py_param(node: Node, bytes: &[u8]) -> Option<ParamSignature> {
    match node.kind() {
        "identifier" => {
            let name = node_text(node, bytes).to_string();
            Some(ParamSignature {
                name,
                source_type: "Any".to_string(),
                blood_type: "std.json.Value".to_string(),
            })
        }
        "typed_parameter" | "typed_default_parameter" | "default_parameter" => {
            let name = node
                .child_by_field_name("name")
                .or_else(|| node.named_child(0))
                .map(|n| node_text(n, bytes).to_string())?;
            let ty = node
                .child_by_field_name("type")
                .map(|n| node_text(n, bytes).trim().to_string())
                .unwrap_or_else(|| "Any".to_string());
            Some(ParamSignature {
                name,
                blood_type: map_type_to_blood(&ty),
                source_type: ty,
            })
        }
        _ => None,
    }
}

fn analyze_ts_file(
    rel: &str,
    src: &str,
    lang: SourceLang,
) -> Result<Vec<AnalyzedUnit>, AnalyzerError> {
    let mut parser = Parser::new();
    let ts_lang = if rel.ends_with(".tsx") || rel.ends_with(".jsx") {
        tree_sitter_typescript::LANGUAGE_TSX.into()
    } else {
        tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()
    };
    parser
        .set_language(&ts_lang)
        .map_err(|e| AnalyzerError::TreeSitter(e.to_string()))?;
    let tree = parser
        .parse(src, None)
        .ok_or_else(|| AnalyzerError::TreeSitter("ts parse failed".to_string()))?;
    let root = tree.root_node();
    let bytes = src.as_bytes();

    let mut imports = Vec::new();
    let mut units = Vec::new();
    let mut cursor = root.walk();

    for child in root.children(&mut cursor) {
        if child.kind() == "import_statement" {
            imports.push(node_text(child, bytes).trim().to_string());
            continue;
        }
        let target_node = if child.kind() == "export_statement" {
            child.child_by_field_name("declaration")
        } else {
            Some(child)
        };
        let Some(decl) = target_node else { continue };
        if decl.kind() == "function_declaration" {
            let Some(name) = decl.child_by_field_name("name").map(|n| node_text(n, bytes)) else {
                continue;
            };
            let body_text = node_text(decl, bytes);
            let start_line = decl.start_position().row + 1;
            let end_line = decl.end_position().row + 1;
            let loc = end_line.saturating_sub(start_line) + 1;
            let (effects, suitability, reasons) = classify_ts_effects(body_text);
            let mut params = Vec::new();
            if let Some(pnode) = decl.child_by_field_name("parameters") {
                let mut pc = pnode.walk();
                for ch in pnode.children(&mut pc) {
                    if matches!(ch.kind(), "required_parameter" | "optional_parameter") {
                        let pname = ch
                            .child_by_field_name("pattern")
                            .map(|n| node_text(n, bytes).to_string())
                            .unwrap_or_default();
                        let pty = ch
                            .child_by_field_name("type")
                            .map(|n| {
                                node_text(n, bytes)
                                    .trim_start_matches(':')
                                    .trim()
                                    .to_string()
                            })
                            .unwrap_or_else(|| "unknown".to_string());
                        if !pname.is_empty() {
                            params.push(ParamSignature {
                                name: pname,
                                blood_type: map_type_to_blood(&pty),
                                source_type: pty,
                            });
                        }
                    }
                }
            }
            let ret_type = decl
                .child_by_field_name("return_type")
                .map(|n| {
                    node_text(n, bytes)
                        .trim_start_matches(':')
                        .trim()
                        .to_string()
                })
                .unwrap_or_else(|| "unknown".to_string());
            let sig = FunctionSignature {
                name: name.to_string(),
                start_line,
                end_line,
                params,
                return_blood_type: map_type_to_blood(&ret_type),
                return_source_type: ret_type,
                is_async: body_text.trim_start().starts_with("async "),
                is_method: false,
                class_name: None,
                detected_effects: effects.clone(),
                can_throw: body_text.contains("throw "),
            };
            let unit_id = format!("{rel}::{name}");
            units.push(AnalyzedUnit {
                slug: slugify_unit_id(&unit_id),
                unit_id,
                lang,
                file: rel.to_string(),
                symbol: name.to_string(),
                start_line,
                end_line,
                loc,
                suitability,
                reasons,
                detected_effects: effects,
                internal_callees: collect_callees(decl, bytes),
                external_imports: imports.clone(),
                loop_depth: max_loop_depth(decl),
                excl_ns: 0,
                call_count: 0,
                batch_recommended: false,
                score: 0.0,
                recommended_target: BridgeTarget::Wasm,
                functions: vec![sig],
            });
        }
    }
    Ok(units)
}

fn analyze_go_file(rel: &str, src: &str) -> Result<Vec<AnalyzedUnit>, AnalyzerError> {
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_go::LANGUAGE.into())
        .map_err(|e| AnalyzerError::TreeSitter(e.to_string()))?;
    let tree = parser
        .parse(src, None)
        .ok_or_else(|| AnalyzerError::TreeSitter("go parse failed".to_string()))?;
    let root = tree.root_node();
    let bytes = src.as_bytes();

    let mut imports = Vec::new();
    let mut units = Vec::new();
    let mut cursor = root.walk();

    for child in root.children(&mut cursor) {
        if child.kind() == "import_declaration" {
            imports.push(node_text(child, bytes).trim().to_string());
            continue;
        }
        if matches!(child.kind(), "function_declaration" | "method_declaration") {
            let Some(name) = child.child_by_field_name("name").map(|n| node_text(n, bytes)) else {
                continue;
            };
            if !name.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                continue;
            }
            let body_text = node_text(child, bytes);
            let start_line = child.start_position().row + 1;
            let end_line = child.end_position().row + 1;
            let loc = end_line.saturating_sub(start_line) + 1;
            let (effects, suitability, reasons) = classify_go_effects(body_text);
            let ret_type = child
                .child_by_field_name("result")
                .map(|n| node_text(n, bytes).trim().to_string())
                .unwrap_or_else(|| "void".to_string());
            let sig = FunctionSignature {
                name: name.to_string(),
                start_line,
                end_line,
                params: Vec::new(),
                return_blood_type: map_type_to_blood(&ret_type),
                return_source_type: ret_type,
                is_async: body_text.contains("go func") || body_text.contains("chan "),
                is_method: child.kind() == "method_declaration",
                class_name: None,
                detected_effects: effects.clone(),
                can_throw: body_text.contains("errors.New") || body_text.contains("fmt.Errorf"),
            };
            let unit_id = format!("{rel}::{name}");
            units.push(AnalyzedUnit {
                slug: slugify_unit_id(&unit_id),
                unit_id,
                lang: SourceLang::Go,
                file: rel.to_string(),
                symbol: name.to_string(),
                start_line,
                end_line,
                loc,
                suitability,
                reasons,
                detected_effects: effects,
                internal_callees: collect_callees(child, bytes),
                external_imports: imports.clone(),
                loop_depth: max_loop_depth(child),
                excl_ns: 0,
                call_count: 0,
                batch_recommended: false,
                score: 0.0,
                recommended_target: BridgeTarget::Native,
                functions: vec![sig],
            });
        }
    }
    Ok(units)
}

fn classify_python_effects(body: &str, _imports: &[String]) -> (Vec<String>, Suitability, Vec<String>) {
    let mut effects = Vec::new();
    let mut reasons = Vec::new();
    if body.contains("eval(") || body.contains("exec(") {
        return (
            effects,
            Suitability::Blocked,
            vec!["uses dynamic eval/exec".to_string()],
        );
    }
    if body.contains("yield ") {
        return (
            effects,
            Suitability::Keep,
            vec!["generator yield across C ABI boundary".to_string()],
        );
    }
    if body.contains("open(") || body.contains(".read_text(") || body.contains(".write_text(") {
        effects.push("fs".to_string());
        reasons.push("captures Fs effect via provide { std.sys.MemFs }".to_string());
    }
    if body.contains("time.time") || body.contains("datetime.now") || body.contains("time_ns") {
        effects.push("clock".to_string());
        reasons.push("captures Clock effect via provide { std.sys.Clock.Fixed }".to_string());
    }
    if body.contains("random.") {
        effects.push("random".to_string());
        reasons.push("captures Random effect via provide { std.sys.Random.Fixed }".to_string());
    }
    if body.contains("os.environ") || body.contains("os.getenv") {
        effects.push("env".to_string());
        reasons.push("captures Env effect via provide { std.sys.Env.Test }".to_string());
    }
    let suit = if effects.is_empty() {
        Suitability::Pure
    } else {
        Suitability::CapturableEffects
    };
    (effects, suit, reasons)
}

fn classify_ts_effects(body: &str) -> (Vec<String>, Suitability, Vec<String>) {
    let mut effects = Vec::new();
    let mut reasons = Vec::new();
    if body.contains("eval(") || body.contains("new Function(") {
        return (
            effects,
            Suitability::Blocked,
            vec!["uses dynamic eval/Function".to_string()],
        );
    }
    if body.contains("document.") || body.contains("window.") || body.contains("useState(") {
        return (
            effects,
            Suitability::Keep,
            vec!["DOM/UI coupled code stays in TS".to_string()],
        );
    }
    if body.contains("readFileSync") || body.contains("writeFileSync") || body.contains("fs.") {
        effects.push("fs".to_string());
        reasons.push("captures Fs effect via provide { std.sys.MemFs }".to_string());
    }
    if body.contains("Date.now") || body.contains("new Date(") {
        effects.push("clock".to_string());
        reasons.push("captures Clock effect via provide { std.sys.Clock.Fixed }".to_string());
    }
    if body.contains("Math.random") {
        effects.push("random".to_string());
        reasons.push("captures Random effect via provide { std.sys.Random.Fixed }".to_string());
    }
    if body.contains("process.env") {
        effects.push("env".to_string());
        reasons.push("captures Env effect via provide { std.sys.Env.Test }".to_string());
    }
    let suit = if effects.is_empty() {
        Suitability::Pure
    } else {
        Suitability::CapturableEffects
    };
    (effects, suit, reasons)
}

fn classify_go_effects(body: &str) -> (Vec<String>, Suitability, Vec<String>) {
    let mut effects = Vec::new();
    let mut reasons = Vec::new();
    if body.contains("os.ReadFile") || body.contains("os.WriteFile") || body.contains("os.Open") {
        effects.push("fs".to_string());
        reasons.push("captures Fs effect via provide { std.sys.MemFs }".to_string());
    }
    if body.contains("time.Now") {
        effects.push("clock".to_string());
        reasons.push("captures Clock effect via provide { std.sys.Clock.Fixed }".to_string());
    }
    if body.contains("os.Getenv") {
        effects.push("env".to_string());
        reasons.push("captures Env effect via provide { std.sys.Env.Test }".to_string());
    }
    if body.contains("sync.Mutex") || body.contains("atomic.") {
        reasons.push("concurrent state candidate for std.hot + verify.spec".to_string());
    }
    let suit = if effects.is_empty() {
        Suitability::Pure
    } else {
        Suitability::CapturableEffects
    };
    (effects, suit, reasons)
}

fn max_loop_depth(node: Node) -> usize {
    let is_loop = matches!(
        node.kind(),
        "for_statement" | "while_statement" | "for_in_statement" | "do_statement"
    );
    let mut child_max = 0usize;
    let mut cursor = node.walk();
    for ch in node.children(&mut cursor) {
        child_max = child_max.max(max_loop_depth(ch));
    }
    child_max + usize::from(is_loop)
}

fn collect_callees(node: Node, bytes: &[u8]) -> Vec<String> {
    let mut out = Vec::new();
    walk_callees(node, bytes, &mut out);
    out.sort();
    out.dedup();
    out
}

fn walk_callees(node: Node, bytes: &[u8], out: &mut Vec<String>) {
    if (node.kind() == "call" || node.kind() == "call_expression")
        && let Some(f) = node.child_by_field_name("function")
    {
        let txt = node_text(f, bytes).trim().to_string();
        if !txt.is_empty() && txt.len() <= 64 {
            out.push(txt);
        }
    }
    let mut cursor = node.walk();
    for ch in node.children(&mut cursor) {
        walk_callees(ch, bytes, out);
    }
}

fn node_text<'a>(node: Node, bytes: &'a [u8]) -> &'a str {
    node.utf8_text(bytes).unwrap_or("")
}

pub fn map_type_to_blood(src_ty: &str) -> String {
    let t = src_ty.trim();
    match t {
        "int" | "i64" | "int64" => "i64".to_string(),
        "float" | "number" | "f64" | "float64" => "f64".to_string(),
        "bool" | "boolean" => "bool".to_string(),
        "str" | "string" => "str".to_string(),
        "bytes" | "Uint8Array" | "[]byte" => "Vec<u8>".to_string(),
        _ if t.starts_with("list[") || t.ends_with("[]") => "Vec<std.json.Value>".to_string(),
        _ if t.starts_with("dict[") || t.starts_with("Record<") || t.starts_with("map[") => {
            "Map<str, std.json.Value>".to_string()
        }
        _ => "std.json.Value".to_string(),
    }
}

fn run_python_profiler(
    project_root: &Path,
    cmd: &[String],
) -> Result<HashMap<String, ProfileEntry>, AnalyzerError> {
    let tmp = tempfile::tempdir()?;
    let out_file = tmp.path().join("py_prof.json");
    let site_py = tmp.path().join("sitecustomize.py");
    let script = r#"
import atexit, json, os, sys, threading, time

_OUT = os.environ.get("BA_PROF_OUT")
_TLS = threading.local()
_LOCK = threading.Lock()
_STATS = {}

def _get_stack():
    st = getattr(_TLS, "stack", None)
    if st is None:
        st = []
        _TLS.stack = st
    return st

if _OUT and hasattr(sys, "monitoring"):
    TOOL = sys.monitoring.OPTIMIZER_ID
    try:
        sys.monitoring.use_tool_id(TOOL, "ba_prof")
    except ValueError:
        TOOL = 3
        sys.monitoring.use_tool_id(TOOL, "ba_prof")

    def _on_start(code, offset):
        fn = code.co_filename
        if "sitecustomize" in fn or "/lib/python" in fn or "site-packages" in fn:
            return sys.monitoring.DISABLE
        _get_stack().append([code.co_name, time.perf_counter_ns(), 0])

    def _on_end(code, offset, retval):
        st = _get_stack()
        if not st:
            return
        name, t0, child_ns = st.pop()
        dt = time.perf_counter_ns() - t0
        if st:
            st[-1][2] += dt
        excl = dt - child_ns
        if excl < 0:
            excl = 0
        with _LOCK:
            entry = _STATS.setdefault(name, {"excl_ns": 0, "call_count": 0})
            entry["excl_ns"] += excl
            entry["call_count"] += 1

    sys.monitoring.register_callback(TOOL, sys.monitoring.events.PY_START, _on_start)
    sys.monitoring.register_callback(TOOL, sys.monitoring.events.PY_RETURN, _on_end)
    sys.monitoring.register_callback(TOOL, sys.monitoring.events.PY_UNWIND, _on_end)
    sys.monitoring.set_events(TOOL, sys.monitoring.events.PY_START | sys.monitoring.events.PY_RETURN | sys.monitoring.events.PY_UNWIND)

    def _dump():
        sys.monitoring.set_events(TOOL, 0)
        with _LOCK:
            snapshot = dict(_STATS)
        with open(_OUT, "w", encoding="utf-8") as f:
            json.dump(snapshot, f)

    atexit.register(_dump)
"#;
    fs::write(&site_py, script)?;
    let existing_pp = std::env::var("PYTHONPATH").unwrap_or_default();
    let new_pp = if existing_pp.is_empty() {
        tmp.path().display().to_string()
    } else {
        format!("{}:{existing_pp}", tmp.path().display())
    };
    let _ = Command::new(&cmd[0])
        .args(&cmd[1..])
        .current_dir(project_root)
        .env("PYTHONPATH", new_pp)
        .env("BA_PROF_OUT", &out_file)
        .output();

    if !out_file.exists() {
        return Ok(HashMap::new());
    }
    let raw: HashMap<String, serde_json::Value> =
        serde_json::from_str(&fs::read_to_string(&out_file)?)?;
    Ok(raw
        .into_iter()
        .map(|(k, v)| {
            (
                k,
                ProfileEntry {
                    excl_ns: v.get("excl_ns").and_then(|x| x.as_u64()).unwrap_or(0),
                    call_count: v.get("call_count").and_then(|x| x.as_u64()).unwrap_or(0),
                },
            )
        })
        .collect())
}

fn run_node_profiler(
    project_root: &Path,
    cmd: &[String],
) -> Result<HashMap<String, ProfileEntry>, AnalyzerError> {
    let tmp = tempfile::tempdir()?;
    let existing_opts = std::env::var("NODE_OPTIONS").unwrap_or_default();
    let new_opts = format!(
        "{existing_opts} --cpu-prof --cpu-prof-dir={}",
        tmp.path().display()
    );
    let _ = Command::new(&cmd[0])
        .args(&cmd[1..])
        .current_dir(project_root)
        .env("NODE_OPTIONS", new_opts)
        .output();

    let mut out: HashMap<String, ProfileEntry> = HashMap::new();
    for entry in fs::read_dir(tmp.path())?.flatten() {
        if entry.path().extension().and_then(|e| e.to_str()) == Some("cpuprofile")
            && let Ok(text) = fs::read_to_string(entry.path())
            && let Ok(json) = serde_json::from_str::<serde_json::Value>(&text)
            && let Some(nodes) = json.get("nodes").and_then(|v| v.as_array())
        {
            for n in nodes {
                let hits = n.get("hitCount").and_then(|v| v.as_u64()).unwrap_or(0);
                if hits == 0 {
                    continue;
                }
                if let Some(name) = n
                    .get("callFrame")
                    .and_then(|cf| cf.get("functionName"))
                    .and_then(|s| s.as_str())
                    && !name.is_empty()
                {
                    let e = out.entry(name.to_string()).or_default();
                    // V8 default sampling interval ~100us
                    e.excl_ns += hits * 100_000;
                    e.call_count += hits;
                }
            }
        }
    }
    Ok(out)
}

fn run_go_profiler(
    project_root: &Path,
    cmd: &[String],
) -> Result<HashMap<String, ProfileEntry>, AnalyzerError> {
    let tmp = tempfile::tempdir()?;
    let prof_path = tmp.path().join("cpu.pb.gz");
    let mut full = cmd.to_vec();
    if cmd.first().map(|s| s.as_str()) == Some("go") && cmd.get(1).map(|s| s.as_str()) == Some("test") {
        full.push(format!("-cpuprofile={}", prof_path.display()));
    }
    let _ = Command::new(&full[0])
        .args(&full[1..])
        .current_dir(project_root)
        .output();

    if !prof_path.exists() {
        return Ok(HashMap::new());
    }
    let out = Command::new("go")
        .args(["tool", "pprof", "-top", "-nodecount=50"])
        .arg(&prof_path)
        .output()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let mut map: HashMap<String, ProfileEntry> = HashMap::new();
    for line in text.lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() >= 6 && (cols[0].ends_with("ms") || cols[0].ends_with('s')) {
            let fn_name = cols[5]
                .rsplit('.')
                .next()
                .unwrap_or(cols[5])
                .to_string();
            let ns = parse_go_dur_ns(cols[0]);
            let e = map.entry(fn_name).or_default();
            e.excl_ns += ns;
            e.call_count += 1;
        }
    }
    Ok(map)
}

fn parse_go_dur_ns(s: &str) -> u64 {
    if let Some(ms) = s.strip_suffix("ms") {
        ms.parse::<f64>().map(|v| (v * 1_000_000.0) as u64).unwrap_or(0)
    } else if let Some(sec) = s.strip_suffix('s') {
        sec.parse::<f64>()
            .map(|v| (v * 1_000_000_000.0) as u64)
            .unwrap_or(0)
    } else {
        0
    }
}
