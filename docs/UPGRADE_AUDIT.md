# Upgrade audit — TechVerse Agent

Date: 2026-12-13
Baseline: `afe688b` (workspace v0.1.0, 7 crates, 61 tests)
Audit method: read every crate's public interfaces and hot paths, ran the
existing test suite, exercised the CLI, mocked provider/MCP/LSP transports.
Assumptions are labelled; only reproduced behaviour is called a defect.

## 1. Current architecture (before this change)

```
tv-cli ──> tv-runtime ──> tv-providers ──> provider HTTP
  │            │                │
  │            ├── tv-memory ───┴── SQLite (WAL, FTS5)
  │            ├── tv-integrations (Vaulta, TRICS, Replay, tech-debt)
  │            └── tools / approvals / sandbox / skills / MCP
  └── tv-server (Axum, loopback, bearer token)
```

- `tv-core`: config, models, router, token budgets, policy, events.
- `tv-runtime`: one bounded model↔tool loop, approvals, sandbox, skills, MCP.
- Persistence covered sessions, runs, raw events and memories.
- TUI was a single conversation column with header, composer and footer.

## 2. Confirmed working functionality (baseline)

- Provider transports for OpenAI-compatible, Anthropic-native and Ollama;
  streaming fallback; model discovery; embeddings.
- Capability-based routing with escalation; token/budget accounting.
- Workspace policy, command classifier, approvals, process/bwrap/Docker
  sandbox backends, Windows Job Object limits.
- SQLite WAL/FTS5 memory, ANN centroids, signed skill registry, MCP
  stdio/HTTP with OAuth client credentials, Replay recording, Vaulta/TRICS
  read-only adapters.
- CLI, chat, read-only TUI, loopback API, VS Code client.
- Green baseline: `cargo test --workspace` (61 tests), fmt, clippy `-D warnings`.

## 3. Confirmed deficiencies (reproduced in the baseline)

| Area | Evidence | Impact |
|---|---|---|
| Tool allowlist bypass | `AgentRuntime::execute_tool` looked up any registered tool; profile allowlists were only used to build the prompt/schema list | A model could call a tool excluded from its profile; read-only roles were only protected by prompt text |
| Blind overwrite | `write_file` replaced an existing file without any anchor unless `expected_sha256` was supplied | Concurrent edits silently lost |
| No patch/hash editing | only whole-string `write_file`; no unified diff or line anchors | Weak models corrupt files; stale edits undetected |
| No durable plans/tasks | plans existed only in model prose | Multi-step work could not resume or prove completion |
| No checkpoints | session saved only at run end | Crash/interrupt lost the whole run |
| Crash state | sessions left `running` after a process died | UI/history showed work that no longer existed |
| Cancellation | TUI dropped the run future; CLI/server had no cancel path | Tool subprocesses and state updates could continue or be lost inconsistently |
| Lifecycle not explicit | loop used ad-hoc `RunEvent::State` strings | invalid transitions were unobservable |
| No subagents | profiles were prompt variants only | no independent review/exploration, no isolation |
| No LSP | TRICS only | edit verification had no compiler-grade diagnostics |
| No hooks | only prompt/skills/MCP | no deterministic lifecycle enforcement |
| Role routing absent | config had planner/reviewer pins but no general roles | model choice could not be assigned per function |
| Context compaction manual | oldest messages dropped | long runs lost decisions and verification evidence |
| TUI single column | no sessions/plan/inspector/status detail | poor observability at normal terminal sizes |
| API surface thin | runs/status only | desktop/editor clients could not read plans, tasks, checkpoints, metrics |
| TUI tests | only 100×30 and 48×12 | regressions at 120×40/80×24 unseen |

## 4. Security assessment

Working controls:

- API binds `127.0.0.1` by default; bearer token is mandatory (generated at
  `server.token` when no env var is set); CORS is origin-filtered; writes and
  shell execution are denied on a read-only server.
- Approval policy (`ask`/`allow`/`deny`) gates mutating tools; commands are
  classified and checked against allow/deny lists.
- Process/bwrap/Docker sandboxes; Windows Job Object limits.
- Credentials are encrypted with Argon2 + XChaCha20-Poly1305; event/report
  redaction covers common key/token shapes.
- MCP servers are opt-in; no MCP server is configured by default.

Confirmed gaps (remaining after this upgrade):

- Windows Job Objects constrain resources but are not a filesystem/network
  isolate; `sandbox = "auto"` reports the reduced level only in tool metadata.
- The process sandbox does not enforce network denial; `allow_network` is
  policy metadata for the bwrap/Docker backends.
- Hooks are trusted configuration that executes shell commands. They run with
  a filtered environment but are not sandboxed by default.
- There is no per-agent credential vault or OS-level token restriction.
- LSP servers and MCP servers are arbitrary local processes once configured.

Mitigations added: hooks cannot bypass approvals and `failure = "block"` can
veto a tool; write tools require anchors; API rate limiting; all new server
endpoints sit behind the existing token middleware.

## 5. Performance

Measured before changing the loop:

- Context assembly: 351 µs release (10k messages, 32k budget).
- CLI startup: 10.8–14.0 ms release.
- Existing tests: ~15 s debug workspace suite.

Risks identified: per-query LSP cold start; checkpoint writes each N
iterations; subagent worktree creation. All are bounded or opt-in. The default
checkpoint interval is 2 iterations and at most 50 checkpoints are retained per
session.

## 6. Technical debt

- `tv-memory` is a single file; schema upgrades were implicit (`CREATE IF NOT
  EXISTS`). Now versioned through `PRAGMA user_version` with a backup before a
  risky upgrade.
