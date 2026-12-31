//! Stateless MCP 2.0 (`2026-07-28`) server for `blood-anything`.
//!
//! Implements:
//! - Stateless core (`server/discover`, no `initialize` handshake, no session IDs,
//!   per-request `_meta["io.modelcontextprotocol/protocolVersion"]`, explicit `project_root`)
//! - `io.modelcontextprotocol/tasks` (SEP-2663: durable tasks on disk, `resultType: "task"`,
//!   inline `tasks/get` result, `input_required` pause + `tasks/update` resume, `tasks/cancel`)
//! - `io.modelcontextprotocol/ui` (`ui://blood-anything/cockpit`, `text/html;profile=mcp-app`)
//! - `io.modelcontextprotocol/skills` (`skills/list`, `skills/get`, `resources/read` with
//!   full SHA-256 manifests and live `blood guide` documentation injected from local toolchain)
//! - SEP-2164 error code `-32602` for missing resources/tasks/skills.

use axum::{
    Json, Router,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::post,
};
use blood_anything_analyzer::{analyze_project, register_unit};
mod plan;
mod autoport;
pub use autoport::autoport_command;
pub use plan::plan_project;
use blood_anything_bridge::scaffold_bridge;
use blood_anything_core::{
    BridgeTarget, SourceLang, guard_project_path, read_to_string, sha256_bytes, tasks_dir,
    write_atomic,
};
use blood_anything_fuzzer::{run_bench, run_fuzz, run_lift, run_rollback};
use blood_anything_gate::{audit_unit, run_gate};
use blood_anything_recorder::{RecordOptions, record_unit};
use blood_anything_toolchain::{BloodToolchain, missing_toolchain_matrix};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio_util::sync::CancellationToken;

use uuid::Uuid;

pub const MCP_PROTOCOL_VERSION: &str = "2026-07-28";
pub const COCKPIT_URI: &str = "ui://blood-anything/cockpit";
pub const COCKPIT_MIME: &str = "text/html;profile=mcp-app";
pub const COCKPIT_HTML: &str = include_str!("../../../ui/cockpit.html");

