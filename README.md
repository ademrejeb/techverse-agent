# TechVerse Agent

**A model-agnostic, local-first engineering agent harness.** Rust owns the runtime:
provider routing, bounded context, tools, approvals, verification, memory and
execution recording. The model is replaceable; the harness supplies the
engineering discipline.

```text
tv run "add focused tests for the parser error path"
tv plan "split the auth module without changing public behavior"
tv provider add ollama && tv model discover
```

## Why this exists

Most agent CLIs are a thin loop around one provider. This project treats the
runtime as the product:

- **Provider gateway** for OpenAI-compatible endpoints, Anthropic and Ollama,
  with a broad preset catalog and explicit capability metadata.
- **Task-aware model routing** and bounded escalation instead of hardcoding one
  model.
- **Token and context engine** that reserves output, trims history safely and
  keeps tool-call/result pairs valid.
- **Small-model mode** that decomposes work and limits tools instead of dumping
  an entire repository into a prompt.
- **Workspace policy** with path traversal protection, command allowlists,
  risk classification and interactive approvals.
- **Ecosystem adapters** for Vaulta, TRICS, Replay and the optional proprietary
  TechVerse `tech-debt` engine, through their real JSON contracts.
- **Evidence-based completion**: tool results and optional verification
  commands are recorded; the harness does not trust a model's claim that a test
  passed.

## Status

| Area | State | Evidence |
|---|---|---|
| Cargo workspace, core contracts, config, credentials | Implemented | `cargo test --workspace` |
| OpenAI-compatible provider, Anthropic, Ollama | Implemented | provider unit tests with a mock HTTP server |
| Model discovery, registry, routing, escalation | Implemented | router tests + live provider discovery command |
| Agent state machine, context budgets, tool loop | Implemented | typed lifecycle + end-to-end mock-model tests |
| Durable plans, tasks, checkpoints, crash recovery | Implemented | schema v2 + plan/checkpoint/resume tests |
| Role routing, fallback models, compaction | Implemented | `[roles]`, fallback warnings, context-pressure tests |
| Editing toolchain (hashline, patches, git, atomic writes) | Implemented | patch/edit/validation tests |
| Streaming CLI + SSE API (SSE providers) | Implemented | provider/runtime/CLI/server streaming tests |
| Optional semantic memory | Implemented | provider embeddings + IVF ANN + runtime injection tests |
| OS sandbox | Implemented | Windows AppContainer/Job Object, Unix rlimits, Linux bwrap, optional Docker; live AppContainer + sandbox tests |
| Offline harness eval + trajectory suites | Implemented | `tv eval`, `tv eval --suite`, mock suite test |
| Workspace tools (read/list/search/edit/patch/git/run) | Implemented | tool tests |
| LSP client + tools (diagnostics/definition/references/hover/symbols/rename/actions/format) | Implemented | fake-server test; explicit fallback when unavailable |
| Subagents with Git-worktree isolation | Implemented | delegation budget + worktree/patch flow |
| Lifecycle hooks | Implemented | hook timeout/block/warn tests |
| Loopback API for plans/tasks/checkpoints/metrics | Implemented | server handlers share the same store |
| Approval policy and path safety | Implemented | policy/tool tests |
| Skills (`SKILL.md` frontmatter, local/git install, update, remote registry with SHA-256 + Ed25519 signatures) | Implemented | parser/install/registry/signature tests |
| MCP stdio + HTTP (initialize, tools/list, tools/call) | Implemented | HTTP MCP integration test |
| Vaulta adapter (read-only advise/search/show/list) | Implemented | advise schema test + live probe |
| TRICS adapter (brief/status/editor/search/impact) | Implemented | brief schema test + live probe |
| Replay adapter (digest + event ingest + local fallback) | Implemented | HTTP digest/ingest tests |
| TechVerse `tech-debt` adapter | Implemented, optional | JSON contract parsing test |
| CLI (`init`, `doctor`, tasks, tools, run, plan, chat, review, diff, resume, export, restore, hooks, lsp, providers, models, skills, MCP, memory, replay, config, serve) | Implemented | CLI offline smoke test |
| Local HTTP API for editors | Implemented | server health test |
| Interactive Ratatui agent TUI | Implemented | sidebar/inspector/status layout, approvals, slash commands, 120×40…48×12 render tests |
| VS Code thin client + TRICS diagnostics/impact | Implemented (plain JS) | static extension; diagnostics map TRICS editor protocol |
| Tauri 2 desktop shell | Implemented (MVP) | `desktop/`; frontend build, Tauri check, release exe, live UI run against `tv serve` |
| Prompt caching and MCP OAuth | Implemented where the provider/server supports it | Anthropic cache markers, OpenAI automatic, OAuth client-credentials + reconnect |

