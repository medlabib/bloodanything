//! Transactional, syntax-aware function-body replacement. No whole-file rewrites.
use super::FuzzerError;
use blood_anything_core::{
    BridgeTarget, ManifestLock, SourceLang, UnitConfig, load_unit_config, sha256_bytes,
    sha256_file, unit_dir, write_atomic,
};
use blood_anything_gate::check_receipt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fs, path::{Component, Path, PathBuf}, process::Command};
use tree_sitter::{Node, Parser};

fn fail(message: impl Into<String>) -> FuzzerError { FuzzerError::Failed(message.into()) }

fn checked_file(root: &Path, relative: &str) -> Result<PathBuf, FuzzerError> {
    let path = Path::new(relative);
    if path.components().any(|c| !matches!(c, Component::Normal(_))) || relative.is_empty() {
        return Err(fail("expected a project-relative file path"));
    }
    let resolved = root.join(path).canonicalize()?;
    if !resolved.starts_with(root.canonicalize()?) || !resolved.is_file() {
        return Err(fail("file must belong to the project"));
    }
    Ok(resolved)
}

fn ident(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c == '_' || c.is_ascii_alphabetic())
        && chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
}

fn text<'a>(node: Node, src: &'a str) -> &'a str { &src[node.byte_range()] }

/// Accept only named, simple positional/defaulted parameters; keep the original
/// declaration, annotations and default values intact.
fn parameters(node: Node, src: &str, python: bool) -> Result<Vec<String>, FuzzerError> {
    let params = node.child_by_field_name("parameters").ok_or_else(|| fail("missing parameter list"))?;
    let mut cursor = params.walk();
    let mut names = Vec::new();
    for p in params.named_children(&mut cursor) {
        if p.kind() == "comment" { continue; }
        let name = if p.kind() == "identifier" { Some(p) }
        else if python && matches!(p.kind(), "typed_parameter"|"typed_default_parameter"|"default_parameter") {
            p.child_by_field_name("name").or_else(|| p.named_child(0))
        } else if !python && matches!(p.kind(), "required_parameter"|"optional_parameter") {
            p.child_by_field_name("pattern")
        } else { None };
        let Some(n) = name.filter(|n| n.kind() == "identifier") else {
            return Err(fail("variadic, destructured or unsupported parameters require manual cut-over"));
        };
        let s = text(n, src);
        if !ident(s) || s == "this" { return Err(fail("unsupported parameter name")); }
        names.push(s.to_string());
    }
    Ok(names)
}