- Runtime state was stringly typed; now an `AgentState` machine, while
  `RunEvent::State` remains for compatibility.
- Tool schemas were descriptive only; now validated before execution.
- Some legacy helpers duplicate new primitives (`sha256_hex` in `tools.rs`,
  stringly statuses in old reports). They are kept for persisted-data
  compatibility.

## 7. Reusable components

- `WorkspacePolicy` for every new path mutation.
- `sandbox::run` for commands, verification and (via hooks) lifecycle scripts.
- `Registry`/`Router` for model discovery and fallback.
- `EventLog` for local + Replay recording.
- `SkillRegistry` for progressive disclosure.
- The TUI's approval modal and streaming sink.

## 8. Changes made in this upgrade

Core/runtime:

- `AgentState` + `StateMachine` with validated transitions; persisted in
  `RunReport.states`.
- Durable `Plan`/`PlanTask`/`Checkpoint` models; SQLite migrations, plan and
  task CRUD, checkpoint retention, session search, usage metrics, interrupted
  session recovery.
- `PlanState` + `update_plan` / `task_update` / `task_list` tools; a run with
  pending plan tasks cannot report `completed`.
- Checkpoints every N iterations; resumable sessions; `/compact` and automatic
  context compaction under pressure.
- Model roles (planner/coder/reviewer/fast/explorer/debugger/summarizer/
  commit/vision/embedding) with config `[roles]`, fallback candidates on
  provider failure, and explicit warnings in the report.
- Cancellation flag, wall-clock deadline, retry classification/backoff,
  per-profile tool budgets, structured warnings.

Toolchain:

- `read_file` hash header + hashline mode, `read_multiple_files`, `glob`,
  `find_files`, `file_info`.
- Atomic writes with read-after-write verification; `write_file` requires an
  anchor or explicit `overwrite`; `edit_file` (tolerant, ambiguity-rejecting),
  `edit_lines` (LINE:HASH anchors), `apply_patch` (multi-file unified diff,
  all-or-nothing validation), `move_file`, `delete_file`.
- Git: log/show/branch/checkout/stage/unstage/commit/worktree; commits never
  amend or force; checkout refuses a dirty tree.
- JSON-Schema subset validation before tool execution; a failed validation is
  returned to the model for repair and never counts as execution.
- LSP client (stdio JSON-RPC, initialize, didOpen, diagnostics, definition,
  references, hover, document symbols, rename, code actions, formatting) with
  config-driven servers and probed auto-discovery. LSP tools report a missing
  server explicitly.
- Subagents as real runtime runs: read-only roles share the workspace; write
  roles run in a detached Git worktree and return a patch. Delegation has a
  per-run budget and cannot recurse.
- Lifecycle hooks with filtered environment, timeouts and `warn`/`block`/
  `ignore` policies.
- Weak-local-model adaptation: compact instruction set, essential tool subset,
  smaller output limit and tool-result caps.

Interfaces:

- CLI: `tv tasks list|show|checkpoints`, `tv tools`, `tv review`, `tv resume`,
  `tv export`, `tv hooks`, `tv lsp`, `tv restore`; richer chat command set.
- TUI: sidebar (sessions/plan/agent), central conversation, inspector
  (state/model/context/tools/warnings/keys), status bar (state/branch/plan/
  mode), responsive layouts at 120×40, 100×30, 80×24, 48×12; cooperative
  cancellation.
- API: plans, plan detail, checkpoints, session search, metrics, tools,
  delegation; global loopback rate limit.

## 9. Migration risks

- Schema changes are additive; `PRAGMA user_version` is set after migration and
  a `.db.bak-vN` copy is written before upgrading an existing database.
- `RunReport` gained `states`, `plan_id`, `warnings` with serde defaults; old
  reports deserialize.
- `ModelConfig` gained capability flags with defaults; old configs load.
- Config validation now rejects unknown roles and unsupported hook events.
- TUI construction now takes `Paths`; internal only.
- `write_file` is stricter. A workflow that blindly overwrote an existing file
  must pass `expected_sha256` or `overwrite=true`.
- `RunOptions` gained fields but `RunOptions::new` remains the constructor.

## 10. Additional hardening (second pass)

- **Workspace file undo:** `file_changes` journal stores before/after hashes and
  bounded before-content; `tv undo`, TUI `/undo confirm`, desktop Changes and
  `POST /v1/undo` restore/remove files, refusing post-run modifications.
- **Interactive approvals:** a write-enabled API no longer auto-approves when
  policy is `ask`; `ApprovalBroker` queues requests at `/v1/approvals` with a
  ten-minute deny timeout. Desktop shows the dialog.
- **Replay viewer:** local recordings are listed and parsed through
  `/v1/replay`; desktop renders the event timeline.
- **Plugin lifecycle:** local/Git install, validated removal and optional
  detached Ed25519 signature verification (`plugin.toml.sig`) with a pinned
  public key.
- **MCP resources/prompts:** list/read resources and list/get prompts are
  first-class tools.
- **LSP expansion:** workspace pull diagnostics, UTF-16 text-edit application,
  formatting apply and opt-in format-on-write.
- **Network and Windows isolation:** `security.require_network_isolation` fails
  closed when the backend cannot enforce it. `sandbox = "app-container"` uses
  the no-admin Windows AppContainer/Sandbox API backend with a workspace
  read-write boundary, baseline read-only roots, no network capabilities and
  outside-write denial. Strict mode prefers it on Windows, then Docker Desktop.
  Extra toolchain roots are explicit (`security.appcontainer_read_roots`).
- **Benchmark fixtures:** six isolated multi-file cases in
  `evals/bench-suite.json` with tool/verification expectations.