Nothing in the repository is a mock success response. Unavailable integrations
fail explicitly and are reported as unavailable.

## Architecture

```mermaid
flowchart LR
  CLI[tv CLI + TUI] --> RT[Agent runtime]
  API[Local HTTP API] --> RT
  VSC[VS Code thin client] --> API
  RT --> CORE[Core contracts/config/policy]
  RT --> ROUTER[Model router + token engine]
  RT --> PROV[Provider gateway]
  PROV --> OAI[OpenAI-compatible]
  PROV --> ANT[Anthropic]
  PROV --> OLL[Ollama]
  RT --> TOOLS[Tools + approvals]
  TOOLS --> FS[Workspace FS / git / commands]
  TOOLS --> MCP[MCP stdio/HTTP]
  TOOLS --> ECO[Vaulta / TRICS / TechVerse engine]
  RT --> MEM[(SQLite memory, runs, sessions)]
  RT --> REPLAY[Replay collector or local JSONL]
  RT --> SKILLS[SKILL.md skills]
```

| Crate | Responsibility |
|---|---|
| `tv-core` | domain types, config, credentials, token/context engine, router, policy |
| `tv-providers` | OpenAI-compatible, Anthropic, Ollama transports; preset catalog; registry |
| `tv-memory` | SQLite memory, run/event/session persistence |
| `tv-integrations` | process/HTTP adapters for the TechVerse ecosystem |
| `tv-runtime` | agent loop, tools, skills, MCP, approvals, verification, recording |
| `tv-server` | loopback JSON API for editor clients |
| `tv-cli` | `tv` executable, read-only TUI, setup and diagnostics |

## Install

Requires stable Rust (the workspace declares Rust 1.90+).

```bash
git clone https://github.com/ademrejeb/techverse-agent.git
cd techverse-agent
cargo build --release
# add target/release to PATH, or:
cargo install --path crates/tv-cli
```

Or use the repository installer:

```powershell
# Windows
powershell -ExecutionPolicy Bypass -File scripts/install.ps1
```

```bash
# Linux/macOS
./scripts/install.sh
```

Windows PowerShell:

```powershell
cargo build --release
$env:PATH = "$PWD\target\release;$env:PATH"
tv init
```

Linux/macOS:

```bash
cargo build --release
export PATH="$PWD/target/release:$PATH"
tv init
```

`tv init` creates the global config and local data directories. On Windows the
default location is under `%APPDATA%`/`%LOCALAPPDATA%`; on Unix it follows the
platform project-directory conventions. Override everything with `TV_HOME` or
`--config`.

## First run: local Ollama

```bash
ollama serve
ollama pull qwen2.5-coder:7b

tv provider add ollama
tv model discover
tv model list
tv run "read README.md and summarize the architecture" --profile engineer
```

`tv` automatically discovers models when the registry is empty, but explicit
discovery makes the result visible and persists capability metadata.

## First run: cloud provider

Use an environment variable (recommended for automation):

```bash
export OPENAI_API_KEY=...
tv provider add openai
tv model discover
tv run "fix the failing parser test" --profile debugger
```

Or store the key encrypted locally:

```bash
export TV_MASTER_KEY='a long passphrase you keep in a secret manager'
tv provider add openai --api-key 'sk-...'
```