fn replacement(src: &str, unit: &UnitConfig) -> Result<String, FuzzerError> {
    let python = unit.lang == SourceLang::Python;
    if !(python && unit.target == BridgeTarget::Native
        || matches!(unit.lang, SourceLang::TypeScript | SourceLang::JavaScript) && unit.target == BridgeTarget::Wasm)
    {
        return Err(fail("automatic lift is supported for Python/native and TS/JS ESM/Wasm; use a reviewed manual integration for this target"));
    }
    if unit.is_stateful || unit.functions.is_empty() || unit.functions.iter().any(|f| f.is_method) {
        return Err(fail("stateful units, methods and empty units require manual cut-over"));
    }
    let wrapper = unit.wrapper_file.as_deref().ok_or_else(|| fail("missing wrapper"))?;
    let mut parser = Parser::new();
    let lang = if python { tree_sitter_python::LANGUAGE.into() }
        else if unit.source_file.ends_with(".tsx") || unit.source_file.ends_with(".jsx") {
            tree_sitter_typescript::LANGUAGE_TSX.into()
        } else { tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into() };
    parser.set_language(&lang).map_err(|e| fail(e.to_string()))?;
    let tree = parser.parse(src, None).ok_or_else(|| fail("source parse failed"))?;
    let root = tree.root_node();
    if root.has_error() { return Err(fail("source contains syntax errors")); }
    if !python && (unit.source_file.ends_with(".cjs") || unit.source_file.ends_with(".cts")
        || src.contains("module.exports") || src.contains("require(")) {
        return Err(fail("CommonJS cut-over requires manual integration"));
    }
    let alias = format!("__ba_{}", unit.slug);
    if !ident(&alias) || src.contains(&alias) { return Err(fail("bridge alias collides with source")); }
    let module = if python {
        let m = wrapper.strip_suffix(".py").ok_or_else(|| fail("expected Python wrapper"))?.replace('/', ".");
        if !m.split('.').all(ident) { return Err(fail("wrapper module is not an importable path")); }
        m
    } else {
        let depth = Path::new(&unit.source_file).parent().map_or(0, |p| p.components().count());
        format!("{}{}", if depth == 0 {"./".into()} else {"../".repeat(depth)}, wrapper)
    };
    let mut edits = Vec::new();
    let mut cursor = root.walk();
    let nodes: Vec<Node> = root.named_children(&mut cursor).collect();
    for f in &unit.functions {
        if !ident(&f.name) || python && f.is_async { return Err(fail("unsupported function signature")); }
        let matches: Vec<Node> = nodes.iter().filter_map(|n| {
            let node = if !python && n.kind() == "export_statement" { n.child_by_field_name("declaration")? } else { *n };
            if node.kind() != if python {"function_definition"} else {"function_declaration"} { return None; }
            let name = node.child_by_field_name("name")?;
            (text(name, src) == f.name).then_some(node)
        }).collect();
        let [node] = matches.as_slice() else { return Err(fail(format!("expected one top-level declaration for {}", f.name))); };
        if node.start_position().row + 1 != f.start_line || node.end_position().row + 1 != f.end_line {
            return Err(fail(format!("function {} span changed; analyze and record again", f.name)));
        }
        let names = parameters(*node, src, python)?;
        if names != f.params.iter().map(|p| p.name.clone()).collect::<Vec<_>>() {
            return Err(fail(format!("function {} parameters differ from unit config", f.name)));
        }
        let body = node.child_by_field_name("body").ok_or_else(|| fail("missing function body"))?;
        // Yield changes the call ABI to iterator/generator semantics. Refuse instead of silently replacing it.
        let mut stack = vec![body];
        while let Some(n) = stack.pop() {
            if matches!(n.kind(), "yield" | "yield_expression") { return Err(fail("generator cut-over requires manual integration")); }
            let mut c = n.walk();
            stack.extend(n.named_children(&mut c));
        }
        let args = if names.is_empty() { String::new() } else { format!(", {}", names.join(", ")) };
        let name = serde_json::to_string(&f.name)?;
        let new_body = if python {
            let line_start = src[..body.start_byte()].rfind('\n').map_or(0, |i| i+1);
            let indent = &src[line_start..body.start_byte()];
            if indent.is_empty() || !indent.chars().all(|c| c == ' ' || c == '\t') {
                return Err(fail("one-line Python bodies require manual cut-over"));
            }
            // Preserve a function docstring when present.
            let doc = body.named_child(0).filter(|n| n.kind()=="expression_statement")
                .and_then(|n| n.named_child(0)).filter(|n| matches!(n.kind(),"string"|"concatenated_string"))
                .map(|n| format!("{}\n{indent}", text(n,src))).unwrap_or_default();
            format!("{doc}from {module} import call_blood as {alias}, BloodPortedError as {alias}_error\n{indent}try:\n{indent}    return {alias}({name}{args})\n{indent}except {alias}_error as {alias}_exc:\n{indent}    {alias}_types = {{\"ValueError\": ValueError, \"TypeError\": TypeError, \"KeyError\": KeyError, \"RuntimeError\": RuntimeError}}\n{indent}    {alias}_cls = {alias}_types.get({alias}_exc.error_type)\n{indent}    if {alias}_cls is not None:\n{indent}        raise {alias}_cls({alias}_exc.message) from None\n{indent}    raise")
        } else {
            let call = if f.is_async {"async"} else {"sync"};
            format!("{{\n  return {alias}_{call}({name}{args});\n}}")
        };
        edits.push((body.start_byte(), body.end_byte(), new_body));
    }
    edits.sort_by_key(|e| std::cmp::Reverse(e.0));
    let mut out = src.to_string();
    let mut previous_start = src.len();
    for (start,end,body) in edits {
        if end > previous_start { return Err(fail("overlapping function ranges")); }
        out.replace_range(start..end, &body);
        previous_start = start;
    }
    if !python {
        let path = serde_json::to_string(&module)?;
        out.push_str(&format!("\nimport {{ callBlood as {alias}_async, callBloodSync as {alias}_sync }} from {path};\n"));
    }
    let rewritten = parser.parse(&out,None).ok_or_else(||fail("rewritten source parse failed"))?;
    if rewritten.root_node().has_error() { return Err(fail("rewritten source has syntax errors")); }
    Ok(out)
}

#[derive(Serialize, Deserialize)]
struct Backup {
    source_file: String,
    original: String,
    before_sha256: String,
    after_sha256: String,
}

fn replace_file(path: &Path, content: &str) -> Result<(),FuzzerError> {
    let permissions = fs::metadata(path)?.permissions();
    write_atomic(path, content.as_bytes())?;
    fs::set_permissions(path, permissions)?;
    Ok(())
}