const CORE_SKILL_MD: &str = include_str!("../../../skills/SKILL.md");
const PY_SKILL_MD: &str = include_str!("../../../skills/langs/port-python-to-blood.md");
const TS_SKILL_MD: &str = include_str!("../../../skills/langs/port-ts-to-blood.md");
const GO_SKILL_MD: &str = include_str!("../../../skills/langs/port-go-to-blood.md");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillFileEntry {
    pub uri: String,
    pub mime_type: String,
    pub sha256: String,
    pub size: usize,
    #[serde(skip)]
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillBundle {
    pub uri: String,
    pub name: String,
    pub description: String,
    pub frontmatter: Value,
    pub files: Vec<SkillFileEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskRecord {
    pub task_id: String,
    pub project_root: String,
    pub tool_name: String,
    pub state: String, // "working" | "input_required" | "completed" | "failed" | "cancelled"
    pub ttl_ms: u64,
    pub poll_interval_ms: u64,
    pub input_requests: Option<Value>,
    pub result: Option<Value>,
    pub error: Option<Value>,
}

#[derive(Clone)]
pub struct McpServerState {
    pub toolchain: Option<BloodToolchain>,
    pub skills: Vec<SkillBundle>,
    pub resources: BTreeMap<String, (String, String)>, // uri -> (mime_type, content)
    pub cancel_tokens: Arc<Mutex<HashMap<String, CancellationToken>>>,
    pub task_index: Arc<Mutex<HashMap<String, String>>>, // taskId -> project_root
}

impl McpServerState {
    pub fn new(toolchain: Option<BloodToolchain>) -> Self {
        let mut resources = BTreeMap::new();
        resources.insert(
            COCKPIT_URI.to_string(),
            (COCKPIT_MIME.to_string(), COCKPIT_HTML.to_string()),
        );

        // Dynamically inject live `blood guide` cards from local toolchain in parallel.
        let mut core_files = vec![make_skill_file(
            "skill://blood-anything/core/SKILL.md",
            "text/markdown",
            CORE_SKILL_MD.to_string(),
        )];

        if let Some(ref tc) = toolchain {
            let topics = ["overview", "language", "ownership", "effects", "bytes", "ffi", "testing", "traps"];
            let docs: Vec<(&str, Option<String>)> = std::thread::scope(|s| {
                let handles: Vec<_> = topics
                    .iter()
                    .map(|&topic| {
                        let arg = if topic == "overview" { None } else { Some(topic) };
                        s.spawn(move || (topic, tc.guide(arg).ok()))
                    })
                    .collect();
                handles.into_iter().filter_map(|h| h.join().ok()).collect()
            });
            for (topic, maybe_doc) in docs {
                if let Some(doc) = maybe_doc {
                    let uri = format!("skill://blood-anything/core/references/blood-guide-{topic}.md");
                    core_files.push(make_skill_file(&uri, "text/markdown", doc));
                }
            }
        } else {
            core_files.push(make_skill_file(
                "skill://blood-anything/core/references/blood-guide-offline.md",
                "text/markdown",
                "Blood compiler not detected on PATH. Run `doctor` after installing Blood.\n"
                    .to_string(),
            ));
        }

        for f in &core_files {
            resources.insert(f.uri.clone(), (f.mime_type.clone(), f.content.clone()));
        }

        let py_file = make_skill_file(
            "skill://blood-anything/langs/port-python-to-blood/SKILL.md",
            "text/markdown",
            PY_SKILL_MD.to_string(),
        );
        let ts_file = make_skill_file(
            "skill://blood-anything/langs/port-ts-to-blood/SKILL.md",
            "text/markdown",
            TS_SKILL_MD.to_string(),
        );
        let go_file = make_skill_file(
            "skill://blood-anything/langs/port-go-to-blood/SKILL.md",
            "text/markdown",
            GO_SKILL_MD.to_string(),
        );
        for f in [&py_file, &ts_file, &go_file] {
            resources.insert(f.uri.clone(), (f.mime_type.clone(), f.content.clone()));
        }

        let skills = vec![
            SkillBundle {
                uri: "skill://blood-anything/core/SKILL.md".to_string(),
                name: "blood-anything".to_string(),
                description: "Core migration harness loop with live local `blood guide` cards."
                    .to_string(),
                frontmatter: json!({
                    "name": "blood-anything",
                    "description": "Core migration harness loop with live local blood guide cards.",
                    "bloodVersion": toolchain.as_ref().map(|t| t.version.clone()).unwrap_or_else(|| "missing".to_string())
                }),
                files: core_files,
            },
            SkillBundle {
                uri: py_file.uri.clone(),
                name: "port-python-to-blood".to_string(),
                description: "Port Python modules to Blood via Native C ABI cdylib.".to_string(),
                frontmatter: json!({
                    "name": "port-python-to-blood",
                    "description": "Port Python modules to Blood via Native C ABI cdylib."
                }),
                files: vec![py_file],
            },
            SkillBundle {
                uri: ts_file.uri.clone(),
                name: "port-ts-to-blood".to_string(),
                description: "Port TypeScript/JS modules to Blood Micro-Wasm.".to_string(),
                frontmatter: json!({
                    "name": "port-ts-to-blood",
                    "description": "Port TypeScript/JS modules to Blood Micro-Wasm."
                }),
                files: vec![ts_file],
            },
            SkillBundle {
                uri: go_file.uri.clone(),
                name: "port-go-to-blood".to_string(),
                description: "Port Go packages to Blood via cgo, std.hot, and verify.spec."
                    .to_string(),
                frontmatter: json!({
                    "name": "port-go-to-blood",
                    "description": "Port Go packages to Blood via cgo, std.hot, and verify.spec."
                }),
                files: vec![go_file],
            },
        ];

        Self {
            toolchain,
            skills,
            resources,
            cancel_tokens: Arc::new(Mutex::new(HashMap::new())),
            task_index: Arc::new(Mutex::new(load_task_index())),
        }
    }

    pub async fn handle_rpc(&self, req: Value) -> Option<Value> {
        let id = req.get("id").cloned();
        let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

        // Notifications without `id` receive no response.
        let id = id?;

        let meta = params.get("_meta").and_then(|v| v.as_object());
        let client_supports_tasks = meta
            .and_then(|m| m.get("io.modelcontextprotocol/clientCapabilities"))
            .and_then(|c| c.get("extensions"))
            .and_then(|e| e.get("io.modelcontextprotocol/tasks"))
            .is_some();

        // Check protocolVersion if explicitly supplied
        if let Some(ver) = meta
            .and_then(|m| m.get("io.modelcontextprotocol/protocolVersion"))
            .and_then(|v| v.as_str())
            && ver != MCP_PROTOCOL_VERSION
        {
            return Some(rpc_err(
                id,
                -32602,
                &format!("unsupported protocolVersion `{ver}`; expected `{MCP_PROTOCOL_VERSION}`"),
            ));
        }

        let resp = match method {
            "initialize" => {
                let req_ver = params
                    .get("protocolVersion")
                    .and_then(|v| v.as_str())
                    .unwrap_or("2025-06-18");
                let negotiated = match req_ver {
                    "2024-11-05" | "2025-03-26" | "2025-06-18" | "2025-11-25"
                    | MCP_PROTOCOL_VERSION => req_ver,
                    _ => "2025-06-18",
                };
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": negotiated,
                        "capabilities": {
                            "tools": {},
                            "resources": {}
                        },
                        "serverInfo": {
                            "name": "blood-anything",
                            "version": env!("CARGO_PKG_VERSION")
                        },
                        "instructions": "Deterministic migration harness for porting codebases to Blood. Pass `project_root` explicitly on every tool call. Load `skill://blood-anything/core/SKILL.md` before writing Blood code."
                    }
                })
            }
            "ping" => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
            "prompts/list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "prompts": [] }
            }),
            "server/discover" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "resultType": "complete",
                    "supportedVersions": [MCP_PROTOCOL_VERSION],
                    "capabilities": {
                        "tools": {},
                        "resources": {},
                        "extensions": {
                            "io.modelcontextprotocol/tasks": {},
                            "io.modelcontextprotocol/ui": {},
                            "io.modelcontextprotocol/skills": { "directoryRead": true }
                        }
                    },
                    "_meta": {
                        "io.modelcontextprotocol/serverInfo": {
                            "name": "blood-anything",
                            "version": env!("CARGO_PKG_VERSION")
                        }
                    },
                    "instructions": "Deterministic migration harness for porting codebases to Blood. Pass `project_root` explicitly on every tool call. Load `skill://blood-anything/core/SKILL.md` before writing Blood code.",
                    "ttlMs": 3600000,
                    "cacheScope": "public"
                }
            }),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "resultType": "complete",
                    "tools": tool_definitions(),
                    "ttlMs": 3600000,
                    "cacheScope": "public"
                }
            }),
            "tools/call" => self.handle_tool_call(id, &params, client_supports_tasks).await,
            "resources/list" => {
                let items: Vec<Value> = self
                    .resources
                    .iter()
                    .map(|(uri, (mime, _))| json!({ "uri": uri, "name": uri, "mimeType": mime }))
                    .collect();
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": { "resultType": "complete", "resources": items }
                })
            }
            "resources/read" => {
                let uri = params.get("uri").and_then(|v| v.as_str()).unwrap_or("");
                match self.resources.get(uri) {
                    Some((mime, text)) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "resultType": "complete",
                            "contents": [{ "uri": uri, "mimeType": mime, "text": text }]
                        }
                    }),
                    None => rpc_err(id, -32602, &format!("resource not found: {uri}")),
                }
            }
            "resources/directory/read" => {
                let prefix = params.get("uri").and_then(|v| v.as_str()).unwrap_or("skill://");
                let items: Vec<Value> = self
                    .resources
                    .iter()
                    .filter(|(u, _)| u.starts_with(prefix))
                    .map(|(u, (mime, _))| json!({ "uri": u, "mimeType": mime }))
                    .collect();
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": { "resultType": "complete", "entries": items }
                })
            }
            "skills/list" => {
                let list: Vec<Value> = self.skills.iter().map(serialize_skill_entry).collect();
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "resultType": "complete",
                        "skills": list,
                        "ttlMs": 3600000,
                        "cacheScope": "public"
                    }
                })
            }
            "skills/get" => {
                let uri = params.get("uri").and_then(|v| v.as_str()).unwrap_or("");
                match self.skills.iter().find(|s| s.uri == uri || s.name == uri) {
                    Some(s) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "resultType": "complete", "skill": serialize_skill_entry(s) }
                    }),
                    None => rpc_err(id, -32602, &format!("skill not found: {uri}")),
                }
            }
            "tasks/get" => self.handle_tasks_get(id, &params),
            "tasks/update" => self.handle_tasks_update(id, &params).await,
            "tasks/cancel" => self.handle_tasks_cancel(id, &params),
            _ => rpc_err(id, -32601, &format!("method not found: {method}")),
        };
        Some(resp)
    }

    async fn handle_tool_call(&self, id: Value, params: &Value, client_supports_tasks: bool) -> Value {
        let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));

        let is_async_candidate = matches!(name, "record" | "fuzz" | "bench" | "gate");
        if client_supports_tasks && is_async_candidate {
            let Some(root_str) = args.get("project_root").and_then(|v| v.as_str()) else {
                return rpc_err(id, -32602, "missing required argument `project_root`");
            };
            let task_id = format!("ba_task_{}", Uuid::new_v4().simple());
            let rec = TaskRecord {
                task_id: task_id.clone(),
                project_root: root_str.to_string(),
                tool_name: name.to_string(),
                state: "working".to_string(),
                ttl_ms: 3_600_000,
                poll_interval_ms: 250,
                input_requests: None,
                result: None,
                error: None,
            };
            if let Err(e) = save_task(Path::new(root_str), &rec) {
                return rpc_err(id, -32000, &format!("failed to persist task: {e}"));
            }
            {
                let mut idx = self.task_index.lock().unwrap();
                idx.insert(task_id.clone(), root_str.to_string());
                save_task_index(&idx);
            }

            let token = CancellationToken::new();
            self.cancel_tokens
                .lock()
                .unwrap()
                .insert(task_id.clone(), token.clone());

            let state_clone = self.clone();
            let name_owned = name.to_string();
            let args_owned = args.clone();
            let root_owned = root_str.to_string();
            let tid_owned = task_id.clone();

            tokio::spawn(async move {
                let res = tokio::task::spawn_blocking(move || {
                    state_clone.execute_tool_blocking(&name_owned, &args_owned)
                })
                .await
                .unwrap_or_else(|e| Err(format!("tool worker panicked: {e}")));
                if token.is_cancelled() {
                    let _ = update_task_state(Path::new(&root_owned), &tid_owned, "cancelled", None, None, None);
                    return;
                }
                match res {
                    Ok((payload, requires_input)) => {
                        if let Some(reqs) = requires_input {
                            let _ = update_task_state(
                                Path::new(&root_owned),
                                &tid_owned,
                                "input_required",
                                Some(reqs),
                                Some(payload),
                                None,
                            );
                        } else {
                            let _ = update_task_state(
                                Path::new(&root_owned),
                                &tid_owned,
                                "completed",
                                None,
                                Some(payload),
                                None,
                            );
                        }
                    }
                    Err(msg) => {
                        let _ = update_task_state(
                            Path::new(&root_owned),
                            &tid_owned,
                            "failed",
                            None,
                            None,
                            Some(json!({ "code": -32000, "message": msg })),
                        );
                    }
                }
            });

            return json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "resultType": "task",
                    "taskId": task_id,
                    "state": "working",
                    "ttlMs": 3600000,
                    "pollIntervalMs": 250
                }
            });
        }

        let state_clone = self.clone();
        let name_owned = name.to_string();
        let args_owned = args.clone();
        let res = tokio::task::spawn_blocking(move || {
            state_clone.execute_tool_blocking(&name_owned, &args_owned)
        })
        .await
        .unwrap_or_else(|e| Err(format!("tool worker panicked: {e}")));

        match res {
            Ok((result_val, _)) => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": result_val
            }),
            Err(msg) => rpc_err(id, -32602, &msg),
        }
    }

    fn execute_tool_blocking(&self, name: &str, args: &Value) -> Result<(Value, Option<Value>), String> {
        let project_root = args
            .get("project_root")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "missing required argument `project_root`".to_string())?;
        let root = PathBuf::from(project_root);

        match name {
            "auto_port_project" => {
                let mut cmd = vec!["--project".into(), project_root.to_owned()];
                if args.get("verify").and_then(Value::as_bool).unwrap_or(false) {
                    cmd.push("--verify".into());
                }
                if args.get("apply").and_then(Value::as_bool).unwrap_or(false) {
                    cmd.push("--apply".into());
                }
                if let Some(n) = args.get("limit").and_then(Value::as_u64) {
                    cmd.extend(["--limit".into(), n.to_string()]);
                }
                if let Some(n) = args.get("iterations").and_then(Value::as_u64) {
                    cmd.extend(["--iterations".into(), n.to_string()]);
                }
                if let Some(command) = args.get("verify_cmd") {
                    let command = command.as_array().filter(|v| !v.is_empty() && v.iter().all(|v|v.as_str().is_some_and(|s|!s.is_empty())))
                        .ok_or_else(|| "verify_cmd must be a nonempty string array".to_string())?;
                    cmd.push("--".into());
                    cmd.extend(command.iter().map(|v|v.as_str().unwrap().to_owned()));
                } else if args.get("apply").and_then(Value::as_bool).unwrap_or(false) {
                    return Err("apply requires an explicit verify_cmd".into());
                }
                let output = autoport_command(&cmd)?;
                let report: Value = serde_json::from_slice(&output.stdout)
                    .map_err(|_| format!("auto-port-project returned invalid JSON: {}", String::from_utf8_lossy(&output.stderr)))?;
                let summary = report.get("reason").and_then(Value::as_str)
                    .or_else(|| report.get("status").and_then(Value::as_str)).unwrap_or("unknown");
                Ok((json!({"resultType":"complete","isError":!output.status.success(),
                    "content":[{"type":"text","text":format!("Project auto-port: {summary}")}],
                    "structuredContent":report}), None))
            }
            "auto_port_recover" => {
                let mode = args.get("mode").and_then(Value::as_str).unwrap_or("preview");
                let mut cmd = vec!["--recover-project".into(), project_root.to_owned()];
                match mode {
                    "preview" => {},
                    "apply" => cmd.push("--apply".into()),
                    _ => return Err("mode must be preview or apply".into()),
                }
                if let Some(n) = args.get("limit").and_then(Value::as_u64) {
                    cmd.extend(["--limit".into(), n.to_string()]);
                }
                let output = autoport_command(&cmd)?;
                let report: Value = serde_json::from_slice(&output.stdout)
                    .map_err(|_| format!("auto-port-recover returned invalid JSON: {}", String::from_utf8_lossy(&output.stderr)))?;
                let summary = report.get("reason").and_then(Value::as_str)
                    .or_else(||report.get("status").and_then(Value::as_str)).unwrap_or("unknown");
                Ok((json!({"resultType":"complete","isError":!output.status.success(),
                    "content":[{"type":"text","text":format!("Auto-port recovery: {summary}")}],
                    "structuredContent":report}),None))
            }
            "auto_port_file" => {
                let source = req_str(args, "source_file")?;
                let mode = args.get("mode").and_then(Value::as_str).unwrap_or("preview");
                let mut cmd = vec!["--file".into(), project_root.to_owned(), source.to_owned()];
                match mode {
                    "preview" => {},
                    "apply" => cmd.push("--apply".into()),
                    _ => return Err("mode must be preview or apply".into()),
                }
                for (field, flag) in [("limit", "--limit"), ("iterations", "--iterations")] {
                    if let Some(n) = args.get(field).and_then(Value::as_u64) {
                        cmd.extend([flag.into(), n.to_string()]);
                    }
                }
                if let Some(command) = args.get("verify_cmd") {
                    let command = command.as_array().filter(|v| !v.is_empty() && v.iter().all(|v|v.as_str().is_some_and(|s|!s.is_empty())))
                        .ok_or_else(|| "verify_cmd must be a nonempty string array".to_string())?;
                    cmd.push("--".into());
                    cmd.extend(command.iter().map(|v|v.as_str().unwrap().to_owned()));
                } else if mode == "apply" {
                    return Err("apply requires an explicit verify_cmd".into());
                }
                let output = autoport_command(&cmd)?;
                let report: Value = serde_json::from_slice(&output.stdout)
                    .map_err(|_| format!("auto-port-file returned invalid JSON: {}", String::from_utf8_lossy(&output.stderr)))?;
                let summary = report.get("reason").and_then(Value::as_str)
                    .or_else(||report.get("status").and_then(Value::as_str)).unwrap_or("unknown");
                Ok((json!({"resultType":"complete","isError":!output.status.success(),
                    "content":[{"type":"text","text":format!("File auto-port: {summary}")}],
                    "structuredContent":report}),None))
            }
            "auto_port" => {
                let source = req_str(args, "source_file")?;
                let symbol = req_str(args, "symbol")?;
                let mode = args.get("mode").and_then(Value::as_str).unwrap_or("preview");
                let mut cmd = vec![project_root.to_owned(), source.to_owned(), symbol.to_owned()];
                match mode {
                    "preview" => {},
                    "verify" => cmd.push("--verify".into()),
                    "apply" => cmd.push("--apply".into()),
                    _ => return Err("mode must be preview, verify or apply".into()),
                }
                if args.get("resume").and_then(Value::as_bool).unwrap_or(false) {
                    cmd.push("--resume".into());
                }
                if let Some(n) = args.get("iterations").and_then(Value::as_u64) {
                    cmd.extend(["--iterations".into(), n.to_string()]);
                }
                if let Some(raw) = args.get("verify_cmd") {
                    if mode != "apply" { return Err("verify_cmd is only valid in apply mode".into()); }
                    let command = raw.as_array().filter(|a| !a.is_empty() && a.iter().all(|v| v.as_str().is_some_and(|s| !s.is_empty())))
                        .ok_or_else(|| "verify_cmd must be a nonempty string array".to_string())?;
                    cmd.push("--".into());
                    cmd.extend(command.iter().map(|v| v.as_str().unwrap().to_owned()));
                } else if mode == "apply" {
                    return Err("apply requires an explicit verify_cmd".into());
                }
                let output = autoport_command(&cmd)?;
                let report: Value = serde_json::from_slice(&output.stdout)
                    .map_err(|_| format!("auto-port returned invalid JSON: {}", String::from_utf8_lossy(&output.stderr)))?;
                let summary = report.get("reason").and_then(Value::as_str)
                    .or_else(|| report.get("status").and_then(Value::as_str)).unwrap_or("unknown");
                Ok((json!({"resultType":"complete","isError":!output.status.success(),
                    "content":[{"type":"text","text":format!("Automatic port: {summary}")}],
                    "structuredContent":report}), None))
            }
            "doctor" => {
                let run_probes = args
                    .get("compile_probes")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let matrix = match &self.toolchain {
                    Some(tc) => tc.doctor(run_probes),
                    None => missing_toolchain_matrix(),
                };
                let summary = format!(
                    "Blood: {} | wasm-ld: {} | probes_passed: {}",
                    matrix.blood_version.as_deref().unwrap_or("missing"),
                    matrix.wasm_ld_bin.as_deref().unwrap_or("missing"),
                    matrix.all_probes_passed
                );
                Ok((
                    json!({
                        "resultType": "complete",
                        "content": [{ "type": "text", "text": summary }],
                        "structuredContent": matrix
                    }),
                    None,
                ))
            }
            "analyze" => {
                let lang = args.get("lang").and_then(|v| v.as_str()).and_then(|s| match s {
                    "python" => Some(SourceLang::Python),
                    "typescript" | "ts" => Some(SourceLang::TypeScript),
                    "javascript" | "js" => Some(SourceLang::JavaScript),
                    "go" => Some(SourceLang::Go),
                    "rust" => Some(SourceLang::Rust),
                    "c" => Some(SourceLang::C),
                    "cpp" => Some(SourceLang::Cpp),
                    "csharp" => Some(SourceLang::Csharp),
                    _ => None,
                });
                let report = analyze_project(&root, lang, None).map_err(|e| e.to_string())?;
                let txt = format!(
                    "Analyzed {} candidate units in `{}`.",
                    report.units.len(),
                    root.display()
                );
                Ok((
                    json!({
                        "resultType": "complete",
                        "content": [{ "type": "text", "text": txt }],
                        "structuredContent": report,
                        "_meta": { "ui": { "resourceUri": COCKPIT_URI } }
                    }),
                    None,
                ))
            }
            "plan" => {
                let limit=args.get("limit").and_then(Value::as_u64).unwrap_or(50).min(500) as usize;
                let report=plan_project(&root,limit)?;
                Ok((json!({"resultType":"complete","content":[{"type":"text","text":format!("Migration plan: {} units",report["unit_count"])}],"structuredContent":report,"_meta":{"ui":{"resourceUri":COCKPIT_URI}}}),None))
            }
            "register_adapter" => {
                let cfg:blood_anything_core::UnitConfig=serde_json::from_value(args.get("contract").cloned().ok_or("missing contract")?).map_err(|e|e.to_string())?;
                blood_anything_core::register_external(&root,&cfg).map_err(|e|e.to_string())?;
                Ok((json!({"resultType":"complete","content":[{"type":"text","text":format!("Registered native adapter {}",cfg.slug)}],"structuredContent":cfg}),None))
            }
            "register" => {
                let unit=register_unit(&root,req_str(args,"unit_slug")?).map_err(|e|e.to_string())?;
                Ok((json!({"resultType":"complete","content":[{"type":"text","text":format!("Registered {}",unit.slug)}],"structuredContent":unit}),None))
            }
            "record" => {
                let slug = req_str(args, "unit_slug")?;
                let cmd_vec: Option<Vec<String>> = args
                    .get("from_tests_cmd")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect());
                let max_cases = args.get("max_cases").and_then(|v| v.as_u64()).unwrap_or(1000) as usize;
                let blood_ver = self
                    .toolchain
                    .as_ref()
                    .map(|t| t.version.as_str())
                    .unwrap_or("");
                let input_path=args.get("inputs_jsonl").and_then(Value::as_str).map(|p|root.join(p));
                if let Some(ref path)=input_path {
                    let resolved=path.canonicalize().map_err(|e|e.to_string())?;
                    if !resolved.starts_with(root.canonicalize().map_err(|e|e.to_string())?) {
                        return Err("inputs_jsonl must be within project root".into());
                    }
                }
                let res = record_unit(RecordOptions {
                    project_root: &root,
                    unit_slug: slug,
                    from_tests_cmd: cmd_vec.as_deref(),
                    inputs_jsonl: input_path.as_deref(),
                    max_cases,
                    float_tolerance: None,
                    blood_version: blood_ver,
                })
                .map_err(|e| e.to_string())?;
                Ok((
                    json!({
                        "resultType": "complete",
                        "content": [{ "type": "text", "text": format!("Recorded {} cases and {} effects for `{}`.", res.cases_recorded, res.effects_recorded, res.unit_slug) }],
                        "structuredContent": res
                    }),
                    None,
                ))
            }
            "bridge" => {
                let slug = req_str(args, "unit_slug")?;
                let target = args.get("target").and_then(|v| v.as_str()).and_then(|s| match s {
                    "native" => Some(BridgeTarget::Native),
                    "wasm" => Some(BridgeTarget::Wasm),
                    _ => None,
                });
                let with_verify = args.get("verify").and_then(|v| v.as_bool()).unwrap_or(false);
                let res = scaffold_bridge(&root, slug, target, with_verify, self.toolchain.as_ref())
                    .map_err(|e| e.to_string())?;
                Ok((
                    json!({
                        "resultType": "complete",
                        "content": [{ "type": "text", "text": format!("Bridged `{}` ({}). Edit `{}`.", res.unit_slug, res.target.as_str(), res.port_file) }],
                        "structuredContent": res
                    }),
                    None,
                ))
            }
            "audit" => {
                let slug = req_str(args, "unit_slug")?;
                let report = audit_unit(&root, slug).map_err(|e| e.to_string())?;
                Ok((
                    json!({
                        "resultType": "complete",
                        "content": [{"type": "text", "text": format!(
                            "Audit `{slug}`: evidence={}, receipt={}", report.integrity_ok, report.receipt_status
                        )}],
                        "structuredContent": report
                    }),
                    None,
                ))
            }
            "gate" => {
                let slug = req_str(args, "unit_slug")?;
                let verify = args.get("verify").and_then(|v| v.as_bool()).unwrap_or(false);
                let tc = self
                    .toolchain
                    .as_ref()
                    .ok_or_else(|| "blood compiler not installed".to_string())?;
                let report = run_gate(&root, slug, tc, verify, false).map_err(|e| e.to_string())?;
                let ambiguous = report.failures.iter().find(|f| f.code == "E_SOURCE_DRIFT");
                let input_req = ambiguous.map(|f| {
                    json!({
                        "resolve_drift": {
                            "type": "decision",
                            "prompt": format!("{} Choose whether to re-record from updated legacy source using explicit from_tests_cmd or inputs_jsonl, or abort.", f.message),
                            "options": ["re_record", "abort"]
                        }
                    })
                });
                let txt = format!(
                    "Gate `{}`: {} ({}/{} cases matched)",
                    report.unit_slug,
                    if report.passed { "PASS" } else { "FAIL" },
                    report.cases_matched,
                    report.cases_total
                );
                Ok((
                    json!({
                        "resultType": "complete",
                        "content": [{ "type": "text", "text": txt }],
                        "structuredContent": report,
                        "_meta": { "ui": { "resourceUri": COCKPIT_URI } }
                    }),
                    input_req,
                ))
            }
            "fuzz" => {
                let slug = req_str(args, "unit_slug")?;
                let iters = args.get("iterations").and_then(|v| v.as_u64()).unwrap_or(50) as usize;
                let shrink = args.get("shrink").and_then(|v| v.as_bool()).unwrap_or(true);
                let rep = run_fuzz(&root, slug, iters, shrink, true, 0, self.toolchain.as_ref())
                    .map_err(|e| e.to_string())?;
                Ok((
                    json!({
                        "resultType": "complete",
                        "content": [{ "type": "text", "text": format!("Fuzzed `{}` ({} iters, {} divergences).", rep.unit_slug, rep.iterations, rep.divergences_found) }],
                        "structuredContent": rep,
                        "_meta": { "ui": { "resourceUri": COCKPIT_URI } }
                    }),
                    None,
                ))
            }
            "bench" => {
                let slug = req_str(args, "unit_slug")?;
                let iters = args.get("iters").and_then(|v| v.as_u64()).unwrap_or(50);
                let samples = args.get("samples").and_then(|v| v.as_u64()).unwrap_or(10) as usize;
                let rep = run_bench(&root, slug, iters, samples).map_err(|e| e.to_string())?;
                Ok((
                    json!({
                        "resultType": "complete",
                        "content": [{ "type": "text", "text": format!("Bench `{}`: {}", rep.unit_slug, rep.verdict) }],
                        "structuredContent": rep,
                        "_meta": { "ui": { "resourceUri": COCKPIT_URI } }
                    }),
                    None,
                ))
            }
            "lift" => {
                let slug = req_str(args, "unit_slug")?;
                let dry_run = args.get("dry_run").and_then(|v| v.as_bool()).unwrap_or(true);
                let verify_cmd = args.get("verify_cmd").map(|v| serde_json::from_value::<Vec<String>>(v.clone())).transpose().map_err(|e| e.to_string())?;
                let res = run_lift(&root, slug, verify_cmd.as_deref(), dry_run).map_err(|e| e.to_string())?;
                Ok((
                    json!({
                        "resultType": "complete",
                        "content": [{ "type": "text", "text": format!("Lift `{slug}` (dry_run={dry_run}): {res}") }],
                        "structuredContent": res
                    }),
                    None,
                ))
            }
            "rollback" => {
                let slug = req_str(args, "unit_slug")?;
                let dry_run = args.get("dry_run").and_then(Value::as_bool).unwrap_or(true);
                let res = run_rollback(&root, slug, dry_run).map_err(|e| e.to_string())?;
                Ok((json!({"resultType":"complete","content":[{"type":"text","text":format!("Rollback `{slug}`: {res}")}],"structuredContent":res}),None))
            }
            "cockpit" => {
                let selected = args.get("unit_slug").and_then(Value::as_str).unwrap_or("");
                let mut report=plan_project(&root,250)?;
                report["selected_unit"]=json!(selected);
                Ok((json!({"resultType":"complete","content":[{"type":"text","text":"Opened migration evidence and progress cockpit."}],"structuredContent":report,"_meta":{"ui":{"resourceUri":COCKPIT_URI}}}),None))
            }
            _ => Err(format!("unknown tool: {name}")),
        }
    }

    fn handle_tasks_get(&self, id: Value, params: &Value) -> Value {
        let task_id = params.get("taskId").and_then(|v| v.as_str()).unwrap_or("");
        let root_param = params.get("project_root").and_then(|v| v.as_str());
        let root_owned = root_param
            .map(String::from)
            .or_else(|| self.task_index.lock().unwrap().get(task_id).cloned());
        match find_task(task_id, root_owned.as_deref()) {
            Some(rec) => {
                let mut obj = json!({
                    "resultType": "complete",
                    "taskId": rec.task_id,
                    "state": rec.state,
                    "ttlMs": rec.ttl_ms,
                    "pollIntervalMs": rec.poll_interval_ms,
                });
                if let Some(ir) = rec.input_requests {
                    obj["inputRequests"] = ir;
                }
                if let Some(r) = rec.result {
                    obj["result"] = r;
                }
                if let Some(e) = rec.error {
                    obj["error"] = e;
                }
                json!({ "jsonrpc": "2.0", "id": id, "result": obj })
            }
            None => rpc_err(id, -32602, &format!("task not found: {task_id}")),
        }
    }

    async fn handle_tasks_update(&self, id: Value, params: &Value) -> Value {
        let task_id = params.get("taskId").and_then(|v| v.as_str()).unwrap_or("");
        let root_param = params.get("project_root").and_then(|v| v.as_str());
        let root_owned = root_param
            .map(String::from)
            .or_else(|| self.task_index.lock().unwrap().get(task_id).cloned());
        let Some(mut rec) = find_task(task_id, root_owned.as_deref()) else {
            return rpc_err(id, -32602, &format!("task not found: {task_id}"));
        };
        if rec.state == "input_required" {
            let responses = params.get("inputResponses").cloned().unwrap_or(json!({}));
            let decision = responses
                .get("resolve_drift")
                .and_then(|v| v.as_str())
                .unwrap_or("abort");
            if decision == "abort" {
                rec.input_requests = None;
                rec.state = "cancelled".to_string();
                if let Some(ref mut res) = rec.result {
                    res["resolvedDecision"] = json!(decision);
                }
            } else if decision == "re_record" {
                let slug = rec
                    .result
                    .as_ref()
                    .and_then(|r| r.get("structuredContent"))
                    .and_then(|s| s.get("unit_slug"))
                    .and_then(|v| v.as_str())
                    .map(String::from);
                if let Some(unit_slug) = slug {
                    let root_path = PathBuf::from(&rec.project_root);
                    let cmd_vec = match responses.get("from_tests_cmd") {
                        Some(Value::Array(a)) if !a.is_empty() && a.iter().all(|v| v.as_str().is_some_and(|s| !s.is_empty())) =>
                            Some(a.iter().map(|v| v.as_str().unwrap().to_owned()).collect::<Vec<_>>()),
                        Some(_) => return rpc_err(id, -32602, "from_tests_cmd must be a nonempty string array"),
                        None => None,
                    };
                    let inputs_path = match responses.get("inputs_jsonl") {
                        Some(Value::String(s)) if !s.is_empty() => {
                            match (root_path.canonicalize(), root_path.join(s).canonicalize()) {
                                (Ok(root), Ok(path)) if path.starts_with(&root) && path.is_file() => Some(path),
                                _ => return rpc_err(id, -32602, "inputs_jsonl must be a file within project root"),
                            }
                        }
                        Some(_) => return rpc_err(id, -32602, "inputs_jsonl must be a project-relative path"),
                        None => None,
                    };
                    if cmd_vec.is_some() == inputs_path.is_some() {
                        return rpc_err(id, -32602, "re_record requires exactly one of from_tests_cmd or inputs_jsonl; task remains input_required");
                    }
                    rec.input_requests = None;
                    let blood_ver = self
                        .toolchain
                        .as_ref()
                        .map(|t| t.version.clone())
                        .unwrap_or_default();
                    let rec_res = tokio::task::spawn_blocking(move || {
                        record_unit(RecordOptions {
                            project_root: &root_path,
                            unit_slug: &unit_slug,
                            from_tests_cmd: cmd_vec.as_deref(),
                            inputs_jsonl: inputs_path.as_deref(),
                            max_cases: 1000,
                            float_tolerance: None,
                            blood_version: &blood_ver,
                        })
                        .map_err(|e| e.to_string())
                    })
                    .await
                    .unwrap_or_else(|e| Err(format!("re-record worker panicked: {e}")));
                    match rec_res {
                        Ok(rr) => {
                            rec.state = "completed".to_string();
                            if let Some(ref mut res) = rec.result {
                                res["resolvedDecision"] = json!("re_record");
                                res["reRecorded"] = json!(true);
                                res["casesRecorded"] = json!(rr.cases_recorded);
                            }
                        }
                        Err(e) => {
                            rec.state = "failed".to_string();
                            rec.error = Some(json!({ "code": -32000, "message": e }));
                        }
                    }
                } else {
                    return rpc_err(id, -32602, "drift task has no unit slug");
                }
            } else {
                return rpc_err(id, -32602, "unknown drift resolution");
            }
            let _ = save_task(Path::new(&rec.project_root), &rec);
        }
        json!({ "jsonrpc": "2.0", "id": id, "result": {} })
    }

    fn handle_tasks_cancel(&self, id: Value, params: &Value) -> Value {
        let task_id = params.get("taskId").and_then(|v| v.as_str()).unwrap_or("");
        if let Some(tok) = self.cancel_tokens.lock().unwrap().get(task_id) {
            tok.cancel();
        }
        let root_param = params.get("project_root").and_then(|v| v.as_str());
        let root_owned = root_param
            .map(String::from)
            .or_else(|| self.task_index.lock().unwrap().get(task_id).cloned());
        if let Some(mut rec) = find_task(task_id, root_owned.as_deref())
            && !matches!(rec.state.as_str(), "completed" | "failed" | "cancelled")
        {
            rec.state = "cancelled".to_string();
            let _ = save_task(Path::new(&rec.project_root), &rec);
        }
        json!({ "jsonrpc": "2.0", "id": id, "result": {} })
    }
}

