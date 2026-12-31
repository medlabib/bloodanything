# MCP 2.0 (`2026-07-28`) and dynamic skills

`blood-anything mcp` runs a stateless Model Context Protocol `2026-07-28` server. It uses no session IDs and expects an explicit `project_root` on every tool call.

For compatibility with MCP inspectors and clients that still perform a handshake (including Glama), it also responds to `initialize` (`2024-11-05`, `2025-03-26`, `2025-06-18`, `2025-11-25`, and `2026-07-28`), ignores `notifications/initialized`, and answers `ping` and `prompts/list`.

## Transports

```sh
# stdio (default)
blood-anything mcp --stdio

# HTTP (POST http://127.0.0.1:8787/mcp)
blood-anything mcp --http 127.0.0.1:8787
```

## Extensions

Advertised in `server/discover`:

- `io.modelcontextprotocol/tasks`: persists task records under `.blood-anything/tasks/<taskId>.json` and indexes them in `~/.cache/blood-anything/tasks-index.json`, so `tasks/get`, `tasks/update`, and `tasks/cancel` only need `{"taskId": "..."}`.
- `io.modelcontextprotocol/ui`: serves the Migration Cockpit at `ui://blood-anything/cockpit` (`text/html;profile=mcp-app`).
- `io.modelcontextprotocol/skills`: serves `skills/list` and `resources/read` with SHA-256 digests and byte sizes matching the returned content.

## Tools

| Tool | Required args | Optional args | Async task | UI resource |
| --- | --- | --- | --- | --- |
| `auto_port_project` | `project_root` | `verify`, `limit`, `iterations` | No | None |
| `auto_port` | `project_root`, `source_file`, `symbol` | `mode`, `resume`, `iterations`, `verify_cmd` | No | None |
| `doctor` | `project_root` | `compile_probes` | No | None |
| `analyze` | `project_root` | `lang` | No | `ui://blood-anything/cockpit` |
| `plan` | `project_root` | `limit` | No | Cockpit |
| `register` | `project_root`, `unit_slug` | — | No | None |
| `register_adapter` | `project_root`, `contract` | — | No | None |
| `record` | `project_root`, `unit_slug` | `from_tests_cmd`, `inputs_jsonl`, `max_cases` | Yes | None |
| `bridge` | `project_root`, `unit_slug` | `target`, `verify` | No | None |
| `audit` | `project_root`, `unit_slug` | — | No | None |
| `gate` | `project_root`, `unit_slug` | `verify` | Yes | `ui://blood-anything/cockpit` |
| `fuzz` | `project_root`, `unit_slug` | `iterations`, `shrink` | Yes | None |
| `bench` | `project_root`, `unit_slug` | `iters`, `samples` | Yes | `ui://blood-anything/cockpit` |
| `rollback` | `project_root`, `unit_slug` | `dry_run` | No | None |
| `lift` | `project_root`, `unit_slug` | `dry_run`, `verify_cmd` | No | None |
| `cockpit` | `project_root` | `unit_slug` | No | `ui://blood-anything/cockpit` |

The `audit` tool is read-only and returns structured integrity failures and receipt status without requiring Blood. An intact audit does not replace behavioral verification by `gate`.

Tool execution runs on `tokio::task::spawn_blocking` so compiler and test subprocesses do not starve async workers.

### Drift resolution with `tasks/update`

When `gate` hits `E_SOURCE_DRIFT` in task mode, the task enters `input_required` with a `resolve_drift` choice (`["re_record", "abort"]`):

- `{"resolve_drift":"re_record","inputs_jsonl":"inputs.jsonl"}` (or supply a trusted `from_tests_cmd` string array instead) explicitly re-records the updated source. Missing input returns an error and leaves the task paused. Completion means recording succeeded, not that gate passed; refresh generated tests and re-run gate before cut-over.
- `{"resolve_drift": "abort"}` marks the task `cancelled`.

## Dynamic skills and `blood guide`

At startup, `McpServerState::new` spawns parallel `blood guide <topic>` calls via `std::thread::scope` for `overview`, `language`, `ownership`, `effects`, `bytes`, `ffi`, `testing`, and `traps`. Those live docs join the bundled skill files:

- `skills/SKILL.md` (`core`)
- `skills/langs/port-python-to-blood.md`
- `skills/langs/port-ts-to-blood.md`
- `skills/langs/port-go-to-blood.md`

Missing tasks, resources, or skills return JSON-RPC error `-32602` (SEP-2164).

## Test command

```sh
cargo build --bin blood-anything
pytest -q tests/test_mcp_v2.py
```

## Recommended agent workflow

Use plan and audit before proposing a change. Register only the selected
candidate, record actual legacy behavior, bridge, implement the port, gate,
and fuzz. Check current receipt status again before proposing cut-over.
Benchmark reports describe measurement scope rather than a universal speedup.
Real lift needs an explicit verification command; unsupported native source
integration must remain manual. See the [onboarding guide](releasing.md).

For a supported pure scalar function across the eight frontend profiles, start with `auto_port` in preview mode. See [automatic porting](automatic-porting.md) for the exact domain, safeguards and refusal conditions.