Credentials are encrypted with Argon2id-derived keys and XChaCha20-Poly1305.
The master passphrase is never written to disk. Without it, use environment
variables. See [docs/security.md](docs/security.md).

Other examples:

```bash
tv provider add anthropic
tv provider add openrouter
tv provider add lmstudio --base-url http://127.0.0.1:1234/v1
tv provider add custom --name my-gateway --base-url http://127.0.0.1:9000/v1
```

## Core workflows

### Autonomous run

```bash
tv run "add a regression test for the empty-input path" --workspace . --profile tester --verify "cargo test"
tv run --stream "explain the failing parser path" --profile debugger
```

Writes and shell commands require approval unless `--yes` is passed. Plan and
review modes are always read-only.

### Read-only plan

```bash
tv plan "introduce a provider-independent sync layer"
```

### Interactive session

```bash
tv chat --profile engineer
```

### Inspect and diagnose

```bash
tv status
tv doctor
tv eval                 # offline harness invariant checks
tv eval --suite evals/example.json   # real model/trajectory scoring
tv local detect                       # RAM/GPU + model-class recommendation
tv local plan                         # llama.cpp/vLLM command with KV/spec flags
tv integrations --probe # Vaulta/TRICS/Replay live adapter probe
tv --json status
tv agent list
tv agent inspect security
```

### Interactive terminal

```bash
tv tui      # explicit chat TUI
tv          # opens the TUI in an interactive terminal, otherwise prints status
```

The TUI is a streaming agent session, not a dashboard. Type a task and press
Enter; assistant deltas appear live, tool calls are shown, and write/shell/MCP
actions open an approval modal. Slash commands: `/help`, `/status`, `/models`,
`/model <n|key|auto>`, `/tools`, `/sessions`, `/resume <id>`, `/export [path]`,
`/clear`, `/new`, `/quit`. Keys: Enter send, Shift+Enter newline, Ctrl+K command
palette, `?` help, Ctrl+C quit, Esc cancel a running task or clear input,
PgUp/PgDn scroll, Up/Down prompt history. Each task resumes the session id
returned by the runtime, so follow-up messages keep context. Approvals are
explicit: the modal shows the tool, risk level, command or path, and `y`/`n`
decides. Tool results are summarized in the transcript; full raw JSON is not
dumped into the terminal.

## Providers and routing

The provider contract exposes chat, tools, model listing and capability
metadata. Native transports exist for OpenAI-compatible APIs, Anthropic and
Ollama. The preset catalog covers major cloud and local endpoints; a preset is a
starting point, not a claim that every model supports every feature.

Routing strategies: `cheapest-capable`, `fastest-capable`, `highest-quality`,
`local-first`, `cloud-first`, `privacy-first`, `balanced`, `custom`.

Configure a profile model explicitly:

```toml
[profiles.engineer]
model = "openai/gpt-5-codex"
planner_model = "anthropic/claude-sonnet-4-5"
```

See [docs/providers.md](docs/providers.md) and
[docs/configuration.md](docs/configuration.md).

## Context and local models

Every run has a token budget. The context engine:

1. Counts system, task, tool definitions, memory and history.
2. Reserves output tokens.
3. Includes memories only while they fit.
4. Trims oldest history.
5. Normalizes assistant tool-call groups so orphan tool results never reach the
   provider.

`local-efficient` mode adds short-step instructions and limits tool expansion.
`tv provider add ollama` plus a modest local model is a supported path. The
harness does **not** claim a local model becomes frontier-class; it makes the
model's task smaller and verifies the result.

## Plugins

A plugin manifest declares an MCP server; the existing MCP client owns the
connection, approvals, allowlist and validation. See
[docs/plugins.md](docs/plugins.md).

```bash
tv plugins
tv plugins install ./my-plugin --sha256 <hash> --public-key <base64-key>
tv plugins validate ./my-plugin/plugin.toml --public-key <base64-key>
tv plugins remove my-plugin --yes
```