pub fn run_lift(root: &Path, slug: &str, verify_cmd: Option<&[String]>, dry_run: bool) -> Result<Value,FuzzerError> {
    let unit = load_unit_config(root, slug)?;
    // Auto-generated ports have a bounded input contract and intentionally
    // retain the original body outside it. Generic lift removes that guard.
    let autoport_marker = unit_dir(root, slug).join("autoport.json");
    let autoport_header = fs::read_to_string(blood_anything_core::blood_pkg_dir(root, slug).join("port.blood"))
        .is_ok_and(|s| s.starts_with("// Deterministically lowered from Python source;") || s.starts_with("// Deterministically lowered from TypeScript source;") || s.starts_with("// Deterministically lowered from JavaScript source;") || ["Go","C","C++","Rust","C#"].iter().any(|label|s.starts_with(&format!("// Deterministically lowered from {label} source;"))));
    if autoport_marker.exists() || autoport_header {
        return Err(fail("automatic ports require guarded auto-port --apply --resume with a verification command; generic lift would remove the input-domain fallback"));
    }
    let lock = ManifestLock::load(root)?;
    check_receipt(root, slug, &unit, &lock).map_err(fail)?;
    let source = checked_file(root, &unit.source_file)?;
    checked_file(root, unit.wrapper_file.as_deref().ok_or_else(||fail("missing wrapper"))?)?;
    let original = fs::read_to_string(&source)?;
    let next = replacement(&original, &unit)?;
    let before_sha256 = sha256_bytes(original.as_bytes());
    let after_sha256 = sha256_bytes(next.as_bytes());
    let backup_path = unit_dir(root,slug).join("lift-backup.json");
    if backup_path.exists() { return Err(fail("an existing lift backup must be rolled back or archived manually first")); }
    if dry_run {
        return Ok(json!({"unit_slug":slug,"dry_run":true,"ready_to_lift":true,"source_file":unit.source_file,
            "wrapper_file":unit.wrapper_file,"before_sha256":before_sha256,"after_sha256":after_sha256,
            "functions":unit.functions.iter().map(|f| &f.name).collect::<Vec<_>>(),"verification_required":true}));
    }
    let cmd = verify_cmd.filter(|c| !c.is_empty()).ok_or_else(||fail("actual lift requires a verification command after --"))?;
    // Persist recovery information before touching legacy source.
    let backup = Backup {source_file:unit.source_file.clone(),original,before_sha256,after_sha256};
    write_atomic(&backup_path,&serde_json::to_vec_pretty(&backup)?)?;
    replace_file(&source,&next)?;
    let result = Command::new(&cmd[0]).args(&cmd[1..]).current_dir(root).output();
    let verified = result.as_ref().is_ok_and(|r| r.status.success())
        && sha256_file(&source).is_ok_and(|h|h==backup.after_sha256);
    if !verified {
        replace_file(&source,&backup.original)?;
        fs::remove_file(&backup_path)?;
        return Err(fail(format!("verification failed; restored original source: {}",match result {
            Ok(r)=>String::from_utf8_lossy(&r.stderr).into_owned(), Err(e)=>e.to_string()
        })));
    }
    Ok(json!({"unit_slug":slug,"lifted":true,"source_file":unit.source_file,
        "cases_verified":lock.units[slug].case_count,"backup_file":backup_path,"verified":true}))
}