pub async fn run_stdio(state: McpServerState) -> std::io::Result<()> {
    let stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    let mut lines = BufReader::new(stdin).lines();
    while let Some(line) = lines.next_line().await? {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err = rpc_err(Value::Null, -32700, &format!("parse error: {e}"));
                let out = format!("{}\n", serde_json::to_string(&err).unwrap());
                stdout.write_all(out.as_bytes()).await?;
                stdout.flush().await?;
                continue;
            }
        };
        if let Some(resp) = state.handle_rpc(req).await {
            let out = format!("{}\n", serde_json::to_string(&resp).unwrap());
            stdout.write_all(out.as_bytes()).await?;
            stdout.flush().await?;
        }
    }
    Ok(())
}

#[derive(Clone)]
struct HttpPolicy {
    loopback: bool,
    token: Option<String>,
}

impl HttpPolicy {
    fn new(addr: SocketAddr, token: Option<String>) -> std::io::Result<Self> {
        let loopback = addr.ip().is_loopback();
        if token.as_ref().is_some_and(|s| s.len() < 32 || !s.bytes().all(|b| b.is_ascii_graphic())) {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput,
                "BLOOD_ANYTHING_HTTP_TOKEN must contain at least 32 non-whitespace ASCII characters"));
        }
        if !loopback && token.is_none() {
            return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied,
                "non-loopback HTTP requires BLOOD_ANYTHING_HTTP_TOKEN and a trusted TLS proxy"));
        }
        Ok(Self {loopback, token})
    }
    fn check(&self, headers: &HeaderMap) -> Result<(), StatusCode> {
        // This is a privileged local execution service, not a browser API.
        // Reject cross-origin browsers and DNS rebinding (untrusted Host).
        if headers.contains_key(axum::http::header::ORIGIN) {
            return Err(StatusCode::FORBIDDEN);
        }
        if self.loopback {
            let mut hosts = headers.get_all(axum::http::header::HOST).iter();
            let host = hosts.next().and_then(|v|v.to_str().ok())
                .and_then(|v|v.parse::<axum::http::uri::Authority>().ok());
            if hosts.next().is_some() || !host.as_ref().is_some_and(|h| {
                let name = h.host().trim_matches(|c|c=='[' || c==']');
                name.eq_ignore_ascii_case("localhost") || name.parse::<std::net::IpAddr>().is_ok_and(|ip|ip.is_loopback())
            }) {
                return Err(StatusCode::FORBIDDEN);
            }
        }
        if let Some(token) = &self.token {
            let mut values = headers.get_all(axum::http::header::AUTHORIZATION).iter();
            let supplied = values.next().and_then(|v|v.to_str().ok()).and_then(|v|v.strip_prefix("Bearer "));
            if values.next().is_some() || !supplied.is_some_and(|s| fixed_time_equal(s.as_bytes(),token.as_bytes())) {
                return Err(StatusCode::UNAUTHORIZED);
            }
        }
        Ok(())
    }
}

