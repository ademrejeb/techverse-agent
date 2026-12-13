# Architecture

## Design rule

The model is a replaceable dependency. The Rust runtime owns state, context,
tool execution, policy, verification, persistence and observability. CLI, TUI,
HTTP API and editor clients are thin interfaces over the same runtime.

```mermaid
flowchart TB
  subgraph Interfaces
    CLI[tv CLI]
    TUI[Ratatui interactive agent]
    HTTP[Local HTTP API]
    VSC[VS Code extension]
  end
  subgraph Runtime
    AGENT[Agent state machine]
    CTX[Context + token engine]
    ROUTER[Model router]
    TOOLS[Tool registry + approvals]
    VERIFY[Verification]
    REC[Event recorder]
  end
  subgraph Providers
    OAI[OpenAI-compatible]
    ANT[Anthropic]
    OLL[Ollama]
  end
  subgraph Ecosystem
    VAULTA[Vaulta CLI]
    TRICS[TRICS CLI]
    ENGINE[tech-debt CLI]
    REPLAY[Replay HTTP]
    MCP[MCP servers]
  end
  CLI --> AGENT
  TUI --> CLI
  HTTP --> AGENT
  VSC --> HTTP
  AGENT --> CTX
  AGENT --> ROUTER
  AGENT --> TOOLS
  AGENT --> VERIFY
  AGENT --> REC
  ROUTER --> OAI
  ROUTER --> ANT
  ROUTER --> OLL
  TOOLS --> VAULTA
  TOOLS --> TRICS
  TOOLS --> ENGINE
  TOOLS --> MCP
  REC --> REPLAY
  AGENT --> DB[(SQLite)]
```

## Crates

### `tv-core`

No provider, tool or UI implementation. Contains:

- `models`: messages, tool calls, usage, model profiles, modes, reports,
  sessions, risk and permission levels.
- `config`: TOML configuration, defaults, project overlay merge, validation.
- `credentials`: Argon2id + XChaCha20-Poly1305 encrypted credential store.
- `token`: conservative token estimation, context builder, budget tracker.
- `router`: capability filtering, routing strategies, upward escalation.
- `policy`: workspace path containment, command classification/allowlists.
- `events`: structured run events and redaction.

### `tv-providers`

- `catalog`: presets for cloud, gateway and local endpoints. A preset is a
  protocol/base-URL hint, not a capability guarantee.
- `openai`: OpenAI-compatible chat, tool calls, model listing and SSE parsing.
- `anthropic`: native Messages API with tool use.
- `ollama`: native `/api/chat`, `/api/tags`, tool calls.
- `registry`: provider construction, credential resolution, model discovery.

Capabilities are negotiated by the router using model-level metadata; providers
return their own defaults.

### `tv-runtime`

- Agent loop: context -> model -> tool calls -> tool results -> model, bounded
  by iterations, tool calls, tokens and cost. Providers with SSE stream content
  through an optional sink while still returning a complete assistant message.
- `tv eval` runs offline invariant checks by default; `tv eval --suite` runs
  real model trajectories with scored expectations.
- Context normalization prevents orphan tool results and incomplete assistant
  tool-call groups from reaching a provider.
- Tools: filesystem, search, git, sandboxed process execution, skills,
  ecosystem adapters, MCP proxies.
- Approvals: ask/allow/deny; plan/review/research modes are read-only.
- Verification: trusted configured commands, output capture, one repair round.
- Event recording: redacted events to SQLite, local JSONL and optionally Replay.
- Skills: `SKILL.md` frontmatter, description catalog, keyword-selected bodies,
  `load_skill` for lazy retrieval.
- MCP: stdio and HTTP JSON-RPC, initialize/list/call, tool prefixing, approval.

### `tv-memory`

SQLite with WAL, foreign keys and FTS5:

- `memories` + `memory_fts` + optional `memory_embeddings`
- `runs`
- `run_events`
- `sessions`

Every run is persisted; session messages are stored redacted for resume.
Retention is not yet configurable; this is a roadmap item.

### `tv-server`

Loopback Axum API. It builds a runtime per request, so it shares exactly the
same behavior as the CLI. Writes are denied unless `--allow-writes` is explicit.
Optional token auth is read from the configured environment variable.

### `tv-cli`

Clap command surface, interactive approval, streaming output, TUI, setup,
offline eval and diagnostics. The TUI runs the same `AgentRuntime` as `tv run`
and `tv chat`: streaming assistant deltas, tool calls, explicit approval modals,
session continuation and `/help`, `/status`, `/models`, `/clear`, `/new` and
`/quit`. The suite launcher proxies a small `/agent` console to the local API; it
does not own agent logic.

## Run state machine

```mermaid
stateDiagram-v2
  [*] --> Initializing
  Initializing --> SelectingModel
  SelectingModel --> RetrievingContext
  RetrievingContext --> Executing
  Executing --> WaitingForTools: tool calls
  WaitingForTools --> Executing: results appended
  Executing --> Validating: final answer
  Validating --> Executing: verification failed, repair round
  Validating --> Completed
  Executing --> Escalating: provider failure
  Escalating --> Executing
  Executing --> Failed
  Executing --> BudgetExceeded
  Completed --> [*]
  Failed --> [*]
  BudgetExceeded --> [*]
```

The implementation uses an explicit bounded loop with persisted status rather
than an unconstrained `while true`; there is no hidden autonomous daemon.

## Context and token budget

The context builder receives system prompt, conversation history, tool
definitions and retrieved memories. It:

1. Counts all fixed sections.
2. Reserves output tokens.
3. Adds memories while they fit.
4. Adds history newest-first, dropping oldest.
5. Preserves the current task (when a separate task is used).
6. Normalizes tool groups.

Token counting is a conservative estimator, not a provider tokenizer. Model
context windows and pricing are registry metadata and may be wrong if not
verified; the router exposes this limitation instead of hiding it.

## Security boundaries

- Workspace root is canonicalized; reads/writes reject traversal and symlink
  escapes.
- Shell execution uses `program + args`, no interpolation.
- Command allow/deny lists and risk classification.
- Approval callback for writes and commands.
- MCP tools are approval-gated.
- `run_command` and verification use the sandbox backend (Windows Job Object /
  Unix rlimits / Linux bwrap / optional Docker) and report it in the result.
- Read-only ecosystem adapters.
- Server binds loopback by default; writes require an explicit flag.
- Event redaction before persistence/Replay.

Not included: container/AppContainer-grade isolation, network egress
enforcement on the process backend, Windows ACL hardening and VM boundaries.
Linux bwrap is the only backend that claims filesystem/network isolation.

## Persistence and replay

Runs are written to `runs`, events to `run_events`, sessions to `sessions`.
Local replay JSONL is written under `recordings/`. Replay collector ingest uses
the documented `/api/v1/ingest` endpoint with batching and a local fallback.
