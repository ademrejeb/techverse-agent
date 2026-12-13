# Local agent API protocol

`tv serve` exposes a loopback JSON API for editors. It is intentionally small;
the Rust runtime remains the source of truth.

## Authentication

Set `TV_SERVER_TOKEN` before starting the server, or let `tv serve` generate a local `server.token` file. Every `/v1` request must send one of the following; requests without a token are refused:

```http
Authorization: Bearer <token>
x-tv-token: <token>
```

`/health` is public. Without a token the API is unauthenticated; it still binds
`127.0.0.1` by default.

## Endpoints

### `GET /health`

```json
{"ok":true,"name":"techverse-agent","version":"0.1.0","workspace_default":"...","server":{"bind":"127.0.0.1","port":8787}}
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