fn fixed_time_equal(a: &[u8], b: &[u8]) -> bool {
    if a.len()!=b.len() {return false;}
    a.iter().zip(b).fold(0u8, |diff,(x,y)|diff|(*x^*y))==0
}

pub async fn run_http(state: McpServerState, addr: SocketAddr) -> std::io::Result<()> {
    let token = match std::env::var("BLOOD_ANYTHING_HTTP_TOKEN") {
        Ok(t) => Some(t),
        Err(std::env::VarError::NotPresent) => None,
        Err(_) => return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput,"invalid HTTP token encoding")),
    };
    let policy = HttpPolicy::new(addr, token)?;
    let app = Router::new()
        .route("/mcp", post(http_mcp_handler))
        .with_state((state, policy));
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await
}

async fn http_mcp_handler(
    State((state, policy)): State<(McpServerState,HttpPolicy)>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> impl IntoResponse {
    if let Err(status)=policy.check(&headers) {
        return (status,Json(json!({"error":"HTTP access denied"})));
    }
    match state.handle_rpc(payload).await {
        Some(resp) => (StatusCode::OK, Json(resp)),
        None => (StatusCode::ACCEPTED, Json(json!({}))),
    }
}

fn tool_definitions() -> Vec<Value> {
    let root_prop = json!({
        "project_root": { "type": "string", "description": "Explicit absolute path to target repository (replaces deprecated MCP roots)." }
    });
    let mut unit_props = root_prop.clone();
    unit_props["unit_slug"] = json!({ "type": "string", "description": "Migrated unit slug." });

    vec![
        json!({"name":"auto_port_project","description":"Scan a bounded project for eight supported language profiles (Python, TypeScript, JavaScript, Go, C, C++, Rust, C#) without importing code or compiling native inputs. Explicit verify stages eligible new units sequentially. Explicit apply verifies and cuts over whole source files within the unit limit using per-file transactions, requires verify_cmd (receives BLOOD_ANYTHING_CUTOVER_CONTRACT) and reports rollback anchors and partial failures.",
            "inputSchema":{"type":"object","properties":{"project_root":{"type":"string"},"verify":{"type":"boolean","default":false},"apply":{"type":"boolean","default":false},
                "verify_cmd":{"type":"array","minItems":1,"items":{"type":"string"}},"limit":{"type":"integer","minimum":1,"maximum":100},"iterations":{"type":"integer","minimum":1,"maximum":100000}},
                "required":["project_root"]}}),
        json!({"name":"auto_port_recover","description":"Read-only inventory of automatic migration rollback anchors; explicit apply restores all unchanged managed sources with the existing rollback command. Refuses any conflicting backup before making edits and never restores manual lift backups.",
            "inputSchema":{"type":"object","properties":{"project_root":{"type":"string"},
                "mode":{"type":"string","enum":["preview","apply"],"default":"preview"},"limit":{"type":"integer","minimum":1,"maximum":100}},
                "required":["project_root"]}}),
        json!({"name":"auto_port_file","description":"Preview all eligible functions in one source file or explicitly verify and apply them as one guarded source transaction. Every selected port must pass gate/fuzz/audit before the source changes. The report provides a single rollback anchor. Apply requires a trusted verification command.",
            "inputSchema":{"type":"object","properties":{"project_root":{"type":"string"},"source_file":{"type":"string"},
                "mode":{"type":"string","enum":["preview","apply"],"default":"preview"},"limit":{"type":"integer","minimum":1,"maximum":100},
                "iterations":{"type":"integer","minimum":1,"maximum":100000},"verify_cmd":{"type":"array","minItems":1,"items":{"type":"string"}}},
                "required":["project_root","source_file"]}}),
        json!({"name":"auto_port","description":"Automatically translate an eligible pure scalar function from Python, TypeScript, JavaScript, Go, C, C++, Rust or C# into Blood. Preview is read-only. Verify records real legacy behavior, gates and fuzzes; apply requires a trusted verify_cmd and keeps legacy fallback outside the signed-i32 profile. Native profiles expose link/load requirements; Go requires a root module with cgo. Unsupported code is refused.",
            "inputSchema":{"type":"object","properties":{"project_root":{"type":"string"},"source_file":{"type":"string"},"symbol":{"type":"string"},
                "mode":{"type":"string","enum":["preview","verify","apply"],"default":"preview"},"resume":{"type":"boolean"},
                "iterations":{"type":"integer","minimum":1,"maximum":100000},"verify_cmd":{"type":"array","minItems":1,"items":{"type":"string"}}},
                "required":["project_root","source_file","symbol"]}}),
        json!({
            "name": "doctor",
            "description": "Probe local Blood alpha toolchain and capability matrix.",
            "inputSchema": {
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "type": "object",
                "properties": {
                    "project_root": { "type": "string" },
                    "compile_probes": { "type": "boolean" }
                },
                "required": ["project_root"]
            }
        }),
        json!({
            "name": "analyze",
            "description": "Rank candidate functions for porting to Blood.",
            "inputSchema": {
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "type": "object",
                "properties": {
                    "project_root": { "type": "string" },
                    "lang": { "type": "string", "enum": ["python", "typescript", "javascript", "go"] }
                },
                "required": ["project_root"]
            },
            "_meta": {
                "ui": {
                    "resourceUri": COCKPIT_URI,
                    "csp": { "connectDomains": [], "resourceDomains": [] }
                }
            }
        }),
        json!({"name":"plan","description":"Read-only migration ledger with current evidence, constraints, dependency hints, and next tool. Does not run code.",
            "annotations":{"readOnlyHint":true},"inputSchema":{"type":"object","properties":{"project_root":{"type":"string"},"limit":{"type":"integer","minimum":1,"maximum":500}},"required":["project_root"]}}),
        json!({"name":"register_adapter","description":"Register a trusted native pure-function JSONL oracle contract without executing it.",
            "inputSchema":{"type":"object","properties":{"project_root":{"type":"string"},"contract":{"type":"object"}},"required":["project_root","contract"]}}),
        json!({"name":"register","description":"Register a unique analyzed unit before recording; use full unit_id if ambiguous.",
            "inputSchema":{"type":"object","properties":{"project_root":{"type":"string"},"unit_slug":{"type":"string"}},"required":["project_root","unit_slug"]}}),
        json!({
            "name": "record",
            "description": "Record legacy tests, outputs, errors, and effect traces locked in manifest.lock.",
            "inputSchema": {
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "type": "object",
                "properties": {
                    "project_root": { "type": "string" },
                    "unit_slug": { "type": "string" },
                    "from_tests_cmd": { "type": "array", "items": { "type": "string" } },
                    "inputs_jsonl": { "type":"string", "description":"Project-relative JSONL inputs for the oracle." },
                    "max_cases": { "type": "integer" }
                },
                "required": ["project_root", "unit_slug"]
            }
        }),
        json!({
            "name": "bridge",
            "description": "Scaffold Blood package, hash-locked ABI shim, and provide {} test harness.",
            "inputSchema": {
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "type": "object",
                "properties": {
                    "project_root": { "type": "string" },
                    "unit_slug": { "type": "string" },
                    "target": { "type": "string", "enum": ["native", "wasm"] },
                    "verify": { "type": "boolean" }
                },
                "required": ["project_root", "unit_slug"]
            }
        }),
        json!({
            "name": "audit",
            "description": "Read-only check of locked evidence and GateReceipt freshness. No Blood compiler required.",
            "annotations": { "readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false },
            "inputSchema": {
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "type": "object",
                "properties": {
                    "project_root": { "type": "string" },
                    "unit_slug": { "type": "string" }
                },
                "required": ["project_root", "unit_slug"]
            }
        }),
        json!({
            "name": "gate",
            "description": "Run 5-stage deterministic parity, anti-cheat, compiler, and verify.spec gate.",
            "inputSchema": {
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "type": "object",
                "properties": {
                    "project_root": { "type": "string" },
                    "unit_slug": { "type": "string" },
                    "verify": { "type": "boolean" }
                },
                "required": ["project_root", "unit_slug"]
            },
            "_meta": {
                "ui": {
                    "resourceUri": COCKPIT_URI,
                    "csp": { "connectDomains": [], "resourceDomains": [] }
                }
            }
        }),
        json!({
            "name": "fuzz",
            "description": "Differential fuzzer with minimal shrunk counterexamples.",
            "inputSchema": {
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "type": "object",
                "properties": {
                    "project_root": { "type": "string" },
                    "unit_slug": { "type": "string" },
                    "iterations": { "type": "integer" },
                    "shrink": { "type": "boolean" }
                },
                "required": ["project_root", "unit_slug"]
            }
        }),
        json!({
            "name": "bench",
            "description": "ABBA interleaved latency & Wasm size benchmark with 10x linearity check.",
            "inputSchema": {
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "type": "object",
                "properties": {
                    "project_root": { "type": "string" },
                    "unit_slug": { "type": "string" },
                    "iters": { "type": "integer" },
                    "samples": { "type": "integer" }
                },
                "required": ["project_root", "unit_slug"]
            },
            "_meta": {
                "ui": {
                    "resourceUri": COCKPIT_URI,
                    "csp": { "connectDomains": [], "resourceDomains": [] }
                }
            }
        }),
        json!({
            "name": "lift",
            "description": "Preview or apply a syntax-aware cut-over. Actual lift requires verify_cmd and creates a rollback backup.",
            "inputSchema": {
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "type": "object",
                "properties": {
                    "project_root": { "type": "string" },
                    "unit_slug": { "type": "string" },
                    "dry_run": { "type": "boolean", "default": true },
                    "verify_cmd": { "type":"array", "items":{"type":"string"}, "minItems":1 }
                },
                "required": ["project_root", "unit_slug"]
            }
        }),
        json!({"name":"rollback","description":"Preview or restore a lifted source file; refuses to overwrite later edits.",
            "inputSchema":{"type":"object","properties":{"project_root":{"type":"string"},"unit_slug":{"type":"string"},"dry_run":{"type":"boolean","default":true}},"required":["project_root","unit_slug"]}}),
        json!({
            "name": "cockpit",
            "description": "Open the interactive blood-anything Migration Cockpit UI.",
            "inputSchema": {
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "type": "object",
                "properties": unit_props,
                "required": ["project_root"]
            },
            "_meta": {
                "ui": {
                    "resourceUri": COCKPIT_URI,
                    "csp": { "connectDomains": [], "resourceDomains": [] }
                }
            }
        }),
    ]
}

fn make_skill_file(uri: &str, mime: &str, content: String) -> SkillFileEntry {
    let sha256 = sha256_bytes(content.as_bytes());
    let size = content.len();
    SkillFileEntry {
        uri: uri.to_string(),
        mime_type: mime.to_string(),
        sha256,
        size,
        content,
    }
}

fn serialize_skill_entry(s: &SkillBundle) -> Value {
    let resources: Vec<Value> = s
        .files
        .iter()
        .map(|f| {
            json!({
                "uri": f.uri,
                "mimeType": f.mime_type,
                "sha256": f.sha256,
                "size": f.size
            })
        })
        .collect();
    json!({
        "uri": s.uri,
        "frontmatter": s.frontmatter,
        "resources": resources
    })
}

fn rpc_err(id: Value, code: i32, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    })
}