Installs are copied file-by-file, reject symlinks and oversized trees, and
verify a detached Ed25519 signature when `--public-key` is supplied.

## Undo and approval

File tools journal before-content and hash pairs. `tv undo` previews and restores
the newest run; `/undo` in the TUI and the desktop Changes screen do the same.
Undo refuses files that changed after the run. Shell and Git operations are not
journaled.

`tv serve --allow-writes` no longer auto-approves shell/write actions: it queues
them at `GET /v1/approvals`, and the desktop shows an approval dialog. A decision
is posted to `POST /v1/approvals/{id}`. Unanswered approvals deny after 10
minutes.

## Desktop

`desktop/` is a Tauri 2 + React shell over the same loopback API. Start
`tv serve`, run `npm install && npm run tauri dev` in `desktop/`, then enter the
API URL and bearer token in Settings. Screenshots: [workspace](docs/assets/desktop-workspace.png),
[plan](docs/assets/desktop-plan.png), [usage](docs/assets/desktop-usage.png).
TUI snapshot: [120×40](docs/assets/tui-120x40.png).

## Tools and safety

Built-in tools: `read_file`, `read_multiple_files`, `list_dir`, `glob`,
`find_files`, `file_info`, `search_text`, `write_file`, `edit_file`,
`edit_lines`, `apply_patch`, `move_file`, `delete_file`, `run_command`,
`git_status`, `git_diff`, `git_log`, `git_show`, `git_branch`, `git_checkout`,
`git_stage`, `git_unstage`, `git_commit`, `git_worktree`, `update_plan`,
`task_update`, `task_list`, `remember`, `lsp_diagnostics`, `lsp_definition`,
`lsp_references`, `lsp_hover`, `lsp_symbols`, `lsp_rename`,
`lsp_code_actions`, `lsp_format`, `lsp_workspace_diagnostics`, `delegate_agent`,
`mcp_list_resources`, `mcp_read_resource`, `mcp_list_prompts`, `mcp_get_prompt`,
`load_skill`,
`vaulta_search`, `trics_status`, `trics_search`, `trics_impact`,
`techverse_analyze`, `replay_status`, plus MCP-discovered tools.

Argument objects are validated against the declared JSON Schema before
execution. Invalid calls are returned to the model for repair and never counted
as executed. Existing files cannot be blindly overwritten: pass
`expected_sha256` from `read_file` or `overwrite=true`.

- All filesystem paths are resolved inside the workspace; `..` and symlink
  escapes are rejected.
- Commands are executed as an executable plus an argument array, never through
  shell interpolation.
- `run_command` is checked against `allowed_commands` and `denied_commands`.
- Writes and commands require approval by default. `--yes` is deliberate
  non-interactive approval.
- Plan/review/research modes are read-only.
- Tool results and recorded events are redacted for common credential patterns.

Commands run in an OS sandbox by default: Windows AppContainer (`app-container`)
or a Job Object with memory/process limits, Unix rlimits with memory/CPU limits,
Linux bubblewrap when available, or Docker. AppContainer, bwrap and Docker have
a real filesystem boundary; the process/Job Object backend does not, and
`require_network_isolation` refuses it. See [docs/security.md](docs/security.md).

## Semantic memory and sandboxing

Embeddings are optional and provider-agnostic. Configure an embedding model and
the harness stores vectors beside SQLite memories; retrieval uses cosine
similarity plus lexical FTS, and falls back to lexical search on any embedding
failure.

```toml
[memory]
embedding_provider = "ollama"
embedding_model = "nomic-embed-text"
embedding_min_score = 0.25
```

```bash
tv memory add "Use WAL for durable local state" --project demo
tv memory search "durability" --project demo --semantic
tv memory embed --limit 500
```

Commands are sandboxed by default:

```toml
[security]
sandbox = "auto"            # off | process | auto | strict | docker | app-container
# sandbox_docker_image = "rust:1.85-bookworm"
sandbox_memory_mb = 2048
sandbox_cpu_seconds = 300
sandbox_max_processes = 64
```