pub fn run_rollback(root: &Path, slug: &str, dry_run: bool) -> Result<Value,FuzzerError> {
    let unit = load_unit_config(root,slug)?;
    let path = unit_dir(root,slug).join("lift-backup.json");
    let backup: Backup = serde_json::from_slice(&fs::read(&path)?)?;
    if backup.source_file != unit.source_file || sha256_bytes(backup.original.as_bytes()) != backup.before_sha256 {
        return Err(fail("backup integrity failed"));
    }
    let source = checked_file(root,&backup.source_file)?;
    if sha256_file(&source)? != backup.after_sha256 { return Err(fail("source changed after lift; refusing to overwrite subsequent edits")); }
    if !dry_run {
        replace_file(&source,&backup.original)?;
        fs::remove_file(path)?;
    }
    Ok(json!({"unit_slug":slug,"dry_run":dry_run,"rolled_back":!dry_run,"source_file":backup.source_file}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use blood_anything_core::{FunctionSignature,ParamSignature};
    fn unit(lang:SourceLang, source:&str, wrapper:&str, start:usize,end:usize) -> UnitConfig {
        UnitConfig {unit_id:"demo".into(),slug:"demo".into(),lang,source_file:source.into(),symbol:"work".into(),
            target:lang.default_bridge_target(),functions:vec![FunctionSignature{
                name:"work".into(),start_line:start,end_line:end,params:vec![ParamSignature{name:"x".into(),source_type:"int".into(),blood_type:"i64".into()}],
                return_source_type:"int".into(),return_blood_type:"i64".into(),is_async:false,is_method:false,class_name:None,detected_effects:vec![],can_throw:false}],
            detected_effects:vec![],legacy_loc:2,bridge_artifact:None,wrapper_file:Some(wrapper.into()),is_stateful:false,oracle_cmd:None}
    }
    #[test] fn python_preserves_siblings_and_signature() {
        let src="from __future__ import annotations\nCONST = 9\n\ndef work(x: int = 2) -> int:\n    \"doc\"\n    return x + CONST\n\ndef sibling():\n    return CONST\n";
        let out=replacement(src,&unit(SourceLang::Python,"demo.py","blood/demo/wrapper.py",4,6)).unwrap();
        assert!(out.contains("def work(x: int = 2) -> int:\n    \"doc\""));
        assert!(out.contains("def sibling():\n    return CONST"));
        assert!(out.starts_with("from __future__ import annotations\nCONST = 9"));
    }
    #[test] fn ts_preserves_signature_and_resolves_nested_wrapper() {
        let src="export function work(x: number = 1): number {\n  return x + 1;\n}\nexport const other = 42;\n";
        let out=replacement(src,&unit(SourceLang::TypeScript,"src/demo.ts","blood/demo/wrapper.mjs",1,3)).unwrap();
        assert!(out.contains("export function work(x: number = 1): number"));
        assert!(out.contains("export const other = 42;"));
        assert!(out.contains("../blood/demo/wrapper.mjs"));
    }
    #[test] fn rejects_stale_ranges_and_unsupported_signatures() {
        let src="def work(*x):\n    return x\n";
        assert!(replacement(src,&unit(SourceLang::Python,"demo.py","blood/demo/wrapper.py",1,2)).is_err());
        assert!(replacement("def work(x):\n    return x\n",&unit(SourceLang::Python,"demo.py","blood/demo/wrapper.py",2,3)).is_err());
    }
    #[test] fn autoport_cannot_use_unguarded_lift() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let u = unit(SourceLang::Python,"demo.py","blood/demo/wrapper.py",1,2);
        blood_anything_core::save_unit_config(root,&u).unwrap();
        let marker = unit_dir(root,&u.slug).join("autoport.json");
        write_atomic(&marker,b"{}").unwrap();
        assert!(run_lift(root,&u.slug,None,true).unwrap_err().to_string().contains("guarded auto-port"));
        fs::remove_file(marker).unwrap();
        let port = blood_anything_core::blood_pkg_dir(root,&u.slug).join("port.blood");
        for lang in ["Python", "TypeScript", "JavaScript"] {
            write_atomic(&port,format!("// Deterministically lowered from {lang} source; never derived from test outcomes.\n").as_bytes()).unwrap();
            assert!(run_lift(root,&u.slug,None,true).unwrap_err().to_string().contains("guarded auto-port"));
        }
    }
    #[test] fn rollback_refuses_later_edits_and_restores_exact_original() {
        let tmp=tempfile::tempdir().unwrap();
        let root=tmp.path();
        let u=unit(SourceLang::Python,"demo.py","blood/demo/wrapper.py",1,2);
        blood_anything_core::save_unit_config(root,&u).unwrap();
        let original="def work(x):\n    return x\n";
        let changed="def work(x):\n    return x+1\n";
        let backup=Backup{source_file:u.source_file.clone(),original:original.into(),before_sha256:sha256_bytes(original.as_bytes()),after_sha256:sha256_bytes(changed.as_bytes())};
        let path=unit_dir(root,&u.slug).join("lift-backup.json");
        write_atomic(&path,&serde_json::to_vec(&backup).unwrap()).unwrap();
        let src=root.join(&u.source_file);
        fs::write(&src,"later edit").unwrap();
        assert!(run_rollback(root,&u.slug,false).is_err());
        fs::write(&src,changed).unwrap();
        assert_eq!(run_rollback(root,&u.slug,true).unwrap()["dry_run"],true);
        assert_eq!(fs::read_to_string(&src).unwrap(),changed);
        run_rollback(root,&u.slug,false).unwrap();
        assert_eq!(fs::read_to_string(&src).unwrap(),original);
        assert!(!path.exists());
    }

}