fn req_str<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("missing required argument `{key}`"))
}

fn task_index_path() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("blood-anything").join("tasks-index.json")
}

fn load_task_index() -> HashMap<String, String> {
    let p = task_index_path();
    let Ok(txt) = read_to_string(&p) else {
        return HashMap::new();
    };
    serde_json::from_str(&txt).unwrap_or_default()
}

fn save_task_index(idx: &HashMap<String, String>) {
    let p = task_index_path();
    if let Ok(txt) = serde_json::to_string_pretty(idx) {
        let _ = write_atomic(&p, txt.as_bytes());
    }
}

fn valid_task_id(id:&str) -> bool {
    id.strip_prefix("ba_task_").is_some_and(|s|s.len()==32 && s.bytes().all(|b|b.is_ascii_hexdigit()))
}

fn task_file(root:&Path,id:&str)->Result<PathBuf,String> {
    if !valid_task_id(id) { return Err("invalid task identifier".into()); }
    let path=tasks_dir(root).join(format!("{id}.json"));
    guard_project_path(root,&path).map_err(|e|e.to_string())?;
    Ok(path)
}

fn task_matches(root:&Path,id:&str,rec:&TaskRecord)->bool {
    rec.task_id==id && root.canonicalize().ok().zip(Path::new(&rec.project_root).canonicalize().ok())
        .is_some_and(|(a,b)|a==b)
}