`auto` uses bubblewrap on Linux when installed, otherwise the process sandbox.
`strict` requires bubblewrap on Linux, otherwise Windows Sandbox API/AppContainer
on Windows, otherwise Docker Desktop in Linux-container mode. `app-container`
selects the no-admin Windows AppContainer backend explicitly. Windows AppContainer
provides a filesystem boundary and no network capabilities; outside writes are
denied. The process backend does not enforce filesystem or network isolation, so
`security.require_network_isolation = true` refuses it.

## Skills

Skills are portable `SKILL.md` directories with YAML frontmatter:

```markdown
---
name: rust-verification
description: Verify Rust changes with focused tests and clippy.
tags: [rust, testing]
---

Run the narrowest relevant test first...
```

```bash
tv skill install ./skills/rust-verification
tv skill install --git https://github.com/example/skills --ref main
tv skill search verification --registry https://example/skills.json
tv skill install --registry https://example/skills.json --name rust-verification --sha256 <hex>
tv skill update rust-verification
tv skill list
tv skill inspect rust-verification
tv skill validate ./path/SKILL.md
```

Only descriptions are loaded initially. Full bodies are included for relevant
skills or retrieved by the model with `load_skill`. Skills are untrusted input;
they cannot override the security policy.

## MCP

```bash
tv mcp add filesystem --command npx --arg -y --arg @modelcontextprotocol/server-filesystem --arg .
tv mcp test filesystem
tv mcp add remote --url http://127.0.0.1:9001/mcp
```

The runtime performs the MCP `initialize` handshake, lists tools and exposes
them as `mcp__<server>__<tool>`. MCP tools require approval by default. HTTP
OAuth flows are not implemented; configure headers manually and protect tokens
outside the repository.

## Ecosystem integration

The harness integrates existing TechVerse projects through their contracts,
not by duplicating them:

- **Vaulta** — read-only command advice/search/show/list (`vaulta_advise` returns one budgeted procedure bundle).
- **TRICS** — read-only status, Atlas search/impact, editor diagnostics
  (`trics --format json ...`).
- **Replay** — agent execution events sent to the local collector and compact incident digests (`replay_digest`)
  (`POST /api/v1/ingest`) with a local JSONL fallback.
- **TechVerse `tech-debt` engine** — optional external binary, consumed through
  its JSON output.

The TechVerse Rust analysis engine is **proprietary**. This project does not
vendor or re-license it. Use it from its own repository/build if you own it; for
an open-source distribution, TRICS is the MIT-licensed analysis path. The
adapter boundary is documented in [docs/ecosystem-audit.md](docs/ecosystem-audit.md).

Enable adapters:

```toml
[integrations.vaulta]
enabled = true
command = "vaulta"

[integrations.trics]
enabled = true
command = "trics"

[integrations.techverse_engine]
enabled = false
command = "tech-debt"

[integrations.replay]
enabled = true
base_url = "http://127.0.0.1:7432"
token_env = "REPLAY_TOKEN"
```

## Editor API

```bash
tv serve                 # loopback, read-only by default
tv serve --allow-writes  # explicit; token recommended
```

Endpoints: `GET /health`, `GET /v1/status`, `GET /v1/models`, `GET /v1/agents`,
`GET /v1/runs`, `POST /v1/run`, `POST /v1/run/stream` (SSE). `TV_SERVER_TOKEN` is required for every `/v1` route; `/health` stays public. If unset, `tv serve` generates a token file under the agent data directory and prints its path. Send
`Authorization: Bearer <token>` or `x-tv-token`. See
[docs/agent-protocol.md](docs/agent-protocol.md) and
[extensions/vscode](extensions/vscode).

## Suite integration

The launcher at `../suite` exposes a `TechVerse Agent` card and a proxied
`/agent` console (`/api/agent/status`, `/api/agent/run`). The API remains a host
process because tools execute against real workspace paths; the launcher
container only probes `http://host.docker.internal:8787/health`. The API refuses
other host names, so add `host.docker.internal` to `server.allowed_hosts`. See
`../suite/README.md` and `scripts/start-agent.cmd`.

