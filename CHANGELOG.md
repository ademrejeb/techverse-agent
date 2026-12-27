# Changelog

## Unreleased

### Security
- A folder's own `.tv.toml` and `.tv/plugins` no longer run commands, turn off
  approvals or redirect provider keys until you run `tv trust` in it.
  **If you wrote one yourself, run `tv trust` once.**
- The API refuses requests from tunnels, proxies and other host names unless
  `server.allowed_hosts` names them, and `/health` no longer shows local paths.
- Delegated agents on a write-enabled server ask for approval like any other run.
- Git tools ignore programs set in a repository's own Git config (diff drivers,
  text converters, file monitors).

### Fixed
- The installed desktop app can connect: the API refused its address before.
- Stopping a run stops it at once, also while the model is answering or an
  approval is open. A run whose app was closed stops too.
- The desktop app uses the chosen model and project folder, and never sends a task
  twice after a connection error.
- The terminal UI no longer redraws 60 times a second while idle.

### Changed
- The desktop app is rebuilt on `@adem.rejeb/ui` 1.0.1 with light and dark themes.


## 0.1.0 — 2026-12-12

Initial vertical slice:

- Rust workspace with core contracts, config, encrypted credentials, token/context engine, routing and policy.
- OpenAI-compatible, Anthropic and Ollama providers with discovery and capability metadata.
- Bounded agent loop with tools, approvals, verification, skills, MCP stdio/HTTP, SQLite memory and Replay event recording.
- Read-only adapters for Vaulta, TRICS and the optional proprietary TechVerse `tech-debt` engine.
- CLI, read-only Ratatui dashboard, loopback HTTP API and thin VS Code client.
- Offline tests, mock-provider end-to-end test, MCP/Replay mock tests and CLI smoke test.

Added after the initial slice: SSE streaming CLI, offline `tv eval`, live integration probe, git-installed/updatable skills, TRICS diagnostics in the VS Code client, and the suite `/agent` console/health card.

Added optional provider embeddings with local cosine memory retrieval and a best-effort OS sandbox (Windows Job Object, Unix rlimits, Linux bwrap).

Added trajectory eval suites, Anthropic prompt-cache markers, MCP OAuth client-credentials, remote skill registry integrity pins, and an optional Docker sandbox backend.

Known gaps: interactive OAuth authorization-code flow, ANN vector index, resumable MCP reconnects, and Docker-sandbox verification on this machine (no daemon).

## 0.2.0 — 2026-12-13

Production-harness upgrade. Schema version 2; old configs and reports load.

### Runtime
- Explicit validated agent lifecycle (`AgentState`), persisted state history.
- Durable plans/tasks with `update_plan`, `task_update`, `task_list`; a run with
  pending tasks cannot report `completed`.
- Resumable checkpoints every N iterations, interrupted-session recovery,
  `tv restore`, `tv resume`.
- Cancellation flag, wall-clock deadline, classified retries with backoff,
  model fallbacks with explicit warnings, role-based routing.
- Automatic context compaction under pressure plus `/compact`.

### Tools
- Atomic writes with read-after-write verification.
- Hash-anchored files/lines; `read_file(hash_lines)`, `edit_file`,
  `edit_lines`, `apply_patch`, `write_file` overwrite protection.
- `read_multiple_files`, `glob`, `find_files`, `file_info`, `move_file`,
  `delete_file`.
- Git log/show/branch/checkout/stage/unstage/commit/worktree (no amend/force).
- JSON-Schema argument validation before execution.
- LSP client and tools; missing servers fail explicitly.
- Subagents with read-only sharing or Git-worktree isolation and patch return.
- Lifecycle hooks with filtered env, timeouts and block policy.
- `remember` durable-memory tool.

### Interfaces
- CLI: `tasks`, `tools`, `review`, `resume`, `export`, `hooks`, `lsp`,
  `restore`; richer chat commands.
- TUI: sidebar, inspector, status bar, responsive 120×40…48×12, cooperative
  cancellation, plan/tasks/context/checkpoint commands.
- API: plans, checkpoints, session search, metrics, tools, delegation, rate
  limiting.
- Tests: state machine, plans, checkpoints, recovery, session search, metrics,
  patch/edit/validation, hooks, LSP fake server, TUI sizes, plan e2e guards.

### Second pass
- File-undo journal with before/after hashes and bounded content; `tv undo`,
  TUI `/undo confirm`, desktop Changes and `POST /v1/undo`.
- Interactive API approval queue (`/v1/approvals`) and desktop dialog; write
  approvals no longer auto-approve under `ask`.
- Replay viewer API and desktop timeline.
- Plugin install/remove/validate with optional Ed25519 detached signatures.
- MCP resources/prompts tools.
- LSP workspace diagnostics, UTF-16 text-edit application, formatting apply and
  opt-in format-on-write.
- Strict network isolation fail-closed, Docker strict mode on Windows/macOS, and
  a no-admin Windows AppContainer backend with live outside-write denial.
- Six benchmark fixtures and a model-dependent suite.
- NSIS desktop installer built and updater-signed with a local key.

### Known gaps
- AppContainer-grade isolation without Docker; trusted Authenticode certificate;
  plugin update channel; credentialed model benchmark runs. Hooks are trusted
  local commands.