fn save_task(project_root: &Path, rec: &TaskRecord) -> Result<(), String> {
    let p = task_file(project_root,&rec.task_id)?;
    if !task_matches(project_root,&rec.task_id,rec) { return Err("task root mismatch".into()); }
    let txt = serde_json::to_string_pretty(rec).map_err(|e| e.to_string())?;
    write_atomic(&p, txt.as_bytes()).map_err(|e| e.to_string())
}

fn find_task(task_id: &str, project_root: Option<&str>) -> Option<TaskRecord> {
    let root = project_root?;
    let root=Path::new(root);
    let p=task_file(root,task_id).ok()?;
    let txt=read_to_string(&p).ok()?;
    let rec:TaskRecord=serde_json::from_str(&txt).ok()?;
    task_matches(root,task_id,&rec).then_some(rec)
}

fn update_task_state(
    project_root: &Path,
    task_id: &str,
    state: &str,
    input_requests: Option<Value>,
    result: Option<Value>,
    error: Option<Value>,
) -> Result<(), String> {
    let p = task_file(project_root,task_id)?;
    let mut rec: TaskRecord = serde_json::from_str(&read_to_string(&p).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    if !task_matches(project_root,task_id,&rec) { return Err("task identity mismatch".into()); }
    rec.state = state.to_string();
    rec.input_requests = input_requests;
    rec.result = result;
    rec.error = error;
    save_task(project_root, &rec)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn http_policy_refuses_untrusted_browser_and_rebinding() {
        let local=HttpPolicy::new("127.0.0.1:8787".parse().unwrap(),None).unwrap();
        let mut headers=HeaderMap::new();
        headers.insert("host","127.0.0.1:8787".parse().unwrap());
        assert!(local.check(&headers).is_ok());
        headers.insert("origin","https://untrusted.invalid".parse().unwrap());
        assert_eq!(local.check(&headers),Err(StatusCode::FORBIDDEN));
        headers.remove("origin");
        headers.insert("host","untrusted.invalid:8787".parse().unwrap());
        assert_eq!(local.check(&headers),Err(StatusCode::FORBIDDEN));
        assert!(HttpPolicy::new("0.0.0.0:8787".parse().unwrap(),None).is_err());
        assert!(HttpPolicy::new("127.0.0.1:8787".parse().unwrap(),Some("short".into())).is_err());
        let token="a".repeat(32);
        let remote=HttpPolicy::new("0.0.0.0:8787".parse().unwrap(),Some(token.clone())).unwrap();
        assert_eq!(remote.check(&headers),Err(StatusCode::UNAUTHORIZED));
        headers.insert("authorization",format!("Bearer {token}").parse().unwrap());
        assert!(remote.check(&headers).is_ok());
    }
    #[test]
    fn task_paths_refuse_traversal_and_non_generated_identifiers() {
        let root=Path::new(".");
        assert!(task_file(root,"../../foreign").is_err());
        assert!(task_file(root,"ba_task_abc").is_err());
        assert!(task_file(root,"ba_task_0123456789abcdef0123456789abcdef").is_ok());
    }

    #[tokio::test]
    async fn discover_and_skills_manifest_digests_verify() {
        let state = McpServerState::new(None);
        let resp = state
            .handle_rpc(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "server/discover",
                "params": {
                    "_meta": {
                        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                        "io.modelcontextprotocol/clientCapabilities": {}
                    }
                }
            }))
            .await
            .unwrap();
        assert_eq!(resp["result"]["supportedVersions"][0], "2026-07-28");
        assert!(resp["result"]["capabilities"]["extensions"]["io.modelcontextprotocol/tasks"].is_object());
        assert!(resp["result"]["capabilities"]["extensions"]["io.modelcontextprotocol/ui"].is_object());
        assert!(resp["result"]["capabilities"]["extensions"]["io.modelcontextprotocol/skills"].is_object());

        // Verify skills/list SHA-256 digests match resources/read bytes exactly
        let sl = state
            .handle_rpc(json!({ "jsonrpc": "2.0", "id": 2, "method": "skills/list", "params": {} }))
            .await
            .unwrap();
        let skills = sl["result"]["skills"].as_array().unwrap();
        assert!(skills.len() >= 4);
        for sk in skills {
            for r in sk["resources"].as_array().unwrap() {
                let uri = r["uri"].as_str().unwrap();
                let want_sha = r["sha256"].as_str().unwrap();
                let want_size = r["size"].as_u64().unwrap() as usize;
                let rr = state
                    .handle_rpc(json!({
                        "jsonrpc": "2.0",
                        "id": 3,
                        "method": "resources/read",
                        "params": { "uri": uri }
                    }))
                    .await
                    .unwrap();
                let text = rr["result"]["contents"][0]["text"].as_str().unwrap();
                assert_eq!(text.len(), want_size);
                assert_eq!(sha256_bytes(text.as_bytes()), want_sha);
            }
        }

        // Verify SEP-2164 missing resource code == -32602
        let missing = state
            .handle_rpc(json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "resources/read",
                "params": { "uri": "skill://does-not-exist" }
            }))
            .await
            .unwrap();
        assert_eq!(missing["error"]["code"], -32602);
    }

    #[tokio::test]
    async fn cockpit_ui_resource_served_with_profile_mime() {
        let state = McpServerState::new(None);
        let rr = state
            .handle_rpc(json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "resources/read",
                "params": { "uri": COCKPIT_URI }
            }))
            .await
            .unwrap();
        assert_eq!(rr["result"]["contents"][0]["mimeType"], COCKPIT_MIME);
        assert!(rr["result"]["contents"][0]["text"].as_str().unwrap().contains("blood-anything Cockpit"));
    }

    #[tokio::test]
    async fn legacy_initialize_handshake_and_ping_work() {
        let state = McpServerState::new(None);
        let init = state
            .handle_rpc(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": { "name": "glama-inspector", "version": "1.0.0" }
                }
            }))
            .await
            .unwrap();
        assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(init["result"]["serverInfo"]["name"], "blood-anything");
        assert!(init["result"]["capabilities"]["tools"].is_object());
        assert!(init["result"]["capabilities"]["resources"].is_object());

        let notif = state
            .handle_rpc(json!({
                "jsonrpc": "2.0",
                "method": "notifications/initialized"
            }))
            .await;
        assert!(notif.is_none());

        let ping = state
            .handle_rpc(json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }))
            .await
            .unwrap();
        assert_eq!(ping["result"], json!({}));

        let prompts = state
            .handle_rpc(json!({ "jsonrpc": "2.0", "id": 3, "method": "prompts/list" }))
            .await
            .unwrap();
        assert_eq!(prompts["result"]["prompts"], json!([]));

        let tools = state
            .handle_rpc(json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/list" }))
            .await
            .unwrap();
        assert_eq!(tools["result"]["tools"].as_array().unwrap().len(), 18);
    }
}