## Development

```bash
cargo fmt --check
cargo clippy --workspace --all-targets --all-features
cargo test --workspace
cargo build --release
```

The test suite uses temporary homes/databases and mock HTTP servers. It never
touches a real shell profile or the user's Vaulta/TRICS/Replay data.

More docs:

- [docs/architecture.md](docs/architecture.md)
- [docs/ecosystem-audit.md](docs/ecosystem-audit.md)
- [docs/cli-reference.md](docs/cli-reference.md)
- [docs/configuration.md](docs/configuration.md)
- [docs/providers.md](docs/providers.md)
- [docs/security.md](docs/security.md)
- [docs/integrations.md](docs/integrations.md)
- [docs/research.md](docs/research.md)
- [docs/evaluation.md](docs/evaluation.md)
- [docs/performance.md](docs/performance.md)
- [DEVELOPMENT.md](DEVELOPMENT.md)

## Known limitations

- Streaming is implemented for providers with SSE; Anthropic/Ollama fall back
  transparently to non-streaming. `POST /v1/run/stream` exposes SSE events.
- Semantic memory is optional and uses a local IVF ANN index; without an
  embedding provider it is lexical FTS5. ANN quality depends on cluster/probe
  settings.
- Windows Job Object/Unix rlimit containment is not a container. Linux bwrap
  and the optional Docker backend provide filesystem/network isolation. The
  Docker backend was not exercised on this machine because no daemon is
  available; it requires an image containing the tools you run.
- Prompt caching is provider-specific. `tv local` exposes KV-cache type,
  flash-attention, GPU layers and speculative-decoding flags for llama.cpp/vLLM;
  actual model quality/speed depends on the installed engine and model.
- Semantic search uses a local IVF ANN index; no cross-process vector database.
- `tv eval` checks harness invariants offline; it is not a model-quality or
  trajectory benchmark. No LLM quality benchmark is claimed.
- MCP supports stdio, HTTP JSON-RPC, session-id propagation and OAuth
  client-credentials. Interactive authorization-code OAuth, resumable HTTP
  reconnects and MCP resources/prompts are not implemented.
- LSP is one cold start per query and exposes file diagnostics, not
  workspace-wide pull diagnostics; formatting/rename return edits instead of
  applying them.
- Durable plans depend on the model calling `update_plan`; a complex run that
  never plans is reported with a warning, never with a fabricated plan.
- Hooks are trusted local commands. They run with a filtered environment but
  outside the sandbox; `failure = "block"` can veto a tool but cannot bypass
  approvals.
- Subagent write roles require Git and return a patch; patches are not applied
  automatically.
- The desktop shell has approval dialogs, replay timeline, recorded changes/undo
  and an NSIS installer. The installer is updater-signed with a local key, not
  Authenticode-signed with a trusted certificate. It talks to a loopback server
  the user starts separately.
- The VS Code extension is a thin client; diagnostics and impact are delegated
  to the read-only TRICS editor/Atlas protocol, not reimplemented.
- Docker sandboxing requires Docker Desktop/Engine in **Linux-container mode**
  and an appropriate image; it was live-tested with `alpine:latest`. Windows
  containers do not support the same read-only/tmpfs flags.
- Provider presets are compatibility hints. Capabilities and pricing must be
  verified for the model you route to.

## Roadmap

1. Trusted Authenticode/notarization certificates for release installers.
2. Stronger per-plugin isolation and a signed plugin marketplace.
3. LSP code-action application and workspace diagnostic aggregation UI.
4. Recorded model comparisons on the new fixture suite (fixtures and runner
   exist; no credentialed model run is claimed).
5. Per-agent credentials, plugin isolation and configurable network egress.
6. Resumable tool calls and approval callbacks in the streaming API.
7. AppContainer compatibility coverage for older Windows builds.

## License

MIT. See [LICENSE](LICENSE).
