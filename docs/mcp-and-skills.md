# MCP 2.0 (`2026-07-28`) & Dynamic Skills

`blood-anything mcp` implements a stateless **Model Context Protocol `2026-07-28`** server with zero session IDs and explicit `project_root` parameters on every tool call.

## Transports

```sh
# stdio (default)
blood-anything mcp --stdio

# Streamable HTTP (POST http://127.0.0.1:8787/mcp)
blood-anything mcp --http 127.0.0.1:8787
```

## Protocol Extensions

Advertised in `server/discover`:

- `io.modelcontextprotocol/tasks` — durable task records on disk (`.blood-anything/tasks/<taskId>.json`) indexed by `~/.cache/blood-anything/tasks-index.json` so `tasks/get`, `tasks/update`, and `tasks/cancel` work with **only** `{"taskId": "..."}` (no non-spec `project_root` required).
- `io.modelcontextprotocol/ui` — serves the interactive Migration Cockpit at `ui://blood-anything/cockpit` (`text/html;profile=mcp-app`).
- `io.modelcontextprotocol/skills` — serves `skills/list` and `resources/read` with SHA-256 digests and sizes verified against the exact bytes returned.

## Tools

| Tool | Required Args | Optional Args | Async Task? | UI Resource |
| --- | --- | --- | --- | --- |
| `doctor` | `project_root` | `compile_probes` | No | — |
| `analyze` | `project_root` | `lang` | No | `ui://blood-anything/cockpit` |
| `record` | `project_root`, `unit_slug` | `from_tests_cmd`, `max_cases` | Yes | — |
| `bridge` | `project_root`, `unit_slug` | `target`, `verify` | No | — |
| `gate` | `project_root`, `unit_slug` | `verify` | Yes | `ui://blood-anything/cockpit` |
| `fuzz` | `project_root`, `unit_slug` | `iterations`, `shrink` | Yes | — |
| `bench` | `project_root`, `unit_slug` | `iters`, `samples` | Yes | `ui://blood-anything/cockpit` |
| `lift` | `project_root`, `unit_slug` | `dry_run` | No | — |
| `cockpit` | `project_root` | `unit_slug` | No | `ui://blood-anything/cockpit` |

All synchronous tool executions run inside `tokio::task::spawn_blocking` so long compiler or test subprocesses do not block async handlers.

### Drift Resolution via `tasks/update`

When `gate` detects `E_SOURCE_DRIFT` in task mode, the task transitions to `input_required` with a `resolve_drift` prompt offering `["re_record", "abort"]`. Sending `tasks/update`:

- `{"resolve_drift": "re_record"}` invokes `record_unit` on the updated legacy source and records completion.
- `{"resolve_drift": "abort"}` marks the task `cancelled`.

## Dynamic Skills & Live `blood guide` Injection

At startup, `McpServerState::new` spawns parallel `blood guide <topic>` calls via `std::thread::scope` for `overview`, `language`, `ownership`, `effects`, `bytes`, `ffi`, `testing`, and `traps`, attaching them to the core skill bundle alongside the bundled guides:

- `skills/SKILL.md` (`core`)
- `skills/langs/port-python-to-blood.md`
- `skills/langs/port-ts-to-blood.md`
- `skills/langs/port-go-to-blood.md`

Missing tasks, resources, or skills return JSON-RPC error code `-32602` (SEP-2164).

## Verification

Run the end-to-end MCP 2.0 integration suite:

```sh
cargo build --bin blood-anything
pytest -q tests/test_mcp_v2.py
```
