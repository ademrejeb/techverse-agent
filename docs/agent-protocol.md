# Local agent API protocol

`tv serve` exposes a loopback JSON API for editors. It is intentionally small;
the Rust runtime remains the source of truth.

## Authentication

Set `TV_SERVER_TOKEN` before starting the server, or let `tv serve` generate a local `server.token` file. Every `/v1` request must send one of the following; requests without a token are refused:

```http
Authorization: Bearer <token>
x-tv-token: <token>
```

`/health` needs no token. Every route, `/health` included, answers `403` to
requests that come through a tunnel, a proxy or another host name, unless
`server.allowed_hosts` lists that name.

## Endpoints

### `GET /health`

```json
{"ok":true,"name":"techverse-agent","version":"0.2.0"}
```

### `GET /v1/status`

Providers, models, integration statuses, memory count and recent run count.

### `GET /v1/models`

```json
{"models":[{"provider":"ollama","id":"qwen2.5-coder:7b","context_window":32768,...}]}
```

### `GET /v1/agents`

Configured profiles.

### `GET /v1/runs`

Recent persisted runs (up to 20).

### `POST /v1/run`

Request:

```json
{
  "task": "add a focused parser test",
  "model": "openrouter/some-model",
  "profile": "tester",
  "mode": "autonomous",
  "workspace": "C:/work/project",
  "session_id": null,
  "resume": null,
  "verification_commands": ["cargo test"],
  "max_iterations": 8
}
```

Response: a `RunReport` with `run_id`, `session_id`, `status`, `answer`, model,
usage, iterations, tool_calls, verification, context and error.

Writes and shell tools are denied unless the server was started with
`--allow-writes`. That flag is explicit; combine it with a token.

## Error shape

```json
{"error":"policy: path escapes workspace: ../secret"}
```

Status codes: `400` for config/policy errors, `404` for not found, `500` for
provider/runtime failures.

## Editor integration

The VS Code extension in `extensions/vscode` is a thin client. Its commands run
the CLI in a terminal for interactive approvals, and use JSON CLI output for
status/models/config. It does not duplicate analysis or tool execution.

## Compatibility

The API is versioned by path (`/v1`) and is intentionally local. It is not a
multi-user service. The suite console adds a separate optional
`TECHVERSE_AGENT_UI_TOKEN` gate; it is not part of this API contract. CLI and HTTP streaming are implemented; approval callbacks and replay
controls over HTTP are not yet implemented. The suite launcher proxies
`/api/agent/status` and `/api/agent/run` to this API and keeps the token
server-side.

### `GET /v1/metrics`

Usage summary and per-model aggregation from `run_metrics`, plus the local
schema version.

### `GET /v1/sessions?query=&limit=`

Recent sessions, or FTS-backed session search when `query` is present.

### `GET /v1/plans?workspace=&limit=`

Durable plans, newest first. `GET /v1/plans/{id}` returns one plan with tasks,
acceptance criteria and notes.

### `GET /v1/checkpoints/{session}?limit=`

Recovery checkpoints for a session. Each contains the validated lifecycle
state, plan id and a redacted conversation snapshot.

### `GET /v1/tools`

Registered tools with their JSON schemas. Profiles still restrict what a run may
call; this endpoint is introspection.

### `POST /v1/agents/delegate`

Runs one subagent. Body is a `SubagentRequest`:

```json
{
  "role": "explorer",
  "task": "trace the auth middleware",
  "isolate": false,
  "max_iterations": 8
}
```

Read-only roles share the workspace; write roles create a detached Git worktree
and return a unified patch plus the worktree path. Requires a write-enabled
server. Delegation is non-recursive and budgeted.

### Approvals

A write-enabled server queues tool approvals instead of auto-approving them.

- `GET /v1/approvals` returns pending items with tool, summary, risk, command,
  path and age.
- `POST /v1/approvals/{id}` with `{"approved": true|false}` resolves one.

Unanswered approvals deny after ten minutes. The desktop client polls this
list during a streaming run and shows an approval dialog.

### Workspace changes and undo

- `GET /v1/changes?run=&workspace=` returns journaled file changes (kind, path,
  before/after hashes, whether before-content is stored). Without `run` it uses
  the newest undoable run for the workspace.
- `POST /v1/undo` requires a write-enabled server and
  `{"run_id": "...", "workspace": "...", "confirm": true}`. Files changed after
  the run are reported as conflicts and left untouched.

### Replay

- `GET /v1/replay` lists local recordings with run id, bytes, timestamp and
  event count.
- `GET /v1/replay/{run_id}` returns the parsed event timeline.

### Catalog

`GET /v1/skills`, `GET /v1/memory?query=&limit=`, `GET /v1/mcp` expose installed
skills, project memory and configured MCP transports for the desktop catalog.

### Rate limiting

All routes except `/health` are limited to 240 requests per minute per server
process. Exceeding it returns `429` with a retry hint.
